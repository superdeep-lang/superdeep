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
