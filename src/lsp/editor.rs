//! Completion is based on the current buffer, even while a member expression
//! is unfinished. Quick fixes only consume server-owned, current diagnostics.
use super::*;
use crate::Loader;

fn identifier(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}
fn items(l: &Loader, text: &str, at: usize) -> BTreeMap<String, u8> {
    let mut result = BTreeMap::new();
    let prefix = &text[..at];
    let qualifier = prefix
        .trim_end_matches(identifier)
        .strip_suffix('.')
        .map(|s| s.rsplit(|c| !identifier(c)).next().unwrap_or(""));
    if qualifier == Some("std") || prefix.trim() == "import" {
        for &(name, _) in crate::STANDARD_MODULES {
            result.insert(
                if qualifier.is_some() {
                    name.into()
                } else {
                    format!("std.{name}")
                },
                9,
            );
        }
        return result;
    }
    let Some(root) = l.modules.first() else {
        return result;
    };
    // Record lexical bindings only inside unclosed blocks. The type can
    // be explicit, inferred from a constructor, or a parameter declaration.
    let tokens = syntax::tokens(prefix).unwrap_or_default();
    let mut locals = BTreeMap::new();
    let mut blocks = vec![];
    let mut enclosing = None;
    for (j, &(pos, word)) in tokens.iter().enumerate() {
        let get = |n: usize| tokens.get(j + n).map_or("", |p| p.1);
        match word {
            "{" => {
                blocks.push(locals.clone());
                if let Some(f) = root
                    .program
                    .functions
                    .iter()
                    .filter(|f| f.at < pos)
                    .max_by_key(|f| f.at)
                {
                    if enclosing != Some(f.at) {
                        enclosing = Some(f.at);
                        for p in &f.params {
                            locals.insert(p.name.clone(), p.ty.to_string());
                        }
                    }
                }
            }
            "}" => {
                locals = blocks.pop().unwrap_or_default();
            }
            "let" | "var" | "for" if !get(1).is_empty() && !blocks.is_empty() => {
                let mut ty = get(3).to_string();
                if get(4) == "." {
                    ty += &format!(".{}", get(5));
                }
                if let Some(prev) = locals.get(&ty) {
                    ty = prev.clone()
                }
                locals.insert(get(1).to_string(), ty);
            }
            _ => (),
        }
    }
    let mut owner = None;
    let mut unit = 0;
    if let Some(q) = qualifier {
        if let Some(t) = locals.get(q) {
            let name = t.trim_start_matches("dyn ").split('[').next().unwrap();
            if let Some((module, ty)) = name.split_once('.') {
                let Some(id) = root.imports.get(module) else {
                    return result;
                };
                unit = *id;
                owner = Some(ty);
            } else {
                owner = Some(name)
            }
        } else if let Some(id) = root.imports.get(q) {
            unit = *id
        } else {
            owner = Some(q)
        }
    } else {
        for n in locals.keys() {
            result.insert(n.clone(), 6);
        }
        for n in root.imports.keys() {
            result.insert(n.clone(), 9);
        }
        result.insert("std".into(), 9);
    }
    let p = &l.modules[unit].program;
    for r in &p.types {
        if unit > 0 && !r.public {
            continue;
        }
        if let Some(t) = owner {
            if t == r.name {
                for (field, _) in &r.fields {
                    result.insert(field.clone(), if r.is_enum { 20 } else { 5 });
                }
            }
        } else {
            result.insert(r.name.clone(), if r.is_enum { 13 } else { 22 });
        }
    }
    for tr in &p.traits {
        if unit > 0 && !tr.public {
            continue;
        }
        if owner == Some(&tr.name) {
            for f in &tr.methods {
                if let Some((_, n)) = f.method() {
                    result.insert(n.into(), 2);
                }
            }
        } else if owner.is_none() {
            result.insert(tr.name.clone(), 8);
        }
    }
    for f in &p.functions {
        if unit > 0 && !f.public {
            continue;
        }
        match f.method() {
            Some((t, n)) if owner == Some(t) => {
                result.insert(n.into(), 2);
            }
            None if owner.is_none() && !f.name.contains('$') => {
                result.insert(f.name.clone(), 3);
            }
            _ => (),
        }
    }
    result
}
impl Server {
    pub(super) fn completion(&self, path: &Path, d: &Document, at: usize) -> String {
        let mut scratch = Loader::default();
        let mut l = &d.snapshot.loader;
        if l.modules.is_empty() && d.text[..at].ends_with('.') {
            // Never publish the stand-in, its symbols or its diagnostics.
            scratch.overlays = self
                .open
                .iter()
                .map(|(p, doc)| (p.clone(), doc.text.clone()))
                .collect();
            let mut text = d.text.clone();
            text.insert_str(at, "completion");
            scratch.overlays.insert(path.to_owned(), text);
            let _ = scratch.project(path);
            l = &scratch;
        }
        let list = items(l, &d.text, at)
            .into_iter()
            .map(|(label, kind)| format!(r#"{{"label":{},"kind":{kind}}}"#, quote(&label)))
            .collect::<Vec<_>>();
        format!("[{}]", list.join(","))
    }
}

fn near(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() > b.len() {
        return near(
            std::str::from_utf8(b).unwrap(),
            std::str::from_utf8(a).unwrap(),
        );
    }
    let i = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    if a.len() + 1 == b.len() {
        return a[i..] == b[i + 1..];
    }
    a.len() == b.len()
        && i < a.len()
        && (a[i + 1..] == b[i + 1..]
            || i + 1 < a.len() && a[i] == b[i + 1] && a[i + 1] == b[i] && a[i + 2..] == b[i + 2..])
}
fn span(text: &str, v: &Value) -> Option<(usize, usize)> {
    Some((offset(text, v.get("start")?)?, offset(text, v.get("end")?)?))
}
pub(super) fn actions(d: &Document, params: &Value) -> Reply {
    let l = &d.snapshot.loader;
    let text = &d.text;
    let Some(src) = l.sources.first() else {
        return Ok("[]".into());
    };
    let (begin, end) = span(text, params.get("range").ok_or(INVALID)?).ok_or(INVALID)?;
    let mut actions = vec![];
    let mut push = |a, b, replacement: String, title: String| {
        actions.push(format!(r#"{{"title":{},"kind":"quickfix","edit":{{"changes":{{{}:[{{"range":{},"newText":{}}}]}}}}}}"#,quote(&title),quote(&d.uri),range(text,a,b),quote(&replacement)));
    };
    for raw in d.snapshot.diagnostics.get(&src.path).into_iter().flatten() {
        let Some(diag) = json::parse(raw) else {
            continue;
        };
        let Some((a, b)) = diag.get("range").and_then(|v| span(text, v)) else {
            continue;
        };
        if b < begin || end < a {
            continue;
        }
        let word = &text[a..b];
        let msg = diag.text("message").unwrap_or("");
        if msg.contains("use move(local)") && items(l, text, a).get(word) == Some(&6) {
            push(
                a,
                b,
                format!("move({word})"),
                format!("Move {word} into the new owner"),
            );
        } else if msg.starts_with("unknown ") && msg.contains(&format!("'{word}'")) {
            for candidate in items(l, text, a).keys().filter(|n| near(word, n)).take(3) {
                push(
                    a,
                    b,
                    candidate.clone(),
                    format!("Change {word} to {candidate}"),
                );
            }
        } else if diag.text("code") == Some("bounds") {
            let Some((i, s)) = msg
                .lines()
                .next()
                .and_then(|line| line.split_once(": 0 <= "))
                .and_then(|(_, v)| v.strip_suffix(')'))
                .and_then(|v| v.split_once(" < len("))
            else {
                continue;
            };
            let Some(f) = l.modules.first().and_then(|u| {
                u.program
                    .functions
                    .iter()
                    .filter(|f| f.at < a)
                    .max_by_key(|f| f.at)
            }) else {
                continue;
            };
            if f.implements.is_some()
                || ![i, s]
                    .iter()
                    .all(|n| f.params.iter().any(|p| p.name == *n && !p.exclusive))
            {
                continue;
            }
            if let Some(brace) = text[f.at..a].find('{') {
                let pos = f.at + brace;
                let guard = format!("requires(0 <= {i} and {i} < len({s})) ");
                if !text[f.at..pos].contains(guard.trim()) {
                    push(
                        pos,
                        pos,
                        guard,
                        "Require an in-bounds index from callers".into(),
                    )
                }
            }
        }
    }
    Ok(format!("[{}]", actions.join(",")))
}
