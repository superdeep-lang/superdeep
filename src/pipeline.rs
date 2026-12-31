//! Turn side-effect-free byte predicates into finite truth tables. A pipeline
//! owns one or more integer reductions, optionally with a two-state carry.
//! Any unsupported operation leaves the original ordered region intact.
use crate::sdir::*;
use std::collections::HashMap;
#[derive(Debug)]
pub struct Carry {
    pub state: Id,
    pub yes: usize,
    pub no: usize,
}
#[derive(Debug)]
pub struct Reduction {
    // Sum selected bytes or count matches, then scale modulo 2^64.
    pub sum_bytes: bool,
    pub scale: i64,
    pub counter: Id,
    pub carry: Option<Carry>,
    pub class: Class,
}
pub struct Class {
    pub table: [bool; 256],
    pub method: Method,
}
impl std::fmt::Debug for Class {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        self.method.fmt(f)
    }
}
#[derive(Debug)]
pub enum Method {
    Ranges(Vec<(u8, u8)>),
    UniqueLow([u8; 16]),
    Nibble { lo: [u8; 16], hi: [u8; 16] },
}
impl Class {
    pub fn ranges(table: &[bool; 256]) -> Vec<(u8, u8)> {
        let mut ranges: Vec<(u8, u8)> = vec![];
        for x in 0..=255u8 {
            if !table[x as usize] {
                continue;
            }
            if let Some((_, end)) = ranges.last_mut() {
                if end.checked_add(1) == Some(x) {
                    *end = x;
                    continue;
                }
            }
            ranges.push((x, x));
        }
        ranges
    }
    fn new(table: [bool; 256]) -> Self {
        let ranges = Self::ranges(&table);
        let method = if ranges.len() >= 2 {
            Self::lookup(&table).unwrap_or(Method::Ranges(ranges))
        } else {
            Method::Ranges(ranges)
        };
        Self { table, method }
    }
    fn lookup(table: &[bool; 256]) -> Option<Method> {
        // One candidate per low nibble only needs one shuffle and equality.
        // Empty buckets contain a byte with a different low nibble.
        let mut unique = [0; 16];
        unique[0] = 1;
        let mut rows = [0u16; 16];
        for (byte, &yes) in table.iter().enumerate() {
            if yes {
                unique[byte & 15] = byte as u8;
                rows[byte >> 4] |= 1 << (byte & 15);
            }
        }
        if (0..256).all(|x| table[x] == (unique[x & 15] == x as u8)) {
            return Some(Method::UniqueLow(unique));
        }
        // Each distinct nonempty row gets one bit. Factor the 16x16
        // relation into two 16-byte tables and verify all 256 memberships.
        let (mut lo, mut hi) = ([0; 16], [0; 16]);
        let mut bits = HashMap::new();
        for (i, row) in rows.into_iter().enumerate() {
            if row == 0 {
                continue;
            }
            let bit = bits.len();
            let bit = *bits.entry(row).or_insert(bit);
            if bit >= 8 {
                return None;
            }
            hi[i] = 1 << bit;
            for (j, x) in lo.iter_mut().enumerate() {
                if row & (1 << j) != 0 {
                    *x |= hi[i];
                }
            }
        }
        (0..256)
            .all(|x| table[x] == (lo[x & 15] & hi[x >> 4] != 0))
            .then_some(Method::Nibble { lo, hi })
    }
}
struct Planner<'a> {
    v: &'a [Value],
    predicates: HashMap<&'a str, Id>,
    types: &'a [crate::syntax::Record],
    proven: &'a std::collections::HashSet<Id>,
}
pub fn optimize(m: &mut Module) {
    let predicates = m
        .functions
        .iter()
        .filter_map(|f| {
            if f.params.len() != 1
                || f.params[0].exclusive
                || f.params[0].ty != Ty::Int
                || f.ret != Ty::Bool
            {
                return None;
            }
            if let [Statement::Return(Some(x))] = f.body.as_slice() {
                Some((f.name, *x))
            } else {
                None
            }
        })
        .collect();
    let planner = Planner {
        v: &m.values,
        predicates,
        types: m.types,
        proven: &m.proven,
    };
    for f in &mut m.functions {
        planner.block(&mut f.body);
    }
    stream_inputs(m);
}
impl Planner<'_> {
    fn eval(&self, id: Id, slot: usize, byte: i64, budget: &mut usize) -> Option<i64> {
        *budget = budget.checked_sub(1)?;
        match &self.v[id].kind {
            Kind::Load(i) if *i == slot => Some(byte),
            Kind::Int(n) => Some(*n),
            Kind::Bool(b) => Some(*b as i64),
            Kind::Unary(op, v) => {
                let x = self.eval(*v, slot, byte, budget)?;
                Some(match op.as_str() {
                    "not" | "!" => i64::from(x == 0),
                    "-" => x.wrapping_neg(),
                    "~" => !x,
                    _ => return None,
                })
            }
            Kind::Binary(op, l, r) => {
                let a = self.eval(*l, slot, byte, budget)?;
                let b = self.eval(*r, slot, byte, budget)?;
                Some(match op.as_str() {
                    "==" => (a == b) as i64,
                    "!=" => (a != b) as i64,
                    "<" => (a < b) as i64,
                    "<=" => (a <= b) as i64,
                    ">" => (a > b) as i64,
                    ">=" => (a >= b) as i64,
                    "&" | "and" | "&&" => a & b,
                    "|" | "or" | "||" => a | b,
                    "^" => a ^ b,
                    "+" => a.wrapping_add(b),
                    "-" => a.wrapping_sub(b),
                    "*" => a.wrapping_mul(b),
                    _ => return None,
                })
            }
            Kind::Call(name, args) if args.len() == 1 => {
                let body = *self.predicates.get(name.as_str())?;
                let arg = self.eval(args[0].value, slot, byte, budget)?;
                self.eval(body, 0, arg, budget)
            }
            _ => None,
        }
    }
    // Recognize the same side-effect-free place on both sides of an
    // assignment. Never discard evaluation of a user call or a computed index.
    fn same_place(&self, x: Id, y: Id) -> bool {
        match (&self.v[x].kind, &self.v[y].kind) {
            (Kind::Load(a), Kind::Load(b)) => a == b,
            (Kind::Field(a, i), Kind::Field(b, j)) => i == j && self.same_place(*a, *b),
            (Kind::Index(a, i), Kind::Index(b, j)) => {
                self.same_place(*a, *b) && self.same_place(*i, *j)
            }
            _ => false,
        }
    }
    fn one(&self, id: Id) -> bool {
        match &self.v[id].kind {
            Kind::Int(1) => true,
            Kind::Call(n, args) if Ty::named(n).integer() && args.len() == 1 => {
                self.one(args[0].value)
            }
            _ => false,
        }
    }
    fn increment(&self, stmt: &Statement) -> Option<Id> {
        let Statement::Store(dst, op, rhs) = stmt else {
            return None;
        };
        if !self.v[*dst].ty.integer() {
            return None;
        }
        let valid = match (op.as_str(), &self.v[*rhs].kind) {
            ("+=", _) => self.one(*rhs),
            ("=", Kind::Binary(add, x, y)) if add == "+" => {
                (self.same_place(*dst, *x) && self.one(*y))
                    || (self.same_place(*dst, *y) && self.one(*x))
            }
            _ => false,
        };
        valid.then_some(*dst)
    }
    fn counter(&self, stmt: &Statement) -> Option<Id> {
        let dst = self.increment(stmt)?;
        let mut root = dst;
        while let Kind::Field(b, _) = self.v[root].kind {
            root = b;
        }
        self.state(root).map(|_| dst)
    }
    fn histogram(&self, slot: usize, body: &Block) -> Option<Id> {
        let [stmt] = body.as_slice() else {
            return None;
        };
        let dst = self.increment(stmt)?;
        let Kind::Index(b, i) = self.v[dst].kind else {
            return None;
        };
        self.state(b)?;
        (self.state(i) == Some(slot) && self.proven.contains(&i)).then_some(b)
    }
    fn tag(&self, id: Id) -> Option<usize> {
        match self.v[id].kind {
            Kind::Tag(t) => Some(t),
            Kind::Bool(b) => Some(b as usize),
            _ => None,
        }
    }
    fn state(&self, id: Id) -> Option<usize> {
        if let Kind::Load(i) = self.v[id].kind {
            Some(i)
        } else {
            None
        }
    }
    fn state_test(&self, id: Id, slot: usize, yes: usize) -> bool {
        match &self.v[id].kind {
            Kind::Load(i) => *i == slot && yes == 1,
            Kind::Unary(o, x) if matches!(o.as_str(), "not" | "!") => {
                self.state_test(*x, slot, 1 - yes)
            }
            Kind::Binary(eq, l, r) if eq == "==" || eq == "!=" => {
                let tag = if eq == "==" { yes } else { 1 - yes };
                (self.state(*l) == Some(slot) && self.tag(*r) == Some(tag))
                    || (self.state(*r) == Some(slot) && self.tag(*l) == Some(tag))
            }
            _ => false,
        }
    }
    fn transition(&self, reset: &[Statement], active: &[Statement]) -> Option<(Id, Carry)> {
        use Statement::*;
        let [Store(state, op, y)] = reset else {
            return None;
        };
        let slot = self.state(*state)?;
        let yes = self.tag(*y)?;
        if op != "=" {
            return None;
        }
        match &self.v[*state].ty {
            Ty::Bool => (),
            Ty::Named(t)
                if self
                    .types
                    .iter()
                    .any(|r| r.name == *t && r.is_enum && r.fields.len() == 2) => {}
            _ => return None,
        }
        // The state write is independent of a unit counter increment.
        // It can also be outside the guard if the other state is unchanged.
        let (test, inc, set) = match active {
            [If(test, then, other, _)] if other.is_empty() => match then.as_slice() {
                [a, b] if self.counter(a).is_some() => (*test, a, b),
                [a, b] => (*test, b, a),
                _ => return None,
            },
            [If(test, then, other, _), set] if other.is_empty() && then.len() == 1 => {
                (*test, &then[0], set)
            }
            _ => return None,
        };
        let Store(dst, assign, n) = set else {
            return None;
        };
        let no = self.tag(*n)?;
        if self.state(*dst)? != slot
            || assign != "="
            || yes == no
            || !self.state_test(test, slot, yes)
        {
            return None;
        }
        Some((
            self.counter(inc)?,
            Carry {
                state: *state,
                yes,
                no,
            },
        ))
    }
    // For a byte, the domain is finite. Check the affine identity on
    // every input, including the unselected bytes. Unsupported operations
    // (especially effects and traps) keep the original ordered loop.
    fn weighted(&self, slot: usize, body: &Block) -> Option<Vec<Reduction>> {
        use Statement::*;
        let (test, steps) = match body.as_slice() {
            [If(c, yes, no, _)] if no.is_empty() => (Some(*c), yes.as_slice()),
            steps => (None, steps),
        };
        let (counter, expr) = match steps {
            [Bind {
                slot: temp, value, ..
            }, Store(dst, op, rhs)]
                if op == "+="
                    && self.state(*rhs) == Some(*temp)
                    && self.state(*dst) != Some(*temp) =>
            {
                (*dst, *value)
            }
            [Store(dst, op, rhs)] if op == "+=" => (*dst, *rhs),
            _ => return None,
        };
        if self.v[counter].ty != Ty::Int || self.state(counter)? == slot {
            return None;
        }
        let at = |x| self.eval(expr, slot, x, &mut 128);
        let bias = at(0)?;
        let scale = at(1)?.wrapping_sub(bias);
        let mut table = [true; 256];
        for (x, yes) in table.iter_mut().enumerate() {
            let x = x as i64;
            if at(x)? != scale.wrapping_mul(x).wrapping_add(bias) {
                return None;
            }
            if let Some(c) = test {
                *yes = self.eval(c, slot, x, &mut 128)? != 0;
            }
        }
        let mut plan = vec![];
        for (sum_bytes, scale) in [(true, scale), (false, bias)] {
            if scale != 0 {
                plan.push(Reduction {
                    sum_bytes,
                    scale,
                    counter,
                    carry: None,
                    class: Class::new(table),
                });
            }
        }
        (!plan.is_empty()).then_some(plan)
    }
    fn plan(&self, slot: usize, body: &Block) -> Option<Vec<Reduction>> {
        if body.is_empty() || body.len() > 8 {
            return None;
        }
        let mut result = vec![];
        for stmt in body {
            let Statement::If(cond, a, b, _) = stmt else {
                return None;
            };
            let (counter, carry, invert) = match (a.as_slice(), b.as_slice()) {
                ([inc], []) => (self.counter(inc)?, None, false),
                ([], [inc]) => (self.counter(inc)?, None, true),
                _ => {
                    if result.iter().any(|r: &Reduction| r.carry.is_some()) {
                        return None;
                    }
                    if let Some((dst, c)) = self.transition(a, b) {
                        (dst, Some(c), false)
                    } else {
                        let (dst, c) = self.transition(b, a)?;
                        (dst, Some(c), true)
                    }
                }
            };
            let mut table = [false; 256];
            for (i, t) in table.iter_mut().enumerate() {
                *t = (self.eval(*cond, slot, i as i64, &mut 128)? != 0) ^ invert;
            }
            result.push(Reduction {
                sum_bytes: false,
                scale: 1,
                counter,
                carry,
                class: Class::new(table),
            });
        }
        Some(result)
    }
    fn block(&self, body: &mut Block) {
        use Statement::*;
        for mut stmt in std::mem::take(body) {
            match &mut stmt {
                For {
                    source,
                    slot,
                    end,
                    body: inner,
                    ..
                } => {
                    if end.is_none() && self.v[*source].ty == Ty::Str {
                        if let Some(bins) = self.histogram(*slot, inner) {
                            body.push(Histogram {
                                source: *source,
                                bins,
                            });
                            continue;
                        }
                        if let Some(mut plan) = self
                            .plan(*slot, inner)
                            .or_else(|| self.weighted(*slot, inner))
                        {
                            // Adjacent, independent reductions over the same
                            // local input can consume one stream of loads.
                            if let Some(Scan {
                                source: prev,
                                plan: prior,
                            }) = body.last_mut()
                            {
                                if self.state(*source).is_some()
                                    && self.state(*source) == self.state(*prev)
                                    && plan.len() + prior.len() <= 8
                                    && plan.iter().chain(prior.iter()).all(|r| r.carry.is_none())
                                {
                                    prior.append(&mut plan);
                                    continue;
                                }
                            }
                            body.push(Scan {
                                source: *source,
                                plan,
                            });
                            continue;
                        }
                    }
                    self.block(inner);
                }
                If(_, a, b, _) => {
                    self.block(a);
                    self.block(b);
                }
                While(_, b, _) | Scope(b) | Arena(b) => self.block(b),
                _ => (),
            }
            body.push(stmt);
        }
    }
}

