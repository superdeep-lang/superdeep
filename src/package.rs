//! A pinned graph of source-only libraries. Fetch is the only online action.
//! Check lock contents against the same bytes that the compiler will parse.
use crate::{
    digest::sha256,
    project::{self, Dependency},
    read_text, SOURCE_LIMIT,
};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

type Files = BTreeMap<PathBuf, String>;
pub struct Package {
    pub root: PathBuf,
    pub files: Files,
    pub dependencies: std::collections::BTreeSet<String>,
}
pub type Packages = BTreeMap<String, Package>;

fn io(e: std::io::Error) -> String {
    e.to_string()
}

fn relative(path: &Path) -> Result<&str, String> {
    let name = path.to_str().ok_or("non-UTF-8 package path")?;
    if name.len() > 1024
        || name.contains('\\')
        || name.chars().any(char::is_control)
        || name
            .split('/')
            .any(|part| part.is_empty() || part.starts_with('.'))
        || name.split('/').count() > 32
    {
        return Err(format!("invalid package path {name:?}"));
    }
    Ok(name)
}

struct Budget {
    entries: usize,
    bytes: usize,
}
impl Budget {
    fn entry(&mut self) -> Result<(), String> {
        self.entries = self
            .entries
            .checked_sub(1)
            .ok_or("package entry limit exceeded")?;
        Ok(())
    }
    fn source(&mut self, n: usize) -> Result<(), String> {
        self.bytes = self
            .bytes
            .checked_sub(n)
            .ok_or("package size limit exceeded")?;
        Ok(())
    }
}

fn directory(
    root: &Path,
    sub: &Path,
    files: &mut Files,
    budget: &mut Budget,
) -> Result<(), String> {
    for entry in fs::read_dir(root.join(sub)).map_err(io)? {
        budget.entry()?;
        let entry = entry.map_err(io)?;
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let rel = sub.join(&name);
        let ty = entry.file_type().map_err(io)?;
        if ty.is_symlink() {
            return Err(format!("package symlink rejected: {}", rel.display()));
        }
        if ty.is_dir() {
            relative(&rel)?;
            directory(root, &rel, files, budget)?;
        } else if name == "superdeep.toml" || rel.extension().is_some_and(|x| x == "sd") {
            relative(&rel)?;
            let text = read_text(
                &entry.path(),
                if name == "superdeep.toml" {
                    65536
                } else {
                    SOURCE_LIMIT
                },
            )?;
            budget.source(text.len())?;
            files.insert(rel, text);
        }
    }
    Ok(())
}

fn identity(files: &Files) -> Result<String, String> {
    if !files.contains_key(Path::new("lib.sd")) {
        return Err("package requires lib.sd".into());
    }
    let mut entries = String::new();
    for (rel, text) in files {
        entries.push_str(&format!(
            "{}\t{}\n",
            relative(rel)?,
            sha256(text.as_bytes())
        ));
    }
    Ok(sha256(entries.as_bytes()))
}

fn cache(root: &Path, url: &str, rev: &str) -> PathBuf {
    root.join("build/sdeep")
        .join(sha256(format!("{url}\n{rev}").as_bytes()))
}

fn require_dir(dir: &Path) -> Result<(), String> {
    if !dir.symlink_metadata().map_err(io)?.is_dir() {
        return Err(format!("invalid package cache directory {}", dir.display()));
    }
    Ok(())
}

fn git(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir)
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args([
            "--no-replace-objects",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "fetch.fsckObjects=true",
        ]);
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        cmd.env_remove(key);
    }
    cmd
}

fn output(cmd: &mut Command, max: usize) -> Result<Vec<u8>, String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(io)?;
    let mut data = Vec::new();
    let result = child
        .stdout
        .take()
        .unwrap()
        .take(max as u64 + 1)
        .read_to_end(&mut data);
    if data.len() > max || result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait().map_err(io)?;
    result.map_err(io)?;
    if data.len() > max {
        return Err("git object exceeds package limit".into());
    }
    if !status.success() {
        return Err("Git dependency command failed".into());
    }
    Ok(data)
}

