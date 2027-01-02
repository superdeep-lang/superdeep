//! Compiler side of deep qa. Freeze case identities and proof facts before
//! executing any user code. The bundled Superdeep program selects, runs and
//! evaluates cases. No module is looked up relative to the caller for it.
mod campaign;
mod impact;
use super::*;
use report::quote;
use std::{collections::HashSet, os::unix::fs::DirBuilderExt};

#[derive(Default)]
struct Options {
    file: Option<PathBuf>,
    proofs: Vec<PathBuf>,
    require: Vec<String>,
    events: Vec<String>,
    pins: Vec<(PathBuf, String)>,
    filter: Option<String>,
    exact: Option<String>,
    timeout: Option<u32>,
    list: bool,
    main: bool,
    fast: bool,
    release: bool,
    json: bool,
    save: Option<PathBuf>,
    baseline: Option<(String, PathBuf)>,
    fixture: Vec<PathBuf>,
    provider: Option<String>,
    rows: Vec<String>,
    isolated: bool,
    deterministic: bool,
    reverse: bool,
    adapter: Option<(PathBuf, String)>,
    remote: Vec<String>,
    driver: Option<(PathBuf, String)>,
    inputs: Vec<(String, PathBuf, String)>,
    artifacts: Option<PathBuf>,
    capability: Option<String>,
}

impl Options {
    fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut o = Options::default();
        while let Some(flag) = args.next() {
            let mut value = || {
                args.next()
                    .filter(|s| !s.is_empty() && !s.starts_with('-'))
                    .ok_or_else(|| format!("missing value for {flag}"))
            };
            match flag.as_str() {
                "--save" if o.save.is_none() => o.save = Some(value()?.into()),
                "--replay" | "--failed" | "--changed" if o.baseline.is_none() => {
                    o.baseline = Some((flag[2..].to_owned(), value()?.into()));
                }
                "--provider" if o.provider.is_none() => o.provider = Some(value()?),
                "--fixture" => o.fixture.push(value()?.into()),
                "--require-row" => o.rows.push(value()?),
                "--deterministic" => o.deterministic = true,
                "--isolated" => o.isolated = true,
                "--reverse" => o.reverse = true,
                "--adapter" if o.adapter.is_none() => {
                    o.adapter = Some((value()?.into(), value()?.to_ascii_lowercase()))
                }
                "--webdriver" if o.driver.is_none() => {
                    o.driver = Some((value()?.into(), value()?.to_ascii_lowercase()))
                }
                "--artifacts" if o.artifacts.is_none() => o.artifacts = Some(value()?.into()),
                "--adapter-input" | "--golden" => {
                    let mut name = value()?;
                    if name.is_empty()
                        || name.len() > 100
                        || name.starts_with('.')
                        || !name
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
                    {
                        return Err("expected a simple adapter input name".into());
                    }
                    if flag == "--golden" {
                        name = format!("golden-{name}.png");
                    }
                    if o.inputs.len() >= 64
                        || o.inputs
                            .iter()
                            .any(|(n, _, _)| n.eq_ignore_ascii_case(&name))
                    {
                        return Err("duplicate or excessive adapter inputs".into());
                    }
                    let path = value()?;
                    let hash = value()?.to_ascii_lowercase();
                    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                        return Err("adapter inputs require a SHA-256 digest".into());
                    }
                    o.inputs.push((name, path.into(), hash));
                }
                "--adapter-case" => o.remote.push(value()?),
                "--adapter-capability" if o.capability.is_none() => o.capability = Some(value()?),
                "--json" => o.json = true,
                "--fast" if !o.release => o.fast = true,
                "--release" if !o.fast => o.release = true,
                "--main" => o.main = true,
                "--list" => o.list = true,
                "--proof" => o.proofs.push(value()?.into()),
                "--pin" => {
                    let path = value()?;
                    let hash = value()?;
                    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                        return Err("--pin requires a file and its SHA-256 digest".into());
                    }
                    o.pins.push((path.into(), hash.to_ascii_lowercase()));
                }
                "--require" => o.require.push(value()?),
                "--require-event" => {
                    let name = value()?;
                    if name.len() > 128 || !name.bytes().all(|b| b.is_ascii_graphic()) {
                        return Err("expected a printable ASCII event name of 1..128 bytes".into());
                    }
                    o.events.push(name);
                }
                "--filter" if o.filter.is_none() && o.exact.is_none() => o.filter = Some(value()?),
                "--exact" if o.filter.is_none() && o.exact.is_none() => o.exact = Some(value()?),
                "--timeout-ms" if o.timeout.is_none() => {
                    o.timeout = Some(
                        value()?
                            .parse()
                            .ok()
                            .filter(|n| (1..=86400000).contains(n))
                            .ok_or("--timeout-ms must be in 1..86400000")?,
                    );
                }
                path if !path.starts_with('-') && o.file.is_none() => o.file = Some(path.into()),
                _ => return Err(format!("unknown or conflicting qa argument {flag}")),
            }
        }
        if o.baseline.is_some() && (o.list || o.exact.is_some() || o.filter.is_some()) {
            return Err("baseline selection cannot be combined with a filter or listing".into());
        }
        if o.list && o.save.is_some() {
            return Err("cannot save a listing as execution evidence".into());
        }
        if o.adapter.is_some() != !o.remote.is_empty()
            || o.adapter.is_none() && o.capability.is_some()
        {
            return Err("--adapter BIN SHA256 requires --adapter-case ID".into());
        }
        if (o.artifacts.is_some() || !o.inputs.is_empty() || o.driver.is_some())
            && o.adapter.is_none()
        {
            return Err("adapter inputs, artifacts and WebDriver require --adapter".into());
        }
        if o.driver.is_some() != (o.capability.as_deref() == Some("webdriver")) {
            return Err("use --webdriver BIN SHA256 with --adapter-capability webdriver".into());
        }
        if o.remote.len() > 128
            || o.remote.iter().collect::<HashSet<_>>().len() != o.remote.len()
            || o.remote
                .iter()
                .chain(o.capability.iter())
                .chain(o.provider.iter())
                .any(|s| s.len() > 128 || !s.bytes().all(|b| b.is_ascii_graphic()))
        {
            return Err("expected distinct adapter IDs and printable names up to 128 bytes".into());
        }
        if o.adapter.is_some()
            && (o.deterministic
                || o.list
                || o.baseline.as_ref().is_some_and(|(m, _)| m != "changed"))
        {
            return Err("live adapters require a fresh run or change audit".into());
        }
        Ok(o)
    }
}

