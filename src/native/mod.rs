//! Host-only development backend. No user IR enters LLVM. A rejected program
//! restarts through the reference path with a fresh, complete loader.
mod lower;
mod machine;
mod object;
use crate::{
    incremental,
    sdir::{Kind, Module, Ty},
    syntax::DispatchOp,
    Loader,
};
use object::{Object, Target};
use std::{
    collections::{HashMap, HashSet},
    fs,
    os::unix::fs::DirBuilderExt,
    path::Path,
    process::Command,
    time::Instant,
};

const RUNTIME: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/dev.o"));

pub fn trace(msg: impl std::fmt::Display) {
    if std::env::var_os("SDEEP_INCREMENTAL_TRACE").is_some() {
        eprintln!("native {msg}")
    }
}
pub fn phase(name: &str, start: Instant) {
    if std::env::var_os("SDEEP_PHASE_TRACE").is_some() {
        eprintln!("native {name}_us={}", start.elapsed().as_micros())
    }
}

pub struct Image {
    objects: Vec<Vec<u8>>,
    helpers: Vec<&'static [u8]>,
    pinned: Vec<incremental::LinkInput>,
    target: Target,
}
pub fn build(
    l: &Loader,
    mut hits: HashMap<usize, incremental::LinkInput>,
    m: &Module,
    workers: usize,
    tests: &[&str],
) -> Result<Image, String> {
    let target = if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Target::Elf
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Target::Mach
    } else {
        return Err("unsupported host".into());
    };
    let builtin = |at| {
        !l.sources[l.sources.partition_point(|s| s.offset <= at) - 1]
            .path
            .is_absolute()
    };
    let p = lower::Program {
        platform: m
            .foreign
            .iter()
            .filter(|f| builtin(f.at) && f.name.starts_with("$extern$sd31_"))
            .map(|f| f.name.as_str())
            .collect(),
        m,
        functions: m.functions.iter().map(|f| f.name).collect(),
        types: m.types.iter().map(|t| (t.name.clone(), t)).collect(),
        workers,
    };
    let index: HashMap<_, _> = m
        .functions
        .iter()
        .enumerate()
        .map(|(i, f)| (f.name, i))
        .collect();
    let owner = |at| l.sources.partition_point(|s| s.offset <= at) - 1;
    let mut pending = vec![];
    // Include all user units, even unselected tests. Resolve library support by
    // reachability so that implicit std.core imports do not force a fallback.
    for (i, f) in m.functions.iter().enumerate() {
        if l.sources[owner(f.at)].path.is_absolute() {
            pending.push(i)
        }
    }
    for d in m.dispatch {
        if let DispatchOp::Pack { methods, .. } = &d.op {
            for n in methods {
                pending.push(index[n.as_str()])
            }
        }
    }
    let mut resources = false;
    let mut used = HashSet::new();
    let (mut capture, mut digest) = (false, false);
    let (mut files, mut transport, mut platform) = (false, false, false);
    let mut units: Vec<Vec<usize>> = vec![vec![]; l.sources.len()];
    let mut cacheable = incremental::local_layouts(m)
        && l.sources.iter().filter(|s| s.path.is_absolute()).count() > 1;
    while let Some(i) = pending.pop() {
        if !used.insert(i) {
            continue;
        }
        let f = &m.functions[i];
        let u = owner(f.at);
        if !l.sources[u].path.is_absolute() {
            cacheable = false
        }
        units[u].push(i);
        for v in &m.values[f.first..f.end] {
            if matches!(v.ty, Ty::Float | Ty::F32 | Ty::Simd(_)) {
                files = true;
            }
            if let Kind::Call(n, _) = &v.kind {
                if n.starts_with("$math$") || n.starts_with("$simd$") {
                    files = true
                }
                if p.platform.contains(n.as_str())
                    || matches!(n.as_str(), "$start" | "$cell" | "$pull")
                {
                    resources = true;
                    platform = true;
                }
                match n.as_str() {
                    "try_float" | "os_cwd" | "os_getenv" => files = true,
                    "os_run" | "os_run_clean" | "os_run_service" => capture = true,
                    "os_crypto" | "os_ct_eq" => digest = true,
                    "os_transport" => transport = true,
                    "os_platform" => platform = true,
                    "os_mmap" => {
                        resources = true;
                        platform = true;
                    }
                    "os_sync" | "file_size" | "os_store" | "os_store_sync" | "os_stat"
                    | "os_remove" | "os_mkdir" | "os_rename" | "os_clock" | "os_sleep" => {
                        files = true
                    }
                    _ => {}
                }
                if matches!(
                    n.as_str(),
                    "os_socket" | "os_listen_shared" | "os_port" | "os_send" | "os_accept"
                ) {
                    files = true;
                }
                if n.starts_with("$par$") || n == "sqrt" {
                    files = true;
                }
                if let Some(&j) = index.get(
                    n.strip_prefix("$par$")
                        .or_else(|| n.strip_prefix("$serve$"))
                        .unwrap_or_else(|| n.as_str()),
                ) {
                    pending.push(j)
                }
            }
        }
    }
    let mut objects = vec![];
    let mut pinned = vec![];
    for (i, functions) in units.iter().enumerate() {
        if functions.is_empty() {
            continue;
        }
        let path = &l.sources[i].path;
        if let Some(obj) = hits.remove(&i) {
            incremental::trace("native", true, path);
            pinned.push(obj);
            continue;
        }
        incremental::trace("native", false, path);
        let mut obj = Object::new(target);
        for &j in functions {
            p.emit(&m.functions[j], &mut obj)?
        }
        let bytes = obj.finish();
        if cacheable && !l.graph_keys.is_empty() {
            incremental::save_native(l, i, workers, &bytes)
        }
        objects.push(bytes)
    }
    let mut entry = Object::new(target);
    entry.begin("main".into(), 4)?;
    entry.parameter(0);
    entry.parameter(1);
    entry.number((!tests.is_empty()) as i64);
    entry.save(2);
    entry.address(0);
    entry.save(3);
    for i in 0..4 {
        entry.arg(i, i)
    }
    entry.call("sd_init");
    if tests.is_empty() {
        let main = m
            .functions
            .iter()
            .find(|f| f.name == "main")
            .ok_or("missing main")?;
        p.start("main", &mut entry)?;
        if main.ret == Ty::Void {
            entry.number(0)
        }
    } else {
        entry.save(0);
        for (i, t) in tests.iter().enumerate() {
            entry.number(i as i64);
            entry.other(0);
            entry.op("==")?;
            let next = entry.jump(Some(false));
            p.start(t, &mut entry)?;
            entry.number(0);
            entry.ret();
            entry.here(next)
        }
        entry.number(3);
    }
    entry.ret();
    objects.push(entry.finish());
    trace(format_args!(
        "{target:?} direct objects={} proven_indices={}",
        objects.len() + pinned.len(),
        m.proven.len()
    ));
    let mut helpers: Vec<&'static [u8]> = vec![];
    if m.functions.iter().any(|f| f.effects.asynchronous) {
        helpers.push(include_bytes!(concat!(env!("OUT_DIR"), "/devtasks.o")));
        helpers.push(include_bytes!(concat!(env!("OUT_DIR"), "/reactor.o")));
    }
    if files {
        helpers.push(include_bytes!(concat!(env!("OUT_DIR"), "/devhost.o")));
    }
    if capture {
        helpers.push(include_bytes!(concat!(env!("OUT_DIR"), "/devcapture.o")));
        helpers.push(include_bytes!(concat!(env!("OUT_DIR"), "/process.o")));
    }
    if digest {
        helpers.push(include_bytes!(concat!(env!("OUT_DIR"), "/devdigest.o")));
        helpers.push(include_bytes!(concat!(env!("OUT_DIR"), "/crypto.o")));
    }
    if transport {
        helpers.push(include_bytes!(concat!(env!("OUT_DIR"), "/devtls.o")));
        helpers.push(include_bytes!(concat!(env!("OUT_DIR"), "/tls.o")));
    }
    if resources {
        if used.iter().any(|&i| m.functions[i].effects.asynchronous) {
            return Err("combined async and native handles".into());
        }
        helpers.push(include_bytes!(concat!(env!("OUT_DIR"), "/devresources.o")));
    }
    if platform {
        helpers.push(include_bytes!(concat!(env!("OUT_DIR"), "/devplatform.o")));
        helpers.push(include_bytes!(concat!(env!("OUT_DIR"), "/platform.o")));
    }
    Ok(Image {
        objects,
        helpers,
        pinned,
        target,
    })
}

