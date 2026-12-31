//! Content facts use the owner slot, never its length (equal lengths do
//! not imply aliasing). Scalar operands capture versions at introduction.
//! No snapshot of the actual elements is generated.
use super::*;

#[derive(Clone, PartialEq, Eq, Hash)]
enum Pattern {
    Bound,
    Scalar(Term),
    Element(usize),
    Unary(String, Box<Pattern>),
    Binary(String, Box<Pattern>, Box<Pattern>),
}
impl Pattern {
    fn reads(&self, slot: usize) -> bool {
        match self {
            Self::Element(i) => slot == *i,
            Self::Unary(_, x) => x.reads(slot),
            Self::Binary(_, x, y) => x.reads(slot) || y.reads(slot),
            _ => false,
        }
    }
}
#[derive(Clone, PartialEq, Eq, Hash)]
struct Fact {
    all: bool,
    lo: Term,
    hi: Term,
    body: Pattern,
}

#[derive(Clone, Default)]
pub(super) struct Memory {
    pub active: bool,
    pub cells: HashMap<(usize, Term), Term>,
    ordered: HashSet<(usize, Term)>,
    quantified: HashSet<Fact>,
    entry: HashMap<usize, Term>,
    pub frames: HashSet<(usize, Term)>,
}
impl Memory {
    pub fn init(&mut self, f: &Function, slots: &HashMap<usize, Term>, values: &[Value]) {
        for (i, p) in f.params.iter().enumerate() {
            if matches!(p.ty, Ty::Array(_) | Ty::Vector(_)) {
                self.entry.insert(i, slots[&i]);
                self.frames.extend(slots.values().map(|&t| (i, t)));
                self.frames.extend(
                    values
                        .iter()
                        .filter_map(|v| {
                            if let Kind::Int(c) = v.kind {
                                Some((i, Const(c)))
                            } else {
                                None
                            }
                        })
                        .take(64),
                );
            }
        }
    }
    pub fn intersect(&mut self, other: &Self) {
        self.cells.retain(|k, v| other.cells.get(k) == Some(v));
        self.ordered.retain(|e| other.ordered.contains(e));
        self.quantified.retain(|e| other.quantified.contains(e));
        self.frames.retain(|e| other.frames.contains(e));
    }
    pub fn forget(&mut self, slot: usize) {
        self.cells.retain(|&(i, _), _| i != slot);
        self.ordered.retain(|&(i, _)| i != slot);
        self.quantified.retain(|q| !q.body.reads(slot));
    }
    pub fn forget_contents(&mut self) {
        self.cells.clear();
        self.ordered.clear();
        self.quantified.clear();
    }
}
pub(super) fn predicate(n: &str) -> bool {
    matches!(n, "$forall" | "$exists" | "$sorted" | "$preserved")
}
pub(super) fn active(values: &[Value], specs: &HashMap<String, Spec>) -> bool {
    values.iter().any(|v| match &v.kind {
        Kind::Call(n, _) => predicate(n) || specs.get(n).is_some_and(|spec| spec.collections),
        _ => false,
    })
}

// Only an undischarged specification guard requires a hard failure in
// ordinary code. Other predicates retain the usual dynamic fallback.
pub fn static_guard(values: &[Value], id: Id) -> bool {
    let has = |x| static_guard(values, x);
    match &values[id].kind {
        Kind::Call(n, args) => predicate(n) || args.iter().any(|a| has(a.value)),
        Kind::Binary(_, l, r) | Kind::Index(l, r) => has(*l) || has(*r),
        Kind::Unary(_, x) | Kind::Field(x, ..) => has(*x),
        _ => false,
    }
}

