//! Navigation uses the parsed declarations and the concrete call sites
//! recorded by SDIR. Preserve source spelling even for a specialized method.
use super::*;
use crate::{check, modules, report, sdir, syntax, Loader, Source};
use std::collections::HashMap;

#[derive(Clone)]
struct Symbol {
    start: usize,
    end: usize,
    name_at: usize,
    name_len: usize,
    name: String,
    kind: u8,
    signature: String,
    owner: Option<String>,
}

#[derive(Default)]
pub(super) struct Snapshot {
    pub(super) loader: Loader,
    symbols: Vec<Symbol>,
    bindings: Vec<(usize, bool, Symbol)>,
    // A generic declaration can have multiple concrete instances.
    verified: HashMap<usize, bool>,
    targets: HashMap<usize, Vec<(usize, String)>>,
    calls: HashMap<usize, Vec<usize>>,
    pub diagnostics: HashMap<PathBuf, Vec<String>>,
    pub reused: usize,
}

impl Snapshot {
    pub fn depends_on(&self, path: &Path) -> bool {
        self.loader.seen.contains_key(path) || self.loader.owners.contains_key(path)
    }

    pub fn analyze(
        path: &Path,
        overlays: HashMap<PathBuf, String>,
        session: &mut bounds::Session,
        old: &Self,
    ) -> Self {
        let mut s = Self::default();
        s.loader.incremental = true;
        s.loader.quick = true;
        // A shared surface from a CLI check cannot attest to editor warnings.
        // Only reuse units checked by this root with a clean diagnostic set.
        s.loader.editor_keys = Some(if old.diagnostics.is_empty() {
            old.loader.graph_keys.clone()
        } else {
            vec![]
        });
        s.loader.overlays = overlays;
        let loaded = s.loader.project(path);
        s.loader.overlays.clear();
        s.loader.packages.clear();
        for (id, (unit, src)) in s.loader.modules.iter().zip(&s.loader.sources).enumerate() {
            if loaded.is_ok() && s.loader.compact.contains_key(&id) {
                if let Some(sites) = old.targets.get(&id) {
                    s.targets.insert(id, sites.clone());
                }
                if id != 0 {
                    let base = old.loader.sources[id].offset;
                    let i = old.symbols.partition_point(|v| v.start < base);
                    for sym in old.symbols[i..]
                        .iter()
                        .take_while(|v| v.start <= base + src.text.len())
                    {
                        let mut v = sym.clone();
                        v.start = v.start - base + src.offset;
                        v.end = v.end - base + src.offset;
                        v.name_at = v.name_at - base + src.offset;
                        s.symbols.push(v)
                    }
                    continue;
                }
            }
            let p = &unit.program;
            let tokens = syntax::tokens(&src.text).unwrap_or_default();
            let mut add =
                |start: usize, name: &str, kind: u8, owner: Option<&str>, limit: Option<usize>| {
                    let i = tokens.partition_point(|&(at, _)| at + src.offset < start);
                    let Some(pos) = tokens[i..].iter().position(|t| t.1 == name) else {
                        return;
                    };
                    let name_at = tokens[i + pos].0 + src.offset;
                    let mut end = limit.unwrap_or(src.offset + src.text.len());
                    let mut signature_end = end;
                    let mut depth = 0;
                    for &(at, t) in &tokens[i + pos..] {
                        let at = at + src.offset;
                        if at >= end {
                            break;
                        }
                        if t == ";" && depth == 0 {
                            end = at + 1;
                            signature_end = at;
                            break;
                        }
                        if t == "{" {
                            if depth == 0 {
                                signature_end = at
                            }
                            depth += 1;
                        } else if t == "}" {
                            if depth == 0 {
                                end = at;
                                signature_end = at;
                                break;
                            }
                            depth -= 1;
                            if depth == 0 {
                                end = at + 1;
                                break;
                            }
                        }
                    }
                    let signature = if matches!(kind, 6 | 12) {
                        src.text[start - src.offset..signature_end - src.offset]
                            .trim()
                            .trim_end_matches(';')
                            .into()
                    } else {
                        src.text[start - src.offset..end - src.offset].trim().into()
                    };
                    s.symbols.push(Symbol {
                        start,
                        end,
                        name_at,
                        name_len: name.len(),
                        name: name.into(),
                        kind,
                        owner: owner.map(str::to_owned),
                        signature,
                    });
                };
            for r in &p.types {
                add(r.at, &r.name, if r.is_enum { 10 } else { 23 }, None, None);
            }
            for tr in &p.traits {
                add(tr.at, &tr.name, 11, None, None);
                for (j, f) in tr.methods.iter().enumerate() {
                    if let Some((_, name)) = f.method() {
                        add(
                            f.at,
                            name,
                            6,
                            Some(&tr.name),
                            tr.methods.get(j + 1).map(|f| f.at),
                        );
                    }
                }
            }
            let mut derived = vec![];
            for f in &p.functions {
                // The compiler copies inherited bodies into each impl. A
                // single symbol at the original trait declaration suffices.
                if !(src.offset..=src.offset + src.text.len()).contains(&f.at)
                    || (f.implements.is_some()
                        && p.traits
                            .iter()
                            .any(|tr| tr.methods.iter().any(|m| m.at == f.at)))
                {
                    continue;
                }

                if let Some(r) = p.types.iter().find(|r| r.at == f.at) {
                    let (name, attr, signature) = match f.method() {
                        Some((_, n)) => (
                            n,
                            if n == "debug" { "Debug" } else { "Json" },
                            format!("fn {}.{n}(self) -> str", r.name),
                        ),
                        None if f.name.starts_with("$from_") => (
                            "from_json",
                            "Json",
                            format!(
                                "fn {}.from_json(text: str) -> Result[{}, str]",
                                r.name, r.name
                            ),
                        ),
                        _ => continue,
                    };
                    let i = tokens.partition_point(|&(at, _)| at + src.offset < r.at);
                    if let Some(&(pos, _)) = tokens[i..].iter().find(|t| t.1 == attr) {
                        let name_at = src.offset + pos;
                        derived.push(Symbol {
                            start: r.at,
                            end: name_at + attr.len(),
                            name_at,
                            name_len: attr.len(),
                            name: name.into(),
                            kind: 6,
                            owner: Some(r.name.clone()),
                            signature,
                        });
                    }
                    continue;
                }
                match f.method() {
                    Some((owner, name)) => add(f.at, name, 6, Some(owner), None),
                    None => add(f.at, &f.name, 12, None, None),
                }
            }
            s.symbols.extend(derived);
            // Index explicit fn types and closure bindings in their lexical
            // owner. Keep locals out of the top-level document symbol list.
            if src.offset == 0 {
                for (j, &(pos, name)) in tokens.iter().enumerate() {
                    let next = |k: usize| tokens.get(j + k).map(|t| t.1);
                    let typed = next(1) == Some(":")
                        && matches!(next(2), Some("fn" | "dyn" | "Box" | "Vec" | "Set" | "Map"));
                    let local = j > 0 && matches!(tokens[j - 1].1, "let" | "var");
                    if !typed && !local {
                        continue;
                    }
                    let mut end = pos + name.len();
                    for &(a, t) in &tokens[j + 1..] {
                        if matches!(t, "{" | "}" | ";") || src.text[end..a].contains('\n') {
                            break;
                        }
                        end = a + t.len();
                    }
                    let Some(owner) = s
                        .symbols
                        .iter()
                        .filter(|v| v.kind != 13 && v.start <= pos && pos < v.end)
                        .min_by_key(|v| v.end - v.start)
                    else {
                        continue;
                    };
                    let stop = owner.end;
                    let member = owner.kind == 23;
                    s.bindings.push((
                        stop,
                        member,
                        Symbol {
                            start: pos,
                            end,
                            name_at: pos,
                            name_len: name.len(),
                            name: name.into(),
                            kind: 13,
                            owner: None,
                            signature: src.text[pos..end].trim().into(),
                        },
                    ));
                }
            }
        }
        s.symbols.sort_by_key(|x| x.start);
        if let Err(err) = loaded.and_then(|_| s.verify(session)) {
            let syntax::Error(at, msg) =
                s.loader.diagnostic.take().unwrap_or(syntax::Error(0, err));
            s.diagnostic(at, "compiler", &msg, 1);
        }
        s
    }

