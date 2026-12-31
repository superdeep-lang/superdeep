//! Conservative, file-granularity dependency fingerprints. The coordinator
//! audits suggestions against a full execution, never reuses a verdict.
use super::*;
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Impact {
    pub tree: String,
    pub lock: String,
    pub contracts: String,
    pub rules: Vec<String>,
    pub cases: HashMap<String, String>,
}

fn hash(text: &str) -> String {
    digest::sha256(text.as_bytes())
}

// Use lexer boundaries, not textual searches for '}' in strings/comments.
// Fall back to the file hash for generated or ambiguous declarations.
fn declaration(src: &Source, at: usize, tokens: &[(usize, &str)]) -> String {
    let start = at - src.offset;
    let mut depth = 0;
    for &(pos, t) in &tokens[tokens.partition_point(|(pos, _)| *pos < start)..] {
        match t {
            "{" => depth += 1,
            "}" if depth == 1 => return hash(&src.text[start..=pos]),
            "}" => depth -= 1,
            _ => (),
        }
    }
    hash(&src.text)
}

fn external(n: &str) -> bool {
    n.starts_with("$extern$")
        || n.starts_with("os_")
        || n.starts_with("$serve$")
        || n.starts_with("$par$")
        || matches!(
            n,
            "$cell"
                | "$start"
                | "$pull"
                | "arg"
                | "arg_count"
                | "open_read"
                | "read_all"
                | "read_chunk"
                | "read_at"
                | "file_size"
                | "write"
                | "close"
                | "print"
                | "println"
                | "flush"
                | "worker_count"
                | "async_join"
                | "cancel_children"
        )
}

pub(super) fn analyze(loader: &Loader, m: &sdir::Module, names: &[&str]) -> Result<Impact, String> {
    let base = loader.sources[0].path.parent().unwrap();
    let mut files = Vec::new();
    let mut rules = BTreeSet::new();
    let mut declarations = HashMap::new();
    for (src, unit) in loader.sources.iter().zip(&loader.modules) {
        // A sibling module imported via ../ must keep its identity when
        // replay moves the project into a private source snapshot.
        let mut path = PathBuf::new();
        if src.path.is_absolute() {
            for parent in base.ancestors() {
                if let Ok(child) = src.path.strip_prefix(parent) {
                    path.push(child);
                    break;
                }
                path.push("..");
            }
        } else {
            path.push(&src.path);
        }
        let key = format!("{path:?}");
        files.push(format!("{key}={}", hash(&src.text)));
        if !src.path.is_absolute() {
            continue;
        }
        let tokens = syntax::tokens(&src.text).map_err(|e| loader.report(e))?;
        for f in unit
            .program
            .functions
            .iter()
            .chain(unit.program.traits.iter().flat_map(|tr| &tr.methods))
        {
            if !f.requires.is_empty() || !f.ensures.is_empty() || f.verified {
                let pre = f.requires.iter().map(contracts::text).collect::<Vec<_>>();
                let post = f.ensures.iter().map(contracts::text).collect::<Vec<_>>();
                rules.insert(format!(
                    "{key} {} {:?} {} {pre:?} {post:?}",
                    f.name, f.effects, f.verified
                ));
            }
            if f.name.starts_with("test_")
                || f.name == "main"
                || f.name.ends_with("$holds")
                || f.name.ends_with("$violation")
            {
                declarations.insert(f.at, declaration(src, f.at, &tokens));
            }
        }
        for ty in &unit.program.types {
            for invariant in &ty.invariants {
                rules.insert(format!(
                    "{key} {} invariant {}",
                    ty.name,
                    contracts::text(invariant)
                ));
            }
        }
    }
    let mut out = Impact {
        tree: hash(&format!("{files:?}")),
        lock: loader.lock_hash.clone().unwrap_or_default(),
        contracts: hash(&format!("{rules:?}")),
        rules: rules.into_iter().collect(),
        ..Default::default()
    };
    let ids: HashMap<_, _> = m
        .functions
        .iter()
        .enumerate()
        .map(|(i, f)| (f.name, i))
        .collect();
    for &name in names {
        let entry = ids[name];
        let mut stack = vec![entry];
        let mut seen = HashSet::new();
        let mut deps = BTreeSet::new();
        let mut identity = BTreeSet::new();
        let mut host = BTreeSet::new();
        while let Some(i) = stack.pop() {
            if !seen.insert(i) {
                continue;
            }
            let f = &m.functions[i];
            let unit = loader.sources.partition_point(|src| src.offset <= f.at) - 1;
            deps.insert(&files[unit]);
            if let Some(d) = declarations.get(&f.at) {
                identity.insert(d);
            }
            if f.effects.asynchronous {
                host.insert(format!("{} async scheduling", loader.loc(f.at).0));
            }
            for v in &m.values[f.first..f.end] {
                if let sdir::Kind::Call(n, _) = &v.kind {
                    let callee = n
                        .strip_prefix("$par$")
                        .or_else(|| n.strip_prefix("$serve$"))
                        .unwrap_or(n);
                    if let Some(&j) = ids.get(callee) {
                        stack.push(j);
                    }
                    if external(n) {
                        host.insert(format!("{} {n}", loader.loc(v.at).0));
                    }
                }
            }
        }
        let dependency = hash(&format!("{deps:?}"));
        let rule = hash(&format!("{identity:?}"));
        out.cases.insert(
            name.to_owned(),
            format!(
                r#""dependency":"{dependency}","identity":"{rule}","uncontrolled":{}"#,
                quote(&host.into_iter().collect::<Vec<_>>().join(", "))
            ),
        );
    }
    Ok(out)
}
