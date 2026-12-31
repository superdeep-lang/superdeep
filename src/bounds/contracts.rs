//! Predicates use the same versioned terms as body expressions. A spec is
//! interpreted in its caller by substituting values, never mutable places.
use super::*;

#[derive(Clone)]
pub struct Proof {
    pub owner: usize,
    pub id: Id,
    pub kind: &'static str,
    pub obligation: String,
    pub facts: Vec<String>,
    pub witness: Option<Vec<(String, i64)>>,
    pub discharged: bool,
}
#[derive(Clone, Default)]
pub(super) struct Spec {
    pub collections: bool,
    pub pre: Vec<Id>,
    pub snapshots: Vec<Id>,
    pub post: Vec<Id>,
}
impl Spec {
    pub fn collect(f: &Function, v: &[Value]) -> Option<(String, Self)> {
        let mut spec = Self::default();
        for stmt in &f.body {
            if let Statement::Bind { slot, value, .. } = stmt {
                if f.names[*slot].starts_with("$old") {
                    debug_assert_eq!(*slot, f.params.len() + spec.snapshots.len());
                    spec.snapshots.push(*value);
                }
            }
        }
        let mut seen = HashSet::new();
        for node in &v[f.first..f.end] {
            if let Kind::Call(name, args) = &node.kind {
                spec.collections |= collections::predicate(name);
                match name.as_str() {
                    "$requires" => spec.pre.push(args[0].value),
                    "$ensures" if seen.insert(node.at) => spec.post.push(args[0].value),
                    _ => (),
                }
            }
        }
        (!spec.pre.is_empty() || !spec.post.is_empty()).then(|| (f.name.into(), spec))
    }
}
pub fn invariants(body: &Block, v: &[Value]) -> Vec<(Id, Id)> {
    let mut result = vec![];
    for stmt in body {
        if let Statement::Eval(id) = stmt {
            if let Kind::Call(name, args) = &v[*id].kind {
                if name == "$invariant" {
                    result.push((*id, args[0].value));
                    continue;
                }
                if name == "$each" {
                    continue;
                }
            }
        }
        break;
    }
    result
}
impl State {
    pub(super) fn arithmetic_range(
        op: &str,
        (a, b): (i128, i128),
        (c, d): (i128, i128),
    ) -> (i128, i128) {
        match op {
            "+" => (a + c, b + d),
            "-" => (a - d, b - c),
            _ => {
                let ends = [a * c, a * d, b * c, b * d];
                (*ends.iter().min().unwrap(), *ends.iter().max().unwrap())
            }
        }
    }

