//! Versioned, dependency-free JSON for the CLI. Keep names and locations
//! separate so tools never have to split paths or parse the human display.
use super::{Loader, TARGET};
use std::fmt::Write;

pub fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' => write!(out, "\\u{:04x}", c as u32).unwrap(),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

fn strings(names: &[String]) -> String {
    names.iter().map(|n| quote(n)).collect::<Vec<_>>().join(",")
}

pub fn header(kind: &str) -> String {
    let triple = TARGET
        .lines()
        .find_map(|l| l.strip_prefix("target triple = "))
        .unwrap()
        .trim_matches('"');
    format!(
        r#""schema":1,"kind":{},"version":{},"target":{},"compiler_id":"{}","revision":"{}""#,
        quote(kind),
        quote(env!("CARGO_PKG_VERSION")),
        quote(triple),
        env!("SDEEP_COMPILER_ID"),
        env!("SDEEP_REVISION")
    )
}

pub fn suggestion(kind: &str) -> &'static str {
    match kind {
        "bounds" | "slice" | "range" => {
            "Check the lower and upper bounds against the current length after mutation."
        }
        "requires" => "Establish the callee precondition before the call.",
        "ensures" => {
            "Check each return against the postcondition. Use old(expr) for the entry value."
        }
        "division" => "Exclude zero and the signed minimum divided by -1.",
        "shift" => "Bound the shift distance by the operand width.",
        "termination" => "Make a bounded variable progress on every backedge, including continue.",
        "overflow" => "Bound both operands before arithmetic.",
        _ => "Strengthen the path condition or loop invariant.",
    }
}

impl Loader {
    fn location(&self, at: usize) -> String {
        let (src, line, col, _) = self.position(at);
        format!(
            r#""file":{},"line":{line},"column":{}"#,
            quote(&src.path.to_string_lossy()),
            col + 1
        )
    }

