//! Object cache for edit builds. Split at explicit emitter boundaries, so a
//! change in user functions or literals does not invalidate the runtime.
use crate::{cache, invoke};
use std::{env, fs, io, os::unix::fs::DirBuilderExt, path::Path, process::Command};

fn split(ir: &str) -> (String, String) {
    let (globals, rest) = ir.split_once("\n; runtime body\n").unwrap();
    let (runtime, body) = rest.split_once("\n; program body\n").unwrap();
    let (common, local) = globals.split_once("\n; program globals\n").unwrap();
    let mut library = format!("{common}\n");
    let mut program = format!("{common}\n{local}\n");
    for line in runtime.lines() {
        if let Some(signature) = line.strip_prefix("define internal ") {
            // All runtime definitions have a one-line signature. LLVM accepts
            // names on declaration operands, including attributes.
            program += &format!("declare hidden {}\n", signature.split_once('{').unwrap().0);
            library += &format!("define hidden {signature}\n");
            continue;
        }
        if line.starts_with('%') || line.starts_with('!') || line.starts_with("declare ") {
            program += line;
            program += "\n";
        }
        if let Some((name, value)) = line.split_once(" = internal global ") {
            if matches!(name, "@rt.argc" | "@rt.argv" | "@rt.tty" | "@rt.empty") {
                program += &format!(
                    "{name} = external hidden global {}\n",
                    value.split_whitespace().next().unwrap()
                );
                library += &format!("{name} = hidden global {value}\n");
                continue;
            }
        }
        library += line;
        library += "\n";
    }
    program += body;
    (library, program)
}
fn object(ir: &str, path: &Path, cached: bool) -> Result<(), String> {
    let mut cc = Command::new("clang");
    cc.args(["-x", "ir", "-", "-O0", "-fPIC", "-c"]);
    #[cfg(target_arch = "x86_64")]
    cc.arg("-march=native");
    if let Some(hit) = cached.then(|| cache::Entry::new(&cc, ir)).flatten() {
        return hit.build(path, |dest| invoke(cc, ir, dest));
    }
    invoke(cc, ir, path)
}
pub fn link(mut command: Command, ir: &str, out: &Path, cached: bool) -> Result<(), String> {
    let dir = env::temp_dir().join(format!("sdeep-obj-{}", std::process::id()));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .map_err(|e| e.to_string())?;
    let result = (|| {
        let (runtime, program) = split(ir);
        for (file, code) in [("runtime.o", runtime), ("program.o", program)] {
            let path = dir.join(file);
            object(&code, &path, cached)?;
            command.arg(path);
        }
        crate::native_links(&mut command, ir)?;
        let status = command
            .args(["-lm", "-pthread"])
            .arg("-o")
            .arg(out)
            .status()
            .map_err(|e: io::Error| e.to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err("fast native link failed".into())
        }
    })();
    let _ = fs::remove_dir_all(dir);
    result
}

// Linux edit builds keep the literal pool separate from the instructions.
// The normal compiler still builds and verifies the complete program. A
// proof changing a guard, a changed operation or a different pool size all
// change the template key. Only a private copy is ever specialized.
pub fn materialize(
    mut command: Command,
    ir: &str,
    values: &[i64],
    out: &Path,
) -> Result<(), String> {
    let declaration = |init: &str| {
        let count = values.len();
        format!("{ir}\n@sd.$edit_literals = hidden externally_initialized global [{count} x i64] {init}, section \".sd_values\", align 8\n")
    };
    // Preserve a PROGBITS section even when all user literals are zero.
    let template = declaration(&format!("[{}]", vec!["i64 -1"; values.len()].join(", ")));
    command.arg("-Wl,--build-id=none");
    let dir = env::temp_dir().join(format!("sdeep-edit-{}", std::process::id()));
    if let Some(entry) = cache::Entry::new(&command, &template) {
        if fs::DirBuilder::new().mode(0o700).create(&dir).is_ok() {
            let result = (|| -> Option<Vec<u8>> {
                let original = dir.join("template");
                let exe = dir.join("program");
                let data = dir.join("values");
                let mut linker = Command::new(command.get_program());
                linker.args(command.get_args());
                entry
                    .build(&original, |path| link(linker, &template, path, true))
                    .ok()?;
                let bytes: Vec<_> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
                fs::write(&data, bytes).ok()?;
                let mut section = std::ffi::OsString::from(".sd_values=");
                section.push(data);
                let copy = Command::new("objcopy")
                    .arg("--update-section")
                    .arg(section)
                    .arg(original)
                    .arg(&exe)
                    .output()
                    .ok()?;
                if !copy.status.success() || !copy.stderr.is_empty() {
                    return None;
                }
                fs::read(exe).ok()
            })();
            let _ = fs::remove_dir_all(&dir);
            if let Some(bytes) = result {
                return cache::install(out, &bytes).map_err(|e| e.to_string());
            }
        }
    }
    // Binutils and a writable cache are optional.
    let init = values
        .iter()
        .map(|n| format!("i64 {n}"))
        .collect::<Vec<_>>()
        .join(", ");
    link(command, &declaration(&format!("[{init}]")), out, true)
}

