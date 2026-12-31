//! Symbolic intervals over signed i64s and collection lengths. Each assignment
//! changes the version in a slot. Relations on the old version stay true (e.g.
//! for a buffer sized from the old value), but no longer describe the new one.
use crate::sdir::*;
mod collections;
mod contracts;
mod witness;
pub use collections::static_guard;
use contracts::Spec;
pub use contracts::{invariants, Proof};
use std::collections::{HashMap, HashSet};
#[derive(Clone, Copy, Eq, Hash, PartialEq, Debug, PartialOrd, Ord)]
enum Term {
    Const(i64),
    Version(usize),
}
use Term::*;
const ZERO: Term = Const(0);
type Edge = (Term, Term, bool); // a <= b, strict if true
#[derive(Clone, Default)]
struct State {
    memory: collections::Memory,
    slots: HashMap<usize, Term>,
    edges: HashSet<Edge>,
    unequal: HashSet<(Term, Term)>,
    computed: HashMap<(String, Term, Term), Term>,
    successors: Vec<(Term, Term)>,
    differences: HashMap<Term, (Term, Term)>,
    halves: HashMap<Term, (Term, Term)>,
}
impl State {
    fn add(&mut self, a: Term, b: Term, strict: bool) {
        if a != b {
            self.edges.insert((a, b, strict));
        }
    }
    fn knows(&self, a: Term, b: Term, strict: bool) -> bool {
        let mut todo = vec![(a, false)];
        let mut seen = HashSet::new();
        while let Some((x, s)) = todo.pop() {
            if (x == b && (s || !strict)) || matches!((x,b),(Const(i),Const(j)) if i<j) {
                return true;
            }
            if !seen.insert((x, s)) {
                continue;
            }
            for &(l, r, t) in &self.edges {
                if x == l {
                    todo.push((r, s || t));
                } else if matches!((x,l),(Const(i),Const(j)) if i<j) {
                    todo.push((r, true));
                }
            }
        }
        false
    }
    fn le(&self, a: Term, b: Term) -> bool {
        self.knows(a, b, false)
    }
    fn lt(&self, a: Term, b: Term) -> bool {
        self.knows(a, b, true)
    }
    fn terms(&self) -> HashSet<Term> {
        let mut terms: HashSet<_> = self.slots.values().copied().collect();
        terms.insert(ZERO);
        for &(x, y, _) in &self.edges {
            terms.insert(x);
            terms.insert(y);
        }
        terms
    }
}
#[derive(Default)]
struct Exits {
    again: Vec<State>,
    done: Vec<State>,
}
struct Analysis<'a> {
    v: &'a [Value],
    specs: HashMap<String, Spec>,
    owner: usize,
    effects: crate::syntax::Effects,
    names: Vec<String>,
    immutable_fields: HashMap<usize, Vec<Term>>,
    payloads: HashMap<(usize, String), Term>,
    proofs: Vec<Proof>,
    formal: Option<Vec<Term>>,
    actual: Vec<Option<usize>>,
    bound: Option<Term>,
    last_index: Option<Term>,
    silent: bool,
    hazard: bool,
    next: usize,
    marks: Vec<Id>,
    loops: Vec<Exits>,
    borrowed: HashSet<usize>,
    inputs: HashMap<String, HashSet<(usize, usize)>>,
    outputs: HashMap<String, Vec<usize>>,
    result_bounds: Vec<usize>,
    discover: bool,
}
mod session;
pub use session::Session;