// Read blobs directly. No checkout, filters, submodules or repository scripts.
fn committed(repo: &Path, rev: &str) -> Result<Files, String> {
    require_dir(repo)?;
    if output(git(repo).args(["cat-file", "-t", rev]), 32)? != b"commit\n" {
        return Err("expected a pinned commit".into());
    }
    let tree = output(
        git(repo).args(["ls-tree", "-rz", "--full-tree", rev]),
        1 << 20,
    )?;
    let mut files = Files::new();
    let mut budget = Budget {
        entries: 4096,
        bytes: 32 << 20,
    };
    for item in tree.split(|b| *b == 0).filter(|x| !x.is_empty()) {
        budget.entry()?;
        let (info, name) = std::str::from_utf8(item)
            .map_err(|_| "invalid Git filename")?
            .split_once('\t')
            .ok_or("invalid Git tree")?;
        let mut meta = info.split_whitespace();
        if !matches!(meta.next(), Some("100644" | "100755")) || meta.next() != Some("blob") {
            return Err("package symlinks and submodules are unsupported".into());
        }
        let manifest = Path::new(name)
            .file_name()
            .is_some_and(|f| f == "superdeep.toml");
        if !manifest && !name.ends_with(".sd") {
            continue;
        }
        let path = Path::new(name);
        relative(path)?;
        let bytes = output(
            git(repo).args(["cat-file", "blob", meta.next().ok_or("missing object id")?]),
            if manifest { 65536 } else { SOURCE_LIMIT },
        )?;
        budget.source(bytes.len())?;
        files.insert(
            path.into(),
            String::from_utf8(bytes).map_err(|_| "invalid UTF-8 package source")?,
        );
    }
    identity(&files)?;
    Ok(files)
}