    fn different(&self, x: Term, y: Term) -> bool {
        self.unequal.contains(&(x, y))
            || self.unequal.contains(&(y, x))
            || self.lt(x, y)
            || self.lt(y, x)
    }
    pub(super) fn interval(&self, x: Term) -> (i128, i128) {
        if let Const(n) = x {
            return (n as i128, n as i128);
        }
        let (mut lo, mut hi) = (i64::MIN as i128, i64::MAX as i128);
        // Propagate integral strict edges as a distance of one, in widened
        // arithmetic. Bound the search even on contradictory (dead) paths.
        let mut edges = self.edges.iter().copied().collect::<Vec<_>>();
        edges.sort_unstable();
        for forward in [true, false] {
            let mut todo = vec![(x, 0i128)];
            let mut seen = HashSet::new();
            while let Some((t, d)) = todo.pop() {
                if !seen.insert(t) {
                    continue;
                }
                if forward {
                    hi = hi.min(
                        if let Const(c) = t {
                            c as i128
                        } else {
                            i64::MAX as i128
                        } - d,
                    );
                } else {
                    lo = lo.max(
                        if let Const(c) = t {
                            c as i128
                        } else {
                            i64::MIN as i128
                        } + d,
                    );
                }
                for &(l, r, strict) in &edges {
                    let (a, b) = if forward { (l, r) } else { (r, l) };
                    if a == t {
                        todo.push((b, d + i128::from(strict)));
                    }
                }
            }
        }
        (lo, hi)
    }
}
impl Analysis<'_> {
    fn label(&self, i: usize) -> String {
        self.names
            .get(i)
            .cloned()
            .unwrap_or_else(|| format!("local{i}"))
    }
    pub(super) fn render(&self, id: Id, args: Option<&[Arg]>) -> String {
        let sub = |x| self.render(x, args);
        match &self.v[id].kind {
            Kind::Load(i) => args
                .and_then(|a| a.get(*i))
                .map_or_else(|| self.label(*i), |a| self.render(a.value, None)),
            Kind::Int(n) => n.to_string(),
            Kind::Bool(v) => v.to_string(),
            Kind::Float(n) => n.to_string(),
            Kind::Call(n, a) => format!(
                "{n}({})",
                a.iter()
                    .map(|a| sub(a.value))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Kind::Binary(op, l, r) => format!("({} {op} {})", sub(*l), sub(*r)),
            Kind::Unary(op, x) => format!("{op} {}", sub(*x)),
            Kind::Field(x, i) => format!("{}.{i}", sub(*x)),
            Kind::Index(x, i) => format!("{}[{}]", sub(*x), sub(*i)),
            _ => format!("value{id}"),
        }
    }
    pub(super) fn record(
        &mut self,
        s: &State,
        id: Id,
        kind: &'static str,
        discharged: bool,
        obligation: String,
    ) {
        if self.discover || self.silent {
            return;
        }
        let mut facts = vec![];
        if !discharged {
            let mut terms = HashMap::new();
            for (&i, &t) in &s.slots {
                let n = self.label(i);
                if let Const(v) = t {
                    facts.push(format!("{n} == {v}"));
                }
                terms
                    .entry(t)
                    .and_modify(|a: &mut String| *a = std::cmp::min(a.clone(), n.clone()))
                    .or_insert(n);
            }
            let name = |t: &Term| match t {
                Const(c) => c.to_string(),
                Version(i) => terms.get(t).cloned().unwrap_or_else(|| format!("v{i}")),
            };
            for &(x, y, b) in &s.edges {
                if terms.contains_key(&x) || terms.contains_key(&y) {
                    facts.push(format!(
                        "{} {} {}",
                        name(&x),
                        if b { "<" } else { "<=" },
                        name(&y)
                    ));
                }
            }
            for (x, y) in &s.unequal {
                facts.push(format!("{} != {}", name(x), name(y)))
            }
            facts.sort();
            facts.dedup();
        }
        self.proofs.push(Proof {
            owner: self.owner,
            id,
            kind,
            obligation,
            facts,
            witness: None,
            discharged,
        });
    }
    pub(super) fn access(&mut self, s: &mut State, base: Id, id: Id, n: Term, x: Term) {
        self.index_limit(s, base, id, n, x, false)
    }
    pub(super) fn index_limit(
        &mut self,
        s: &mut State,
        base: Id,
        id: Id,
        n: Term,
        x: Term,
        inclusive: bool,
    ) {
        let safe = s.le(ZERO, x) && if inclusive { s.le(x, n) } else { s.lt(x, n) };
        if self.silent && !safe {
            self.hazard = true;
        }
        if safe && !self.silent {
            self.marks.push(id);
        }
        self.record(
            s,
            id,
            "bounds",
            safe,
            format!(
                "0 <= {} {} len({})",
                self.render(id, None),
                if inclusive { "<=" } else { "<" },
                self.render(base, None)
            ),
        );
        s.add(ZERO, x, false);
        s.add(x, n, !inclusive);
    }
    pub(super) fn operation(&mut self, s: &State, op: &str, l: Id, r: Id, x: Term, y: Term) {
        let t = &self.v[l].ty;
        if matches!(op, "<<" | ">>") {
            if t.vector() {
                return;
            }
            let safe = *t == Ty::Int && s.le(ZERO, y) && s.lt(y, Const(i64::from(t.bits())));
            self.hazard |= !safe;
            if self.effects.no_panic || self.effects.checked {
                self.record(
                    s,
                    r,
                    "shift",
                    safe,
                    format!("0 <= {} < {}", self.render(r, None), t.bits()),
                );
            }
        }
        if self.effects.checked && t.integer() && matches!(op, "+" | "-" | "*") {
            let (lo, hi) = State::arithmetic_range(op, s.interval(x), s.interval(y));
            let safe = *t == Ty::Int && i64::try_from(lo).is_ok() && i64::try_from(hi).is_ok();
            self.record(
                s,
                r,
                "overflow",
                safe,
                format!(
                    "{} {op} {} fits {t}",
                    self.render(l, None),
                    self.render(r, None)
                ),
            );
        }
        if !matches!(op, "/" | "%") || !t.integer() {
            return;
        }
        let min = Const(i64::MIN);
        let safe = *t == Ty::Int
            && s.different(y, ZERO)
            && (s.different(y, Const(-1)) || s.different(x, min));
        self.hazard |= !safe;
        let b = self.render(r, None);
        self.record(
            s,
            r,
            "division",
            safe,
            format!(
                "{b} != 0 and ({} != MIN or {b} != -1)",
                self.render(l, None)
            ),
        );
    }
    pub(super) fn pre(&mut self, s: &mut State, id: Id, guards: &[Id], a: &[Arg], args: &[Term]) {
        self.formal = Some(args.to_vec());
        for &g in guards {
            let ok = self.prove(s, g);
            self.record(s, id, "requires", ok, self.render(g, Some(a)));
            self.silent = true;
            *s = self.condition(s.clone(), g).0;
            self.silent = false;
        }
        self.formal = None;
    }
    pub(super) fn prove(&mut self, s: &State, id: Id) -> bool {
        self.silent = true;
        self.hazard = false;
        let holds = self.implies(s.clone(), id, true);
        self.silent = false;
        holds && !self.hazard
    }
    pub(super) fn implies(&mut self, mut s: State, id: Id, positive: bool) -> bool {
        match &self.v[id].kind {
            Kind::Call(n, a) if collections::predicate(n) => {
                positive && self.collection(&mut s, n, a, false)
            }
            Kind::Unary(_, x) => self.implies(s, *x, !positive),
            Kind::Binary(o, l, r) if matches!(o.as_str(), "and" | "&&" | "or" | "||") => {
                let and = matches!(o.as_str(), "and" | "&&");
                let left = self.implies(s.clone(), *l, positive);
                if left != (positive == and) {
                    return left;
                }
                let (yes, no) = self.condition(s, *l);
                self.implies(if and { yes } else { no }, *r, positive)
            }
            Kind::Binary(o, l, r) if self.v[*l].ty == Ty::Int => {
                let (x, y) = (self.value(&mut s, *l), self.value(&mut s, *r));
                match (o.as_str(), positive) {
                    ("<", true) | (">=", false) => s.lt(x, y),
                    (">", true) | ("<=", false) => s.lt(y, x),
                    ("<=", true) | (">", false) => s.le(x, y),
                    (">=", true) | ("<", false) => s.le(y, x),
                    ("==", true) | ("!=", false) => s.le(x, y) && s.le(y, x),
                    ("!=", true) | ("==", false) => s.different(x, y),
                    _ => false,
                }
            }
            _ => {
                let x = self.value(&mut s, id);
                let y = Const(i64::from(positive));
                s.le(x, y) && s.le(y, x)
            }
        }
    }
}
