mod abi;
mod bounds;
mod cache;
mod certificate;
mod check;
mod codegen;
mod contracts;
mod digest;
mod fast;
mod incremental;
mod lsp;
mod modules;
mod native;
mod numeric;
mod onboarding;
mod package;
mod pipeline;
mod project;
mod qa;
mod report;
mod sdir;
mod ssa;
mod syntax;
mod test_runner;
mod tools;
mod wasm;

use std::{
    collections::HashMap,
    env, fs,
    io::{BufRead, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use syntax::Error;

const PROCESS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/process.o"));
const CRYPTO: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/crypto.o"));
const PLATFORM: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/platform.o"));
const TLS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/tls.o"));
const STANDARD_MODULES: &[(&str, &str)] = &[
    ("toolkit", include_str!("../std/toolkit.sd")),
    ("agent", include_str!("../std/agent.sd")),
    ("ollama", include_str!("../std/ollama.sd")),
    ("agenthost", include_str!("../std/agenthost.sd")),
    ("jobs", include_str!("../std/jobs.sd")),
    ("a2a", include_str!("../std/a2a.sd")),
    ("mcpkit", include_str!("../std/mcpkit.sd")),
    ("math", include_str!("../std/math.sd")),
    ("simd", include_str!("../std/simd.sd")),
    ("fs", include_str!("../std/fs.sd")),
    ("path", include_str!("../std/path.sd")),
    ("env", include_str!("../std/env.sd")),
    ("time", include_str!("../std/time.sd")),
    ("bytes", include_str!("../std/bytes.sd")),
    ("cli", include_str!("../std/cli.sd")),
    ("replay", include_str!("../std/replay.sd")),
    ("sim", include_str!("../std/sim.sd")),
    ("webdriver", include_str!("../std/webdriver.sd")),
    ("ui", include_str!("../std/ui.sd")),
    ("visual", include_str!("../std/visual.sd")),
    ("adapter", include_str!("../std/adapter.sd")),
    ("contract", include_str!("../std/contract.sd")),
    ("service", include_str!("../std/service.sd")),
    ("load", include_str!("../std/load.sd")),
    ("postgres", include_str!("../std/postgres.sd")),
    ("dbtest", include_str!("../std/dbtest.sd")),
    ("sql", include_str!("../apps/ssqlite/sql.sd")),
    ("qa", include_str!("../std/qa.sd")),
    ("prop", include_str!("../std/prop.sd")),
    ("mutation", include_str!("../std/mutation.sd")),
    ("reliability", include_str!("../std/reliability.sd")),
    ("explore", include_str!("../std/explore.sd")),
    ("mcp", include_str!("../std/mcp.sd")),
    ("model", include_str!("../std/model.sd")),
    ("crypto", include_str!("../std/crypto.sd")),
    ("thread", include_str!("../std/thread.sd")),
    ("sync", include_str!("../std/sync.sd")),
    ("gpu", include_str!("../std/gpu.sd")),
    ("tty", include_str!("../std/tty.sd")),
    ("ws", include_str!("../std/ws.sd")),
    ("tls", include_str!("../std/tls.sd")),
    ("http", include_str!("../std/http.sd")),
    ("process", include_str!("../std/process.sd")),
    ("net", include_str!("../std/net.sd")),
    ("io", include_str!("../std/io.sd")),
    ("map", include_str!("../std/map.sd")),
    ("set", include_str!("../std/set.sd")),
    ("json", include_str!("../std/json.sd")),
    ("flate", include_str!("../std/flate.sd")),
    ("regex", include_str!("../std/regex.sd")),
];
const SOURCE_LIMIT: usize = 4 << 20;

// Bound both the advertised size and the actual read if the file grows.
fn read_text(path: &Path, limit: usize) -> Result<String, String> {
    let error = |e: std::io::Error| format!("{}: {e}", path.display());
    let meta = path.metadata().map_err(error)?;
    read_source(path, limit, meta, Vec::new())
}

fn read_source(
    path: &Path,
    limit: usize,
    meta: fs::Metadata,
    mut bytes: Vec<u8>,
) -> Result<String, String> {
    let error = |e: std::io::Error| format!("{}: {e}", path.display());
    if !meta.is_file() {
        return Err(format!("{}: expected a regular file", path.display()));
    }
    let large = || format!("{}: exceeds {limit} byte limit", path.display());
    if meta.len() > limit as u64 {
        return Err(large());
    }
    // Leave room for the EOF probe, including when the advertised size
    // matches exactly. Keep the actual read bounded if the source grows.
    bytes.reserve((meta.len() as usize + 1).saturating_sub(bytes.len()));
    bytes.resize(meta.len() as usize, 0);
    let mut file = fs::File::open(path).map_err(error)?;
    let mut n = 0;
    while n < bytes.len() {
        match file.read(&mut bytes[n..]) {
            Ok(0) => {
                bytes.truncate(n);
                break;
            }
            Ok(read) => n += read,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(error(e)),
        }
    }
    // Include a growing tail in the same digest as the bytes we parsed.
    file.take((limit - bytes.len()) as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(error)?;
    if bytes.len() > limit {
        return Err(large());
    }
    String::from_utf8(bytes).map_err(|_| {
        error(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "stream did not contain valid UTF-8",
        ))
    })
}

struct Source {
    path: PathBuf,
    offset: usize,
    text: String,
}
#[derive(Default)]
struct Loader {
    editor_keys: Option<Vec<String>>,
    native_workers: Option<usize>,
    native_objects: HashMap<usize, incremental::LinkInput>,
    graph_keys: Vec<String>,
    quick: bool,
    compact: HashMap<usize, incremental::Summary>,
    edges: Vec<Vec<(usize, String)>>,
    incremental: bool,
    digests: Vec<(String, String)>,
    overlays: HashMap<PathBuf, String>,
    diagnostic: std::cell::RefCell<Option<Error>>,
    sources: Vec<Source>,
    seen: HashMap<PathBuf, usize>,
    modules: Vec<modules::Unit>,
    next: usize,
    depth: usize,
    lock_hash: Option<String>,
    packages: package::Packages,
    direct: std::collections::BTreeSet<String>,
    owners: HashMap<PathBuf, String>,
}
impl Loader {
    fn load(&mut self, path: PathBuf, text: String) -> Result<usize, String> {
        self.load_input(path, text, None)
    }
    fn load_input(
        &mut self,
        path: PathBuf,
        text: String,
        prepared: Option<incremental::Prepared>,
    ) -> Result<usize, String> {
        let len = prepared.as_ref().map_or(text.len(), |p| p.len);
        if self.depth >= 64 || self.sources.len() >= 256 || self.next + len > 32 << 20 {
            return Err(format!(
                "{}: project import or source size limit exceeded",
                path.display()
            ));
        }
        self.depth += 1;
        let result = self.load_unit(path, text, prepared);
        self.depth -= 1;
        result
    }
    fn load_unit(
        &mut self,
        path: PathBuf,
        text: String,
        prepared: Option<incremental::Prepared>,
    ) -> Result<usize, String> {
        let id = self.sources.len();
        self.seen.insert(path.clone(), id);
        let offset = self.next;
        self.next += prepared.as_ref().map_or(text.len(), |p| p.len) + 1;
        let parsed = if self.incremental {
            incremental::parse(&text, offset, &path, self, prepared)
        } else {
            syntax::parse(&text, offset)
        };
        self.sources.push(Source {
            path: path.clone(),
            offset,
            text,
        });
        let unit = parsed.map_err(|e| self.report(e))?;
        self.modules.push(modules::Unit {
            deferred_from: if id > 0 && path.to_str().is_some_and(|s| s.starts_with("std.")) {
                self.sources[id]
                    .text
                    .find("\n// @on-demand\n")
                    .map_or(usize::MAX, |i| offset + i)
            } else {
                usize::MAX
            },
            descriptor_api: id == 0
                && [
                    include_str!("../std/net.sd"),
                    include_str!("../std/tls.sd"),
                    include_str!("../std/sync.sd"),
                    include_str!("../std/gpu.sd"),
                ]
                .contains(&self.sources[id].text.as_str()),
            system: match self.sources[id].text.as_str() {
                s if s == include_str!("../std/thread.sd") => Some("systhread"),
                s if s == include_str!("../std/sync.sd") => Some("syssync"),
                s if s == include_str!("../std/gpu.sd") => Some("sysgpu"),
                s if s == include_str!("../std/tty.sd") => Some("systty"),
                _ => None,
            },
            program: unit.program,
            imports: HashMap::new(),
            numeric: match path.to_str() {
                Some("std.math") => Some("math"),
                Some("std.simd") => Some("simd"),
                _ => None,
            },
            map: path == Path::new("std.map"),
            set: path == Path::new("std.set"),
        });
        if self.incremental {
            self.edges.push(unit.imports.clone());
        }
        let before = std::time::Instant::now();
        let mut ahead = if id == 0
            && self.quick
            && self.incremental
            && self.native_workers.is_none()
            && self.overlays.is_empty()
            && self.editor_keys.is_none()
            && path.is_absolute()
        {
            incremental::prefetch(path.parent().unwrap(), &unit.imports)
        } else {
            HashMap::new()
        };
        if !ahead.is_empty() {
            native::phase("prefetch", before);
        }
        for (at, name) in unit.imports {
            let (alias, sub) = if let Some(alias) = name.strip_prefix("std.") {
                let Some(&(_, src)) = STANDARD_MODULES.iter().find(|(n, _)| *n == alias) else {
                    return Err(self.report(Error(at, format!("unknown module '{name}'"))));
                };
                let sub = if let Some(i) = self.seen.get(Path::new(&name)) {
                    *i
                } else {
                    self.load(name.clone().into(), src.into())?
                };
                (alias, sub)
            } else if path == Path::new("std.sql") || path.starts_with("std.sql.internal") {
                // Resolve the bundled SQL engine's existing relative imports from
                // this closed set only. Never search the client's working tree.
                let src = match name.as_str() {
                    "row.sd" => include_str!("../apps/ssqlite/row.sd"),
                    "syntax.sd" => include_str!("../apps/ssqlite/syntax.sd"),
                    "catalog.sd" => include_str!("../apps/ssqlite/catalog.sd"),
                    "query.sd" => include_str!("../apps/ssqlite/query.sd"),
                    "../sdeepdb/db.sd" => include_str!("../apps/sdeepdb/db.sd"),
                    "../sdeepdb/index.sd" | "index.sd" => include_str!("../apps/sdeepdb/index.sd"),
                    "../sdeepdb/frame.sd" | "frame.sd" => include_str!("../apps/sdeepdb/frame.sd"),
                    _ => return Err(self.report(Error(at, format!("unknown SQL import '{name}'")))),
                };
                let alias = Path::new(&name).file_stem().unwrap().to_str().unwrap();
                let key = Path::new("std.sql.internal").join(alias);
                let sub = match self.seen.get(&key) {
                    Some(&i) => i,
                    None => self.load(key, src.into())?,
                };
                (alias, sub)
            } else if let Some(alias) = name.strip_prefix("pkg:") {
                if self.lock_hash.is_none() {
                    let root = self.sources[0].path.parent().unwrap().to_path_buf();
                    let project = project::load(&root).map_err(|e| self.report(Error(at, e)))?;
                    self.use_packages(&root, &project)
                        .map_err(|e| self.report(Error(at, e)))?;
                }
                let visible = self
                    .owners
                    .get(&path)
                    .map_or(&self.direct, |owner| &self.packages[owner].dependencies);
                if !visible.contains(alias) {
                    return Err(self.report(Error(at, format!("undeclared package {alias}"))));
                }
                let sub = self
                    .package_file(alias, Path::new("lib.sd"))
                    .inspect_err(|e| {
                        self.diagnostic
                            .borrow_mut()
                            .get_or_insert_with(|| Error(at, e.clone()));
                    })?;
                (alias, sub)
            } else {
                let rel = Path::new(&name);
                if rel.is_absolute() || !name.ends_with(".sd") {
                    return Err(self.report(Error(at, "expected a relative .sd import".into())));
                }
                let file = path.parent().unwrap().join(rel);
                let sub = if let Some(owner) = self.owners.get(&path).cloned() {
                    let root = &self.packages[&owner].root;
                    let local = file
                        .strip_prefix(root)
                        .map_err(|_| "import outside package")?;
                    self.package_file(&owner, local)
                } else {
                    self.file_with(&file, ahead.remove(&file))
                }
                .map_err(|e| {
                    self.diagnostic
                        .borrow_mut()
                        .get_or_insert_with(|| Error(at, e.clone()));
                    format!("{e}\n  imported from {}", self.loc(at).0)
                })?;
                (rel.file_stem().unwrap().to_str().unwrap(), sub)
            };
            if self.modules[id]
                .imports
                .insert(alias.to_owned(), sub)
                .is_some_and(|i| i != sub)
            {
                return Err(self.report(Error(at, format!("ambiguous module '{alias}'"))));
            }
        }
        Ok(id)
    }
    fn use_packages(&mut self, root: &Path, project: &project::Project) -> Result<(), String> {
        if !project.dependencies.is_empty() {
            let (packages, hash) = package::locked(root, project)?;
            self.direct = project.dependencies.keys().cloned().collect();
            self.packages = packages;
            self.lock_hash = Some(hash);
        }
        Ok(())
    }

    fn package_file(&mut self, alias: &str, relative: &Path) -> Result<usize, String> {
        if relative
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
        {
            return Err(format!("invalid import inside package {alias}"));
        }
        let pkg = self
            .packages
            .get(alias)
            .ok_or_else(|| format!("undeclared package {alias}"))?;
        let path = pkg.root.join(relative);
        if let Some(&id) = self.seen.get(&path) {
            if self.owners.get(&path).is_some_and(|s| s == alias) {
                return Ok(id);
            }
            return Err(format!("file already loaded outside package {alias}"));
        }
        // Always parse the snapshot used for the lock comparison. Editor
        // overlays must not replace the verified bytes of a dependency.
        let text = pkg
            .files
            .get(relative)
            .ok_or_else(|| format!("missing source {} in package {alias}", relative.display()))?
            .clone();
        self.owners.insert(path.clone(), alias.into());
        if self
            .overlays
            .get(&path)
            .is_some_and(|overlay| overlay != &text)
        {
            return Err(format!("unsaved edits in locked package {alias}"));
        }
        self.load(path, text)
    }

    fn file(&mut self, path: &Path) -> Result<usize, String> {
        self.file_with(path, None)
    }
    fn file_with(
        &mut self,
        path: &Path,
        snapshot: Option<incremental::Snapshot>,
    ) -> Result<usize, String> {
        let resolved = if let Some(s) = &snapshot {
            Ok(s.path.clone())
        } else {
            path.canonicalize()
        };
        let path = match resolved {
            Ok(path) => path,
            Err(err) => {
                let key = lsp::normalize(path);
                if !self.overlays.contains_key(&key) {
                    return Err(format!("{}: {err}", path.display()));
                }
                key
            }
        };
        if let Some(id) = self.seen.get(&path) {
            if self.owners.contains_key(&path) {
                return Err("package source also imported as a project file".into());
            }
            return Ok(*id);
        }
        if let Some(s) = snapshot {
            return self.load_input(path, s.text, Some(s.prepared));
        }
        let text = match self.overlays.remove(&path) {
            Some(text) => text,
            None => read_text(&path, SOURCE_LIMIT)?,
        };
        self.load(path, text)
    }
    fn project(&mut self, source: &Path) -> Result<(), String> {
        self.file(source)?;
        self.load(
            "<std/core.sd>".into(),
            include_str!("../std/core.sd").into(),
        )?;
        if self.quick || self.native_workers.is_some() {
            incremental::validate(self)?;
        }
        modules::validate(&mut self.modules).map_err(|e| self.report(e))
    }
    // The same obligation policy drives check, verify and the QA manifest.
    fn required_proof(
        &self,
        module: &sdir::Module,
        functions: &[syntax::Function],
        p: &bounds::Proof,
        strict: bool,
    ) -> bool {
        let f = &module.functions[p.owner];
        f.verified
            || matches!(p.kind, "assert" | "ensures" | "invariant")
                && bounds::static_guard(&module.values, p.id)
            || p.kind == "ensures" && functions[p.owner].implements.is_some()
            || strict && self.user_code(f.at)
    }
    fn position(&self, at: usize) -> (&Source, usize, usize, &str) {
        let src = self.sources.iter().rev().find(|s| s.offset <= at).unwrap();
        let mut pos = (at - src.offset).min(src.text.len());
        while !src.text.is_char_boundary(pos) {
            pos -= 1;
        }
        let prefix = &src.text[..pos];
        let line = 1 + prefix.bytes().filter(|&b| b == b'\n').count();
        let start = prefix.rfind('\n').map_or(0, |i| i + 1);
        let col = prefix[start..].chars().count();
        let s = src.text[start..].split('\n').next().unwrap();
        (src, line, col, s)
    }
    fn loc(&self, at: usize) -> (String, &str, usize) {
        let (src, line, col, s) = self.position(at);
        (format!("{}:{line}:{}", src.path.display(), col + 1), s, col)
    }
    fn report(&self, Error(at, msg): Error) -> String {
        self.diagnostic.replace(Some(Error(at, msg.clone())));
        let (loc, line, col) = self.loc(at);
        format!("{loc}: {msg}\n  {line}\n  {}^", " ".repeat(col))
    }
}

const TARGET: &str = include_str!(concat!(env!("OUT_DIR"), "/target.ll"));
fn needs_objects(ir: &str) -> bool {
    ["reactor", "subprocess", "crypto", "tls", "platform"]
        .iter()
        .any(|name| ir.contains(&format!("\n; {name} ")))
}
fn native_links(cmd: &mut Command, ir: &str) -> Result<(), String> {
    for line in ir.lines().filter_map(|l| l.strip_prefix("; sdeep.")) {
        if let Some(library) = line.strip_prefix("link ") {
            cmd.arg(format!("-l{library}"));
        } else if let Some(framework) = line.strip_prefix("framework ") {
            if !cfg!(target_os = "macos") {
                return Err("framework linking requires macOS".into());
            }
            cmd.args(["-framework", framework]);
        }
    }
    Ok(())
}
fn compile(
    ir: &str,
    output: &Path,
    release: bool,
    assembly: bool,
    library: bool,
    cached: bool,
    edit_literals: Option<&[i64]>,
) -> Result<(), String> {
    let reactor = needs_objects(ir);
    let edit_literals = edit_literals.filter(|_| !reactor);
    let fast = edit_literals.is_some();
    let mut cmd = Command::new("clang");
    if !fast {
        cmd.args(["-x", "ir", "-", if release { "-O3" } else { "-O0" }]);
    }
    if release {
        if cfg!(target_arch = "aarch64") {
            cmd.arg("-mcpu=native");
        } else if cfg!(target_arch = "x86_64") {
            cmd.arg("-march=native");
        }
    }
    #[cfg(target_arch = "x86_64")]
    if !release && !fast {
        cmd.arg("-march=native");
    }
    if library {
        cmd.args([
            "-fPIC",
            if cfg!(target_os = "macos") {
                "-dynamiclib"
            } else {
                "-shared"
            },
        ]);
        if cfg!(target_os = "macos") {
            let mut id = std::ffi::OsString::from("@rpath/");
            id.push(output.file_name().ok_or("invalid library path")?);
            cmd.args(["-Xlinker", "-install_name", "-Xlinker"]).arg(id);
        }
    }
    if assembly {
        cmd.arg("-S");
    } else if !fast {
        cmd.args(["-lm", "-pthread"]);
        native_links(&mut cmd, ir)?;
    }
    if let Some(literals) = edit_literals.filter(|l| !l.is_empty()) {
        return fast::materialize(cmd, ir, literals, output);
    }
    if fast {
        if let Some(hit) = cached.then(|| cache::Entry::new(&cmd, ir)).flatten() {
            return hit.build(output, |out| fast::link(cmd, ir, out, true));
        }
        return fast::link(cmd, ir, output, cached);
    }
    if cached && !assembly {
        if let Some(entry) = cache::Entry::new(&cmd, ir) {
            return entry.build(output, |dest| invoke(cmd, ir, dest));
        }
    }
    invoke(cmd, ir, output)
}
fn helper_objects(cmd: &mut Command, ir: &str, dir: &Path) -> Result<(), String> {
    for (name, object) in [
        ("reactor", codegen::coroutine::OBJECT),
        ("subprocess", PROCESS),
        ("crypto", CRYPTO),
        ("tls", TLS),
        ("platform", PLATFORM),
    ] {
        if ir.contains(&format!("\n; {name} ")) {
            let path = dir.join(format!("{name}.o"));
            fs::write(&path, object).map_err(|e| e.to_string())?;
            cmd.args(["-x", "none"]).arg(path);
            if cfg!(target_os = "linux") && matches!(name, "tls" | "platform") {
                cmd.arg("-ldl");
            }
        }
    }
    Ok(())
}
fn invoke(mut cmd: Command, ir: &str, output: &Path) -> Result<(), String> {
    if needs_objects(ir) && !cmd.get_args().any(|s| s == "-S") {
        use std::os::unix::fs::DirBuilderExt;
        let dir = env::temp_dir().join(format!("sdeep-reactor-{}", std::process::id()));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|e| e.to_string())?;
        let result = (|| {
            helper_objects(&mut cmd, ir, &dir)?;
            invoke_clang(cmd, ir, output)
        })();
        let _ = fs::remove_dir_all(dir);
        return result;
    }
    invoke_clang(cmd, ir, output)
}
fn invoke_clang(mut cmd: Command, ir: &str, output: &Path) -> Result<(), String> {
    let mut child = cmd
        .arg("-o")
        .arg(output)
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let wrote = child.stdin.take().unwrap().write_all(ir.as_bytes());
    let status = child.wait().map_err(|e| e.to_string())?;
    if !status.success() {
        return Err("native compilation failed".into());
    }
    wrote.map_err(|e| e.to_string())
}

const HELP: &str = concat!(
    "Superdeep ",
    env!("CARGO_PKG_VERSION"),
    " · Compiling Fast and Deep
  deep (alias: superdeep)

  deep lsp
  deep doctor [--game] [--json]
  deep init [DIR] [--agent|--game]
  deep game
  deep tools [tools.sd] [--gateway] [--check]
  deep guide [list|skill|agent|tools|mcp|a2a|loop|gateway|repair]
  deep fetch
  deep lock
  deep fmt FILE.sd [--check]
  deep fmt --stdout FILE.sd ...
  deep verify [FILE.sd] [--json [--session] [--min-proofs N] | --certificate | --check-certificate PATH]
  deep check [FILE.sd] [--json] [--lib]
  deep run [FILE.sd] [--release|--fast] [--no-cache] [-- ARGS...]
  deep build [FILE.sd] [--json] [--target wasm32] [-o PATH] [--release|--fast] [--lib] [--no-cache]
  deep bind FILE.sd --c|--python|--ts|--node|--wasm [-o PATH]
  deep bench [FILE.sd] [--filter SUBSTRING [--allow-empty]] [--rounds N] [--json] [--release]
  deep qa --mutate SUITE.sd MODULE.sd [--function NAME] [--timeout-ms N] [--json]
  deep qa --verify-repair SUITE.sd POLICY.json SHA256 [--timeout-ms N] [--json]
  deep qa --trials SUITE.sd N K [--timeout-ms N] [--json]
  deep qa [FILE.sd] [--filter TEXT | --exact ID] [--list] [--main] [--json]
           [--proof FILE.sd] [--require ID] [--require-event NAME]
           [--pin FILE.sd SHA256] [--timeout-ms N] [--fast|--release]
           [--save FILE] [--replay FILE | --failed FILE | --changed FILE]
           [--provider NAME] [--fixture FILE] [--require-row CASE/ROW]
           [--deterministic] [--reverse] [--isolated]
           [--adapter BIN SHA256 --adapter-case ID [--adapter-capability NAME]]
           [--webdriver BIN SHA256] [--adapter-input NAME FILE SHA256]
           [--golden NAME PNG SHA256] [--artifacts NEW_DIR]
  deep test [FILE.sd] [--filter SUBSTRING [--allow-empty]] [--json] [--release|--fast]
  deep sdir FILE.sd
  deep asm FILE.sd [-o PATH] [--lib]
  deep ir FILE.sd [--target wasm32] [-o PATH] [--lib]
  deep describe [FILE.sd] --json
  deep explain FILE.sd [--json]
  Development builds, runs and tests: --backend=native|llvm [--strict-native|--no-llvm-fallback]
  Code generation options: --workers 1..32 (default 10), --no-pipeline"
);
fn driver(
    json: bool,
    loader: &mut Loader,
    session: Option<&mut bounds::Session>,
) -> Result<i32, String> {
    driver_inner(json, loader, session, None)
}
fn driver_inner(
    json: bool,
    loader: &mut Loader,
    session: Option<&mut bounds::Session>,
    fallback: Option<String>,
) -> Result<i32, String> {
    let started = std::time::Instant::now();
    let mut args = env::args().skip(1);
    let action = args.next().unwrap_or_default();
    match action.as_str() {
        "" | "-h" | "--help" => {
            println!("{HELP}");
            return Ok(0);
        }
        "-V" | "--version" => {
            println!("deep {}", env!("CARGO_PKG_VERSION"));
            return Ok(0);
        }
        "doctor" => return onboarding::doctor(args.collect()),
        "game" if args.next().is_none() => return onboarding::game(),
        "qa" => return qa::run(args),
        "lsp" if args.next().is_none() => return lsp::serve().map_err(|e| e.to_string()),
        "fetch" | "lock" if args.next().is_none() => return package::command(&action),
        "tools" => return tools::generate(args.collect()),
        "guide" => return tools::guide(args.collect()),
        "init" => {
            if env::args()
                .skip(2)
                .any(|s| matches!(s.as_str(), "--agent" | "--game"))
            {
                return tools::init(args.collect());
            }
            let path = args.next().unwrap_or_else(|| ".".into());
            if args.next().is_some() || path.starts_with('-') {
                return Err(HELP.into());
            }
            project::init(Path::new(&path))?;
            return Ok(0);
        }
        "fmt" => {
            let path = args.next().ok_or(HELP)?;
            if path == "--stdout" {
                let first = args.next().ok_or(HELP)?;
                let mut stdout = std::io::stdout().lock();
                for name in std::iter::once(first).chain(args) {
                    let text = syntax::format::formatted(Path::new(&name))?;
                    stdout
                        .write_all(text.as_bytes())
                        .map_err(|e| e.to_string())?;
                }
                return Ok(0);
            }
            let flag = args.next();
            if args.next().is_some() || flag.as_deref().is_some_and(|s| s != "--check") {
                return Err(HELP.into());
            }
            syntax::format::file(Path::new(&path), flag.is_some())?;
            return Ok(0);
        }
        "verify" | "check" | "run" | "test" | "bench" | "build" | "ir" | "asm" | "explain"
        | "sdir" | "describe" | "bind" => (),
        _ => return Err(HELP.into()),
    }
    let mut args = args.peekable();
    if json && args.peek().is_some_and(|x| x == "--json") {
        args.next();
    }
    if action == "describe" {
        if !json {
            return Err("describe requires --json".into());
        }
        if args.peek().is_none() {
            Loader::default().describe();
            return Ok(0);
        }
    }
    let mut library = action == "bind";
    let mut wasm = false;
    let bench = action == "bench";
    let suite = action == "test" || bench;
    let mut rounds = None;
    let mut filter = None;
    let mut allow_empty = false;
    let mut minimum = None;
    let mut binding = None;
    let mut cached = matches!(action.as_str(), "run" | "build");
    let mut source = None;
    let mut output = None;
    let mut certificate = None;
    let mut release = action == "asm";
    let mut fast = false;
    let mut backend = None;
    let mut strict = false;
    let mut inputs = vec![];
    let mut pipeline = true;
    let mut workers = None;
    while let Some(opt) = args.next() {
        match opt.as_str() {
            "--certificate" if action == "verify" && !json && certificate.is_none() => {
                certificate = Some(certificate::Request::Issue)
            }
            "--check-certificate" if action == "verify" && !json && certificate.is_none() => {
                certificate = Some(certificate::Request::Check(
                    args.next().ok_or("missing certificate path")?.into(),
                ))
            }
            "--rounds" if bench && rounds.is_none() => {
                rounds = Some(
                    args.next()
                        .and_then(|v| v.parse::<usize>().ok())
                        .filter(|n| (1..=100000).contains(n))
                        .ok_or("--rounds must be in 1..100000")?,
                )
            }
            "--filter" if suite && filter.is_none() => {
                filter = Some(args.next().ok_or("--filter needs a substring")?)
            }
            "--allow-empty" if suite => allow_empty = true,
            "--min-proofs" if action == "verify" && json && minimum.is_none() => {
                minimum = Some(
                    args.next()
                        .and_then(|s| s.parse::<usize>().ok())
                        .filter(|n| *n > 0)
                        .ok_or("--min-proofs expects a positive count")?,
                );
            }
            "--json" if json => (),
            "--session" if session.is_some() => (),
            "--lib"
                if matches!(
                    action.as_str(),
                    "build" | "verify" | "check" | "ir" | "asm" | "explain"
                ) =>
            {
                library = true
            }
            "--target" if matches!(action.as_str(), "ir" | "build") && !wasm => {
                if args.next().as_deref() != Some("wasm32") {
                    return Err("expected --target wasm32".into());
                }
                wasm = true;
                library = true;
            }
            "--c" | "--python" | "--ts" | "--wasm" | "--node"
                if action == "bind" && binding.is_none() =>
            {
                wasm = opt == "--wasm";
                binding = Some(opt)
            }
            "--no-cache" if matches!(action.as_str(), "run" | "build") => cached = false,
            _ if source.is_none() && !opt.starts_with('-') => source = Some(PathBuf::from(opt)),
            _ if action == "describe" => return Err(format!("unexpected option '{opt}'")),
            "-o" if matches!(action.as_str(), "build" | "asm" | "ir" | "bind") => {
                output = Some(PathBuf::from(args.next().ok_or("missing path after -o")?))
            }
            "--workers" if !matches!(action.as_str(), "check" | "sdir" | "bind") => {
                workers = Some(
                    args.next()
                        .and_then(|s| s.parse::<usize>().ok())
                        .filter(|n| (1..=32).contains(n))
                        .ok_or("expected a worker count from 1 through 32")?,
                );
            }
            "--no-pipeline" if action != "check" => pipeline = false,
            "--backend=native" | "--backend=llvm"
                if matches!(action.as_str(), "build" | "run" | "test") =>
            {
                if backend.replace(opt == "--backend=native").is_some() {
                    return Err("duplicate --backend".into());
                }
            }
            "--strict-native" | "--no-llvm-fallback"
                if matches!(action.as_str(), "build" | "run" | "test") =>
            {
                strict = true
            }
            "--fast" if matches!(action.as_str(), "build" | "run" | "test" | "bench") => {
                fast = true
            }
            "--release" if matches!(action.as_str(), "build" | "run" | "test" | "bench") => {
                release = true
            }
            "--" if action == "run" => {
                inputs.extend(args);
                break;
            }
            _ => return Err(format!("unexpected option '{opt}'\n{HELP}")),
        }
    }
    if wasm {
        pipeline = false;
        workers = Some(1);
    }
    if strict && backend == Some(false) {
        return Err("--strict-native conflicts with --backend=llvm".into());
    }
    if release && (strict || backend == Some(true)) {
        return Err("--release requires LLVM".into());
    }
    fast |= !release && (strict || backend.is_some());
    if fast && release {
        return Err("--fast and --release are mutually exclusive".into());
    }
    if fast {
        pipeline = false;
        cached |= suite;
    }
    let source = match source {
        Some(path) => path,
        None if matches!(
            action.as_str(),
            "verify" | "check" | "run" | "test" | "bench" | "build"
        ) =>
        {
            let root = env::current_dir().map_err(|e| e.to_string())?;
            let project = project::load(&root)?;
            loader.use_packages(&root, &project)?;
            if project.lib && action == "run" {
                return Err("library projects cannot run directly, use deep test or build".into());
            }
            // Library tests use the normal executable test entry point.
            library |= project.lib && !suite;
            workers.get_or_insert(project.workers);
            project.entry
        }
        None => return Err(HELP.into()),
    };
    let workers = workers.unwrap_or(10);
    if action == "bind" && binding.is_none() {
        return Err("bind requires --c, --python, --ts, --wasm or --node".into());
    }
    loader.quick = action == "check";
    loader.incremental = session.is_none()
        && !library
        && (matches!(action.as_str(), "check" | "verify") || fast && (cached || suite));
    if (strict || backend == Some(true)) && (wasm || library) {
        return Err("native backend requires a host executable".into());
    }
    let mut direct =
        fast && fallback.is_none() && !library && !wasm && !bench && backend != Some(false);
    let mut fallback = fallback;
    if direct && loader.incremental {
        loader.native_workers = Some(workers)
    }
    loader.project(&source)?;
    if loader.quick {
        native::phase("project", started);
    }
    if action == "describe" {
        loader.describe();
        return Ok(0);
    }
    if wasm {
        wasm::validate_sources(loader)?;
    }
    if loader.quick {
        incremental::trim_callers(loader);
    }
    let objects = std::mem::take(&mut loader.native_objects);
    let had_native_objects = !objects.is_empty();
    let exports = library
        .then(|| abi::entry_points(&loader.modules[0].program, wasm))
        .transpose()
        .map_err(|e| loader.report(e))?;
    let mut plan = incremental::Plan::new(loader);
    let mut p = modules::instantiate(&loader.modules).map_err(|e| loader.report(e))?;
    let checked = check::check_with(&mut p, suite || action == "verify" || library, &mut plan)
        .map_err(|e| loader.report(e))?;
    let mut tests = vec![];
    let rounds = bench.then_some(rounds.unwrap_or(31));
    if suite {
        let prefix = if bench { "bench_" } else { "test_" };
        for f in p.functions.iter().filter(|f| {
            !f.name.starts_with("$make$")
                && f.name.rsplit('$').next().unwrap().starts_with(prefix)
                && f.generics.is_empty()
        }) {
            if !f.params.is_empty() || f.ret != syntax::Ty::Void {
                return Err(loader.report(Error(
                    f.at,
                    format!("{action} functions take no arguments and return void"),
                )));
            }
            if filter.as_ref().is_none_or(|s: &String| f.name.contains(s)) {
                tests.push(f.name.as_str());
            }
        }
        if allow_empty && filter.is_none() {
            return Err("--allow-empty requires a filter".into());
        }
        if tests.is_empty() && filter.is_some() && !allow_empty {
            if json {
                let key = if bench { "benchmarks" } else { "tests" };
                println!(
                    r#"{{"schema":1,"kind":"empty","ok":false,"{key}":[],"message":"filter matched no cases"}}"#
                );
            } else {
                eprintln!("filter matched no cases");
            }
            return Ok(2);
        }
        if tests.is_empty() && allow_empty {
            return test_runner::run(&source, &tests, json, rounds);
        }
        if tests.is_empty() {
            return Err(format!("no {prefix} functions found"));
        }
    }
    let mut module = sdir::lower_for(
        &p,
        checked,
        pipeline && !loader.quick,
        json,
        session,
        &plan,
        !direct && !loader.quick,
    )
    .map_err(|e| loader.report(e))?;
    if wasm {
        wasm::validate_calls(loader, &module)?;
    }
    let functions = &p.functions;
    let failure = module.proofs.iter().find(|p| {
        !p.discharged && loader.required_proof(&module, functions, p, action == "verify")
    });
    if json && (action == "verify" || action == "explain" && failure.is_some()) {
        let project = module
            .proofs
            .iter()
            .filter(|p| loader.user_code(module.functions[p.owner].at))
            .count();
        let missing = project < minimum.unwrap_or(0);
        let required = module
            .proofs
            .iter()
            .filter(|p| loader.required_proof(&module, functions, p, action == "verify"))
            .count();
        let code = if failure.is_some() {
            1
        } else if missing {
            2
        } else {
            0
        };
        loader.verification(
            &action,
            &module,
            code == 0,
            project,
            minimum.unwrap_or(0),
            required,
        );
        return Ok(code);
    }
    if let Some(p) = failure {
        return Err(loader.report(Error(
            module.values[p.id].at,
            format!(
                "unproven {} in {}: {} (known facts: {})",
                p.kind,
                module.functions[p.owner].name,
                p.obligation,
                p.facts.join(", ")
            ),
        )));
    }
    if let Some(request) = certificate {
        return request.finish(loader, &module);
    }
    if action == "verify" {
        println!(
            "verified {} functions",
            module
                .functions
                .iter()
                .filter(|f| loader.user_code(f.at))
                .count()
        );
        return Ok(0);
    }
    if loader.quick {
        plan.commit(loader, &module);
    }
    if action == "check" {
        native::phase("check_total", started);
        return Ok(0);
    }
    let libname = format!(
        "lib{}.{}",
        source.file_stem().unwrap_or_default().to_string_lossy(),
        if cfg!(target_os = "macos") {
            "dylib"
        } else {
            "so"
        }
    );
    let out = output.unwrap_or_else(|| match action.as_str() {
        "build" if wasm => source.with_extension("wasm"),
        "build" if library => source.with_file_name(&libname),
        "bind" => source.with_extension(match binding.as_deref() {
            Some("--wasm") => "mjs",
            Some("--c") => "h",
            Some("--ts") => "ts",
            Some("--node") => "node.c",
            _ => "py",
        }),
        "asm" => source.with_extension("s"),
        "ir" => source.with_extension("ll"),
        _ => source.with_extension(""),
    });
    if matches!(action.as_str(), "build" | "ir" | "asm" | "bind")
        && out
            .canonicalize()
            .is_ok_and(|p| loader.seen.contains_key(&p))
    {
        return Err("output would overwrite a source file".into());
    }
    if let Some(format) = binding {
        let api = exports.as_ref().unwrap();
        let text = match format.as_str() {
            "--node" => {
                let declarations = out.with_extension("d.ts");
                for path in [&out, &declarations] {
                    if path.symlink_metadata().is_ok_and(|m| !m.is_file()) {
                        return Err("expected regular binding outputs".into());
                    }
                }
                let (c, types) = abi::node::generate(api);
                fs::write(declarations, types).map_err(|e| e.to_string())?;
                c
            }
            "--wasm" => wasm::bindings(api),
            "--c" => abi::header(api),
            "--ts" => abi::typescript(api, &libname),
            _ => abi::python(api, &libname),
        };
        fs::write(out, text).map_err(|e| e.to_string())?;
        return Ok(0);
    }
    let target = if wasm { wasm::TARGET } else { TARGET };
    if action == "sdir" {
        print!("{}", module.dump());
        return Ok(0);
    }
    let image = if direct {
        native::phase("frontend", started);
        let start = std::time::Instant::now();
        match native::build(loader, objects, &module, workers, &tests) {
            Ok(image) => {
                plan.commit(loader, &module);
                native::phase("codegen", start);
                Some(image)
            }
            Err(reason) if strict => return Err(format!("strict native: {reason}")),
            Err(reason) => {
                native::trace(format_args!("fallback to LLVM: {reason}"));
                if loader.compact.is_empty()
                    && !plan.has_compact()
                    && !had_native_objects
                    && !pipeline
                {
                    // Every module holds full checked bodies and --fast already
                    // disabled pipeline passes; promote SDIR to SSA in place.
                    native::trace("fallback reused frontend");
                    loader.native_workers = None;
                    ssa::promote(&mut module);
                    direct = false;
                    fallback = Some(reason);
                    None
                } else {
                    native::trace("fallback restarted frontend");
                    drop(module);
                    drop(p);
                    drop(plan);
                    *loader = Loader::default();
                    return driver_inner(json, loader, None, Some(reason));
                }
            }
        }
    } else {
        None
    };
    let mut groups = if fast && !direct {
        plan.groups(loader, &module, workers, false)
    } else {
        vec![]
    };
    let mut literals = Vec::new();
    let edits = fast && !codegen::platform::needed(&module)
        && cached
        && !library
        && !module
            .values
            .iter()
            .any(|v| matches!(&v.kind,sdir::Kind::Call(n,_) if matches!(n.as_str(),"os_run"|"os_run_clean"|"os_run_service"|"os_crypto"|"os_ct_eq"|"os_transport")))
        && !module.functions.iter().any(|f| f.effects.asynchronous)
        && cfg!(all(target_os = "linux", target_endian = "little"));
    let (ir, events) = if direct {
        (String::new(), vec![])
    } else if !groups.is_empty() {
        (
            codegen::generate_modules(
                &module,
                &tests,
                rounds.map(test_runner::Mode::Bench),
                workers,
                &mut groups,
            ),
            vec![],
        )
    } else {
        codegen::generate(
            &module,
            target,
            &tests,
            rounds.map(test_runner::Mode::Bench),
            workers,
            exports.as_deref(),
            edits.then_some(&mut literals),
        )
    };
    let build = |out: &Path| {
        if let Some(image) = &image {
            return image.link(out);
        }
        if groups.is_empty() {
            compile(
                &ir,
                out,
                release,
                action == "asm",
                library,
                cached,
                fast.then_some(&literals),
            )
        } else {
            fast::modules(&ir, &groups, out, workers)
        }
    };
    match action.as_str() {
        "build" => {
            if wasm {
                wasm::build(&ir, &out, release)?;
            } else {
                build(&out)?;
            }
            if json {
                let bytes = fs::read(&out).map_err(|e| e.to_string())?;
                let backend = if wasm {
                    "wasm32"
                } else if image.is_some() {
                    "native"
                } else {
                    "llvm"
                };
                let profile = if fast {
                    "fast"
                } else if release {
                    "release"
                } else {
                    "debug"
                };
                println!(
                    r#"{{{},"ok":true,"backend":"{backend}","profile":"{profile}","fallback":{},"output":{},"bytes":{},"sha256":"{}"}}"#,
                    report::header("build"),
                    fallback.as_deref().map_or("null".into(), report::quote),
                    report::quote(&out.to_string_lossy()),
                    bytes.len(),
                    digest::sha256(&bytes)
                );
            }
        }
        "ir" => fs::write(out, ir).map_err(|e| e.to_string())?,
        "explain" if json => loader.explain(pipeline, workers, &events, &module),
        "explain" => {
            println!("{target}");
            if pipeline {
                println!("large scan worker limit {workers}");
            }
            for (at, msg) in events {
                if at < loader.sources.last().unwrap().offset {
                    println!("{}  {msg}", loader.loc(at).0);
                }
            }
        }
        "run" | "test" | "bench" => {
            let dir = env::temp_dir().join(format!("sdeep-{}", std::process::id()));
            fs::create_dir(&dir).map_err(|e| e.to_string())?;
            let exe = dir.join("main");
            let result = build(&exe).and_then(|()| {
                if suite {
                    return test_runner::run(&exe, &tests, json, rounds);
                }
                Command::new(&exe)
                    .args(inputs)
                    .status()
                    .map(|s| s.code().unwrap_or(1))
                    .map_err(|e| e.to_string())
            });
            let _ = fs::remove_file(exe);
            let _ = fs::remove_dir(dir);
            return result;
        }
        _ => build(&out)?,
    }
    Ok(0)
}
/// Shared entry point for the deep command and its superdeep alias.
pub fn run_cli() {
    if env::args_os().any(|arg| arg.to_str().is_none()) {
        eprintln!("deep: expected UTF-8 arguments");
        std::process::exit(1)
    }
    let json = matches!(
        env::args().nth(1).as_deref(),
        Some(
            "doctor"
                | "build"
                | "qa"
                | "bench"
                | "test"
                | "describe"
                | "explain"
                | "check"
                | "verify"
        )
    ) && env::args().skip(2).any(|s| s == "--json");
    let mut loader = Loader::default();
    if json
        && env::args().nth(1).as_deref() == Some("verify")
        && env::args().skip(2).any(|s| s == "--session")
    {
        // One complete project snapshot per input line. A broken edit must
        // not end the session, and no cached result reaches code generation.
        let mut session = bounds::Session::default();
        let mut input = std::io::stdin().lock();
        while matches!(input.skip_until(b'\n'), Ok(1..)) {
            if let Err(message) = driver(true, &mut Loader::default(), Some(&mut session)) {
                println!(
                    r#"{{"schema":1,"kind":"error","ok":false,"message":{}}}"#,
                    report::quote(&message)
                );
            }
        }
        return;
    }
    let result = driver(json, &mut loader, None);
    if json && env::args().nth(1).as_deref() == Some("check") {
        let src = env::args()
            .skip(2)
            .find(|s| !s.starts_with('-'))
            .unwrap_or_default();
        loader.check_report(
            if src.is_empty() {
                loader.sources.first().map_or(Path::new(&src), |s| &s.path)
            } else {
                Path::new(&src)
            },
            result.as_ref().err().map(String::as_str),
        );
        std::process::exit(i32::from(result.is_err()));
    }
    match result {
        Ok(code) => std::process::exit(code),
        Err(msg) => {
            if env::args().nth(1).as_deref() == Some("qa") {
                if json {
                    println!(
                        r#"{{"schema":1,"kind":"qa","ok":false,"status":"incomplete","message":{}}}"#,
                        report::quote(&msg)
                    );
                } else {
                    eprintln!("incomplete: {msg}");
                }
                std::process::exit(2)
            }
            if json && env::args().nth(1).as_deref() == Some("build") {
                println!(
                    r#"{{{},"ok":false,"message":{}}}"#,
                    report::header("build"),
                    report::quote(&msg)
                );
            } else if json {
                eprintln!(
                    r#"{{"schema":1,"kind":"error","ok":false,"message":{}}}"#,
                    report::quote(&msg)
                );
            } else {
                eprintln!("{msg}");
            }
            std::process::exit(1)
        }
    }
}