fn strings(items: &[String]) -> String {
    format!(
        "[{}]",
        items.iter().map(|s| quote(s)).collect::<Vec<_>>().join(",")
    )
}

#[derive(Default)]
struct Counts {
    total: usize,
    discharged: usize,
    required: usize,
    failed: usize,
}
impl Counts {
    fn json(&self) -> String {
        format!(
            r#"{{"total":{},"discharged":{},"required":{},"failed":{}}}"#,
            self.total, self.discharged, self.required, self.failed
        )
    }
}

#[derive(Default)]
struct Facts {
    counts: [Counts; 3],
    failures: Vec<String>,
    pins: Vec<String>,
    impact: impact::Impact,
    witnesses: Vec<String>,
}
impl Facts {
    fn collect(
        &mut self,
        loader: &Loader,
        functions: &[syntax::Function],
        m: &sdir::Module,
        strict: bool,
    ) {
        for proof in &m.proofs {
            let f = &m.functions[proof.owner];
            let src = &loader.sources[loader.sources.partition_point(|s| s.offset <= f.at) - 1];
            let scope = if !src.path.is_absolute() {
                2
            } else if loader.owners.contains_key(&src.path) {
                1
            } else {
                0
            };
            let c = &mut self.counts[scope];
            c.total += 1;
            c.discharged += usize::from(proof.discharged);
            if loader.required_proof(m, functions, proof, strict) {
                c.required += 1;
                if !proof.discharged {
                    c.failed += 1;
                    if let Some(witness) = &proof.witness {
                        let assignments = witness
                            .iter()
                            .map(|(k, v)| format!(r#"{{"name":{},"value":{v}}}"#, quote(k)))
                            .collect::<Vec<_>>()
                            .join(",");
                        self.witnesses.push(format!(
                            r#"{{"site":{},"kind":{},"values":[{assignments}]}}"#,
                            quote(&loader.loc(m.values[proof.id].at).0),
                            quote(proof.kind)
                        ));
                    }
                    self.failures.push(format!(
                        "{} unproven {} in {}: {} (known facts: {})",
                        loader.loc(m.values[proof.id].at).0,
                        proof.kind,
                        f.name,
                        proof.obligation,
                        proof.facts.join(", ")
                    ));
                }
            }
        }
    }

    fn json(&self, path: &Path, strict: bool, error: Option<String>) -> String {
        format!(
            r#"{{"path":{},"strict":{strict},"user":{},"package":{},"embedded":{},"failures":{},"error":{},"witnesses":[{}],"rules":{},"contracts":{}}}"#,
            quote(&path.to_string_lossy()),
            self.counts[0].json(),
            self.counts[1].json(),
            self.counts[2].json(),
            strings(&self.failures),
            quote(&error.unwrap_or_default()),
            self.witnesses.join(","),
            strings(&self.impact.rules),
            quote(&self.impact.contracts)
        )
    }
}

fn discover<'a>(
    loader: &Loader,
    functions: &'a [syntax::Function],
    main: bool,
    cases: &mut Vec<String>,
) -> Result<Vec<&'a str>, String> {
    // Instantiation omits unused templates. Reject a test declaration
    // that would otherwise silently disappear from a nonempty inventory.
    for (unit, source) in loader.modules.iter().zip(&loader.sources) {
        if source.path.is_absolute() && !loader.owners.contains_key(&source.path) {
            if let Some(f) = unit
                .program
                .functions
                .iter()
                .find(|f| f.name.starts_with("test_") && !f.generics.is_empty())
            {
                return Err(
                    loader.report(Error(f.at, "qa tests cannot have type parameters".into()))
                );
            }
        }
    }
    let mut names = vec![];
    let mut ids = HashSet::new();
    let entry = &loader.sources[0].path;
    for f in functions {
        let name = f.name.rsplit('$').next().unwrap();
        if !(name.starts_with("test_") || main && f.name == "main") || f.name.starts_with("$make$")
        {
            continue;
        }
        let (src, line, col, _) = loader.position(f.at);
        if !src.path.is_absolute() || loader.owners.contains_key(&src.path) {
            continue;
        }
        if !f.params.is_empty() || (f.ret != syntax::Ty::Void && f.name != "main") {
            return Err(loader.report(Error(
                f.at,
                "qa tests take no arguments and return void".into(),
            )));
        }
        let id = if &src.path == entry {
            name.to_owned()
        } else {
            let path = src
                .path
                .strip_prefix(entry.parent().unwrap())
                .unwrap_or(&src.path);
            format!("{}::{name}", path.display())
        };
        if !ids.insert(id.clone()) {
            return Err(format!("duplicate qa id {id}"));
        }
        let title = src.text[..f.at - src.offset]
            .rsplit_once('\n')
            .and_then(|(prefix, _)| prefix.lines().next_back())
            .and_then(|line| line.trim().strip_prefix("// qa:"))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(name);
        cases.push(format!(
            r#"{{"id":{},"title":{},"file":{},"line":{line},"column":{}"#,
            quote(&id),
            quote(title),
            quote(&src.path.to_string_lossy()),
            col + 1
        ));
        names.push(f.name.as_str());
    }
    if main && !names.contains(&"main") {
        return Err("--main requires a main function".into());
    }
    Ok(names)
}