fn fetch(root: &Path, url: &str, rev: &str) -> Result<(), String> {
    let dest = cache(root, url, rev);
    for dir in [root.join("build"), root.join("build/sdeep")] {
        if !dir.exists() {
            fs::create_dir(&dir).map_err(io)?;
        }
        require_dir(&dir)?;
    }
    if dest.exists() {
        require_dir(&dest)?;
        return check_cache(&dest, rev);
    }
    let temp = dest.with_file_name(format!(".fetch-{}", std::process::id()));
    fs::create_dir(&temp).map_err(io)?;
    let result = (|| {
        let repo = temp.join("objects.git");
        output(
            git(&temp).args([
                "init",
                "--quiet",
                "--bare",
                "--object-format=sha1",
                "--template=",
                "objects.git",
            ]),
            4096,
        )?;
        let (protocol, remote) = if url.starts_with("https://") {
            ("https", url.to_owned())
        } else {
            (
                "file",
                root.join(url)
                    .canonicalize()
                    .map_err(io)?
                    .to_str()
                    .ok_or("invalid Git path")?
                    .to_owned(),
            )
        };
        output(
            git(&repo).env("GIT_ALLOW_PROTOCOL", protocol).args([
                "fetch",
                "--quiet",
                "--no-tags",
                "--depth=1",
                "--no-recurse-submodules",
                "--",
                &remote,
                &format!("{rev}:refs/heads/pin"),
            ]),
            4096,
        )?;
        for (rel, text) in committed(&repo, rev)? {
            let file = temp.join("src").join(rel);
            fs::create_dir_all(file.parent().unwrap()).map_err(io)?;
            fs::File::create_new(file)
                .map_err(io)?
                .write_all(text.as_bytes())
                .map_err(io)?;
        }
        fs::rename(&temp, &dest).map_err(io)
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(temp);
    }
    result
}

fn check_cache(dir: &Path, rev: &str) -> Result<(), String> {
    require_dir(&dir.join("src"))?;
    let mut files = Files::new();
    directory(
        &dir.join("src"),
        Path::new(""),
        &mut files,
        &mut Budget {
            entries: 4096,
            bytes: 32 << 20,
        },
    )?;
    if files != committed(&dir.join("objects.git"), rev)? {
        return Err("modified Git package cache".into());
    }
    Ok(())
}

// Resolve relative paths against the declaring manifest, keeping portable
// paths in the lock even when a Git remote has gone away.
fn join(base: &str, path: &str) -> Result<String, String> {
    let mut parts = Vec::new();
    for part in base.split('/').chain(path.split('/')) {
        match part {
            "" | "." => (),
            ".." if parts.last().is_some_and(|s| *s != "..") => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    let result = if parts.is_empty() {
        ".".into()
    } else {
        parts.join("/")
    };
    if result.len() > 1024 {
        return Err("package path too long".into());
    }
    Ok(result)
}

#[derive(Clone, PartialEq, Eq)]
enum Source {
    Path(String),
    Git {
        url: String,
        rev: String,
        sub: String,
    },
}

impl Source {
    fn child(&self, dep: &Dependency) -> Result<Source, String> {
        match dep {
            Dependency::Path(path) => match self {
                Self::Path(base) => Ok(Self::Path(join(base, path)?)),
                Self::Git { url, rev, sub } => {
                    let sub = join(sub, path)?;
                    if Path::new(&sub).starts_with("..") {
                        return Err("path escapes pinned Git tree".into());
                    }
                    Ok(Self::Git {
                        url: url.clone(),
                        rev: rev.clone(),
                        sub,
                    })
                }
            },
            Dependency::Git { url, rev } => {
                let url = if url.starts_with("https://") {
                    url.clone()
                } else {
                    match self {
                        Self::Path(base) => join(base, url)?,
                        Self::Git { url: parent, .. } => {
                            if let Some(remote) = parent.strip_prefix("https://") {
                                let (host, repo) = remote.split_once('/').unwrap_or((remote, ""));
                                let path = join(repo, url)?;
                                if Path::new(&path).starts_with("..") {
                                    return Err("invalid relative Git URL".into());
                                }
                                format!("https://{host}/{path}")
                            } else {
                                join(parent, url)?
                            }
                        }
                    }
                };
                Ok(Self::Git {
                    url,
                    rev: rev.clone(),
                    sub: ".".into(),
                })
            }
        }
    }
}

#[derive(PartialEq, Eq)]
enum Action {
    Fetch,
    Lock,
    Offline,
}

struct Graph<'a> {
    root: &'a Path,
    action: Action,
    budget: Budget,
    pins: BTreeMap<String, String>,
    sources: BTreeMap<String, Source>,
    stack: Vec<String>,
    packages: Packages,
    rows: BTreeMap<String, String>,
}
impl Graph<'_> {
    fn visit(&mut self, name: &str, source: Source) -> Result<(), String> {
        if self.stack.iter().any(|s| self.sources[s] == source) {
            return Err(format!(
                "dependency cycle: {} -> {name}",
                self.stack.join(" -> ")
            ));
        }
        if let Some(previous) = self.sources.get(name) {
            if previous != &source {
                return Err(format!(
                    "conflicting sources or pinned revisions for package {name}"
                ));
            }
            return Ok(());
        }
        if self.stack.len() >= 64 || self.sources.len() >= 256 {
            return Err("package graph limit exceeded".into());
        }
        let (dir, label) = match &source {
            Source::Path(path) => (self.root.join(path), format!("path\t{path}")),
            Source::Git { url, rev, sub } => {
                if let Some(old) = self.pins.insert(url.clone(), rev.clone()) {
                    if old != *rev {
                        return Err(format!(
                            "conflicting pinned revisions for {url}: {old} and {rev}"
                        ));
                    }
                }
                if self.action == Action::Fetch {
                    fetch(self.root, url, rev)?;
                }
                let cache = cache(self.root, url, rev);
                if !cache.is_dir() {
                    return Err(format!("missing pinned Git package {name}, run deep fetch"));
                }
                require_dir(&self.root.join("build"))?;
                require_dir(&self.root.join("build/sdeep"))?;
                require_dir(&cache)?;
                let dir = cache.join("src");
                if sub == "." {
                    (dir, format!("git\t{url}\t{rev}"))
                } else {
                    // A Git subtree can only be reached via its verified parent.
                    (dir.join(sub), format!("git-subdir\t{url}\t{rev}\t{sub}"))
                }
            }
        };
        if !dir.symlink_metadata().map_err(io)?.is_dir() {
            return Err(format!("invalid package directory {name}"));
        }
        let dir = dir.canonicalize().map_err(io)?;
        if dir == self.root {
            return Err(format!("dependency cycle through project root at {name}"));
        }
        let mut files = Files::new();
        directory(&dir, Path::new(""), &mut files, &mut self.budget)?;
        if let Source::Git { rev, sub, .. } = &source {
            if self.action == Action::Lock
                && sub == "."
                && files != committed(&dir.parent().unwrap().join("objects.git"), rev)?
            {
                return Err(format!("modified Git package cache for {name}"));
            }
        }
        let hash = identity(&files)?;
        let deps = files
            .get(Path::new("superdeep.toml"))
            .map(|s| project::parse(s))
            .transpose()
            .map_err(|e| format!("package {name}: {e}"))?
            .map(|p| p.dependencies)
            .unwrap_or_default();
        self.rows
            .insert(name.into(), format!("{name}\t{label}\t{hash}\n"));
        self.sources.insert(name.into(), source.clone());
        self.stack.push(name.into());
        for (alias, dep) in &deps {
            self.visit(alias, source.child(dep)?)?;
        }
        self.stack.pop();
        self.packages.insert(
            name.into(),
            Package {
                root: dir,
                files,
                dependencies: deps.into_keys().collect(),
            },
        );
        Ok(())
    }
}

fn snapshot(
    root: &Path,
    project: &project::Project,
    action: Action,
) -> Result<(Packages, String), String> {
    let mut graph = Graph {
        root,
        action,
        budget: Budget {
            entries: 4096,
            bytes: 32 << 20,
        },
        pins: BTreeMap::new(),
        sources: BTreeMap::new(),
        stack: Vec::new(),
        packages: Packages::new(),
        rows: BTreeMap::new(),
    };
    let base = Source::Path(".".into());
    for (name, dep) in &project.dependencies {
        graph.visit(name, base.child(dep)?)?;
    }
    let mut lock = String::from("sdeep-lock-v1\n");
    lock.extend(graph.rows.into_values());
    if lock.len() > 1 << 20 {
        return Err("lock size limit exceeded".into());
    }
    Ok((graph.packages, lock))
}

pub fn locked(root: &Path, project: &project::Project) -> Result<(Packages, String), String> {
    let actual =
        read_text(&root.join("sdeep.lock"), 1 << 20).map_err(|e| format!("{e}, run deep lock"))?;
    let (packages, expected) = snapshot(root, project, Action::Offline)?;
    if expected != actual {
        return Err(
            "sdeep.lock mismatch, review dependency changes before running deep lock".into(),
        );
    }
    Ok((packages, sha256(actual.as_bytes())))
}

pub fn command(action: &str) -> Result<i32, String> {
    let root = std::env::current_dir().map_err(io)?;
    let project = project::load(&root)?;
    if action == "fetch" {
        snapshot(&root, &project, Action::Fetch)?;
        return Ok(0);
    }
    let (packages, data) = snapshot(&root, &project, Action::Lock)?;
    let path = root.join("sdeep.lock");
    if let Ok(meta) = path.symlink_metadata() {
        if !meta.is_file() || !read_text(&path, 1 << 20)?.starts_with("sdeep-lock-v1\n") {
            return Err("refusing to overwrite an unrelated file at sdeep.lock".into());
        }
    }
    let temp = root.join(format!(".sdeep-lock-{}", std::process::id()));
    let mut file = fs::File::create_new(&temp).map_err(io)?;
    let result = file
        .write_all(data.as_bytes())
        .and_then(|_| file.sync_all())
        .and_then(|_| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result.map_err(io)?;
    println!("locked {} dependencies", packages.len());
    Ok(0)
}