    fn verify(&mut self, session: &mut bounds::Session) -> Result<(), String> {
        let l = &self.loader;
        let mut plan = crate::incremental::Plan::new(l);
        let mut p = modules::instantiate(&l.modules).map_err(|e| l.report(e))?;
        let checked = check::check_with(&mut p, true, &mut plan).map_err(|e| l.report(e))?;
        let m = sdir::lower_for(
            &p,
            checked,
            false,
            true,
            plan.proofs.is_empty().then_some(session),
            &plan,
            false,
        )
        .map_err(|e| l.report(e))?;
        self.reused = m.reused;
        let mut defs = HashMap::new();
        for f in &m.functions {
            defs.insert(f.name, f.at);
            self.verified.entry(f.at).or_insert(true);
        }
        for d in m.dispatch {
            if let Some(at) = d.declaration {
                defs.insert(d.name.as_str(), at);
            }
        }
        for t in m.types {
            defs.insert(t.name.as_str(), t.at);
        }
        // Resolve saved names against current definitions, never old offsets.
        for (&i, sites) in &self.targets {
            for (at, name) in sites {
                if let Some(&dest) = defs.get(name.as_str()) {
                    self.calls
                        .entry(l.sources[i].offset + at)
                        .or_default()
                        .push(dest)
                }
            }
        }
        for v in &m.values {
            if let sdir::Kind::Call(n, _) = &v.kind {
                let base = n
                    .strip_prefix("$make$")
                    .unwrap_or(n)
                    .split('.')
                    .next()
                    .unwrap();
                if let Some(&at) = defs.get(base) {
                    let i = l.sources.partition_point(|s| s.offset <= v.at) - 1;
                    if l.compact.contains_key(&i) {
                        continue;
                    }
                    self.targets
                        .entry(i)
                        .or_default()
                        .push((v.at - l.sources[i].offset, base.to_owned()));
                    self.calls.entry(v.at).or_default().push(at)
                }
            }
        }
        if m.proofs.iter().all(|p| p.discharged) {
            plan.commit(l, &m);
        }
        for proof in m.proofs.iter().filter(|q| !q.discharged) {
            let f = &m.functions[proof.owner];
            self.verified.insert(f.at, false);
            let at = m.values[proof.id].at;
            let model = proof.witness.as_ref().map_or_else(
                || "unavailable".into(),
                |items| {
                    format!(
                        "{{{}}}",
                        items
                            .iter()
                            .map(|(n, v)| format!("{}: {v}", quote(n)))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                },
            );
            let message = format!(
                "Unproven {} in {}: {}\nCounterexample: {}\nSuggestion: {}",
                proof.kind,
                f.name,
                proof.obligation,
                model,
                report::suggestion(proof.kind)
            );
            let strict = f.verified
                || matches!(proof.kind, "ensures" | "invariant" | "assert")
                    && bounds::static_guard(&m.values, proof.id)
                || proof.kind == "ensures" && p.functions[proof.owner].implements.is_some();
            self.diagnostic(at, proof.kind, &message, if strict { 1 } else { 2 });
        }
        Ok(())
    }

    fn source(&self, at: usize) -> Option<&Source> {
        self.loader.sources.iter().rev().find(|s| s.offset <= at)
    }

    fn diagnostic(&mut self, at: usize, code: &str, msg: &str, level: i32) {
        let Some(src) = self.source(at) else { return };
        if !src.path.is_absolute() {
            return;
        }
        let begin = (at - src.offset).min(src.text.len());
        let first = src.text.get(begin..).unwrap_or("");
        let word = first
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
            .count();
        let width = word.max(first.chars().next().map_or(0, char::len_utf8));
        let range = range(&src.text, begin, begin + width);
        let diagnostic = format!(
            r#"{{"range":{range},"severity":{level},"code":{},"source":"deep","message":{}}}"#,
            quote(code),
            quote(msg)
        );
        let path = src.path.clone();
        self.diagnostics.entry(path).or_default().push(diagnostic);
    }

    fn range(&self, s: &Symbol, selection: bool) -> String {
        let src = self.source(s.start).unwrap();
        let (a, b) = if selection {
            (s.name_at, s.name_at + s.name_len)
        } else {
            (s.start, s.end)
        };
        range(&src.text, a - src.offset, b - src.offset)
    }

    pub fn workspace(&self, q: &str, hits: &mut BTreeSet<String>, uri: impl Fn(&Path) -> String) {
        for s in &self.symbols {
            if !s.name.to_lowercase().contains(q) {
                continue;
            }
            let Some(src) = self.source(s.start).filter(|s| s.path.is_absolute()) else {
                continue;
            };
            hits.insert(format!(
                r#"{{"name":{},"kind":{},"location":{{"uri":{},"range":{}}}}}"#,
                quote(&s.name),
                s.kind,
                quote(&uri(&src.path)),
                self.range(s, true)
            ));
        }
    }

    pub fn symbols(&self) -> String {
        let Some(root) = self.loader.sources.first() else {
            return "[]".into();
        };
        let items = self
            .symbols
            .iter()
            .filter(|s| s.start <= root.text.len())
            .map(|s| {
                let detail = s.owner.as_deref().unwrap_or(&s.signature);
                format!(
                    r#"{{"name":{},"detail":{},"kind":{},"range":{},"selectionRange":{}}}"#,
                    quote(&s.name),
                    quote(detail),
                    s.kind,
                    self.range(s, false),
                    self.range(s, true)
                )
            })
            .collect::<Vec<_>>();
        format!("[{}]", items.join(","))
    }

    fn resolve(&self, offset: usize) -> Option<&Symbol> {
        let root = self.loader.sources.first()?;
        let tokens = syntax::tokens(&root.text).ok()?;
        let i = tokens
            .partition_point(|&(a, _)| a <= offset)
            .checked_sub(1)?;
        let (at, name) = tokens[i];
        if offset >= at + name.len() {
            return None;
        }
        if let Some(s) = self.symbols.iter().find(|s| s.name_at == at) {
            return Some(s);
        }
        // A member call may be located at its receiver, the dot, or the
        // member token. Match only declarations with the selected spelling.
        let mut first = i;
        while first >= 2 && tokens[first - 1].1 == "." {
            first -= 2;
        }
        for &(pos, _) in tokens[first..=i].iter().rev() {
            if let Some(targets) = self.calls.get(&pos) {
                if let Some(sym) = self
                    .symbols
                    .iter()
                    .find(|s| s.name == name && targets.contains(&s.start))
                {
                    return Some(sym);
                }
            }
        }
        let mut bindings = self.bindings.iter().rev().filter(|(end, field, s)| {
            s.name == name
                && (s.start == at
                    || if *field {
                        first < i
                    } else {
                        i == first && s.start < at && at < *end
                    })
        });
        if let Some((_, field, s)) = bindings.next() {
            if !*field || bindings.next().is_none() {
                return Some(s);
            }
        }
        let imports = &self.loader.modules.first()?.imports;
        let unit = if first < i {
            imports.get(tokens[first].1).copied()
        } else if name == "join"
            && !self
                .symbols
                .iter()
                .any(|s| s.name == "join" && s.start < self.loader.sources[0].text.len())
        {
            imports
                .get("thread")
                .copied()
                .filter(|i| self.loader.modules[*i].system == Some("systhread"))
        } else {
            None
        };
        let src = self.loader.sources.get(unit.unwrap_or(0))?;
        if let Some(s) = self.symbols.iter().find(|s| {
            s.name == name
                && s.owner.is_none()
                && (src.offset..=src.offset + src.text.len()).contains(&s.start)
        }) {
            return Some(s);
        }
        // For a partially typed receiver prefer no target to an ambiguous one.
        if first < i {
            let mut methods = self
                .symbols
                .iter()
                .filter(|s| s.kind == 6 && s.name == name);
            let candidate = methods.next()?;
            if methods.next().is_none() {
                return Some(candidate);
            }
        }
        None
    }

    pub fn lookup(
        &self,
        at: usize,
        hover: bool,
        uri: impl FnOnce(&Path) -> String,
    ) -> Option<String> {
        let Some(symbol) = self.resolve(at) else {
            // The compiler owns these primitives. Resolve to the matching
            // embedded reference line when the workspace has a std checkout.
            let root = self.loader.sources.first()?;
            let tokens = syntax::tokens(&root.text).ok()?;
            let i = tokens.partition_point(|&(a, _)| a <= at).checked_sub(1)?;
            let (pos, name) = tokens[i];
            if at >= pos + name.len() {
                return None;
            }
            let prefix = if i >= 2 && tokens[i - 1].1 == "." {
                tokens[i - 2].1
            } else {
                ""
            };
            let (module, text) = match prefix {
                "math" => ("math", include_str!("../../std/math.sd")),
                "simd" => ("simd", include_str!("../../std/simd.sd")),
                n if crate::numeric::VECTORS.contains(&n) => {
                    ("simd", include_str!("../../std/simd.sd"))
                }
                _ if matches!(
                    syntax::Ty::named(name),
                    syntax::Ty::Simd(_) | syntax::Ty::Mask(_)
                ) =>
                {
                    ("simd", include_str!("../../std/simd.sd"))
                }
                _ if matches!(
                    name,
                    "extern"
                        | "link"
                        | "link_framework"
                        | "Ptr"
                        | "MutPtr"
                        | "is_null"
                        | "null_ptr"
                        | "null_mut_ptr"
                ) =>
                {
                    ("native", include_str!("../../std/native.sd"))
                }
                _ => return None,
            };
            let line = text
                .lines()
                .find(|l| l.starts_with("// ") && l.split_whitespace().any(|w| w == name))?;
            if hover {
                return Some(format!(
                    r#"{{"contents":{{"kind":"plaintext","value":{}}}}}"#,
                    quote(&line[3..])
                ));
            }
            let rel = format!("std/{module}.sd");
            let file = root
                .path
                .ancestors()
                .map(|d| d.join(&rel))
                .chain([PathBuf::from(&rel)])
                .find(|p| std::fs::read_to_string(p).is_ok_and(|s| s == text))?
                .canonicalize()
                .ok()?;
            let p = text.find(line)?
                + line
                    .split_whitespace()
                    .take_while(|w| *w != name)
                    .map(|w| w.len() + 1)
                    .sum::<usize>();
            return Some(format!(
                r#"{{"uri":{},"range":{}}}"#,
                quote(&uri(&file)),
                range(text, p, p + name.len())
            ));
        };
        if hover {
            let status = match self.verified.get(&symbol.start) {
                Some(true) => "verified",
                Some(false) => "unproven obligations",
                None => "declaration only",
            };
            let body = quote(&format!("{}\nVerification: {status}", symbol.signature));
            return Some(format!(
                r#"{{"contents":{{"kind":"plaintext","value":{body}}}}}"#
            ));
        }
        let src = self.source(symbol.start)?;
        // Navigate embedded declarations only when the checkout matches
        // the compiler's copy byte-for-byte, including its source offsets.
        let path = if src.path.is_absolute() {
            src.path.clone()
        } else {
            let module = src.path.to_str()?.strip_prefix("std.")?;
            let rel = format!("std/{module}.sd");
            self.loader
                .sources
                .first()?
                .path
                .ancestors()
                .map(|p| p.join(&rel))
                .chain([PathBuf::from(&rel)])
                .find(|p| std::fs::read_to_string(p).is_ok_and(|s| s == src.text))?
                .canonicalize()
                .ok()?
        };
        Some(format!(
            r#"{{"uri":{},"range":{}}}"#,
            quote(&uri(&path)),
            self.range(symbol, true)
        ))
    }
}