// Input streaming is legal only for one full traversal. A length query
// needs no bytes. No callback, extra read, escaping value or side effect
// may observe a partially consumed file. The core read_file name is reserved.
fn stream_inputs(m: &mut Module) {
    use Statement::*;
    fn local(v: &[Value], x: Id) -> bool {
        matches!(v[x].kind, Kind::Load(0))
    }
    fn pure(m: &Module, id: Id) -> bool {
        match &m.values[id].kind {
            Kind::Load(i) => *i != 0,
            Kind::Int(_) | Kind::Float(_) | Kind::Bool(_) | Kind::Str(_) | Kind::Tag(_) => true,
            Kind::Call(n, args) if n == "len" => local(&m.values, args[0].value),
            Kind::Call(n, args)
                if Ty::named(n).integer() && m.values[args[0].value].ty.integer() =>
            {
                pure(m, args[0].value)
            }
            Kind::Call(n, args) if m.types.iter().any(|t| t.name == *n) => {
                args.iter().all(|a| pure(m, a.value))
            }
            Kind::Unary(_, base) | Kind::Field(base, _) => pure(m, *base),
            _ => false,
        }
    }
    fn direct(b: &Block, inputs: &mut Vec<Id>) {
        for stmt in b {
            match stmt {
                Scan { source, .. } => inputs.push(*source),
                If(_, l, r, _) => {
                    direct(l, inputs);
                    direct(r, inputs);
                }
                While(_, b, _) | Scope(b) | Arena(b) | For { body: b, .. } => direct(b, inputs),
                _ => (),
            }
        }
    }
    let mut consumers = vec![];
    let mut inputs = vec![];
    for f in &m.functions {
        if f.params.len() != 1 || f.params[0].ty != Ty::Str || f.params[0].exclusive {
            continue;
        }
        let mut seen = false;
        let safe = f.body.iter().all(|stmt| match stmt {
            Scan { source, .. } if !seen && local(&m.values, *source) => {
                seen = true;
                true
            }
            Bind { value, .. } | Return(Some(value)) => pure(m, *value),
            Return(None) => true,
            _ => false,
        });
        if seen && safe {
            consumers.push(f.name);
        }
    }
    for f in &mut m.functions {
        // Every source expression has its own id. Counting even discarded
        // loads is conservative and excludes reassignments and aliases.
        let mut uses = HashMap::new();
        for v in &m.values[f.first..f.end] {
            if let Kind::Load(i) = v.kind {
                *uses.entry(i).or_insert(0usize) += 1;
            }
        }
        forward(&mut f.body, &mut m.values, &uses, &consumers);
        direct(&f.body, &mut inputs);
    }
    for v in &m.values {
        if let Kind::Call(name, args) = &v.kind {
            if consumers.contains(&name.as_str()) {
                inputs.push(args[0].value);
            }
        }
    }
    for id in inputs {
        if let Kind::Call(n, _) = &mut m.values[id].kind {
            if n == "read_file" {
                *n = "read_file$stream".into();
            }
        }
    }
}