// Fast multi-source builds have three kinds of linkage units: runtime,
// shared glue (including generic instances), and one per source. Publish
// only the declarations referenced from each unit, in stable order.
pub fn modules(
    ir: &str,
    groups: &[crate::incremental::Group],
    out: &Path,
    workers: usize,
) -> Result<(), String> {
    use std::collections::{BTreeSet, HashMap};
    let (runtime, shared) = split(ir);
    let mut header = String::new();
    let mut external = HashMap::new();
    let mut units = vec![];
    let mut labels = vec![Path::new("<entry>")];
    labels.extend(groups.iter().map(|g| g.path.as_path()));
    for (index, code) in std::iter::once(shared.as_str())
        .chain(groups.iter().map(|g| g.ir.as_str()))
        .enumerate()
    {
        let mut unit = String::new();
        for line in code.lines() {
            if index == 0
                && (line.starts_with("target ")
                    || line.starts_with("declare ")
                    || line.starts_with('%') && line.contains(" = type ")
                    || line.starts_with('!')
                    || line.contains(" = external hidden global "))
            {
                header.push_str(line);
                header.push('\n');
            }
            if line.starts_with("@qa.site = internal ")
                || line.starts_with("@qa.ordinal = internal ")
            {
                let (symbol, ty) = if line.starts_with("@qa.site") {
                    ("@qa.site", "thread_local global %slice")
                } else {
                    ("@qa.ordinal", "global i64")
                };
                external.insert(
                    &symbol[1..],
                    (index, format!("{symbol} = external hidden {ty}\n")),
                );
                unit += &line.replacen(" = internal ", " = hidden ", 1);
            } else if let Some(sig) = line.strip_prefix("define internal ") {
                let name = sig.split_once('@').unwrap().1.split_once('(').unwrap().0;
                let decl = sig.split_once(") ").unwrap().0;
                external.insert(name, (index, format!("declare hidden {decl})\n")));
                unit += "define hidden ";
                unit += sig;
            } else if let Some((name, table)) = line.split_once(" = internal constant ") {
                if name.starts_with("@sd.vtable.") {
                    let ty = table.split_once(']').unwrap().0;
                    external.insert(
                        &name[1..],
                        (index, format!("{name} = external hidden constant {ty}]\n")),
                    );
                    unit += &format!("{name} = hidden constant {table}");
                } else {
                    unit += line
                }
            } else {
                unit += line
            }
            unit.push('\n');
        }
        units.push(unit);
    }
    let mut jobs = vec![(Path::new("<runtime>"), runtime)];
    for (index, unit) in units.into_iter().enumerate() {
        let mut full = if index == 0 {
            String::new()
        } else {
            header.clone()
        };
        let mut refs = BTreeSet::new();
        for after in unit.split('@').skip(1) {
            let end = after
                .find(|c: char| !(c.is_ascii_alphanumeric() || "._$-".contains(c)))
                .unwrap_or(after.len());
            if let Some((owner, decl)) = external.get(&after[..end]) {
                if *owner != index {
                    refs.insert(decl);
                }
            }
        }
        full += &unit;
        for decl in refs {
            full += decl;
        }
        jobs.push((labels[index], full));
    }
    let dir = env::temp_dir().join(format!("sdeep-parts-{}", std::process::id()));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .map_err(|e| e.to_string())?;
    let result = (|| {
        let paths: Vec<_> = (0..jobs.len())
            .map(|i| dir.join(format!("{i}.o")))
            .collect();
        let n = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(jobs.len());
        let next = std::sync::atomic::AtomicUsize::new(0);
        let run = || -> Result<(), String> {
            loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some((path, code)) = jobs.get(i) else {
                    return Ok(());
                };
                let dest = &paths[i];
                let mut cc = Command::new("clang");
                cc.args(["-x", "ir", "-", "-O0", "-fPIC", "-c"]);
                #[cfg(target_arch = "x86_64")]
                cc.arg("-march=native");
                let Some(mut entry) = cache::Entry::new(&cc, code) else {
                    invoke_object(cc, code, dest)?;
                    continue;
                };
                let identity = if i < 2 { "" } else { &groups[i - 2].key };
                entry
                    .recipe
                    .extend_from_slice(format!("\0{workers}:{identity}").as_bytes());
                crate::incremental::object(&entry.recipe, path, dest, || {
                    invoke_object(cc, code, dest)
                })?;
            }
        };
        std::thread::scope(|scope| {
            let mut threads = vec![];
            for _ in 0..n {
                threads.push(scope.spawn(&run));
            }
            for t in threads {
                t.join().map_err(|_| "module compilation thread failed")??;
            }
            Ok::<_, String>(())
        })?;
        let mut cmd = Command::new("clang");
        cmd.args(&paths);
        crate::helper_objects(&mut cmd, ir, &dir)?;
        crate::native_links(&mut cmd, ir)?;
        let status = cmd
            .args(["-lm", "-pthread"])
            .arg("-o")
            .arg(dir.join("app"))
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err("fast module link failed".into());
        }
        let bin = fs::read(dir.join("app")).map_err(|e| e.to_string())?;
        cache::install(out, &bin).map_err(|e| e.to_string())
    })();
    let _ = fs::remove_dir_all(dir);
    result
}
fn invoke_object(cc: Command, code: &str, dest: &Path) -> Result<(), String> {
    crate::invoke_clang(cc, code, dest)
}
