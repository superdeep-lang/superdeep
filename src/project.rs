//! A deliberately small TOML subset. No parent search or implicit fetch.
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
};

const MANIFEST: &str = "superdeep.toml";
pub struct Project {
    pub entry: PathBuf,
    pub workers: usize,
    pub lib: bool,
    pub dependencies: BTreeMap<String, Dependency>,
}

#[derive(Debug)]
pub enum Dependency {
    Path(String),
    Git { url: String, rev: String },
}

// One inline table per dependency. Restrict names, quoted paths and pins
// rather than giving arbitrary TOML syntax to a shell or invoking a resolver.
fn dependency(name: &str, value: &str) -> Option<Dependency> {
    if name.is_empty()
        || name.len() > 64
        || name.as_bytes()[0].is_ascii_digit()
        || !name.bytes().all(|c| c == b'_' || c.is_ascii_alphanumeric())
    {
        return None;
    }
    let mut fields = BTreeMap::new();
    for pair in value.strip_prefix('{')?.strip_suffix('}')?.split(',') {
        let (key, text) = pair.split_once('=')?;
        let v = quoted(text.trim())?;
        if v.contains(['#', ',', '\\']) || fields.insert(key.trim(), v).is_some() {
            return None;
        }
    }
    if let Some(path) = fields.remove("path") {
        return (fields.is_empty() && Path::new(path).is_relative())
            .then(|| Dependency::Path(path.into()));
    }
    let url = fields.remove("git")?;
    let rev = fields.remove("rev")?;
    if !fields.is_empty() || rev.len() != 40 || !rev.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    if let Some(rest) = url.strip_prefix("https://") {
        if rest.split('/').next()?.is_empty()
            || rest.contains(['@', '?'])
            || rest.chars().any(char::is_whitespace)
        {
            return None;
        }
    } else if url.contains(':') || Path::new(url).is_absolute() {
        return None;
    }
    Some(Dependency::Git {
        url: url.into(),
        rev: rev.to_ascii_lowercase(),
    })
}

fn quoted(value: &str) -> Option<&str> {
    let quote = value.chars().next()?;
    if !matches!(quote, '"' | '\'') {
        return None;
    }
    let (s, tail) = value[1..].split_once(quote)?;
    if s.is_empty()
        || s.chars().any(char::is_control)
        || (quote == '"' && s.contains('\\'))
        || !(tail.trim().is_empty() || tail.trim_start().starts_with('#'))
    {
        return None;
    }
    Some(s)
}

pub fn load(root: &Path) -> Result<Project, String> {
    let input = crate::read_text(&root.join(MANIFEST), 65536)
        .map_err(|e| format!("expected a source file or {MANIFEST}: {e}"))?;
    parse(&input)
}
pub fn parse(input: &str) -> Result<Project, String> {
    let mut result = Project {
        entry: "main.sd".into(),
        workers: 10,
        lib: false,
        dependencies: BTreeMap::new(),
    };
    let mut seen = HashSet::new();
    let mut section = false;
    let mut deps = false;
    for (index, raw) in input.lines().enumerate() {
        let line = raw.split('#').next().unwrap().trim();
        if line.is_empty() {
            continue;
        }
        let invalid = || {
            format!(
                "{MANIFEST}:{}: invalid or duplicate project setting",
                index + 1
            )
        };
        if line == "[dependencies]" && !deps {
            deps = true;
            continue;
        }
        if line == "[project]" && seen.is_empty() && !section && !deps {
            section = true;
            continue;
        }
        let (key, value) = raw.split_once('=').ok_or_else(invalid)?;
        let key = key.trim();
        let value = value.trim();
        if deps {
            let entry =
                dependency(key, value.split('#').next().unwrap().trim()).ok_or_else(invalid)?;
            if result.dependencies.len() >= 32
                || result.dependencies.insert(key.into(), entry).is_some()
            {
                return Err(invalid());
            }
            continue;
        }
        if !seen.insert(key) {
            return Err(invalid());
        }
        let scalar = value.split('#').next().unwrap().trim();
        match key {
            "name" => {
                quoted(value).ok_or_else(invalid)?;
            }
            "entry" => {
                let path = Path::new(quoted(value).ok_or_else(invalid)?);
                if path.is_absolute() || path.extension().is_none_or(|x| x != "sd") {
                    return Err(invalid());
                }
                result.entry = path.into();
            }
            "workers" => {
                result.workers = scalar
                    .parse()
                    .ok()
                    .filter(|n| (1..=32).contains(n))
                    .ok_or_else(|| {
                        format!(
                            "{MANIFEST}:{}: expected workers from 1 through 32",
                            index + 1
                        )
                    })?
            }
            "lib" => result.lib = scalar.parse().map_err(|_| invalid())?,
            _ => return Err(format!("{MANIFEST}:{}: unknown setting '{key}'", index + 1)),
        }
    }
    Ok(result)
}

pub fn init(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let root = dir.canonicalize().map_err(|e| e.to_string())?;
    let name: String = root
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("app")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let manifest = root.join(MANIFEST);
    let entry = root.join("main.sd");
    let create = |p: &Path| fs::File::create_new(p).map_err(|e| format!("{}: {e}", p.display()));
    let mut file = create(&manifest)?;
    let result = (|| {
        writeln!(
            file,
            "[project]\nname = \"{name}\"\nentry = \"main.sd\"\nworkers = 10\nlib = false"
        )
        .map_err(|e| e.to_string())?;
        let mut main = create(&entry)?;
        if let Err(e) = main.write_all(b"fn main() {\n    println(\"Hello, world!\")\n}\n\nfn test_example() {\n    assert(1 + 1 == 2)\n}\n") {
            let _ = fs::remove_file(&entry);
            return Err(e.to_string());
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&manifest);
    }
    result
}
