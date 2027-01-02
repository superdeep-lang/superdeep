//! Disposable per-source front end. Files are internal to the exact compiler
//! and target. Never trust timestamps, a partial write, or an unbound digest.
mod wire;
use crate::{bounds::Proof, cache, digest::sha256, sdir, syntax, Loader, TARGET};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};
use wire::{Decoder, Encoder, Wire};

pub fn trace(kind: &str, hit: bool, path: &Path) {
    if std::env::var_os("SDEEP_INCREMENTAL_TRACE").is_some() {
        eprintln!(
            "incremental {kind} {} {}",
            if hit { "hit" } else { "miss" },
            path.display()
        )
    }
}
fn key(kind: &str, recipe: &str) -> String {
    format!(
        "{kind}-{}",
        sha256(format!("{}\0{TARGET}\0{kind}\0{recipe}", env!("SDEEP_COMPILER_ID")).as_bytes())
    )
}
fn read(key: &str) -> Option<Vec<u8>> {
    read_in(&cache::private_dir()?, key, 128 << 20)
}
fn read_in(dir: &Path, key: &str, limit: u64) -> Option<Vec<u8>> {
    let path = dir.join(key);
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file()
        || meta.uid() != dir.metadata().ok()?.uid()
        || meta.mode() & 0o077 != 0
        || meta.len() > limit
    {
        return None;
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize + 1);
    fs::File::open(path)
        .ok()?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > limit {
        return None;
    }
    let end = bytes.len().checked_sub(64)?;
    if !bytes[..end].ends_with(key.as_bytes()) || sha256(&bytes[..end]).as_bytes() != &bytes[end..]
    {
        return None;
    }
    bytes.truncate(end - key.len());
    Some(bytes)
}
fn write(key: &str, mut data: Vec<u8>) {
    data.extend_from_slice(key.as_bytes());
    data.extend_from_slice(sha256(&data).as_bytes());
    store(key, &data)
}
fn store(key: &str, data: &[u8]) {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let Some(dir) = cache::private_dir() else {
        return;
    };
    let tmp = dir.join(format!(
        ".partial-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    if let Ok(mut f) = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)
    {
        if f.write_all(data)
            .and_then(|_| fs::rename(&tmp, dir.join(key)))
            .is_err()
        {
            let _ = fs::remove_file(tmp);
        }
    }
}

fn full(body: &str, offset: usize) -> Option<(syntax::Unit, String)> {
    let k = key("parse", body);
    read(&k).and_then(|bytes| {
        let mut r = Decoder {
            buf: &bytes,
            offset,
            first: 0,
        };
        let interface = String::get(&mut r)?;
        let unit = syntax::Unit::get(&mut r)?;
        r.buf.is_empty().then_some((unit, interface))
    })
}
pub struct Prepared {
    body: String,
    pub len: usize,
    leaf: Option<(syntax::Unit, String, Summary)>,
}
pub struct Snapshot {
    pub path: PathBuf,
    pub text: String,
    pub prepared: Prepared,
}

// Only stage regular project imports. Resolution failures, larger inputs,
// and thread creation failures use the ordinary path. Assign offsets, check
// ownership, decode and validate dependencies in the original DFS order.
pub fn prefetch(root: &Path, imports: &[(usize, String)]) -> HashMap<PathBuf, Snapshot> {
    if imports.len() < 16 {
        return HashMap::new();
    }
    let files: Vec<_> = imports
        .iter()
        .take(255)
        .filter(|(_, name)| {
            name.ends_with(".sd")
                && !name.starts_with("pkg:")
                && !name.starts_with("std.")
                && !name.contains('/')
        })
        .map(|(_, name)| root.join(name))
        .collect();
    if files.len() < 16 {
        return HashMap::new();
    }
    // At most 32 MiB of source and 8 MiB of summaries across four workers.
    fn batch(files: &[PathBuf]) -> Vec<(PathBuf, Snapshot)> {
        let cache = cache::private_dir();
        let mut scratch = Vec::new();
        files
            .iter()
            .filter_map(|file| {
                // The root is canonical and the import is one component.
                // Symlinks need ordinary canonicalization and deduplication.
                let meta = file.symlink_metadata().ok()?;
                if !meta.is_file() {
                    return None;
                }
                let path = file.clone();
                let mut text =
                    crate::read_source(&path, 128 << 10, meta, std::mem::take(&mut scratch))
                        .ok()?;
                let len = text.len();
                let body = sha256(text.as_bytes());
                let leaf = cache
                    .as_ref()
                    .and_then(|dir| read_in(dir, &key("surface", &body), 32 << 10))
                    .and_then(|bytes| summary(&bytes, 0, true))
                    .filter(|(unit, _, _)| {
                        let p = &unit.program;
                        unit.imports.is_empty()
                            && p.foreign.is_empty()
                            && p.traits.is_empty()
                            && p.types.is_empty()
                            && p.impls.is_empty()
                            && p.dispatch.is_empty()
                    });
                // A plain leaf has no positions outside its deferred
                // functions. Keep the exact length for DFS offsets and
                // reuse the buffer until a live caller needs this text.
                if leaf.is_some() {
                    scratch = std::mem::take(&mut text).into_bytes();
                }
                Some((
                    file.clone(),
                    Snapshot {
                        path,
                        text,
                        prepared: Prepared { body, leaf, len },
                    },
                ))
            })
            .collect()
    }
    std::thread::scope(|scope| {
        let mut chunks = files.chunks(files.len().div_ceil(4));
        let local = chunks.next().unwrap();
        let workers: Vec<_> = chunks
            .filter_map(|chunk| {
                std::thread::Builder::new()
                    .spawn_scoped(scope, move || batch(chunk))
                    .ok()
            })
            .collect();
        let mut result: HashMap<_, _> = batch(local).into_iter().collect();
        for worker in workers {
            result.extend(worker.join().unwrap());
        }
        result
    })
}

pub fn parse(
    text: &str,
    offset: usize,
    path: &Path,
    l: &mut Loader,
    prepared: Option<Prepared>,
) -> syntax::Res<syntax::Unit> {
    let (body, leaf) = match prepared {
        Some(p) => (p.body, p.leaf),
        None => (sha256(text.as_bytes()), None),
    };
    if (l.quick || l.native_workers.is_some()) && path.is_absolute() {
        if let Some((unit, interface, s)) = leaf.or_else(|| {
            read(&key("surface", &body)).and_then(|bytes| summary(&bytes, offset, false))
        }) {
            trace("parse", true, path);
            l.compact.insert(l.digests.len(), s);
            l.digests.push((body, interface));
            return Ok(unit);
        }
    }
    let k = key("parse", &body);
    let hit = full(&body, offset);
    trace("parse", hit.is_some(), path);
    let (unit, interface) = if let Some(pair) = hit {
        pair
    } else {
        let mut unit = syntax::parse(text, offset)?;
        // Preserve contracts, generic bodies and default methods. Private
        // signatures also participate because exported templates can use them.
        let mut bodies = vec![];
        for (i, f) in unit.program.functions.iter_mut().enumerate() {
            if f.generics.is_empty() {
                bodies.push((i, std::mem::take(&mut f.body)));
            }
        }
        let mut w = Encoder::new(offset);
        w.interface = true;
        unit.put(&mut w);
        let interface = sha256(&w.buf);
        for (i, b) in bodies {
            unit.program.functions[i].body = b;
        }
        let mut w = Encoder::new(offset);
        interface.put(&mut w);
        unit.put(&mut w);
        write(&k, w.buf);
        (unit, interface)
    };
    l.digests.push((body, interface));
    Ok(unit)
}

pub type Proofs = HashMap<usize, (Vec<Proof>, Vec<usize>)>;
struct Unit {
    compact: bool,
    embedded: bool,
    reachable: Vec<usize>,
    offset: usize,
    key: String,
    scope: String,
    saved: HashMap<String, Vec<u8>>,
    dirty: bool,
    pub_array_int: bool,
    total: usize,
    restored: usize,
    array_proofs: Vec<(usize, Vec<Proof>, Vec<usize>)>,
}
#[derive(Default)]
pub struct Plan {
    context: String,
    units: Vec<Unit>,
    locations: HashMap<usize, (usize, String)>,
    pub proofs: Proofs,
}
type Checked = (Vec<sdir::Value>, sdir::Block, Vec<String>);
impl Plan {
    pub fn new(l: &Loader) -> Self {
        let mut plan = Self::default();
        // Activate checked caching whenever at least one non-prelude module
        // (user file, package or std.*) is imported, keeping zero-import
        // single-file checks free of cache I/O.
        if !l.incremental || l.sources.len() < 3 {
            return plan;
        }
        let prelude = l
            .sources
            .len()
            .checked_sub(1)
            .filter(|&i| !l.sources[i].path.is_absolute());
        for (i, (src, k)) in l
            .sources
            .iter()
            .zip(if l.graph_keys.is_empty() {
                keys(l)
            } else {
                l.graph_keys.clone()
            })
            .enumerate()
        {
            let mut reachable = vec![];
            let mut embedded = !src.path.is_absolute();
            if embedded {
                let mut seen = vec![false; l.sources.len()];
                let mut stack = vec![i];
                if let Some(p) = prelude {
                    stack.push(p);
                }
                while let Some(j) = stack.pop() {
                    if std::mem::replace(&mut seen[j], true) {
                        continue;
                    }
                    if l.sources[j].path.is_absolute() {
                        embedded = false;
                        break;
                    }
                    reachable.push(j);
                    stack.extend(l.modules[j].imports.values().copied());
                }
                if embedded {
                    reachable.sort_unstable();
                } else {
                    reachable.clear();
                }
            }
            let compact = l.compact.get(&i);
            let saved = compact.map(|s| s.contracts.clone()).or_else(|| {
                read(&k).and_then(|b| {
                    let mut r = Decoder {
                        buf: &b,
                        offset: 0,
                        first: 0,
                    };
                    let list = Vec::<(String, Vec<u8>)>::get(&mut r)?;
                    r.buf.is_empty().then(|| list.into_iter().collect())
                })
            });
            trace("checked", saved.is_some(), &src.path);
            plan.units.push(Unit {
                compact: compact.is_some(),
                embedded,
                reachable,
                offset: src.offset,
                key: k,
                scope: String::new(),
                dirty: saved.is_none(),
                saved: saved.unwrap_or_default(),
                pub_array_int: false,
                total: 0,
                restored: 0,
                array_proofs: vec![],
            });
        }
        plan
    }

    // Concrete specialization IDs are assigned from the global request
    // queue. Two roots can share a library and give its return types
    // different IDs, even with identical unresolved call expressions.
    pub fn bind(&mut self, p: &syntax::Program) {
        if self.units.is_empty() {
            return;
        }
        let mut w = Encoder::new(0);
        w.interface = true;
        for r in &p.types {
            if !r.generics.is_empty()
                || r.name.starts_with('$')
                || r.name
                    .rsplit_once('$')
                    .is_some_and(|(_, n)| n.parse::<usize>().is_ok())
            {
                r.put(&mut w)
            }
        }
        let mut live: Vec<Vec<&str>> = vec![vec![]; self.units.len()];
        for f in &p.functions {
            if !f.generics.is_empty() || f.name.starts_with('$') {
                f.name.put(&mut w);
                f.params.put(&mut w);
                f.ret.put(&mut w);
            }
            let i = self.units.partition_point(|u| u.offset <= f.at) - 1;
            live[i].push(f.name.as_str());
            if f.public
                && f.ret == syntax::Ty::Int
                && f.params
                    .iter()
                    .any(|p| matches!(p.ty, syntax::Ty::Array(_)))
            {
                self.units[i].pub_array_int = true;
            }
        }
        if !p.dispatch.is_empty() {
            p.dispatch.put(&mut w);
        }
        if !w.buf.is_empty() {
            self.context = sha256(&w.buf);
        }
        for u in &mut self.units {
            if !u.embedded {
                continue;
            }
            let mut sw = Encoder::new(0);
            for &j in &u.reachable {
                j.put(&mut sw);
                live[j].len().put(&mut sw);
                for name in &live[j] {
                    name.len().put(&mut sw);
                    sw.buf.extend_from_slice(name.as_bytes());
                }
            }
            u.scope = sha256(&sw.buf);
        }
    }
    // Resolve names and schedule template/closure instances before consulting
    // the cache. Their concrete names may change with instantiation order.
    pub fn restore(&mut self, f: &syntax::Function, first: usize, owner: usize) -> Option<Checked> {
        if self.units.is_empty() {
            return None;
        }
        let i = self.units.partition_point(|u| u.offset <= f.at) - 1;
        let u = &mut self.units[i];
        u.total += 1;
        if !f.generics.is_empty() || f.implements.is_some() || f.name.starts_with('$') {
            return None;
        }
        if u.compact && f.requires.is_empty() && f.ensures.is_empty() {
            u.restored += 1;
            self.proofs.insert(owner, (vec![], vec![]));
            return Some((
                vec![],
                vec![],
                f.params.iter().map(|p| p.name.clone()).collect(),
            ));
        }
        let mut w = Encoder::new(u.offset);
        w.interface = true;
        self.context.put(&mut w);
        if u.embedded {
            u.scope.put(&mut w);
        }
        f.put(&mut w);
        let name = if u.compact {
            f.name.clone()
        } else {
            sha256(&w.buf)
        };
        self.locations.insert(owner, (i, name.clone()));
        let Some(bytes) = u.saved.get(&name) else {
            u.dirty = true;
            return None;
        };
        let mut r = Decoder {
            buf: bytes,
            offset: u.offset,
            first,
        };
        let values = Vec::<sdir::Value>::get(&mut r)?;
        let block = sdir::Block::get(&mut r)?;
        let names = Vec::<String>::get(&mut r)?;
        let mut proofs = vec![];
        for _ in 0..usize::get(&mut r)? {
            let id = usize::get(&mut r)?;
            if id >= values.len() {
                return None;
            }
            proofs.push(Proof {
                owner,
                id: first + id,
                kind: Wire::get(&mut r)?,
                obligation: Wire::get(&mut r)?,
                facts: Wire::get(&mut r)?,
                witness: None,
                discharged: Wire::get(&mut r)?,
            });
        }
        let mut marks = Vec::<usize>::get(&mut r)?;
        if !r.buf.is_empty() {
            return None;
        }
        for id in &mut marks {
            if *id >= values.len() {
                return None;
            }
            *id += first;
        }
        u.restored += 1;
        // Array lengths can be inferred by intersecting all callers or all
        // return sites. User modules always recompute array proofs against the
        // live whole graph; closed embedded stdlib modules may reuse their
        // proofs only when every live function in the unit hits the same scope.
        let has_array = f
            .params
            .iter()
            .any(|p| matches!(p.ty, syntax::Ty::Array(_)))
            || values.iter().any(|v| matches!(v.ty, syntax::Ty::Array(_)));
        if !has_array {
            self.proofs.insert(owner, (proofs, marks));
        } else if u.embedded && !u.pub_array_int {
            u.array_proofs.push((owner, proofs, marks));
        }
        Some((values, block, names))
    }
    pub fn finish_restore(&mut self) {
        let no_outputs: Vec<bool> = self.units.iter().map(|u| !u.pub_array_int).collect();
        for u in &mut self.units {
            if u.embedded
                && !u.dirty
                && u.restored == u.total
                && u.reachable.iter().all(|&j| no_outputs[j])
            {
                for (owner, proofs, marks) in std::mem::take(&mut u.array_proofs) {
                    self.proofs.insert(owner, (proofs, marks));
                }
            } else {
                u.array_proofs.clear();
            }
        }
    }
    pub fn save(&self, m: &sdir::Module) {
        if !self.units.iter().any(|u| u.dirty) {
            return;
        }
        let mut entries = vec![vec![]; self.units.len()];
        for (owner, f) in m.functions.iter().enumerate() {
            let Some((i, name)) = self.locations.get(&owner) else {
                continue;
            };
            let u = &self.units[*i];
            if !u.dirty {
                continue;
            }
            let mut w = Encoder::new(u.offset);
            w.first = f.first;
            (f.end - f.first).put(&mut w);
            for v in &m.values[f.first..f.end] {
                v.put(&mut w)
            }
            f.body.put(&mut w);
            f.names.put(&mut w);
            let proofs = &m.proofs[m.proofs.partition_point(|p| p.owner < owner)
                ..m.proofs.partition_point(|p| p.owner <= owner)];
            proofs.len().put(&mut w);
            for p in proofs {
                (p.id - f.first).put(&mut w);
                p.kind.put(&mut w);
                p.obligation.put(&mut w);
                p.facts.put(&mut w);
                p.discharged.put(&mut w);
            }
            (f.first..f.end)
                .filter(|id| m.proven.contains(id))
                .map(|id| id - f.first)
                .collect::<Vec<_>>()
                .put(&mut w);
            entries[*i].push((name.clone(), w.buf));
        }
        for (u, list) in self.units.iter().zip(entries) {
            if u.dirty && !u.compact {
                let mut w = Encoder::new(0);
                list.put(&mut w);
                write(&u.key, w.buf);
            }
        }
    }
}

// Each fragment owns its literals. Template specializations, runtime,
// generated helpers and the selected test/entry dispatch have shared units.
pub struct Group {
    pub path: PathBuf,
    pub indices: Vec<usize>,
    pub ir: String,
    pub key: String,
    pub hit: bool,
    reusable: bool,
}
impl Group {
    pub fn finish(&self, independent: bool) {
        if self.reusable && independent {
            write(&self.key, self.ir.as_bytes().to_vec())
        }
    }
}
impl Plan {
    pub fn groups(&self, l: &Loader, m: &sdir::Module, workers: usize, qa: bool) -> Vec<Group> {
        if self.units.is_empty() {
            return vec![];
        }
        let mut groups: Vec<_> = self
            .units
            .iter()
            .enumerate()
            .map(|(i, u)| Group {
                path: l.sources[i].path.clone(),
                indices: vec![],
                ir: String::new(),
                key: format!("{} {workers} {qa}", u.key),
                hit: false,
                reusable: true,
            })
            .collect();
        for (j, f) in m.functions.iter().enumerate() {
            if f.template.is_some() || f.effects.asynchronous {
                continue;
            }
            let i = self.units.partition_point(|u| u.offset <= f.at) - 1;
            let g = &mut groups[i];
            if !g.path.is_absolute() {
                continue;
            }
            g.indices.push(j);
            if let Some((_, fingerprint)) = self.locations.get(&j) {
                g.key.push_str(fingerprint);
            } else {
                g.reusable = false
            }
            if f.params
                .iter()
                .any(|p| matches!(p.ty, syntax::Ty::Array(_)))
                || m.values[f.first..f.end]
                    .iter()
                    .any(|v| matches!(v.ty, syntax::Ty::Array(_)))
            {
                g.reusable = false
            }
        }
        groups.retain(|g| !g.indices.is_empty());
        for g in &mut groups {
            g.key = key("llvm", &g.key);
            if g.reusable && g.indices.iter().all(|i| self.proofs.contains_key(i)) {
                if let Some(ir) = read(&g.key).and_then(|v| String::from_utf8(v).ok()) {
                    g.ir = ir;
                    g.hit = true;
                }
            }
            trace("llvm", g.hit, &g.path);
        }
        groups
    }
}

pub fn object(
    recipe: &[u8],
    path: &Path,
    dest: &Path,
    compile: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let k = key("object", &sha256(recipe));
    if let Some(data) = read(&k) {
        trace("object", true, path);
        return fs::write(dest, data).map_err(|e| e.to_string());
    }
    trace("object", false, path);
    compile()?;
    if let Ok(data) = fs::read(dest) {
        write(&k, data)
    }
    Ok(())
}

fn keys(l: &Loader) -> Vec<String> {
    let graph: Vec<_> = l
        .modules
        .iter()
        .enumerate()
        .map(|(i, u)| {
            let mut edges: Vec<_> = u.imports.iter().collect();
            edges.sort();
            format!("{i} {:?} {:?} {}", l.sources[i].path, edges, l.digests[i].1)
        })
        .collect();
    // Hash a shared dependency once. A cyclic component falls back to
    // a sorted reachable-set digest, independent of the traversal root.
    fn visit(
        i: usize,
        l: &Loader,
        graph: &[String],
        memo: &mut [Option<String>],
        active: &mut [bool],
    ) -> Option<String> {
        if let Some(d) = &memo[i] {
            return Some(d.clone());
        }
        if std::mem::replace(&mut active[i], true) {
            return None;
        }
        let mut edges: Vec<_> = l.modules[i].imports.values().copied().collect();
        edges.sort_unstable();
        edges.dedup();
        let mut text = graph[i].clone();
        for j in edges {
            text.push_str(&visit(j, l, graph, memo, active)?);
        }
        let d = sha256(text.as_bytes());
        active[i] = false;
        memo[i] = Some(d.clone());
        Some(d)
    }
    let mut memo = vec![None; graph.len()];
    let mut active = vec![false; graph.len()];
    (0..graph.len())
        .map(|i| {
            let d = visit(i, l, &graph, &mut memo, &mut active).unwrap_or_else(|| {
                active.fill(false);
                let mut seen = vec![false; graph.len()];
                let mut stack = vec![i];
                while let Some(j) = stack.pop() {
                    if !std::mem::replace(&mut seen[j], true) {
                        stack.extend(l.modules[j].imports.values().copied());
                    }
                }
                let mut text = format!("root {i}");
                for (j, yes) in seen.into_iter().enumerate() {
                    if yes {
                        text.push_str(&graph[j]);
                        text.push('\n');
                    }
                }
                sha256(text.as_bytes())
            });
            key("checked", &format!("{}{d}", l.digests[i].0))
        })
        .collect()
}

// Interface projection. An ordinary module without effect/array/instance
// dependencies can export just its declarations, checked contracts and a
// successful check receipt. Code generation additionally needs the matching
// validated object. Strict verification and certificates require full bodies.
pub struct Summary {
    // Check-only callers often drop every imported function. Defer their
    // signatures until the current graph demonstrates a need for them.
    functions: Option<Vec<u8>>,
    calls: Vec<(String, Vec<usize>)>,
    key: String,
    contracts: HashMap<String, Vec<u8>>,
}
fn summary(b: &[u8], offset: usize, defer: bool) -> Option<(syntax::Unit, String, Summary)> {
    let mut r = Decoder {
        buf: b,
        offset,
        first: 0,
    };
    let key = String::get(&mut r)?;
    let interface = String::get(&mut r)?;
    let mut unit = syntax::Unit::get(&mut r)?;
    let calls = Vec::<(String, Vec<usize>)>::get(&mut r)?;
    let contracts = Vec::<(String, Vec<u8>)>::get(&mut r)?.into_iter().collect();
    let functions = if defer {
        Some(r.buf.to_vec())
    } else {
        unit.program.functions = Vec::get(&mut r)?;
        if !r.buf.is_empty() {
            return None;
        }
        None
    };
    Some((
        unit,
        interface,
        Summary {
            functions,
            key,
            contracts,
            calls,
        },
    ))
}
// A check-only summary is bound to this source AND every imported
// interface. Its old callers need no signature lowering if no live body
// can refer to them. Keep all dependencies of every non-summary module,
// including cycles. Keep type declarations, imports and the entry point.
// Skip the optimization for global extension/dispatch mechanisms.
fn can_trim(l: &Loader) -> bool {
    l.compact.contains_key(&0)
        && l.modules[0]
            .program
            .functions
            .iter()
            .any(|f| f.name == "main" && f.requires.is_empty() && f.ensures.is_empty())
        && !l.modules.iter().any(|u| {
            let p = &u.program;
            !p.foreign.is_empty()
                || !p.traits.is_empty()
                || !p.impls.is_empty()
                || !p.dispatch.is_empty()
                || p.types.iter().any(|t| !t.invariants.is_empty())
        })
}
pub fn trim_callers(l: &mut Loader) {
    if !can_trim(l) {
        return;
    }
    let mut live = vec![false; l.modules.len()];
    let mut todo: Vec<_> = (0..l.modules.len())
        .filter(|i| !l.compact.contains_key(i))
        .collect();
    while let Some(i) = todo.pop() {
        if !std::mem::replace(&mut live[i], true) {
            todo.extend(l.modules[i].imports.values().copied());
        }
    }
    for (i, u) in l.modules.iter_mut().enumerate() {
        if !live[i] {
            u.program.functions.retain(|f| i == 0 && f.name == "main");
        }
    }
}

fn native_key(l: &Loader, i: usize, workers: usize) -> String {
    key("native", &format!("{}:{workers}", l.graph_keys[i]))
}
// Link an immutable, private name for this particular inode. A concurrent
// cache replacement cannot swap the object between verification and ld.
// Keep metadata separate so linkers see only the original object bytes.
pub struct LinkInput(pub PathBuf);
impl Drop for LinkInput {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
fn native_hit(l: &Loader, i: usize, workers: usize) -> Option<LinkInput> {
    let k = native_key(l, i, workers);
    let digest = read(&k)?;
    let dir = cache::private_dir()?;
    let path = dir.join(format!(".link-{}-{i}.o", std::process::id()));
    fs::hard_link(dir.join(format!("{k}.o")), &path).ok()?;
    let pinned = LinkInput(path);
    let meta = pinned.0.symlink_metadata().ok()?;
    if !meta.is_file()
        || meta.uid() != dir.metadata().ok()?.uid()
        || meta.mode() & 0o077 != 0
        || meta.len() > 128 << 20
    {
        return None;
    }
    (sha256(&fs::read(&pinned.0).ok()?).as_bytes() == digest).then_some(pinned)
}
pub fn save_native(l: &Loader, i: usize, workers: usize, obj: &[u8]) {
    let k = native_key(l, i, workers);
    store(&format!("{k}.o"), obj);
    write(&k, sha256(obj).into_bytes())
}
pub fn local_layouts(m: &sdir::Module) -> bool {
    m.dispatch.is_empty()
        && m.foreign.is_empty()
        && !m.functions.iter().any(|f| f.template.is_some())
        && !m.types.iter().any(|r| {
            r.name
                .rsplit_once('$')
                .is_some_and(|(_, n)| n.parse::<usize>().is_ok())
        })
}
pub fn validate(l: &mut Loader) -> Result<(), String> {
    if l.compact.is_empty() && l.native_workers.is_none() && l.editor_keys.is_none() {
        return Ok(());
    }
    l.graph_keys = keys(l);
    let expected = &l.graph_keys;
    // Elide only declarations that trim_callers would remove. If even
    // one user unit is new, stale or live, restore every signature before
    // checking arity, resolving names, or reporting private visibility.
    let drop_functions = can_trim(l)
        && l.modules
            .iter()
            .enumerate()
            .all(|(i, unit)| match l.compact.get(&i) {
                Some(s) => s.key == expected[i],
                None => !l.sources[i].path.is_absolute() && unit.imports.is_empty(),
            });
    for (i, src) in l.sources.iter_mut().enumerate() {
        let Some(summary) = l.compact.get_mut(&i) else {
            continue;
        };
        let Some(buf) = summary.functions.take() else {
            continue;
        };
        if !drop_functions {
            let text = crate::read_text(&src.path, crate::SOURCE_LIMIT)?;
            if sha256(text.as_bytes()) != l.digests[i].0 {
                return Err(format!(
                    "{}: source changed during check",
                    src.path.display()
                ));
            }
            src.text = text;
            let mut r = Decoder {
                buf: &buf,
                offset: src.offset,
                first: 0,
            };
            if let Some(declarations) = Vec::get(&mut r).filter(|_| r.buf.is_empty()) {
                l.modules[i].program.functions = declarations;
            } else {
                // Force the full parse recovery path below.
                summary.key.clear();
                summary.calls.clear();
            }
        }
    }
    // Before restoring transitive bodies, check exact direct calls from
    // an unchanged caller against the live exported signature. This is
    // rejection only. Every successful change takes the full normal path.
    for (i, k) in expected.iter().enumerate() {
        let Some(summary) = l.compact.get(&i).filter(|s| s.key != *k) else {
            continue;
        };
        for (qualified, site) in &summary.calls {
            let Some((alias, name)) = qualified.split_once('.') else {
                continue;
            };
            let Some(&j) = l.modules[i].imports.get(alias) else {
                continue;
            };
            let [at, argc] = site[..] else { continue };
            if let Some(f) = l.modules[j].program.functions.iter().find(|f| {
                f.public && f.name == name && f.generics.is_empty() && f.foreign.is_none()
            }) {
                if f.params.len() != argc {
                    let message = format!(
                        "'m{j}${name}' expects {} arguments, got {argc}",
                        f.params.len()
                    );
                    return Err(l.report(syntax::Error(l.sources[i].offset + at, message)));
                }
            }
        }
    }
    let multi = l.sources.iter().filter(|s| s.path.is_absolute()).count() > 1;
    for (i, s) in std::mem::take(&mut l.compact) {
        let mut valid = multi
            && s.key == expected[i]
            && l.editor_keys
                .as_ref()
                .is_none_or(|prev| prev.get(i) == Some(&s.key));
        if let Some(workers) = l.native_workers.filter(|_| valid) {
            if let Some(data) = native_hit(l, i, workers) {
                l.native_objects.insert(i, data);
            } else {
                valid = false
            }
        }
        trace("interface", valid, &l.sources[i].path);
        if valid {
            l.compact.insert(i, s);
        } else {
            // Same text, different binding or dependency surface. Restore
            // all parsed bodies before running ordinary name resolution.
            let src = &l.sources[i];
            l.modules[i].program = full(&l.digests[i].0, src.offset)
                .map(|u| u.0)
                .map_or_else(|| syntax::parse(&src.text, src.offset), Ok)
                .map_err(|e| l.report(e))?
                .program;
        }
    }
    Ok(())
}
impl Plan {
    pub fn has_compact(&self) -> bool {
        self.units.iter().any(|u| u.compact)
    }
    pub fn commit(&self, l: &Loader, m: &sdir::Module) {
        if self.units.is_empty()
            || l.sources.iter().filter(|s| s.path.is_absolute()).count() < 2
            || !local_layouts(m)
        {
            return;
        }
        for (i, u) in self.units.iter().enumerate() {
            if u.compact || !l.sources[i].path.is_absolute() {
                continue;
            }
            let p = &l.modules[i].program;
            if !p.traits.is_empty()
                || !p.impls.is_empty()
                || p.types
                    .iter()
                    .any(|r| !r.generics.is_empty() || !r.invariants.is_empty())
                || p.functions.iter().any(|f| {
                    !f.generics.is_empty()
                        || f.effects != syntax::Effects::default()
                        || f.name.contains('$')
                        || f.params
                            .iter()
                            .any(|p| matches!(p.ty, syntax::Ty::Array(_)))
                })
            {
                continue;
            }
            let mut calls = vec![];
            let mut records = vec![];
            let mut safe = true;
            let mut count = 0;
            for (owner, f) in m
                .functions
                .iter()
                .enumerate()
                .filter(|(_, f)| f.at >= u.offset && f.at <= u.offset + l.sources[i].text.len())
            {
                count += 1;
                let values = &m.values[f.first..f.end];
                if !self.locations.contains_key(&owner)
                    || values.iter().any(|v| matches!(v.ty, syntax::Ty::Array(_)))
                {
                    safe = false;
                    break;
                }
                for v in values {
                    let sdir::Kind::Call(target, args) = &v.kind else {
                        continue;
                    };
                    let Some((prefix, name)) = target.split_once('$') else {
                        continue;
                    };
                    let Some(id) = prefix
                        .strip_prefix('m')
                        .and_then(|x| x.parse::<usize>().ok())
                    else {
                        continue;
                    };
                    if name.contains('$') || v.at < u.offset {
                        continue;
                    }
                    let at = v.at - u.offset;
                    for (alias, &j) in &l.modules[i].imports {
                        let q = format!("{alias}.{name}");
                        if id == j
                            && l.sources[i]
                                .text
                                .get(at..)
                                .is_some_and(|tail| tail.starts_with(&format!("{q}(")))
                        {
                            calls.push((q, vec![at, args.len()]));
                        }
                    }
                }
                if values.iter().any(|v| { matches!(&v.kind, sdir::Kind::Call(n, _) if matches!(n.as_str(), "$requires" | "$ensures")) }) {
                    let Some(spec)=contract(f,m,u.offset) else{safe=false;break};
                    records.push((f.name.to_owned(),spec));
                }
            }
            if !safe || count != p.functions.len() {
                continue;
            }
            let mut program = p.clone();
            for f in &mut program.functions {
                f.body.clear()
            }
            let functions = std::mem::take(&mut program.functions);
            let mut w = Encoder::new(u.offset);
            u.key.put(&mut w);
            l.digests[i].1.put(&mut w);
            syntax::Unit {
                program,
                imports: l.edges[i].clone(),
            }
            .put(&mut w);
            calls.put(&mut w);
            records.put(&mut w);
            functions.put(&mut w);
            write(&key("surface", &l.digests[i].0), w.buf);
        }
    }
}

// Persist only the typed pre/postcondition expressions and old-value
// bindings used by Spec::collect. Never recover a contract by replaying
// the callee body. Complex region predicates stay on the full path.
fn contract(f: &sdir::Function, m: &sdir::Module, offset: usize) -> Option<Vec<u8>> {
    use sdir::{Kind::*, Statement};
    let mut ids = std::collections::BTreeSet::new();
    let mut snapshots = vec![];
    for stmt in &f.body {
        if let Statement::Bind { slot, value, .. } = stmt {
            if f.names[*slot].starts_with("$old") {
                ids.insert(*value);
                snapshots.push(stmt)
            }
        }
    }
    for i in (f.first..f.end).rev() {
        let k = &m.values[i].kind;
        if matches!(k,Call(n,_) if matches!(n.as_str(),"$requires"|"$ensures")) {
            ids.insert(i);
        }
        if !ids.contains(&i) {
            continue;
        }
        match k {
            Call(_, args) => ids.extend(args.iter().map(|a| a.value)),
            Binary(_, a, b) | Index(a, b) => ids.extend([*a, *b]),
            Unary(_, a) | Field(a, _) => {
                ids.insert(*a);
            }
            Slice(a, b, c) => ids.extend([*a, *b, *c]),
            Int(_) | Bool(_) | Tag(_) | Load(_) | Str(_) | Float(_) => (),
            _ => return None,
        }
    }
    let mut w = Encoder::new(offset);
    w.first = f.first;
    let mut map = vec![0; f.end - f.first];
    for (i, id) in ids.iter().enumerate() {
        map[id - f.first] = i
    }
    w.projection = Some(map);
    ids.len().put(&mut w);
    for i in ids {
        m.values[i].put(&mut w)
    }
    snapshots.len().put(&mut w);
    for s in snapshots {
        s.put(&mut w)
    }
    f.names.put(&mut w);
    0usize.put(&mut w);
    Vec::<usize>::new().put(&mut w);
    Some(w.buf)
}