    pub fn user_code(&self, at: usize) -> bool {
        self.position(at).0.path.is_absolute()
    }
    fn obligations(&self, m: &crate::sdir::Module) -> String {
        let functions = m
            .functions
            .iter()
            .map(|f| {
                format!(
                    r#"{{{},"name":{},"verified":{},"embedded":{}}}"#,
                    self.location(f.at),
                    quote(f.name),
                    f.verified,
                    !self.user_code(f.at)
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let proofs=m.proofs.iter().map(|p|{
            let model=p.witness.as_ref().map_or_else(||"null".to_owned(),|vars|format!("{{{}}}",vars.iter().map(|(n,x)|format!("{}:{x}",quote(n))).collect::<Vec<_>>().join(",")));
            let suggestion=if p.discharged {"null".into()}else{quote(suggestion(p.kind))};
            format!(r#"{{{},"function":{},"kind":{},"obligation":{},"known_facts":[{}],"discharged":{},"counterexample":{model},"suggestion":{suggestion}}}"#,self.location(m.values[p.id].at),quote(m.functions[p.owner].name),quote(p.kind),quote(&p.obligation),strings(&p.facts),p.discharged)
        }).collect::<Vec<_>>().join(",");
        format!(
            r#""functions":[{functions}],"obligations":[{proofs}],"reused_functions":{}"#,
            m.reused
        )
    }
    pub fn verification(
        &self,
        action: &str,
        m: &crate::sdir::Module,
        ok: bool,
        project: usize,
        minimum: usize,
        required: usize,
    ) {
        println!(
            r#"{{{},"ok":{ok},"scope":{{"project":{project},"minimum":{minimum},"required":{required},"embedded":{}}},{}}}"#,
            header(action),
            m.proofs.len() - project,
            self.obligations(m)
        );
    }
    pub fn describe(&self) {
        let mut declarations = vec![];
        for (id, unit) in self.modules.iter().enumerate() {
            let prelude = self.sources[id].path == std::path::Path::new("<std/core.sd>");
            for r in &unit.program.types {
                let fields = r
                    .fields
                    .iter()
                    .map(|(n, t)| {
                        format!(
                            r#"{{"name":{},"type":{}}}"#,
                            quote(n),
                            quote(&t.to_string())
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                declarations.push(format!(r#"{{{},"prelude":{prelude},"kind":"{}","name":{},"public":{},"generics":[{}],"fields":[{fields}],"invariants":[{}]}}"#,
                    self.location(r.at),if r.is_enum {"enum"} else {"struct"},quote(&r.name),r.public,strings(&r.generics),strings(&r.invariants.iter().map(crate::contracts::text).collect::<Vec<_>>())));
            }
            for tr in &unit.program.traits {
                let methods = tr
                    .methods
                    .iter()
                    .map(|m| quote(m.method().unwrap().1))
                    .collect::<Vec<_>>()
                    .join(",");
                declarations.push(format!(r#"{{{},"kind":"trait","name":{},"public":{},"generics":[{}],"methods":[{methods}]}}"#,self.location(tr.at),quote(&tr.name),tr.public,strings(&tr.generics)));
            }
            for (f, tr) in unit.program.functions.iter().map(|f| (f, None)).chain(
                unit.program
                    .traits
                    .iter()
                    .flat_map(|tr| tr.methods.iter().map(move |m| (m, Some(tr)))),
            ) {
                let bounds = f
                    .bounds
                    .iter()
                    .map(|(name, t)| format!("{}:{}", quote(name), quote(&t.to_string())))
                    .collect::<Vec<_>>()
                    .join(",");
                let implements = f
                    .implements
                    .as_ref()
                    .map_or_else(|| "null".to_string(), |(_, t)| quote(&t.to_string()));
                let params = f
                    .params
                    .iter()
                    .map(|p| {
                        format!(
                            r#"{{"name":{},"type":{},"mode":"{}"}}"#,
                            quote(&p.name),
                            quote(&p.ty.to_string().replace("#trait", "Self")),
                            if p.exclusive {
                                "inout"
                            } else if p.consumes {
                                "move"
                            } else {
                                "borrow"
                            }
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                let (kind, name, owner) = if let Some(links) = &f.foreign {
                    let links = links
                        .iter()
                        .map(|l| {
                            format!(
                                r#"{{"library":{},"framework":{},"platform":{}}}"#,
                                quote(&l.library),
                                l.framework,
                                l.platform.as_deref().map_or("null".into(), quote)
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(",");
                    (
                        "extern",
                        f.name.as_str(),
                        format!(r#","abi":"C","uncontrolled":true,"links":[{links}]"#),
                    )
                } else if let Some((owner, name)) = f.method() {
                    (
                        if tr.is_some() {
                            "trait_method"
                        } else {
                            "method"
                        },
                        name,
                        format!(r#","owner":{}"#, quote(tr.map_or(owner, |t| &t.name))),
                    )
                } else {
                    ("fn", f.name.as_str(), String::new())
                };
                declarations.push(format!(r#"{{{},"prelude":{prelude},"kind":"{kind}","name":{}{owner},"public":{},"generics":[{}],"params":[{params}],"result":{},"pure":{},"no_panic":{},"total":{},"checked":{},"verified":{},"requires":[{}],"ensures":[{}],"bounds":{{{bounds}}},"implements":{implements}}}"#,
                    self.location(f.at),quote(name),f.public,strings(&f.generics),quote(&f.ret.to_string()),f.effects.pure,f.effects.no_panic,f.effects.total,f.effects.checked,f.verified,strings(&f.requires.iter().map(crate::contracts::text).collect::<Vec<_>>()),strings(&f.ensures.iter().map(crate::contracts::text).collect::<Vec<_>>())));
            }
        }
        println!(
            r#"{{{},"language":"Superdeep","extension":".sd","commands":["check","verify","run","test","qa","bench","build","sdir","ir","asm","explain","describe","bind","fmt","doctor","init","game","tools","guide","lsp","fetch","lock"],"machine_commands":["build","check","verify","test","bench","qa","explain","describe","doctor"],"workers":{{"default":10,"min":1,"max":32}},"declarations":[{}]}}"#,
            header("describe"),
            declarations.join(",")
        );
    }

    // Reachability through checked direct calls. Keep the raw primitive
    // names so a policy can reject unfamiliar operations after an upgrade.
    fn authority(&self, m: &crate::sdir::Module) -> String {
        use std::collections::{BTreeSet, HashMap, VecDeque};
        let index: HashMap<_, _> = m.functions.iter().map(|f| (f.name, f)).collect();
        let mut seen = BTreeSet::new();
        let mut primitives = BTreeSet::new();
        let mut queue = VecDeque::from(["main"]);
        while let Some(name) = queue.pop_front() {
            let Some(f) = index.get(name) else { continue };
            if !seen.insert(name) {
                continue;
            }
            for v in &m.values[f.first..f.end] {
                if let crate::sdir::Kind::Call(callee, _) = &v.kind {
                    if index.contains_key(callee.as_str()) {
                        queue.push_back(callee.as_str());
                    } else {
                        primitives.insert(callee.to_string());
                    }
                }
            }
        }
        format!(
            r#"{{"root":"main","reachable":{},"dispatch":{},"primitives":[{}]}}"#,
            seen.len(),
            !m.dispatch.is_empty(),
            strings(&primitives.into_iter().collect::<Vec<_>>())
        )
    }

    pub fn explain(
        &self,
        pipeline: bool,
        workers: usize,
        events: &[(usize, String)],
        module: &crate::sdir::Module,
    ) {
        let mut checked = 0;
        let mut proven = 0;
        let mut rows = vec![];
        for (at, message) in events {
            if *at >= self.sources.last().unwrap().offset {
                continue;
            }
            let kind = match message.as_str() {
                "dynamic index checked against length" => {
                    checked += 1;
                    "bounds.checked"
                }
                "index proven in bounds, check omitted"
                | "iteration index proven in bounds by the loop header" => {
                    proven += 1;
                    "bounds.proven"
                }
                _ => "codegen",
            };
            rows.push(format!(
                r#"{{{},"kind":"{kind}","message":{}}}"#,
                self.location(*at),
                quote(message)
            ));
        }
        println!(
            r#"{{{},"pipeline":{pipeline},"workers":{workers},"bounds":{{"checked":{checked},"proven":{proven}}},"authority":{},"events":[{}],{}}}"#,
            header("explain"),
            self.authority(module),
            rows.join(","),
            self.obligations(module)
        );
    }
}

impl Loader {
    pub fn check_report(&self, source: &std::path::Path, failure: Option<&str>) {
        let error = self.diagnostic.borrow();
        let (file, line, column, message, code) =
            if let Some(super::Error(at, msg)) = error.as_ref() {
                let (s, line, col, text) = self.position(*at);
                (s.path.as_path(), line, col + 1, msg.as_str(), text)
            } else {
                (source, 1, 1, failure.unwrap_or(""), "")
            };
        let details = if failure.is_some() {
            format!(
                r#""line":{line},"column":{column},"message":{},"source":{}"#,
                quote(message),
                quote(code)
            )
        } else {
            r#""line":null,"column":null,"message":"","source":"""#.into()
        };
        println!(
            r#"{{{},"ok":{},"file":{},{details}}}"#,
            header("check"),
            failure.is_none(),
            quote(&file.to_string_lossy())
        );
    }
}