fn analyze(
    path: &Path,
    facts: &mut Facts,
    suite: Option<(&Options, &Path, &mut Vec<String>)>,
) -> Result<(), String> {
    let mut loader = Loader::default();
    let mut workers = 10;
    if suite.as_ref().is_some_and(|(o, _, _)| o.file.is_none()) {
        let root = env::current_dir().map_err(|e| e.to_string())?;
        let project = project::load(&root)?;
        loader.use_packages(&root, &project)?;
        workers = project.workers;
    }
    let fast = suite.as_ref().is_some_and(|(o, _, _)| o.fast);
    loader.incremental = fast;
    loader.project(path)?;
    if let Some((o, _, _)) = &suite {
        // Hash the compiler's actual snapshot, never a second read from disk.
        for (file, expected) in &o.pins {
            let actual = file
                .canonicalize()
                .ok()
                .and_then(|p| loader.seen.get(&p))
                .map(|i| digest::sha256(loader.sources[*i].text.as_bytes()))
                .unwrap_or_default();
            facts.pins.push(format!(
                r#"{{"file":{},"expected":{},"actual":{}}}"#,
                quote(&file.to_string_lossy()),
                quote(expected),
                quote(&actual)
            ));
        }
    }
    let mut plan = crate::incremental::Plan::new(&loader);
    let mut p = modules::instantiate(&loader.modules).map_err(|e| loader.report(e))?;
    let checked = check::check_with(&mut p, true, &mut plan).map_err(|e| loader.report(e))?;

    let module =
        sdir::lower_with(&p, checked, !fast, true, None, &plan).map_err(|e| loader.report(e))?;
    facts.collect(&loader, &p.functions, &module, suite.is_none());
    if let Some((o, exe, cases)) = suite {
        let mut inventory = Vec::new();
        let names = discover(&loader, &p.functions, o.main, &mut inventory)?;
        facts.impact = impact::analyze(&loader, &module, &names)?;
        for (entry, name) in inventory.into_iter().zip(&names) {
            cases.push(format!("{entry},{}}}", facts.impact.cases[*name]));
        }
        if !names.is_empty() && facts.failures.is_empty() && !o.list {
            let int_main = p
                .functions
                .iter()
                .any(|f| f.name == "main" && f.ret == syntax::Ty::Int);
            let mode = Some(test_runner::Mode::Qa {
                int_main,
                loader: &loader,
            });
            let mut groups = plan.groups(&loader, &module, workers, true);
            if groups.is_empty() {
                let (ir, _) = codegen::generate(&module, TARGET, &names, mode, workers, None, None);
                compile(&ir, exe, o.release, false, false, true, fast.then_some(&[]))?;
            } else {
                let ir = codegen::generate_modules(&module, &names, mode, workers, &mut groups);
                crate::fast::modules(&ir, &groups, exe, workers)?;
            }
        }
    } else {
        facts.impact = impact::analyze(&loader, &module, &[])?;
    }
    Ok(())
}

