//! Call-site facts flow into callees and summaries flow back to callers.
//! Cache complete, closed components so that neither pass can see a partial
//! set of facts. A new call, including an implicit one, invalidates both ends.
use super::*;
use std::fmt::Write;

type Results = HashMap<usize, (Vec<Proof>, Vec<Id>)>;

#[derive(Default)]
pub struct Session {
    types: String,
    saved: HashMap<String, Results>,
}

pub(super) struct Plan {
    component: Vec<usize>,
    groups: Vec<Group>,
}

struct Group {
    key: String,
    hit: bool,
    valid: bool,
    results: Results,
}

impl Session {
    pub(super) fn prepare(&mut self, m: &Module) -> Plan {
        let types = format!("{:?}", m.types);
        if types != self.types {
            self.saved.clear();
            self.types = types;
        }
        let ids: HashMap<_, _> = m
            .functions
            .iter()
            .enumerate()
            .map(|(i, f)| (f.name, i))
            .collect();
        let mut edges = vec![Vec::new(); m.functions.len()];
        for (i, f) in m.functions.iter().enumerate() {
            let mut link = |name: &str| {
                if let Some(&j) = ids.get(name) {
                    edges[i].push(j);
                    edges[j].push(i);
                }
            };
            for v in &m.values[f.first..f.end] {
                if let Kind::Call(name, _) = &v.kind {
                    link(name);
                    if let Some(cb) = name
                        .strip_prefix("$par$")
                        .or_else(|| name.strip_prefix("$serve$"))
                    {
                        link(cb);
                    }
                }
            }
            for p in f.params {
                if let Ty::Named(name) = &p.ty {
                    link(&format!("$make${name}"));
                }
            }
        }
        let mut component = vec![usize::MAX; edges.len()];
        let mut keys = Vec::new();
        for start in 0..edges.len() {
            if component[start] != usize::MAX {
                continue;
            }
            let mut stack = vec![start];
            component[start] = keys.len();
            while let Some(i) = stack.pop() {
                for &j in &edges[i] {
                    if component[j] == usize::MAX {
                        component[j] = keys.len();
                        stack.push(j);
                    }
                }
            }
            keys.push(String::new());
        }
        // Use the full typed IR including offsets, effects, visibility, slots
        // and absolute IDs. No digest-only matches or persistent disk trust.
        for (i, f) in m.functions.iter().enumerate() {
            writeln!(
                keys[component[i]],
                "{i} {f:?} {:?}",
                &m.values[f.first..f.end]
            )
            .unwrap();
        }
        let groups = keys
            .into_iter()
            .map(|key| {
                let old = self.saved.remove(&key);
                Group {
                    key,
                    hit: old.is_some(),
                    valid: true,
                    results: old.unwrap_or_default(),
                }
            })
            .collect();
        self.saved.clear();
        Plan { component, groups }
    }
}

impl Plan {
    pub(super) fn get(&self, i: usize) -> Option<&(Vec<Proof>, Vec<Id>)> {
        let g = &self.groups[self.component[i]];
        g.hit.then(|| &g.results[&i])
    }
    pub(super) fn save(&mut self, i: usize, proofs: &[Proof], marks: &[Id]) {
        let g = &mut self.groups[self.component[i]];
        g.valid &= proofs.iter().all(|p| p.discharged);
        if g.valid {
            g.results.insert(i, (proofs.to_vec(), marks.to_vec()));
        }
    }
    pub(super) fn finish(self, cache: &mut Session) {
        cache.saved.extend(
            self.groups
                .into_iter()
                .filter(|g| g.valid)
                .map(|g| (g.key, g.results)),
        );
    }
}