pub fn analyze(
    m: &mut Module,
    diagnostics: bool,
    mut session: Option<&mut Session>,
    cached: &crate::incremental::Proofs,
) {
    let mut plan = session.as_mut().map(|s| s.prepare(m));
    let mut a = Analysis {
        v: &m.values,
        owner: 0,
        effects: Default::default(),
        names: vec![],
        immutable_fields: HashMap::new(),
        payloads: HashMap::new(),
        proofs: vec![],
        formal: None,
        actual: vec![],
        bound: None,
        last_index: None,
        silent: false,
        hazard: false,
        specs: m
            .functions
            .iter()
            .filter_map(|f| Spec::collect(f, &m.values))
            .collect(),
        next: 0,
        marks: vec![],
        loops: vec![],
        borrowed: HashSet::new(),
        inputs: HashMap::new(),
        outputs: HashMap::new(),
        result_bounds: vec![],
        discover: true,
    };
    // A parallel callback has an implicit call site in the runtime.
    // Facts from ordinary calls alone cannot constrain those arguments.
    let callbacks: HashSet<_> = m
        .values
        .iter()
        .filter_map(|v| match &v.kind {
            Kind::Call(n, _) => n
                .strip_prefix("$par$")
                .or_else(|| n.strip_prefix("$serve$")),
            _ => None,
        })
        .collect();
    // Other internal functions have no unknown callers. First intersect facts at
    // all call sites and all returns, without assuming any summary. Only the
    // second pass may consume those facts, including for recursive calls.
    for discover in [true, false] {
        a.discover = discover;
        a.marks.clear();
        for (i, f) in m.functions.iter().enumerate() {
            let values = &m.values[f.first..f.end];
            // Only functions receiving or passing a scoped array can
            // contribute to the implicit array summaries.
            if discover
                && !f.params.iter().any(|p| matches!(p.ty, Ty::Array(_)))
                && !values.iter().any(|v| matches!(v.ty, Ty::Array(_)))
            {
                continue;
            }
            let (proof_start, mark_start) = (a.proofs.len(), a.marks.len());
            if let Some((proofs, marks)) = cached.get(&i) {
                if !discover {
                    a.proofs.extend_from_slice(proofs);
                    a.marks.extend_from_slice(marks);
                    m.reused += 1;
                }
                continue;
            }
            if let Some((proofs, marks)) = plan.as_ref().and_then(|p| p.get(i)) {
                if !discover {
                    a.proofs.extend_from_slice(proofs);
                    a.marks.extend_from_slice(marks);
                    m.reused += 1;
                }
                continue;
            }
            a.owner = i;
            a.effects = f.effects;
            a.names = f.names.clone();
            a.immutable_fields.clear();
            a.payloads.clear();
            let mut s = State::default();
            a.borrowed.clear();
            for v in &m.values[f.first..f.end] {
                if let Kind::Region(b) = &v.kind {
                    let mut written = HashSet::new();
                    a.writes(b, &mut written);
                    a.borrowed.extend(written);
                }
                if let Kind::Call(_, args) = &v.kind {
                    for arg in args.iter().filter(|x| x.exclusive) {
                        if let Kind::Load(i) = m.values[arg.value].kind {
                            if !matches!(m.values[arg.value].ty, Ty::Array(_)) {
                                a.borrowed.insert(i);
                            }
                        }
                    }
                }
            }
            for (slot, p) in f.params.iter().enumerate() {
                a.unknown(&mut s, slot, &p.ty);
                // A read-only parameter has stable direct fields, even when
                // the type has no constructor precondition. Never reuse
                // field facts for a mutable or replaceable receiver.
                if let Ty::Named(name) = &p.ty {
                    if p.exclusive {
                        continue;
                    }
                    let Some(r) = m.types.iter().find(|r| &r.name == name) else {
                        continue;
                    };
                    let fields: Vec<_> = r.fields.iter().map(|_| a.fresh()).collect();
                    if let Some(spec) = a.specs.get(&format!("$make${name}")).cloned() {
                        a.formal = Some(fields.clone());
                        a.silent = true;
                        for g in spec.pre {
                            s = a.condition(s, g).0;
                        }
                        a.silent = false;
                        a.formal = None;
                    }
                    if r.is_enum {
                        for ((case, _), term) in r.fields.iter().zip(&fields) {
                            a.payloads.insert((slot, format!("$br{case}")), *term);
                        }
                    }
                    a.immutable_fields.insert(slot, fields);
                }
            }
            if discover {
                a.result_bounds = f
                    .params
                    .iter()
                    .enumerate()
                    .filter_map(|(i, p)| {
                        (f.ret == Ty::Int && matches!(p.ty, Ty::Array(_))).then_some(i)
                    })
                    .collect();
            } else if let Some(pairs) = a
                .inputs
                .get(f.name)
                .filter(|_| !f.public && !callbacks.contains(f.name))
            {
                // External callers have not participated in the intersection.
                // Return summaries never depend on these caller assumptions.
                for &(idx, arr) in pairs {
                    let x = s.slots[&idx];
                    let n = s.slots[&arr];
                    s.add(ZERO, x, false);
                    s.add(x, n, true);
                }
            }
            s.memory.active = collections::active(values, &a.specs);
            if s.memory.active {
                s.memory.init(f, &s.slots, values);
            }
            a.block(s, &f.body);
            if let Some(p) = plan.as_mut().filter(|_| !discover) {
                p.save(i, &a.proofs[proof_start..], &a.marks[mark_start..]);
            }
            if discover && !a.result_bounds.is_empty() {
                a.outputs
                    .insert(f.name.into(), std::mem::take(&mut a.result_bounds));
            }
        }
    }
    if let (Some(p), Some(cache)) = (plan, session) {
        p.finish(cache);
    }
    m.proven.extend(a.marks);
    m.proofs = a.proofs;
    if diagnostics {
        witness::attach(m, &a.specs);
    }
    for proof in &m.proofs {
        if proof.discharged {
            m.omitted.insert((proof.kind, proof.id));
        }
    }
    // All clauses must hold to use the unchecked entry.
    for p in &m.proofs {
        if !p.discharged {
            m.omitted.remove(&(p.kind, p.id));
        }
    }
}
fn has_length(t: &Ty) -> bool {
    matches!(t, Ty::Str | Ty::Array(_) | Ty::Vector(_)) || t.column_row().is_some()
}