fn coordinator(dest: &Path, campaign: bool) -> Result<(), String> {
    let key = format!("qa-coordinator-v1/{campaign}/{}", env!("SDEEP_COMPILER_ID"));
    let build_coordinator = |path: &Path| {
        let source = if campaign {
            include_str!("../apps/qa/campaign.sd")
        } else {
            include_str!("../apps/qa/main.sd")
        };
        build_driver(path, source)
    };
    if let Some(entry) = cache::Entry::new(&Command::new("clang"), &key) {
        return entry.build_once(dest, build_coordinator);
    }
    build_coordinator(dest)
}

fn build_driver(dest: &Path, source: &str) -> Result<(), String> {
    let mut loader = Loader::default();
    loader.load("<qa>".into(), source.into())?;
    loader.load(
        "<std/core.sd>".into(),
        include_str!("../std/core.sd").into(),
    )?;
    modules::validate(&mut loader.modules).map_err(|e| loader.report(e))?;
    let mut p = modules::instantiate(&loader.modules).map_err(|e| loader.report(e))?;
    let checked = check::check(&mut p, false).map_err(|e| loader.report(e))?;
    let m = sdir::lower(&p, checked, false, false, None).map_err(|e| loader.report(e))?;
    if let Some(f) = m
        .proofs
        .iter()
        .find(|f| !f.discharged && loader.required_proof(&m, &p.functions, f, false))
    {
        return Err(format!(
            "unproven QA coordinator obligation {}",
            f.obligation
        ));
    }
    let (ir, _) = codegen::generate(&m, TARGET, &[], None, 1, None, None);
    compile(&ir, dest, false, false, false, false, None)
}

