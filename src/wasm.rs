//! Freestanding wasm32 backend. All host interactions live in the caller.
use crate::{
    abi::scalar,
    sdir,
    syntax::{Function, Ty},
    Error, Loader,
};
use std::{
    env,
    fmt::Write,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub const TARGET: &str = r#"target triple = "wasm32-unknown-unknown""#;

pub fn validate_sources(loader: &Loader) -> Result<(), String> {
    for unit in &loader.modules {
        if let Some(f) = unit.program.functions.iter().find(|f| f.foreign.is_some()) {
            return Err(loader.report(Error(
                f.at,
                "native extern C imports are unavailable on wasm32".into(),
            )));
        }
        if let Some(f) = unit
            .program
            .functions
            .iter()
            .find(|f| f.effects.asynchronous)
        {
            return Err(loader.report(Error(
                f.at,
                "async requires the host OS and is unavailable on wasm32".into(),
            )));
        }
    }
    for src in &loader.sources {
        if let Some(name) = src.path.to_str().and_then(|s| s.strip_prefix("std.")) {
            if matches!(
                name,
                "crypto" | "tls" | "http" | "fs" | "io" | "process" | "net" | "env" | "time"
            ) {
                return Err(format!(
                    "std.{name} requires the host OS and is unavailable on wasm32"
                ));
            }
        }
    }
    Ok(())
}

pub fn validate_calls(loader: &Loader, module: &sdir::Module) -> Result<(), String> {
    for v in &module.values {
        let sdir::Kind::Call(name, args) = &v.kind else {
            continue;
        };
        if loader.position(v.at).0.path == Path::new("<std/core.sd>") {
            continue;
        }
        if (name.starts_with("os_") && crate::check::reserved(name))
            || matches!(
                name.as_str(),
                "arg"
                    | "arg_count"
                    | "open_read"
                    | "read_file"
                    | "stdin"
                    | "read_all"
                    | "read_chunk"
                    | "read_at"
                    | "file_size"
                    | "write"
                    | "close"
                    | "print"
                    | "println"
                    | "flush"
            )
        {
            return Err(loader.report(Error(
                v.at,
                format!("{name} requires the host OS and is unavailable on wasm32"),
            )));
        }
        if name == "to_str" && module.values[args[0].value].ty.float() {
            return Err(loader.report(Error(
                v.at,
                "float formatting is unavailable on wasm32".into(),
            )));
        }
    }
    Ok(())
}
pub fn wrappers(api: &[&Function]) -> String {
    let mut ir = String::new();
    for f in api {
        let name = &f.name;
        let mut params = vec![];
        let mut args = vec![];
        let mut body = String::new();
        for (i, p) in f.params.iter().enumerate() {
            if matches!(p.ty, Ty::Str | Ty::Array(_)) {
                params.push(format!("ptr %p{i}, i32 %n{i}"));
                writeln!(body, "  %len{i} = zext i32 %n{i} to i64").unwrap();
                if p.ty == Ty::Str {
                    writeln!(body,"  %base{i} = insertvalue %slice zeroinitializer, ptr %p{i}, 0\n  %s{i} = insertvalue %slice %base{i}, i64 %len{i}, 1").unwrap();
                    args.push(format!("%slice %s{i}"));
                } else {
                    args.push(format!("ptr %p{i}, i64 %len{i}"));
                }
            } else {
                let arg = format!("{} %a{i}", scalar(&p.ty).0);
                params.push(arg.clone());
                args.push(arg);
            }
        }
        let ret = if f.ret == Ty::Str {
            "ptr"
        } else {
            scalar(&f.ret).0
        };
        writeln!(
            ir,
            "\ndefine {ret} @export.{name}({}) \"wasm-export-name\"=\"{name}\" {{",
            params.join(", ")
        )
        .unwrap();
        ir += &body;
        let call = format!("@sd.{name}({})", args.join(", "));
        match f.ret {
            Ty::Void=>writeln!(ir,"  call void {call}\n  ret void"),
            Ty::Str=>writeln!(ir,"  %answer = call %slice {call}\n  %p = extractvalue %slice %answer, 0\n  %n = extractvalue %slice %answer, 1\n  %size = trunc i64 %n to i32\n  store i32 %size, ptr @length\n  ret ptr %p"),
            _=>writeln!(ir,"  %answer = call {ret} {call}\n  ret {ret} %answer"),
        }.unwrap();
        ir += "}\n";
    }
    ir
}

pub fn bindings(api: &[&Function]) -> String {
    let kind = |ty: &Ty| if *ty == Ty::Str { "str" } else { scalar(ty).2 };
    let mut entries = String::new();
    for f in api {
        let args = f
            .params
            .iter()
            .map(|p| match &p.ty {
                Ty::Array(t) => format!("\"{}{}\"", if p.exclusive { "+" } else { "*" }, kind(t)),
                t => format!("\"{}\"", kind(t)),
            })
            .collect::<Vec<_>>();
        writeln!(
            entries,
            "  \"{}\": [\"{}\", [{}]],",
            f.name,
            kind(&f.ret),
            args.join(", ")
        )
        .unwrap();
    }
    include_str!("wasm.mjs.in").replace("$API", &entries)
}
fn linker() -> Result<Command, String> {
    if Command::new("wasm-ld")
        .arg("--version")
        .output()
        .is_ok_and(|r| r.status.success())
    {
        return Ok(Command::new("wasm-ld"));
    }
    let rustc = |args: &[&str]| {
        Command::new("rustc")
            .args(args)
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .map_err(|e| format!("wasm-ld unavailable, cannot query rustc: {e}"))
    };
    let root = rustc(&["--print", "sysroot"])?;
    let version = rustc(&["-vV"])?;
    let host = version
        .lines()
        .find_map(|s| s.strip_prefix("host: "))
        .ok_or("unknown Rust host")?;
    let bin = PathBuf::from(root)
        .join("lib/rustlib")
        .join(host)
        .join("bin");
    let lld = bin.join("rust-lld");
    if lld.is_file() {
        let mut c = Command::new(lld);
        c.args(["-flavor", "wasm"]);
        return Ok(c);
    }
    let gcc = bin.join("gcc-ld/wasm-ld");
    if gcc.is_file() {
        return Ok(Command::new(gcc));
    }
    Err("expected wasm-ld on PATH or rust-lld in the Rust sysroot".into())
}

pub fn build(ir: &str, out: &Path, release: bool) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt;
    let dir = env::temp_dir().join(format!("sdeep-wasm-{}", std::process::id()));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .map_err(|e| e.to_string())?;
    let object = dir.join("module.o");
    let result = (|| {
        let mut cmd = Command::new("clang");
        cmd.args([
            "--target=wasm32-unknown-unknown",
            "-mbulk-memory",
            "-ffreestanding",
            "-c",
            "-x",
            "ir",
            "-",
            if release { "-O3" } else { "-Os" },
        ]);
        if release {
            cmd.arg("-msimd128");
        }
        crate::invoke_clang(cmd, ir, &object)?;
        let status = linker()?
            .args([
                "--no-entry",
                "--export-memory",
                "--strip-all",
                "--gc-sections",
                "-z",
                "stack-size=1048576",
            ])
            .arg(object)
            .arg("-o")
            .arg(out)
            .status()
            .map_err(|e| format!("wasm-ld: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("wasm32 link failed: {status}"))
        }
    })();
    let _ = fs::remove_dir_all(dir);
    result
}