impl Analysis<'_> {
    fn fresh(&mut self) -> Term {
        self.next += 1;
        Version(self.next)
    }
    fn unknown(&mut self, s: &mut State, slot: usize, t: &Ty) {
        let x = self.fresh();
        if has_length(t) {
            s.add(ZERO, x, false);
        }
        if matches!(t, Ty::Int | Ty::Bool) || has_length(t) {
            s.slots.insert(slot, x);
        }
    }
    // Phi nodes are fresh versions. Project only inequalities that hold on
    // every incoming edge, including when two slots formerly shared a value.
    fn join(&mut self, states: Vec<State>) -> Option<State> {
        let mut out = states.first()?.clone();
        if states.len() == 1 {
            return Some(out);
        }
        for other in &states[1..] {
            out.memory.intersect(&other.memory);
        }
        out.unequal
            .retain(|e| states.iter().all(|s| s.unequal.contains(e)));
        out.computed
            .retain(|k, v| states.iter().all(|s| s.computed.get(k) == Some(v)));
        out.edges
            .retain(|e| states.iter().all(|s| s.edges.contains(e)));
        out.slots
            .retain(|i, _| states.iter().all(|s| s.slots.contains_key(i)));
        let mut keys = vec![(None, ZERO)];
        for (&i, v) in &mut out.slots {
            if states.iter().any(|s| s.slots[&i] != *v) {
                *v = self.fresh();
            }
            keys.push((Some(i), *v));
        }
        for &(i, x) in &keys {
            for &(j, y) in &keys {
                if x == y {
                    continue;
                }
                let all = |strict| {
                    states.iter().all(|s| {
                        s.knows(
                            i.map_or(ZERO, |k| s.slots[&k]),
                            j.map_or(ZERO, |k| s.slots[&k]),
                            strict,
                        )
                    })
                };
                if all(false) {
                    out.add(x, y, all(true));
                }
            }
        }
        Some(out)
    }
    fn arithmetic(&mut self, s: &mut State, op: &str, x: Term, y: Term) -> Term {
        if let (Const(a), Const(b)) = (x, y) {
            match op {
                "+" => return Const(a.wrapping_add(b)),
                "-" => return Const(a.wrapping_sub(b)),
                "*" => return Const(a.wrapping_mul(b)),
                "/" if a.checked_div(b).is_some() => return Const(a / b),
                "%" if a.checked_rem(b).is_some() => return Const(a % b),
                "&" => return Const(a & b),
                _ => (),
            }
        }
        if s.memory.active && y == Const(1) && matches!(op, "+" | "-") {
            if let Some(t) = s.offset(x, if op == "+" { 1 } else { -1 }) {
                return t;
            }
        }
        let key = (op.to_string(), x, y);
        if let Some(z) = s.computed.get(&key) {
            return *z;
        }
        let z = self.fresh();
        s.computed.insert(key, z);
        if matches!(op, "+" | "-" | "*") {
            let (c, d) = s.interval(y);
            let (lo, hi) = State::arithmetic_range(op, s.interval(x), (c, d));
            if let (Ok(l), Ok(h)) = (i64::try_from(lo), i64::try_from(hi)) {
                s.add(Const(l), z, false);
                s.add(z, Const(h), false);
                if op == "+" && c >= 0 || op == "-" && d <= 0 {
                    s.add(x, z, if op == "+" { c > 0 } else { d < 0 });
                }
                if op == "-" && c >= 0 || op == "+" && d <= 0 {
                    s.add(z, x, if op == "-" { c > 0 } else { d < 0 });
                }
            }
        }
        if op == "%" && s.le(ZERO, x) && s.lt(ZERO, y) {
            s.add(ZERO, z, false);
            s.add(z, y, true);
        }
        // Differences of two nonnegative signed integers cannot overflow.
        if op == "-" && s.le(ZERO, x) && s.le(ZERO, y) {
            s.differences.insert(z, (x, y));
            s.add(z, x, s.lt(ZERO, y));
            if s.le(y, x) {
                s.add(ZERO, z, s.lt(y, x));
            }
        }
        if op == "/" && y == Const(2) {
            if let Some(&(hi, lo)) = s.differences.get(&x) {
                s.halves.insert(z, (hi, lo));
            }
        }
        if op == "+" {
            if let Some(&(hi, lo)) = s.halves.get(&y) {
                if x == lo && s.lt(lo, hi) {
                    s.add(lo, z, false);
                    s.add(z, hi, true);
                }
            }
        }
        match (op, y) {
            ("&", _) => {
                for mask in [x, y] {
                    if s.le(ZERO, mask) {
                        s.add(ZERO, z, false);
                        s.add(z, mask, false);
                    }
                }
            }
            ("+", Const(1)) => {
                // Strict upper bound proves the increment cannot wrap.
                for upper in s.terms() {
                    if s.lt(x, upper) {
                        s.add(x, z, true);
                        s.add(z, upper, false);
                    }
                }
            }
            ("-", Const(1)) => {
                for lower in s.terms() {
                    if s.lt(lower, x) {
                        s.add(lower, z, false);
                        s.add(z, x, true);
                    }
                }
            }
            _ => (),
        }
        if op == "+" && y == Const(1) && s.lt(x, z) {
            for (a, b) in s.successors.clone() {
                if s.le(a, x) {
                    s.add(b, z, false);
                }
                if s.le(x, a) {
                    s.add(z, b, false);
                }
            }
            s.successors.push((x, z));
        }
        z
    }
    fn value(&mut self, s: &mut State, id: Id) -> Term {
        use Kind::*;
        let v = &self.v[id];
        let t = match &v.kind {
            Region(b) => {
                if let Some(next) = self.block(s.clone(), b) {
                    *s = next;
                }
                self.fresh()
            }
            Int(n) => Const(*n),
            Bool(b) => Const(i64::from(*b)),
            Load(i) => {
                if let Some(terms) = &self.formal {
                    terms
                        .get(*i)
                        .or_else(|| terms.last())
                        .copied()
                        .unwrap_or_else(|| self.fresh())
                } else {
                    s.slots.get(i).copied().unwrap_or_else(|| self.fresh())
                }
            }
            Str(b) => Const(b.len() as i64),
            Array(a) => {
                for &e in a {
                    self.value(s, e);
                }
                Const(a.len() as i64)
            }
            // Derived comparisons and encoders borrow enum payloads. Only
            // a read-only parameter's same variant has stable length.
            Call(n, args)
                if n.starts_with("$br")
                    && self.formal.is_none()
                    && matches!(self.v[args[0].value].kind,Load(i) if self.payloads.contains_key(&(i,n.clone()))) =>
            {
                let Load(i) = self.v[args[0].value].kind else {
                    unreachable!()
                };
                self.payloads[&(i, n.clone())]
            }
            Call(n, _) if n == "$bound" => self.bound.expect("bound specification variable"),
            Call(n, a) if n == "$spec_assert" => {
                let guard = a[0].value;
                let ok = self.prove(s, guard);
                self.record(s, id, "assert", ok, self.render(guard, None));
                *s = self.condition(s.clone(), guard).0;
                self.fresh()
            }
            Call(n, a) if collections::predicate(n) => {
                let mut local = s.clone();
                self.collection(&mut local, n, a, true);
                self.fresh()
            }
            Call(n, a)
                if matches!(
                    n.as_str(),
                    "$requires" | "$ensures" | "$each" | "$invariant"
                ) =>
            {
                let arg = a[0].value;
                if n != "$requires" {
                    let ok = self.prove(s, arg);
                    let kind = if n == "$ensures" {
                        "ensures"
                    } else {
                        "invariant"
                    };
                    self.record(s, id, kind, ok, self.render(arg, None));
                }
                *s = self.condition(s.clone(), arg).0;
                self.fresh()
            }
            Call(n, a) if n == "assert" => {
                if self.effects.no_panic {
                    let ok = self.prove(s, a[0].value);
                    self.record(s, id, "assert", ok, self.render(a[0].value, None));
                }
                let (yes, _) = self.condition(s.clone(), a[0].value);
                *s = yes;
                self.fresh()
            }
            Call(n, a) => {
                let mut args = vec![];
                for arg in a {
                    args.push(self.value(s, arg.value));
                }
                if n.starts_with("$simd$load$") || n == "$simd$store" {
                    let lanes = if n == "$simd$store" {
                        self.v[a[2].value].ty.width()
                    } else {
                        v.ty.width()
                    };
                    let (len, off) = (args[0], args[1]);
                    let width = Const(lanes as i64);
                    let limit = self.arithmetic(s, "-", len, width);
                    let end = self.arithmetic(s, "+", off, width);
                    // A wrapped positive offset + width is negative and cannot
                    // prove the range, even if the signed upper test succeeds.
                    let exclusive = self.arithmetic(s, "-", len, Const(lanes as i64 - 1));
                    // Allocators and exported buffer views bound elements by
                    // i64::MAX / stride. For multi-byte lanes an offset already
                    // bounded by length has ample headroom to add the width.
                    let typed = matches!(&self.v[a[0].value].ty,Ty::Vector(item)|Ty::Array(item) if item.bits()>8);
                    let no_wrap = s.le(ZERO, end)
                        || s.le(off, Const(i64::MAX - lanes as i64))
                        || (typed && s.le(off, len));
                    let safe = s.le(ZERO, off)
                        && (s.le(off, limit)
                            || s.lt(off, exclusive)
                            // A for-range captures the initial length. A loop may
                            // give the current descriptor a fresh, nonshrinking version.
                            || s.differences.iter().any(|(&bound,&(old,n))|n==Const(lanes as i64-1) && s.lt(off,bound) && s.le(old,len))
                            || (no_wrap && s.le(end, len)));
                    let at = a[1].value;
                    if self.silent && !safe {
                        self.hazard = true
                    }
                    if safe && !self.silent {
                        self.marks.push(at)
                    }
                    self.record(
                        s,
                        at,
                        "bounds",
                        safe,
                        format!(
                            "0 <= {} <= len({}) - {lanes}",
                            self.render(at, None),
                            self.render(a[0].value, None)
                        ),
                    );
                }
                if matches!(n.as_str(), "$simd$lane" | "$simd$extract" | "$simd$replace") {
                    let w = self.v[a[0].value].ty.width();
                    let ok = s.le(ZERO, args[1]) && s.lt(args[1], Const(w as i64));
                    if ok && !self.silent {
                        self.marks.push(a[1].value)
                    }
                    if !ok && self.silent {
                        self.hazard = true
                    }
                    self.record(
                        s,
                        a[1].value,
                        "bounds",
                        ok,
                        format!("0 <= {} < {w}", self.render(a[1].value, None)),
                    );
                }
                if n == "crc32_slice" {
                    let (len, first, end) = (args[1], args[2], args[3]);
                    let safe = s.le(ZERO, first) && s.le(first, end) && s.le(end, len);
                    self.record(
                        s,
                        id,
                        "range",
                        safe,
                        format!(
                            "0 <= {} <= {} <= len({})",
                            self.render(a[2].value, None),
                            self.render(a[3].value, None),
                            self.render(a[1].value, None)
                        ),
                    );
                    let result = self.fresh();
                    s.add(ZERO, result, false);
                    s.add(result, Const(4294967295), false);
                    return result;
                }
                if n == "copy_match" {
                    let (len, first, end, distance) = (args[0], args[1], args[2], args[3]);
                    let safe = s.lt(ZERO, distance)
                        && s.le(distance, first)
                        && s.le(first, end)
                        && s.le(end, len);
                    self.record(
                        s,
                        id,
                        "range",
                        safe,
                        format!(
                            "0 < {} <= {} <= {} <= len({})",
                            self.render(a[3].value, None),
                            self.render(a[1].value, None),
                            self.render(a[2].value, None),
                            self.render(a[0].value, None)
                        ),
                    );
                }
                if matches!(n.as_str(), "$vec_truncate" | "$vec_insert") {
                    self.index_limit(s, a[0].value, a[1].value, args[0], args[1], true);
                } else if n == "replace_at" || n == "$vec_remove" {
                    self.access(s, a[0].value, a[1].value, args[0], args[1]);
                }
                let spec = self.specs.get(n).cloned();
                if let Some(spec) = &spec {
                    self.actual = a.iter().map(|a| self.location(a.value)).collect();
                    self.pre(s, id, &spec.pre, a, &args);
                    if !spec.snapshots.is_empty() {
                        self.formal = Some(args.clone());
                        self.silent = true;
                        for &g in &spec.snapshots {
                            args.push(self.value(s, g));
                        }
                        self.silent = false;
                        self.formal = None;
                    }
                } else if let Some(cb) = n
                    .strip_prefix("$par$")
                    .or_else(|| n.strip_prefix("$serve$"))
                {
                    if let Some(spec) = self.specs.get(cb).cloned() {
                        for guard in spec.pre {
                            self.record(
                                s,
                                id,
                                "requires",
                                false,
                                format!("callback {cb}: {}", self.render(guard, None)),
                            );
                        }
                    }
                }
                for arg in a {
                    let e = &self.v[arg.value];
                    if s.memory.active
                        && arg.exclusive
                        && has_length(&e.ty)
                        && !matches!(n.as_str(), "reserve" | "$view")
                    {
                        if let Some(slot) = self.location(arg.value) {
                            let at = match n.as_str() {
                                "copy_match" | "replace_at" => Some(args[1]),
                                "push" => Some(args[0]),
                                _ => None,
                            };
                            let next = (n == "replace_at")
                                .then(|| self.arithmetic(s, "+", args[1], Const(1)));
                            s.change(slot, at, None, next)
                        }
                    }
                    if arg.exclusive && !matches!(e.ty, Ty::Array(_)) {
                        if let Load(slot) = e.kind {
                            // Element replacement cannot change the descriptor. A successful
                            // append grows the length. Other inout calls can replace it.
                            if n == "$vec_clear" {
                                s.slots.insert(slot, Const(0));
                            } else if n == "$vec_remove" {
                                let shorter = self.arithmetic(s, "-", args[0], Const(1));
                                s.slots.insert(slot, shorter);
                                s.add(ZERO, shorter, false);
                            } else if n == "resize" || n == "$vec_truncate" {
                                // The old length may have shrunk. Only the new
                                // extent is valid on the returning edge.
                                s.slots.insert(slot, args[1]);
                                s.add(ZERO, args[1], false);
                            } else if !matches!(
                                n.as_str(),
                                "replace_at" | "reserve" | "copy_match" | "$view" | "$simd$store"
                            ) && !n.starts_with("$par$")
                            {
                                let old = s.slots.get(&slot).copied();
                                self.unknown(s, slot, &e.ty);
                                if let (Some(len), "push" | "$vec_insert") = (old, n.as_str()) {
                                    s.add(len, s.slots[&slot], true);
                                    let grew = self.arithmetic(s, "+", len, Const(1));
                                    s.slots.insert(slot, grew);
                                }
                            }
                        }
                    }
                }
                if self.discover
                    && a.iter()
                        .any(|arg| matches!(self.v[arg.value].ty, Ty::Array(_)))
                {
                    let mut proven = HashSet::new();
                    for (i, arg) in a.iter().enumerate() {
                        if arg.exclusive || self.v[arg.value].ty != Ty::Int || !s.le(ZERO, args[i])
                        {
                            continue;
                        }
                        for (j, other) in a.iter().enumerate() {
                            if matches!(self.v[other.value].ty, Ty::Array(_))
                                && s.lt(args[i], args[j])
                            {
                                proven.insert((i, j));
                            }
                        }
                    }
                    self.inputs
                        .entry(n.clone())
                        .and_modify(|old| old.retain(|e| proven.contains(e)))
                        .or_insert(proven);
                }
                if n == "$vec" || n == "$columns" {
                    ZERO
                } else if n == "len" || n == "buffer" || n == "$view" {
                    args[0]
                } else {
                    let result = self.fresh();
                    // The miss sentinel is -1. An empty substring can
                    // match at the end, but a byte cannot.
                    if n == "find_byte" || n == "find_from" {
                        s.add(Const(-1), result, false);
                        s.add(result, args[0], n == "find_byte" || s.lt(ZERO, args[1]));
                    }
                    if !self.discover {
                        if let Some(arrays) = self.outputs.get(n) {
                            for &arr in arrays {
                                s.add(ZERO, result, false);
                                s.add(result, args[arr], true);
                            }
                        }
                    }
                    if let Some(spec) = spec {
                        for (i, arg) in a.iter().enumerate() {
                            if arg.exclusive {
                                args[i] = match self.v[arg.value].kind {
                                    Load(slot) => {
                                        s.slots.get(&slot).copied().unwrap_or_else(|| self.fresh())
                                    }
                                    _ => self.fresh(),
                                }
                            }
                        }
                        args.push(result);
                        self.formal = Some(args);
                        self.silent = true;
                        for guard in spec.post {
                            *s = self.condition(s.clone(), guard).0;
                        }
                        self.silent = false;
                        self.formal = None;
                    }
                    result
                }
            }
            Binary(o, _, _) if matches!(o.as_str(), "and" | "or" | "&&" | "||") => {
                let (a, b) = self.condition(s.clone(), id);
                *s = self.join(vec![a, b]).unwrap();
                self.fresh()
            }
            Binary(o, l, r) => {
                let (x, y) = (self.value(s, *l), self.value(s, *r));
                self.operation(s, o, *l, *r, x, y);
                if v.ty == Ty::Int {
                    self.arithmetic(s, o, x, y)
                } else {
                    self.fresh()
                }
            }
            Index(b, i) => {
                let n = self.value(s, *b);
                let x = self.value(s, *i);
                self.access(s, *b, *i, n, x);
                self.last_index = Some(x);
                if s.memory.active
                    && v.ty == Ty::Int
                    && matches!(self.v[*b].ty, Ty::Array(_) | Ty::Vector(_))
                {
                    if let Some(slot) = self.location(*b) {
                        return self.read(s, slot, x);
                    }
                }
                let result = self.fresh();
                if self.v[*b].ty == Ty::Str {
                    s.add(ZERO, result, false);
                    s.add(result, Const(256), true);
                }
                result
            }
            // Individual columns cannot be resized independently.
            Field(x, _) if self.v[*x].ty.column_row().is_some() => self.value(s, *x),
            Unary(op, x) if op == "-" && v.ty.integer() => {
                let a = self.value(s, *x);
                if self.effects.checked {
                    self.record(
                        s,
                        id,
                        "overflow",
                        v.ty == Ty::Int && s.lt(Const(i64::MIN), a),
                        format!("{} != MIN", self.render(*x, None)),
                    );
                }
                if v.ty != Ty::Int {
                    return self.fresh();
                }
                self.arithmetic(s, "-", ZERO, a)
            }
            Field(x, j)
                if self.formal.is_none()
                    && matches!(self.v[*x].kind,Load(i) if self.immutable_fields.contains_key(&i)) =>
            {
                let Load(i) = self.v[*x].kind else {
                    unreachable!()
                };
                self.immutable_fields[&i][*j]
            }
            Unary(_, x) | Field(x, _) => {
                self.value(s, *x);
                self.fresh()
            }
            Slice(b, l, h) => {
                let n = self.value(s, *b);
                let a = self.value(s, *l);
                let z = self.value(s, *h);
                self.record(
                    s,
                    *l,
                    "slice",
                    s.le(ZERO, a) && s.le(a, z) && s.le(z, n),
                    format!(
                        "0 <= {} <= {} <= len({})",
                        self.render(*l, None),
                        self.render(*h, None),
                        self.render(*b, None)
                    ),
                );
                s.add(ZERO, a, false);
                s.add(a, z, false);
                s.add(z, n, false);
                self.arithmetic(s, "-", z, a)
            }
            _ => self.fresh(),
        };
        if has_length(&v.ty) {
            s.add(ZERO, t, false);
        }
        t
    }
    fn condition(&mut self, mut s: State, id: Id) -> (State, State) {
        match &self.v[id].kind {
            Kind::Call(n, a) if collections::predicate(n) => {
                let no = s.clone();
                self.collection(&mut s, n, a, true);
                (s, no)
            }
            Kind::Unary(_, x) => {
                let (yes, no) = self.condition(s, *x);
                (no, yes)
            }
            Kind::Binary(op, l, r) if matches!(op.as_str(), "and" | "&&") => {
                let (yes, no) = self.condition(s, *l);
                let (a, b) = self.condition(yes, *r);
                (a, self.join(vec![no, b]).unwrap())
            }
            Kind::Binary(op, l, r) if matches!(op.as_str(), "or" | "||") => {
                let (yes, no) = self.condition(s, *l);
                let (a, b) = self.condition(no, *r);
                (self.join(vec![yes, a]).unwrap(), b)
            }
            Kind::Binary(op, l, r) if self.v[*l].ty == Ty::Int => {
                let (x, y) = (self.value(&mut s, *l), self.value(&mut s, *r));
                let mut no = s.clone();
                match op.as_str() {
                    "<" => {
                        s.add(x, y, true);
                        no.add(y, x, false);
                    }
                    "<=" => {
                        s.add(x, y, false);
                        no.add(y, x, true);
                    }
                    ">" => {
                        s.add(y, x, true);
                        if s.le(ZERO, y) {
                            if let Some(&(hi, lo)) = s.differences.get(&x) {
                                s.add(lo, hi, true);
                            }
                        }
                        no.add(x, y, false);
                    }
                    ">=" => {
                        s.add(y, x, false);
                        no.add(x, y, true);
                    }
                    "==" => {
                        no.unequal.insert((x, y));
                        s.add(x, y, false);
                        s.add(y, x, false);
                    }
                    "!=" => {
                        s.unequal.insert((x, y));
                        no.add(x, y, false);
                        no.add(y, x, false);
                    }
                    _ => (),
                }
                (s, no)
            }
            _ => {
                let t = self.value(&mut s, id);
                let mut no = s.clone();
                if self.v[id].ty == Ty::Bool {
                    s.add(Const(1), t, false);
                    s.add(t, Const(1), false);
                    no.add(ZERO, t, false);
                    no.add(t, ZERO, false);
                }
                (s, no)
            }
        }
    }
    fn block(&mut self, mut s: State, body: &Block) -> Option<State> {
        use Statement::*;
        for stmt in body {
            match stmt {
                Update { .. } | Define(..) | Histogram { .. } | Scan { .. } => {
                    unreachable!("analysis precedes scheduling")
                }
                Bind { slot, value, .. } => {
                    let x = self.value(&mut s, *value);
                    if s.memory.active {
                        if let Kind::Array(items) = &self.v[*value].kind {
                            for (i, &item) in items.iter().enumerate() {
                                if let Kind::Int(k) = self.v[item].kind {
                                    s.memory.cells.insert((*slot, Const(i as i64)), Const(k));
                                }
                            }
                        }
                    }
                    if matches!(self.v[*value].ty, Ty::Int | Ty::Bool)
                        || has_length(&self.v[*value].ty)
                    {
                        s.slots.insert(*slot, x);
                    }
                }
                Store(l, op, r) => {
                    let x = self.value(&mut s, *l);
                    let at = self.last_index;
                    let y = self.value(&mut s, *r);
                    if s.memory.active {
                        if let Kind::Index(base, _) = self.v[*l].kind {
                            if let Some(slot) = self.location(base) {
                                let v = (op == "=" && self.v[*l].ty == Ty::Int).then_some(y);
                                let next = at.map(|k| self.arithmetic(&mut s, "+", k, Const(1)));
                                s.change(slot, at, v, next);
                            }
                        } else if let Kind::Load(slot) = self.v[*l].kind {
                            if has_length(&self.v[*l].ty) {
                                s.change(slot, None, None, None);
                            }
                        }
                    }
                    self.operation(&s, op.trim_end_matches('='), *l, *r, x, y);
                    if let Kind::Load(i) = self.v[*l].kind {
                        if matches!(self.v[*l].ty, Ty::Int | Ty::Bool) {
                            let z = if op == "=" {
                                y
                            } else {
                                self.arithmetic(&mut s, &op[..op.len() - 1], x, y)
                            };
                            s.slots.insert(i, z);
                        } else if has_length(&self.v[*l].ty) {
                            if op == "=" {
                                s.slots.insert(i, y);
                            } else {
                                self.unknown(&mut s, i, &Ty::Str);
                            }
                        }
                    }
                }
                Eval(x) => {
                    if !matches!(&self.v[*x].kind,Kind::Call(n,_) if n=="$invariant") {
                        self.value(&mut s, *x);
                        // As in the type checker, a failed assertion with
                        // an explicit message never resumes at the join.
                        if matches!(&self.v[*x].kind, Kind::Call(n, _) if n == "fail") {
                            return None;
                        }
                    }
                }
                Return(e) => {
                    if let Some(x) = e {
                        let result = self.value(&mut s, *x);
                        if self.discover {
                            self.result_bounds
                                .retain(|i| s.le(ZERO, result) && s.lt(result, s.slots[i]));
                        }
                    }
                    return None;
                }
                If(c, a, b, _) => {
                    let (yes, no) = self.condition(s, *c);
                    let states = [self.block(yes, a), self.block(no, b)];
                    s = self.join(states.into_iter().flatten().collect())?;
                }
                Scope(b) | Arena(b) => s = self.block(s, b)?,
                While(c, b, _) => s = self.repeat(s, Some(*c), None, b),
                For {
                    slot,
                    source,
                    end,
                    body,
                    ..
                } => {
                    let start = self.value(&mut s, *source);
                    let range = match end {
                        Some(e) => Some((*slot, start, self.value(&mut s, *e))),
                        None if self.v[*source].ty == Ty::Str => Some((*slot, ZERO, Const(256))),
                        None => None,
                    };
                    s = self.repeat(s, None, range, body);
                }
                Break | Continue => {
                    let exits = self.loops.last_mut().unwrap();
                    if matches!(stmt, Break) {
                        exits.done.push(s);
                    } else {
                        exits.again.push(s);
                    }
                    return None;
                }
            }
        }
        Some(s)
    }
    fn writes(&self, b: &Block, out: &mut HashSet<usize>) {
        use Statement::*;
        for stmt in b {
            match stmt {
                Store(l, _, _) => {
                    if let Kind::Load(i) = self.v[*l].kind {
                        out.insert(i);
                    }
                }
                If(_, l, r, _) => {
                    self.writes(l, out);
                    self.writes(r, out);
                }
                While(_, b, _) | Scope(b) | Arena(b) | For { body: b, .. } => self.writes(b, out),
                _ => (),
            }
        }
    }
    fn repeat(
        &mut self,
        entry: State,
        test: Option<Id>,
        range: Option<(usize, Term, Term)>,
        body: &Block,
    ) -> State {
        // Start with all relations true on entry, then discard every one
        // that fails on a backedge. Calls may rebind exclusive scalar slots.
        let mut writes = self.borrowed.clone();
        self.writes(body, &mut writes);
        let checkpoint = self.marks.len();
        let saved = self.proofs.len();
        let invariants = invariants(body, self.v);
        let mut head = entry.clone();
        // Loop hypotheses reintroduce content invariants after havoc. Frame
        // candidates instead descend by intersection over every backedge.
        head.memory.forget_contents();
        let mut phi = HashMap::new();
        for &i in entry.slots.keys() {
            if writes.contains(&i) {
                let v = self.fresh();
                phi.insert(v, i);
                head.slots.insert(i, v);
            }
        }
        // A captured range end may still refer to the entry length even
        // after its slot gets a phi. Retain this lower bound only if every
        // backedge proves it, including continue paths and nested calls.
        let mut candidates: Vec<Edge> = phi
            .iter()
            .map(|(&v, i)| (entry.slots[i], v, false))
            .collect();
        let mut keys: Vec<_> = head.slots.values().copied().collect();
        keys.push(ZERO);
        let original = |x| phi.get(&x).map_or(x, |i| entry.slots[i]);
        for &x in &keys {
            for &y in &keys {
                if x == y || (!phi.contains_key(&x) && !phi.contains_key(&y)) {
                    continue;
                }
                for strict in [true, false] {
                    if entry.knows(original(x), original(y), strict) {
                        candidates.push((x, y, strict));
                    }
                }
            }
        }
        head.edges.extend(candidates.iter().copied());
        loop {
            self.marks.truncate(checkpoint);
            self.proofs.truncate(saved);
            let mut guarded = head.clone();
            // The actual header guard executes even on a zero-trip loop.
            for &(_, arg) in &invariants {
                guarded = self.condition(guarded, arg).0;
            }
            let (mut work, exit) = if let Some(c) = test {
                self.condition(guarded, c)
            } else {
                (guarded.clone(), guarded)
            };
            if let Some((slot, l, h)) = range {
                let i = self.fresh();
                work.slots.insert(slot, i);
                work.add(l, i, false);
                work.add(i, h, true);
            }
            self.loops.push(Exits::default());
            let fall = self.block(work, body);
            let mut paths = self.loops.pop().unwrap();
            paths.again.extend(fall);
            let before = candidates.len();
            candidates.retain(|&(x, y, strict)| {
                paths.again.iter().all(|s| {
                    let incoming = |x| phi.get(&x).map_or(x, |i| s.slots[i]);
                    s.knows(incoming(x), incoming(y), strict)
                })
            });
            let frames = head.memory.frames.len();
            head.memory
                .frames
                .retain(|e| paths.again.iter().all(|s| s.memory.frames.contains(e)));
            if candidates.len() == before && frames == head.memory.frames.len() {
                if let Some(id) = test.filter(|_| self.effects.total) {
                    // Strict monotonicity on a finite machine range suffices,
                    // even with a moving upper bound. Every continue counts.
                    let progress = paths.again.is_empty()
                        || head.slots.iter().any(|(slot, &x)| {
                            paths
                                .again
                                .iter()
                                .all(|s| s.slots.get(slot).is_some_and(|&y| s.lt(x, y)))
                                || paths
                                    .again
                                    .iter()
                                    .all(|s| s.slots.get(slot).is_some_and(|&y| s.lt(y, x)))
                        });
                    self.record(&head,id,"termination",progress,"one bounded value changes strictly in the same direction on every backedge".into());
                }
                for &(id, arg) in &invariants {
                    let bad = std::iter::once(&entry)
                        .chain(&paths.again)
                        .find(|s| !self.prove(s, arg));
                    self.record(
                        bad.unwrap_or(&entry),
                        id,
                        "invariant",
                        bad.is_none(),
                        self.render(arg, None),
                    );
                }
                paths.done.push(exit);
                return self.join(paths.done).unwrap();
            }
            head.edges = entry.edges.clone();
            head.edges.extend(candidates.iter().copied());
        }
    }
}