// Stage exactly the bytes that were hashed. Include binary fixtures in
// the same pre-execution gate and snapshot policy as reviewed source.
fn stage(o: &Options, dir: &Path, facts: &mut Facts) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt;
    let inputs = dir.join("inputs");
    fs::create_dir(&inputs).map_err(|e| e.to_string())?;
    let mut budget = 128u64 << 20;
    let mut snapshot = |path: &Path, name: &str, expected: &str, dest: PathBuf, mode| {
        let mut bytes = Vec::new();
        let mut actual = String::new();
        if path.is_file() {
            let mut f = fs::File::open(path).map_err(|e| e.to_string())?;
            let limit = budget.min(64 << 20);
            Read::by_ref(&mut f)
                .take(limit + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| e.to_string())?;
            if bytes.len() as u64 > limit {
                return Err("adapter input byte budget exceeded".to_string());
            }
            budget -= bytes.len() as u64;
            actual = digest::sha256(&bytes);
        }
        facts.pins.push(format!(
            r#"{{"file":{},"expected":{},"actual":{}}}"#,
            quote(&format!("adapter/{name}")),
            quote(expected),
            quote(&actual)
        ));
        if !actual.is_empty() && actual == expected {
            let mut out = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(mode)
                .open(dest)
                .map_err(|e| e.to_string())?;
            out.write_all(&bytes).map_err(|e| e.to_string())?;
        }
        Ok(())
    };
    if let Some((path, hash)) = &o.driver {
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("expected a SHA-256 digest for WebDriver".into());
        }
        snapshot(path, "webdriver", hash, dir.join("webdriver"), 0o500)?;
    }
    for (name, file, hash) in &o.inputs {
        snapshot(
            file,
            &format!("inputs/{name}"),
            hash,
            inputs.join(name),
            0o400,
        )?;
    }
    if let Some(path) = &o.artifacts {
        let dst = std::path::absolute(path).map_err(|e| e.to_string())?;
        if dst.try_exists().map_err(|e| e.to_string())? {
            return Err("artifacts path already exists".into());
        }
        fs::write(
            dir.join("artifact-path"),
            dst.to_str().ok_or("expected a UTF-8 artifacts path")?,
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn prepare(o: &Options, dir: &Path, facts: &Facts) -> Result<String, String> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut inputs = Vec::new();
    for file in &o.fixture {
        let data = read_text(file, SOURCE_LIMIT)?;
        inputs.push(format!("{file:?}={}", digest::sha256(data.as_bytes())));
    }
    let (mode, prior) = match &o.baseline {
        Some((mode, file)) => (mode.as_str(), read_text(file, 8 << 20)?),
        None => ("fresh", String::new()),
    };
    let mut run = String::new();
    let mut pin = String::new();
    if let Some((path, expected)) = &o.adapter {
        if !path.is_file() {
            return Err("expected a regular adapter binary".into());
        }
        let mut input = fs::File::open(path).map_err(|e| e.to_string())?;
        if !input.metadata().map_err(|e| e.to_string())?.is_file() {
            return Err("expected a regular adapter binary".into());
        }
        let mut bytes = Vec::new();
        Read::by_ref(&mut input)
            .take((64 << 20) + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        pin = digest::sha256(&bytes);
        if bytes.len() > 64 << 20 || &pin != expected {
            return Err("adapter binary digest or size mismatch".into());
        }
        let mut binary = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o700)
            .open(dir.join("adapter"))
            .map_err(|e| e.to_string())?;
        binary.write_all(&bytes).map_err(|e| e.to_string())?;
        let mut random = [0u8; 32];
        fs::File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(&mut random))
            .map_err(|e| e.to_string())?;
        run = digest::sha256(&random);
    }
    let adapter = format!(
        r#"{{"run":{},"pin":{},"capability":{},"ids":{}}}"#,
        quote(&run),
        quote(&pin),
        quote(o.capability.as_deref().unwrap_or("test")),
        strings(&o.remote)
    );
    let context = format!(
        r#"{{"tree":{},"lock":{},"fixtures":{},"provider":{},"deterministic":{},"isolated":{},"reverse":{},"rows":{},"adapter":{adapter}}}"#,
        quote(&facts.impact.tree),
        quote(&facts.impact.lock),
        strings(&inputs),
        quote(o.provider.as_deref().unwrap_or("default")),
        o.deterministic,
        o.isolated,
        o.reverse,
        strings(&o.rows)
    );
    Ok(format!(
        r#""context":{context},"mode":{},"previous":{},"save":{}"#,
        quote(mode),
        quote(&prior),
        quote(
            &o.save
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default()
        )
    ))
}