impl State {
    fn equal(&self, a: Term, b: Term) -> bool {
        self.le(a, b) && self.le(b, a)
    }
    fn cell(&self, slot: usize, index: Term) -> Option<Term> {
        self.memory
            .cells
            .iter()
            .find_map(|(&(i, k), &v)| (i == slot && self.equal(index, k)).then_some(v))
    }
    fn ordered(&self, slot: usize, n: Term) -> bool {
        self.le(n, Const(1))
            || self
                .memory
                .ordered
                .iter()
                .any(|&(i, h)| i == slot && self.le(n, h))
    }
    // Compare positions structurally as well as their known values. An
    // ordered prefix implies order for any two of its members by transitivity.
    fn element_le(&self, slot: usize, a: Term, b: Term) -> bool {
        if let (Some(x), Some(y)) = (self.cell(slot, a), self.cell(slot, b)) {
            if self.le(x, y) {
                return true;
            }
        }
        self.le(ZERO, a)
            && self.le(a, b)
            && self
                .memory
                .ordered
                .iter()
                .any(|&(i, h)| i == slot && self.lt(b, h))
    }
    fn preserves_order(&self, slot: usize, n: Term, k: Term, v: Term) -> bool {
        if self.le(n, Const(1)) {
            return true;
        }
        let prev = self.offset(k, -1).and_then(|index| self.cell(slot, index));
        // Duplicating the left neighbor cannot invert either adjacent pair.
        if self.lt(ZERO, k) && prev.is_some_and(|x| self.equal(x, v)) {
            return true;
        }
        let left = self.equal(k, ZERO) || prev.is_some_and(|x| self.le(x, v));
        left && self.offset(k, 1).is_some_and(|next| {
            self.le(n, next) || self.cell(slot, next).is_some_and(|x| self.le(v, x))
        })
    }
    pub(super) fn offset(&self, x: Term, k: i64) -> Option<Term> {
        if let Const(v) = x {
            return v.checked_add(k).map(Const);
        }
        let op = if k == 1 { "+" } else { "-" };
        self.computed
            .get(&(op.into(), x, Const(1)))
            .copied()
            .or_else(|| {
                self.computed.iter().find_map(|((o, a, b), &z)| {
                    (z == x && *b == Const(1) && o == if k == 1 { "-" } else { "+" }).then_some(*a)
                })
            })
    }
    // A point store can affect only its two adjacent pairs. A bulk write
    // invalidates all touched content; an opaque borrow has no lower bound.
    pub(super) fn change(
        &mut self,
        slot: usize,
        at: Option<Term>,
        value: Option<Term>,
        next: Option<Term>,
    ) {
        if !self.memory.active {
            return;
        }
        let Some(k) = at else {
            self.memory.forget(slot);
            self.memory.frames.retain(|&(i, _)| i != slot);
            return;
        };
        let mut m = self.memory.clone();
        m.frames.retain(|&(i, n)| i != slot || self.le(n, k));
        m.ordered.retain(|&(i, n)| {
            i != slot || self.le(n, k) || value.is_some_and(|v| self.preserves_order(slot, n, k, v))
        });
        // Only a point write has an exact successor. A bulk write may
        // invalidate the entire suffix and an existential may lose its witness.
        m.quantified = m
            .quantified
            .into_iter()
            .filter_map(|mut q| {
                if !q.body.reads(slot) || self.le(q.hi, k) || next.is_some() && self.lt(k, q.lo) {
                    return Some(q);
                }
                if q.all && self.equal(k, q.lo) && self.lt(q.lo, q.hi) {
                    q.lo = next?;
                    return Some(q);
                }
                None
            })
            .collect();
        m.cells
            .retain(|&(i, j), _| i != slot || self.lt(j, k) || next.is_some() && self.lt(k, j));
        if let Some(v) = value {
            m.cells.insert((slot, k), v);
        }
        self.memory = m;
    }
}
impl Analysis<'_> {
    pub(super) fn location(&self, id: Id) -> Option<usize> {
        match &self.v[id].kind {
            Kind::Load(i) if self.formal.is_some() => self.actual.get(*i).copied().flatten(),
            Kind::Load(i) => Some(*i),
            Kind::Call(n, a) if n == "$view" => self.location(a[0].value),
            _ => None,
        }
    }
    fn pattern(&mut self, s: &mut State, id: Id) -> Option<Pattern> {
        use Pattern::*;
        Some(match &self.v[id].kind {
            Kind::Call(n, _) if n == "$bound" => Bound,
            Kind::Int(_) | Kind::Bool(_) | Kind::Load(_)
                if matches!(self.v[id].ty, Ty::Int | Ty::Bool) =>
            {
                Scalar(self.value(s, id))
            }
            Kind::Call(n, a) if n == "len" && matches!(self.v[a[0].value].kind, Kind::Load(_)) => {
                Scalar(self.value(s, id))
            }
            Kind::Index(base, i)
                if self.v[id].ty == Ty::Int
                    && matches!(&self.v[*i].kind,Kind::Call(n,_) if n=="$bound") =>
            {
                Element(self.location(*base)?)
            }
            Kind::Unary(op, x) => Unary(op.clone(), Box::new(self.pattern(s, *x)?)),
            Kind::Binary(op, x, y) => Binary(
                op.clone(),
                Box::new(self.pattern(s, *x)?),
                Box::new(self.pattern(s, *y)?),
            ),
            _ => return None,
        })
    }
    pub(super) fn read(&mut self, s: &mut State, slot: usize, k: Term) -> Term {
        if let Some(v) = s.cell(slot, k) {
            return v;
        }
        let v = self.fresh();
        for (&(i, j), &x) in &s.memory.cells.clone() {
            if i == slot {
                if s.element_le(slot, j, k) {
                    s.add(x, v, false);
                }
                if s.element_le(slot, k, j) {
                    s.add(v, x, false);
                }
            }
        }
        s.memory.cells.insert((slot, k), v);
        for q in s.memory.quantified.clone() {
            if q.all && s.le(q.lo, k) && s.lt(k, q.hi) {
                if let Pattern::Binary(op, x, y) = q.body {
                    if *x == Pattern::Element(slot) {
                        let rhs = match *y {
                            Pattern::Scalar(t) => t,
                            Pattern::Bound => k,
                            _ => continue,
                        };
                        match op.as_str() {
                            "==" => {
                                s.add(v, rhs, false);
                                s.add(rhs, v, false);
                            }
                            "<" | "<=" => s.add(v, rhs, op == "<"),
                            ">" | ">=" => s.add(rhs, v, op == ">"),
                            _ => (),
                        }
                    }
                }
            }
        }
        v
    }

    fn sorted(&mut self, s: &mut State, slot: usize, n: Term) -> bool {
        if s.ordered(slot, n) {
            return true;
        }
        if let Const(end @ 2..=128) = n {
            if (1..end).all(|i| s.element_le(slot, Const(i - 1), Const(i))) {
                return true;
            }
        }
        // Induction step from an ordered prefix and the final pair.
        let Some(last) = s.offset(n, -1) else {
            return false;
        };
        if !s.lt(ZERO, last) || !s.ordered(slot, last) {
            return false;
        }
        let prev = self.arithmetic(s, "-", last, Const(1));
        s.element_le(slot, prev, last)
    }

    // The binder is local to this probe. Checking its body never leaks the
    // hypothesis lo <= i < hi or the bounds of its reads into the caller.
    fn probe(&mut self, s: &State, id: Id, k: Term) -> bool {
        let prev = self.bound.replace(k);
        let yes = self.implies(s.clone(), id, true);
        self.bound = prev;
        yes
    }
    pub(super) fn collection(
        &mut self,
        s: &mut State,
        name: &str,
        a: &[Arg],
        assume: bool,
    ) -> bool {
        let first = a[0].value;
        let x = self.value(s, first);
        let hi = self.value(s, a[1].value);
        if name == "$preserved" {
            let Some(slot) = self.location(first) else {
                return false;
            };
            if self.formal.is_some() {
                return false;
            }
            return s.le(ZERO, hi)
                && s.le(hi, x)
                && s.memory.entry.get(&slot).is_some_and(|&n| s.le(hi, n))
                && (s.equal(hi, ZERO)
                    || s.memory
                        .frames
                        .iter()
                        .any(|&(i, n)| i == slot && s.le(hi, n)));
        }
        let body = a[2].value;
        let sorted = name == "$sorted";
        let lo = if sorted { Const(1) } else { x };
        let all = name != "$exists";
        if assume {
            if sorted {
                s.add(ZERO, hi, false);
                s.add(hi, x, false);
                if let Some(i) = self.location(first) {
                    s.memory.ordered.insert((i, hi));
                }
            } else if let Some(body) = self.pattern(s, body) {
                s.memory.quantified.insert(Fact { lo, hi, all, body });
            }
            if !self.silent {
                let k = self.fresh();
                let mut local = s.clone();
                local.add(lo, k, false);
                local.add(k, hi, true);
                let prev = self.bound.replace(k);
                self.value(&mut local, body);
                self.bound = prev;
            }
            return true;
        }
        if sorted {
            return s.le(ZERO, hi)
                && s.le(hi, x)
                && self
                    .location(first)
                    .is_some_and(|slot| self.sorted(s, slot, hi));
        }
        if s.le(hi, lo) {
            return all;
        }
        if let Some(pat) = self.pattern(s, body) {
            // A sorted prefix lets an observed pivot cover every element on
            // the appropriate side. Two strict partitions also prove absence.
            if all {
                if let Pattern::Binary(op, l, r) = &pat {
                    if let (Pattern::Element(slot), Pattern::Scalar(key)) = (&**l, &**r) {
                        if s.le(ZERO, lo) {
                            for (&(i, index), &value) in &s.memory.cells {
                                if i != *slot {
                                    continue;
                                }
                                if op == ">"
                                    && s.le(ZERO, index)
                                    && s.lt(*key, value)
                                    && s.le(index, lo)
                                    && s.ordered(i, hi)
                                {
                                    return true;
                                }
                                let Some(next) = s.offset(index, 1) else {
                                    continue;
                                };
                                if op == "<"
                                    && s.lt(value, *key)
                                    && s.lt(index, next)
                                    && s.le(hi, next)
                                    && s.ordered(i, next)
                                {
                                    return true;
                                }
                            }
                        }
                        if op == "!=" {
                            let side = |q: &Fact, expected: &str| {
                                q.all
                                    && matches!(&q.body,Pattern::Binary(o,a,b) if o==expected && a==l && b==r)
                            };
                            if s.memory.quantified.iter().any(|a| {
                                side(a, "<")
                                    && s.le(a.lo, lo)
                                    && s.memory
                                        .quantified
                                        .iter()
                                        .any(|b| side(b, ">") && s.le(b.lo, a.hi) && s.le(hi, b.hi))
                            }) {
                                return true;
                            }
                        }
                    }
                }
            }
            for q in s.memory.quantified.clone() {
                if q.body != pat || q.all != all {
                    continue;
                }
                if all && s.le(q.lo, lo) {
                    if s.le(hi, q.hi) {
                        return true;
                    }
                    if s.offset(hi, -1) == Some(q.hi) && s.lt(q.hi, hi) && self.probe(s, body, q.hi)
                    {
                        return true;
                    }
                }
                if !all && s.le(lo, q.lo) && s.le(q.hi, hi) {
                    return true;
                }
            }
        }
        if all {
            if let (Const(l), Const(h)) = (lo, hi) {
                if h.saturating_sub(l) <= 64 {
                    return (l..h).all(|i| self.probe(s, body, Const(i)));
                }
            }
            let mut local = s.clone();
            let k = self.fresh();
            local.add(lo, k, false);
            local.add(k, hi, true);
            self.probe(&local, body, k)
        } else {
            // A constructive witness, not an assumption of non-emptiness.
            let mut candidates: Vec<_> = s
                .terms()
                .into_iter()
                .chain(s.memory.cells.keys().map(|x| x.1))
                .chain([lo])
                .collect();
            candidates.sort_unstable();
            candidates.dedup();
            candidates
                .into_iter()
                .any(|k| s.le(lo, k) && s.lt(k, hi) && self.probe(s, body, k))
        }
    }
}
