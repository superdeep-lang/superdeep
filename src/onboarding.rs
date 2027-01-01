//! Project setup uses the same compiler driver as a normal invocation.
//! No downloads, global configuration or package manager calls.
use crate::{
    digest::sha256,
    report::{header, quote},
};
use std::{
    env, fs,
    io::Write,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::Command,
};

pub fn skill() -> String {
    include_str!("tools/skill.in").replace("@VERSION@", env!("CARGO_PKG_VERSION"))
}

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Result<Self, String> {
        let root = env::temp_dir().join(format!("deep-onboarding-{}", std::process::id()));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .map_err(|e| format!("Could not create temporary folder: {e}"))?;
        Ok(Self(root))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn invoke(cwd: &Path, args: &[&str], output: Option<&Path>) -> Result<String, String> {
    let mut cmd = Command::new(env::current_exe().map_err(|e| e.to_string())?);
    cmd.current_dir(cwd).args(args);
    if let Some(dest) = output {
        cmd.arg("-o").arg(dest);
    }
    let out = cmd.output().map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() {
        return Err(
            format!("deep {} failed\n{}{}", args.join(" "), stderr, stdout)
                .trim_end()
                .to_owned(),
        );
    }
    if !stderr.is_empty() {
        eprint!("{stderr}")
    }
    Ok(stdout.into_owned())
}

pub fn doctor(args: Vec<String>) -> Result<i32, String> {
    let json = args.iter().any(|a| a == "--json");
    let game = args.iter().any(|a| a == "--game");
    if args.len() != usize::from(json) + usize::from(game) {
        return Err("usage: deep doctor [--game] [--json]".into());
    }
    let tmp = Scratch::new()?;
    let path = &tmp.0;
    fs::write(
        path.join("probe.sd"),
        "pub fn value() -> int { return 42 }\nfn main() { assert(value() == 42) }\n",
    )
    .map_err(|e| e.to_string())?;
    let native="Install host Clang, SDK headers and linker. On Linux include GCC, binutils and zlib development files.";
    let wasm =
        "Use Clang with wasm32 support and put wasm-ld on PATH, or install Rust with rust-lld.";
    let mut checks = vec![(
        "native",
        native,
        invoke(
            path,
            &["build", "probe.sd", "--release", "--no-cache"],
            Some(&path.join("probe")),
        ),
    )];
    if game {
        checks.push((
            "wasm32",
            wasm,
            invoke(
                path,
                &["build", "probe.sd", "--release", "--target", "wasm32"],
                Some(&path.join("probe.wasm")),
            ),
        ));
    }
    let ok = checks.iter().all(|(_, _, r)| r.is_ok());
    if json {
        let rows = checks
            .iter()
            .map(|(name, hint, r)| {
                let (err, fix) = match r {
                    Ok(_) => ("", ""),
                    Err(e) => (e.as_str(), *hint),
                };
                format!(
                    r#"{{"name":"{name}","ok":{},"message":{},"fix":{}}}"#,
                    r.is_ok(),
                    quote(err),
                    quote(fix)
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        println!(r#"{{{},"ok":{ok},"checks":[{rows}]}}"#, header("doctor"));
    } else {
        println!(
            "Superdeep {} · {} {}",
            env!("CARGO_PKG_VERSION"),
            env::consts::OS,
            env::consts::ARCH
        );
        for (name, hint, result) in checks {
            match result {
                Ok(_) => println!("OK   {name} compile and link"),
                Err(err) => println!("FAIL {name}\n{err}\n{hint}"),
            }
        }
    }
    Ok(i32::from(!ok))
}

// Preserve user edits and the last playable output if a build fails.
fn save_page(page: &str) -> Result<(), String> {
    const TAG: &str = "<!-- deep game ";
    let output = Path::new("play.html");
    match fs::symlink_metadata(output) {
        Ok(meta) => {
            if !meta.is_file() {
                return Err("Expected a regular generated play.html".into());
            }
            let old = fs::read_to_string(output).map_err(|e| e.to_string())?;
            let (tag, body) = old.split_once('\n').unwrap_or_default();
            if tag != format!("{TAG}{} -->", sha256(body.as_bytes())) {
                return Err(
                    "Move your edited play.html first. Edit game.html to change the page.".into(),
                );
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.to_string()),
    }
    let tmp = format!(".deep-game-{}.tmp", std::process::id());
    let mut file = fs::File::create_new(&tmp).map_err(|e| e.to_string())?;
    let result = write!(file, "{TAG}{} -->\n{page}", sha256(page.as_bytes()))
        .and_then(|_| file.sync_all())
        .and_then(|_| fs::rename(&tmp, output));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.map_err(|e| e.to_string())
}

pub fn game() -> Result<i32, String> {
    let root = Path::new(".");
    let template = fs::read_to_string("game.html")
        .map_err(|_| "Run deep game in a folder created with deep init DIR --game")?;
    if template.matches("@@WASM@@").count() != 1 || template.matches("@@BINDINGS@@").count() != 1 {
        return Err("Expected one @@WASM@@ and one @@BINDINGS@@ in game.html".into());
    }
    let tmp = Scratch::new()?;
    let module = tmp.0.join("orbit.wasm");
    let bindings = tmp.0.join("orbit.mjs");
    invoke(root, &["check", "orbit.sd", "--json"], None)?;
    let proof = invoke(
        root,
        &["verify", "orbit.sd", "--min-proofs", "1", "--json"],
        None,
    )?;
    if proof.is_empty() {
        return Err("Missing verification report".into());
    }
    print!(
        "{}",
        invoke(root, &["test", "orbit.sd", "--release", "--json"], None)?
    );
    invoke(
        root,
        &["build", "orbit.sd", "--target", "wasm32", "--release"],
        Some(&module),
    )?;
    invoke(root, &["bind", "orbit.sd", "--wasm"], Some(&bindings))?;
    let js = fs::read_to_string(bindings).map_err(|e| e.to_string())?;
    let data = fs::read(module)
        .map_err(|e| e.to_string())?
        .iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(",");
    save_page(
        &template
            .replace("@@BINDINGS@@", &js)
            .replace("@@WASM@@", &data),
    )?;
    println!(
        "Check, verification, tests and WebAssembly build passed. Open play.html to play offline."
    );
    Ok(0)
}