impl Image {
    pub fn link(&self, out: &Path) -> Result<(), String> {
        let start = Instant::now();
        if out.symlink_metadata().is_ok_and(|m| !m.is_file()) {
            return Err("expected a regular output file".into());
        }
        // Keep the temporary image beside the output for an atomic rename.
        let dir = std::path::absolute(out)
            .map_err(|e| e.to_string())?
            .with_file_name(format!(".sdeep-native-{}", std::process::id()));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|e| e.to_string())?;
        let result = (|| -> std::io::Result<()> {
            let mut cmd = match self.target {
                Target::Elf => {
                    let mut cmd = Command::new("gcc");
                    if self.helpers.len() >= 2 {
                        cmd.args(["-pthread", "-Wl,--no-as-needed", "-ldl", "-Wl,--as-needed"]);
                    }
                    if std::env::var_os("PATH").is_some_and(|path| {
                        std::env::split_paths(&path).any(|dir| dir.join("ld.lld").is_file())
                    }) {
                        cmd.arg("-fuse-ld=lld");
                    }
                    cmd
                }
                Target::Mach => {
                    let sdk = Command::new("xcrun")
                        .args(["--sdk", "macosx", "--show-sdk-path"])
                        .output()?;
                    if !sdk.status.success() {
                        return Err(std::io::Error::other("macOS SDK unavailable"));
                    }
                    let mut cmd = Command::new("/usr/bin/ld");
                    cmd.args([
                        "-arch",
                        "arm64",
                        "-syslibroot",
                        String::from_utf8_lossy(&sdk.stdout).trim(),
                        "-lSystem",
                    ]);
                    cmd
                }
            };
            cmd.args(self.pinned.iter().map(|p| &p.0));
            for (i, obj) in self
                .objects
                .iter()
                .map(Vec::as_slice)
                .chain(self.helpers.iter().copied())
                .chain([RUNTIME])
                .enumerate()
            {
                let path = dir.join(format!("{i}.o"));
                fs::write(&path, obj)?;
                cmd.arg(path);
            }
            let image = dir.join("image");
            if self.target == Target::Elf && !self.helpers.is_empty() {
                cmd.args(["-lm", "-pthread"]);
            }
            let status = cmd.arg("-o").arg(&image).status()?;
            if !status.success() {
                return Err(std::io::Error::other(format!("native linker {status}")));
            }
            fs::rename(image, out)
        })();
        let _ = fs::remove_dir_all(dir);
        phase("link", start);
        result.map_err(|e| format!("native link: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn word(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
    }
    fn fixture(t: Target) -> Vec<u8> {
        let mut o = Object::new(t);
        o.begin("sample".into(), 3).unwrap();
        o.parameter(0);
        o.string("message".into(), b"sample");
        o.call("sink");
        o.ret();
        o.finish()
    }
    #[test]
    fn step34_arm64_macho_cross_emission() {
        let b = fixture(Target::Mach);
        let w = |i| word(&b, i);
        assert_eq!(
            (w(0), w(4), w(12), w(16), w(20)),
            (0xfeedfacf, 0x100000c, 1, 4, 360)
        );
        let mut header = 32;
        for (cmd, size) in [(0x19, 232), (0x32, 24), (2, 24), (11, 80)] {
            assert_eq!((w(header), w(header + 4)), (cmd, size));
            header += size as usize
        }
        assert_eq!(&b[104..110], b"__text");
        assert_eq!(&b[184..191], b"__const");
        let text = w(152) as usize;
        let data = w(232) as usize;
        assert_eq!(header, text);
        assert_eq!(data % 8, 0);
        assert_eq!(&b[data + 8..data + 14], b"sample");
        assert_eq!(
            [w(text), w(text + 4), w(text + 8), w(text + 12)],
            [0xa9bf7bfd, 0x910003fd, 0xd10083ff, 0xf90003e0]
        );
        assert_eq!(w(164), 3);
        let reloc = w(160) as usize;
        let sym = w(296) as usize;
        let strings = w(304) as usize;
        assert_eq!(w(300), 3);
        assert_eq!(reloc + 24, sym);
        assert_eq!(sym + 48, strings);
        for (j, (at, kind, ins, name)) in [
            (24, 0x2d, 0x94000000, "_sink"),
            (20, 0x4c, 0x91000000, "_message"),
            (16, 0x3d, 0x90000000, "_message"),
        ]
        .into_iter()
        .enumerate()
        {
            let i = reloc + 8 * j;
            let meta = w(i + 4);
            assert_eq!((w(i), meta >> 24, w(text + at)), (at as u32, kind, ins));
            let symbol = sym + 16 * (meta as usize & 0xffffff);
            assert!(symbol < strings);
            let str_at = strings + w(symbol) as usize;
            assert_eq!(&b[str_at..str_at + name.len()], name.as_bytes());
            assert_eq!(b[symbol + 5], if j == 0 { 0 } else { 2 });
        }
        assert_eq!(w(text + 36), 0xd65f03c0);
    }
    #[test]
    fn step34_elf_relocations() {
        let b = fixture(Target::Elf);
        assert_eq!(&b[..6], b"\x7fELF\x02\x01");
        assert_eq!(word(&b, 16), 0x003e0001);
        let sh = word(&b, 40) as usize;
        let rela = word(&b, sh + 3 * 64 + 24) as usize;
        assert_eq!(word(&b, sh + 3 * 64 + 32), 48);
        assert_eq!((word(&b, rela + 8), word(&b, rela + 32)), (2, 4));
        for i in [rela + 16, rela + 40] {
            assert_eq!(&b[i..i + 8], &(-4i64).to_le_bytes())
        }
    }
}
