// The host resolves imports, copies the compiler's input snapshot and
// exports token boundaries. The bundled Superdeep program owns policy.
use super::*;

pub(super) fn run(mut args: Vec<String>, dir: &Path) -> Result<i32, String> {
    let entry = Path::new(args.get(1).ok_or("expected a QA suite path")?);
    let mut loader = Loader::default();
    loader.project(entry)?;
    let base = env::current_dir().map_err(|e| e.to_string())?;
    if args[0] == "--mutate" {
        let target = args.get_mut(2).ok_or("expected a mutation target")?;
        let path = Path::new(target)
            .canonicalize()
            .map_err(|e| e.to_string())?;
        *target = path
            .strip_prefix(&base)
            .map_err(|_| "target outside project directory")?
            .to_str()
            .ok_or("expected a UTF-8 path")?
            .to_string();
    }
    let stage = dir.join("sources");
    let mut sources = vec![];
    for src in loader.sources.iter().filter(|s| s.path.is_absolute()) {
        let name = src
            .path
            .strip_prefix(&base)
            .map_err(|_| "run from the common project directory")?;
        let dest = stage.join(name);
        fs::create_dir_all(dest.parent().unwrap())
            .and_then(|_| fs::write(&dest, &src.text))
            .map_err(|e| e.to_string())?;
        let mut spans = vec![];
        if args[0] != "--trials" {
            for (at, token) in syntax::tokens(&src.text).map_err(|e| loader.report(e))? {
                if !token.is_empty() {
                    spans.push(at);
                    spans.push(at + token.len());
                }
            }
        }
        sources.push(format!(
            r#"{{"name":{},"digest":"{}","spans":{spans:?}}}"#,
            quote(name.to_str().ok_or("expected UTF-8 file names")?),
            digest::sha256(src.text.as_bytes())
        ));
    }
    let snapshot = format!(r#"{{"files":[{}]}}"#, sources.join(","));
    let runner = dir.join("campaign");
    coordinator(&runner, true)?;
    let mut child = Command::new(runner)
        .arg(env::current_exe().map_err(|e| e.to_string())?)
        .arg(stage)
        .args(args)
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let sent = child.stdin.take().unwrap().write_all(snapshot.as_bytes());
    let status = child.wait().map_err(|e| e.to_string())?;
    sent.map_err(|e| e.to_string())?;
    status
        .code()
        .filter(|c| (20..=22).contains(c))
        .map(|c| c - 20)
        .ok_or_else(|| format!("QA campaign exited with {status}"))
}
