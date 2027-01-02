//! Local, disposable native artifact cache. A hash selects a candidate. Only
//! byte-for-byte equality of the full compilation recipe permits a hit.
use std::{
    collections::hash_map::DefaultHasher,
    env, fs,
    hash::{Hash, Hasher},
    io,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
};

pub struct Entry {
    dir: PathBuf,
    pub(crate) recipe: Vec<u8>,
}

struct BuildLock(fs::File);

impl BuildLock {
    fn acquire(path: &Path) -> io::Result<Self> {
        let file = fs::File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        file.lock()?;
        Ok(Self(file))
    }
}

impl Drop for BuildLock {
    fn drop(&mut self) {
        // Closing our file alone can leave the lock held until a concurrent
        // fork closes its inherited descriptor at exec.
        let _ = self.0.unlock();
    }
}

fn digest(data: &[u8]) -> u64 {
    let mut hash = DefaultHasher::new();
    data.hash(&mut hash);
    hash.finish()
}

fn tool() -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .map(|dir| dir.join("clang"))
        .find(|p| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0)
        })?
        .canonicalize()
        .ok()
}

pub(crate) fn private_dir() -> Option<PathBuf> {
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: POSIX geteuid takes no arguments and has no preconditions.
    let uid = unsafe { geteuid() };
    let dir = env::temp_dir().join(format!("sdeep-artifacts-{uid}-v1"));
    let _ = fs::DirBuilder::new().mode(0o700).create(&dir);
    let meta = fs::symlink_metadata(&dir).ok()?;
    (meta.is_dir() && meta.uid() == uid && meta.mode() & 0o077 == 0).then_some(dir)
}

impl Entry {
    pub fn new(cmd: &Command, ir: &str) -> Option<Self> {
        let clang = tool()?;
        let info = clang.metadata().ok()?;
        let mut key = format!(
            "{} {:?} {:?} {} {:?} {:?}\n",
            env!("CARGO_PKG_VERSION"),
            cmd,
            clang,
            info.len(),
            info.modified().ok()?,
            env::consts::ARCH
        );
        for var in [
            "PATH",
            "SDKROOT",
            "DEVELOPER_DIR",
            "MACOSX_DEPLOYMENT_TARGET",
            "LIBRARY_PATH",
            "COMPILER_PATH",
            "LD_LIBRARY_PATH",
            "CCC_OVERRIDE_OPTIONS",
        ] {
            key += &format!("{var}={:?}\n", env::var_os(var));
        }
        key.push_str(ir);
        let dir = private_dir()?.join(format!("{:016x}", digest(key.as_bytes())));
        Some(Self {
            dir,
            recipe: key.into_bytes(),
        })
    }

    fn hit(&self) -> Option<Vec<u8>> {
        if fs::read(self.dir.join("recipe")).ok()? != self.recipe {
            return None;
        }
        let image = fs::read(self.dir.join("image")).ok()?;
        let recorded = fs::read(self.dir.join("digest")).ok()?;
        (recorded == digest(&image).to_le_bytes()).then_some(image)
    }

    // Expensive bundled programs can share a cold build across processes.
    // Keep the lock beside the entry: publication replaces the directory,
    // and unlinking a lock would let new callers bypass existing waiters.
    pub fn build_once(
        self,
        out: &Path,
        compile: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<(), String> {
        if let Some(image) = self.hit() {
            return install(out, &image).map_err(|e| e.to_string());
        }
        let _lock = BuildLock::acquire(&self.dir.with_extension("lock")).ok();
        // Recheck the complete recipe and image after waiting. If the cache
        // filesystem cannot lock, retain the normal atomic build path.
        self.build(out, compile)
    }

    // Publish a complete directory with one rename. Simultaneous builds can
    // race to populate an entry, but no reader observes a partial artifact.
    pub fn build(
        self,
        out: &Path,
        compile: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<(), String> {
        if let Some(image) = self.hit() {
            return install(out, &image).map_err(|e| e.to_string());
        }
        let dir = self
            .dir
            .with_extension(format!("work-{}", std::process::id()));
        if fs::create_dir(&dir).is_err() {
            return compile(out);
        }
        let binary = dir.join("image");
        let result = (|| {
            compile(&binary)?;
            let bytes = fs::read(&binary).map_err(|e| e.to_string())?;
            install(out, &bytes).map_err(|e| e.to_string())?;
            if fs::write(dir.join("recipe"), &self.recipe).is_ok()
                && fs::write(dir.join("digest"), digest(&bytes).to_le_bytes()).is_ok()
            {
                // An interrupted or corrupted entry must not cause a
                // permanent miss. Retire it without editing a live image.
                if fs::rename(&dir, &self.dir).is_err() && self.hit().is_none() {
                    let stale = dir.join("stale");
                    if fs::rename(&self.dir, &stale).is_ok() {
                        let _ = fs::remove_dir_all(stale);
                        let _ = fs::rename(&dir, &self.dir);
                    }
                }
            }
            Ok(())
        })();
        let _ = fs::remove_dir_all(dir);
        result
    }
}

pub(super) fn install(out: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    if out.symlink_metadata().is_ok_and(|m| !m.is_file()) {
        return Err(io::Error::other("expected a regular output file"));
    }
    let tmp = out.with_file_name(format!(".sdeep-artifact-{}", std::process::id()));
    let mut f = fs::File::create_new(&tmp)?;
    let result = (|| {
        f.write_all(bytes)?;
        f.set_permissions(fs::Permissions::from_mode(0o755))?;
        drop(f);
        fs::rename(&tmp, out)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_build_releases_lock_without_publishing_partial_image() {
        let root = env::temp_dir().join(format!("sdeep-cache-test-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let entry = || Entry {
            dir: root.join("entry"),
            recipe: b"fixture".to_vec(),
        };
        let out = root.join("runner");
        let lock = || {
            fs::File::options()
                .write(true)
                .open(root.join("entry.lock"))
                .unwrap()
        };
        let result = entry().build_once(&out, |path| {
            assert!(matches!(
                lock().try_lock(),
                Err(fs::TryLockError::WouldBlock)
            ));
            fs::write(path, b"unfinished").unwrap();
            Err("build failed".into())
        });
        assert_eq!(result.unwrap_err(), "build failed");
        assert!(!out.exists() && !entry().dir.exists());
        lock().try_lock().unwrap();
        entry()
            .build_once(&out, |path| {
                fs::write(path, b"complete").map_err(|e| e.to_string())
            })
            .unwrap();
        assert_eq!(entry().hit().unwrap(), b"complete");
        assert_eq!(fs::read(out).unwrap(), b"complete");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn other_descriptor_does_not_extend_build_lock() {
        let path = env::temp_dir().join(format!("sdeep-cache-lock-test-{}", std::process::id()));
        let lock = BuildLock::acquire(&path).unwrap();
        // A process starting on another thread can inherit the locked open
        // file description between fork and exec. Keep a duplicate alive.
        let inherited = lock.0.try_clone().unwrap();
        let waiter = fs::File::options().write(true).open(&path).unwrap();
        assert!(matches!(
            waiter.try_lock(),
            Err(fs::TryLockError::WouldBlock)
        ));
        drop(lock);
        waiter.try_lock().unwrap();
        drop(inherited);
        fs::remove_file(path).unwrap();
    }
}