fn execute(o: Options, dir: &Path) -> Result<i32, String> {
    let exe = dir.join("suite");
    let runner = dir.join("coordinator");
    let path = match &o.file {
        Some(p) => p.clone(),
        None => project::load(&env::current_dir().map_err(|e| e.to_string())?)?.entry,
    };
    if o.driver.is_some() {
        let suite = path.canonicalize().map_err(|e| e.to_string())?;
        if !o
            .pins
            .iter()
            .any(|(p, _)| p.canonicalize().is_ok_and(|file| file == suite))
        {
            return Err("WebDriver requires --pin FILE.sd SHA256 for the suite".into());
        }
    }
    let mut cases = vec![];
    let mut facts = Facts::default();
    let error = analyze(&path, &mut facts, Some((&o, &exe, &mut cases))).err();
    if o.adapter.is_some() {
        stage(&o, dir, &mut facts)?;
    }
    let mut roots = vec![facts.json(&path, false, error)];
    for path in &o.proofs {
        let mut facts = Facts::default();
        let error = analyze(path, &mut facts, None).err();
        roots.push(facts.json(path, true, error));
    }
    let build = if o.release {
        "release"
    } else if o.fast {
        "fast"
    } else {
        "debug"
    };
    let config = prepare(&o, dir, &facts)?;
    let input = format!(
        r#"{{{config},"roots":[{}],"pins":[{}],"cases":[{}],"settings":{{"compiler":"{}","version":"{}","target":"{}-{}","build":"{build}","filter":{},"exact":{},"required":{},"events":{},"timeout_ms":{},"include_main":{}}},"list":{},"machine":{}}}"#,
        roots.join(","),
        facts.pins.join(","),
        cases.join(","),
        env!("SDEEP_COMPILER_ID"),
        env!("CARGO_PKG_VERSION"),
        env::consts::ARCH,
        env::consts::OS,
        quote(o.filter.as_deref().unwrap_or_default()),
        quote(o.exact.as_deref().unwrap_or_default()),
        strings(&o.require),
        strings(&o.events),
        o.timeout.unwrap_or(30000),
        o.main,
        o.list,
        o.json
    );
    coordinator(&runner, false)?;
    let mut child = Command::new(&runner)
        .arg(exe)
        .arg(dir)
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let sent = child.stdin.take().unwrap().write_all(input.as_bytes());
    let status = child.wait().map_err(|e| e.to_string())?;
    sent.map_err(|e| e.to_string())?;
    status
        .code()
        // Reserve 20..22 for completed coordinator reports. A runtime trap
        // or a bare exit(0) in the coordinator must not impersonate one.
        .filter(|code| (20..=22).contains(code))
        .map(|code| code - 20)
        .ok_or_else(|| format!("qa coordinator exited with {status}"))
}

pub fn run(args: impl Iterator<Item = String>) -> Result<i32, String> {
    let mut args: Vec<_> = args.collect();
    let special = |a: &String| matches!(a.as_str(), "--mutate" | "--verify-repair" | "--trials");
    if args.first().is_some_and(|s| !s.starts_with('-')) && args.get(1).is_some_and(special) {
        args.swap(0, 1);
    }
    let campaign = args.first().is_some_and(special);
    let dir = env::temp_dir().join(format!("sdeep-qa-{}", std::process::id()));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .map_err(|e| e.to_string())?;
    let result = dir.canonicalize().map_err(|e| e.to_string()).and_then(|p| {
        if campaign {
            campaign::run(args, &p)
        } else {
            execute(Options::parse(args.into_iter())?, &p)
        }
    });
    let _ = fs::remove_dir_all(dir);
    result
}