// Move a single-use read into the first evaluated operand of its consumer.
// Never move across control flow, I/O, a potentially failing expression or
// a second use. An unused binding must still open and validate its file.
fn forward(b: &mut Block, v: &mut [Value], uses: &HashMap<usize, usize>, consumers: &[&str]) {
    use Statement::*;
    let mut i = 0;
    while i < b.len() {
        match &mut b[i] {
            If(_, a, z, _) => {
                forward(a, v, uses, consumers);
                forward(z, v, uses, consumers);
            }
            Scope(body) | Arena(body) | While(_, body, _) | For { body, .. } => {
                forward(body, v, uses, consumers)
            }
            _ => (),
        }
        let at = i;
        i += 1;
        let Bind { slot, value, .. } = b[at] else {
            continue;
        };
        if uses.get(&slot) != Some(&1)
            || !matches!(&v[value].kind,Kind::Call(n,_) if n=="read_file")
        {
            continue;
        }
        let mut moved = false;
        for next in &mut b[i..] {
            match next {
                Bind { value: x, .. }
                    if matches!(
                        v[*x].kind,
                        Kind::Int(_) | Kind::Float(_) | Kind::Bool(_) | Kind::Str(_) | Kind::Tag(_)
                    ) =>
                {
                    continue
                }
                Scan { source, .. } if matches!(v[*source].kind,Kind::Load(s) if s==slot) => {
                    *source = value;
                    moved = true;
                }
                Bind { value: expr, .. } | Eval(expr) | Return(Some(expr)) => {
                    let mut id = *expr;
                    while let Kind::Call(n, args) = &v[id].kind {
                        let Some(first) = args.first() else {
                            break;
                        };
                        if consumers.contains(&n.as_str())
                            && matches!(v[first.value].kind,Kind::Load(s) if s==slot)
                        {
                            let Kind::Call(_, a) = &mut v[id].kind else {
                                unreachable!()
                            };
                            a[0].value = value;
                            moved = true;
                            break;
                        }
                        id = first.value;
                    }
                }
                _ => (),
            }
            break;
        }
        if moved {
            b.remove(at);
            i = at;
        }
    }
}

// A bit represents a rectangle of accepted (high nibble, low nibble)
// pairs. Use disjoint groups of bits for independent predicates. Equal rows
// of a truth table share one bit. Also try the transpose to save bits.
pub struct Shared {
    pub lo: [u8; 16],
    pub hi: [u8; 16],
    pub select: Vec<u8>,
}
impl Shared {
    fn rectangles(table: &[bool; 256], transpose: bool) -> Vec<(u16, u16)> {
        let mut groups: Vec<(u16, u16)> = vec![];
        for i in 0..16 {
            let mut row = 0u16;
            for j in 0..16 {
                if table[if transpose { 16 * j + i } else { 16 * i + j }] {
                    row |= 1 << j;
                }
            }
            if row == 0 {
                continue;
            }
            if let Some((_, bits)) = groups.iter_mut().find(|(r, _)| *r == row) {
                *bits |= 1 << i;
            } else {
                groups.push((row, 1 << i));
            }
        }
        if transpose {
            for (a, b) in &mut groups {
                std::mem::swap(a, b);
            }
        }
        groups
    }
    pub fn synthesize(plan: &[Reduction]) -> Option<Self> {
        if plan.len() < 2 {
            return None;
        }
        let mut candidates = vec![];
        for (i, r) in plan.iter().enumerate() {
            let rows = Self::rectangles(&r.class.table, false);
            let cols = Self::rectangles(&r.class.table, true);
            let parts = if rows.len() <= cols.len() { rows } else { cols };
            if parts.is_empty() || parts.len() > 8 {
                continue;
            }
            let cost = match &r.class.method {
                Method::UniqueLow(_) => 2,
                Method::Nibble { .. } => 4,
                Method::Ranges(r) if r.len() == 1 && r[0].0 == r[0].1 => 0,
                Method::Ranges(r) => r.len().min(5),
            };
            if cost != 0 {
                candidates.push((i, cost, parts));
            }
        }
        candidates.sort_by_key(|(_, cost, parts)| std::cmp::Reverse(cost * 16 / parts.len()));
        let mut packed = Shared {
            lo: [0; 16],
            hi: [0; 16],
            select: vec![0; plan.len()],
        };
        let (mut bit, mut saving, mut used) = (0, 0, 0);
        for (i, cost, parts) in candidates {
            if bit + parts.len() > 8 {
                continue;
            }
            saving += cost;
            used += 1;
            for (low, high) in parts {
                let flag = 1u8 << bit;
                for j in 0..16 {
                    if low & (1 << j) != 0 {
                        packed.lo[j] |= flag;
                    }
                    if high & (1 << j) != 0 {
                        packed.hi[j] |= flag;
                    }
                }
                packed.select[i] |= flag;
                bit += 1;
            }
        }
        if used < 2 || saving < 5 {
            return None;
        }
        for (j, r) in plan.iter().enumerate() {
            let mask = packed.select[j];
            if mask != 0
                && !(0..256).all(|x| {
                    r.class.table[x] == (packed.lo[x & 15] & packed.hi[x >> 4] & mask != 0)
                })
            {
                return None;
            }
        }
        Some(packed)
    }
}
