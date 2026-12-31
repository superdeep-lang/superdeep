//! Small, bounded concrete replay for diagnostics only. No abstract model,
//! failed search or successful replay can change the verification outcome.
use super::*;

struct Replay<'a> {
    v: &'a [Value],
    slots: HashMap<usize, i64>,
    target: &'a Proof,
    specs: &'a HashMap<String, Spec>,
    hit: bool,
    clause: usize,
    control: Option<LoopExit>,
    arrays: HashMap<usize, Vec<i64>>,
    old: HashMap<usize, Vec<i64>>,
    bound: Option<i64>,
    fuel: usize,
}
enum LoopExit {
    Break,
    Continue,
}
impl Replay<'_> {
    fn stop(&mut self, id: Id, kind: &str) -> Option<i64> {
        self.hit = self.target.kind == kind && self.target.id == id;
        None
    }
    fn binary(&mut self, op: &str, x: i64, y: i64, id: Id) -> Option<i64> {
        Some(match op {
            "+" | "-" | "*" => {
                let (value, overflow) = match op {
                    "+" => x.overflowing_add(y),
                    "-" => x.overflowing_sub(y),
                    _ => x.overflowing_mul(y),
                };
                if overflow && self.target.kind == "overflow" {
                    return self.stop(id, "overflow");
                }
                value
            }
            "/" | "%" => match if op == "/" {
                x.checked_div(y)
            } else {
                x.checked_rem(y)
            } {
                Some(v) => v,
                None => return self.stop(id, "division"),
            },
            "<<" | ">>" if !(0..64).contains(&y) => return self.stop(id, "shift"),
            "<<" => x << y,
            ">>" => x >> y,
            "&" => x & y,
            "|" => x | y,
            "^" => x ^ y,
            "<" => i64::from(x < y),
            "<=" => i64::from(x <= y),
            ">" => i64::from(x > y),
            ">=" => i64::from(x >= y),
            "==" => i64::from(x == y),
            "!=" => i64::from(x != y),
            "and" | "&&" | "or" | "||" => y,
            _ => return None,
        })
    }
    fn eval(&mut self, id: Id) -> Option<i64> {
        self.fuel = self.fuel.checked_sub(1)?;
        let v = self.v;
        Some(match &v[id].kind {
            Kind::Int(n) => *n,
            Kind::Bool(b) => i64::from(*b),
            Kind::Load(i) => *self.slots.get(i)?,
            Kind::Str(x) => x.len() as i64,
            Kind::Array(xs) => {
                for &x in xs {
                    self.eval(x)?;
                }
                xs.len() as i64
            }
            Kind::Unary(op, a) => {
                let x = self.eval(*a)?;
                match op.as_str() {
                    "-" if x == i64::MIN && self.target.kind == "overflow" => {
                        return self.stop(id, "overflow")
                    }
                    "-" => x.wrapping_neg(),
                    "~" => !x,
                    "!" | "not" => i64::from(x == 0),
                    _ => return None,
                }
            }
            Kind::Binary(op, l, r) if matches!(v[*l].ty, Ty::Int | Ty::Bool) => {
                let x = self.eval(*l)?;
                match (op.as_str(), x) {
                    ("and" | "&&", 0) => 0,
                    ("or" | "||", 1) => 1,
                    _ => {
                        let y = self.eval(*r)?;
                        self.binary(op, x, y, *r)?
                    }
                }
            }
            Kind::Index(a, i) => {
                let n = self.eval(*a)?;
                let index = self.eval(*i)?;
                if !(0..n).contains(&index) {
                    return self.stop(*i, "bounds");
                }
                let Kind::Load(slot) = v[*a].kind else {
                    return None;
                };
                *self.arrays.get(&slot)?.get(index as usize)?
            }
            Kind::Slice(a, l, h) => {
                let n = self.eval(*a)?;
                let x = self.eval(*l)?;
                let y = self.eval(*h)?;
                if x < 0 || x > y || y > n {
                    return self.stop(*l, "slice");
                }
                y - x
            }
            Kind::Call(n, _) if n == "$bound" => self.bound?,
            Kind::Call(n, a) if matches!(n.as_str(), "$sorted" | "$preserved") => {
                let Kind::Load(slot) = v[a[0].value].kind else {
                    return None;
                };
                let len = self.eval(a[1].value)?;
                let values = self.arrays.get(&slot)?;
                let prefix = values.get(..usize::try_from(len).ok()?);
                i64::from(if n == "$sorted" {
                    prefix.is_some_and(|items| items.is_sorted())
                } else {
                    prefix.is_some() && prefix == self.old.get(&slot)?.get(..len as usize)
                })
            }
            Kind::Call(n, a) if n == "$forall" || n == "$exists" => {
                let lo = self.eval(a[0].value)?;
                let hi = self.eval(a[1].value)?;
                let all = n == "$forall";
                let mut answer = all;
                let saved = self.bound;
                for k in lo..hi {
                    self.bound = Some(k);
                    if (self.eval(a[2].value)? != 0) != all {
                        answer = !all;
                        break;
                    }
                }
                self.bound = saved;
                i64::from(answer)
            }
            Kind::Call(n, a) if n == "copy_match" => {
                let Kind::Load(slot) = v[a[0].value].kind else {
                    return None;
                };
                let first = self.eval(a[1].value)?;
                let end = self.eval(a[2].value)?;
                let distance = self.eval(a[3].value)?;
                let xs = self.arrays.get_mut(&slot)?;
                if !(0 < distance && distance <= first && first <= end && end <= xs.len() as i64) {
                    return self.stop(id, "range");
                }
                for j in first..end {
                    xs[j as usize] = xs[(j - distance) as usize];
                }
                0
            }
            Kind::Call(n, a) if n == "u8" => i64::from(self.eval(a[0].value)? as u8),
            Kind::Call(n, args) if n == "len" => self.eval(args[0].value)?,
            Kind::Call(n, args)
                if matches!(
                    n.as_str(),
                    "$requires" | "$ensures" | "assert" | "$spec_assert" | "$invariant" | "$each"
                ) =>
            {
                if self.eval(args[0].value)? == 0 {
                    if n == "$requires" {
                        return None;
                    }
                    return self.stop(
                        id,
                        match n.as_str() {
                            "$spec_assert" => "assert",
                            "$each" => "invariant",
                            _ => n.trim_start_matches('$'),
                        },
                    );
                }
                0
            }
            Kind::Call(n, args) if id == self.target.id && self.target.kind == "requires" => {
                let spec = self.specs.get(n)?.clone();
                let mut arrays = HashMap::new();
                let mut params = HashMap::new();
                for (i, a) in args.iter().enumerate() {
                    params.insert(i, self.eval(a.value)?);
                    if let Kind::Load(j) = v[a.value].kind {
                        if let Some(xs) = self.arrays.get(&j) {
                            arrays.insert(i, xs.clone());
                        }
                    }
                }
                self.slots = params;
                self.arrays = arrays;
                for (i, guard) in spec.pre.into_iter().enumerate() {
                    if self.eval(guard)? == 0 {
                        if i != self.clause {
                            return None;
                        }
                        return self.stop(id, "requires");
                    }
                }
                return None;
            }
            _ => return None,
        })
    }
    fn block(&mut self, b: &[Statement]) -> Option<()> {
        use Statement::*;
        for stmt in b {
            if self.control.is_some() {
                break;
            }
            match stmt {
                Continue => self.control = Some(LoopExit::Continue),
                Break => self.control = Some(LoopExit::Break),
                Bind { slot, value, .. } => {
                    let x = if let Kind::Array(items) = &self.v[*value].kind {
                        let data = items
                            .iter()
                            .map(|&item| self.eval(item))
                            .collect::<Option<Vec<_>>>()?;
                        self.arrays.insert(*slot, data);
                        items.len() as i64
                    } else {
                        self.eval(*value)?
                    };
                    self.slots.insert(*slot, x);
                }
                Store(l, op, r) => {
                    if let Kind::Index(base, index) = self.v[*l].kind {
                        let Kind::Load(slot) = self.v[base].kind else {
                            return None;
                        };
                        let k = self.eval(index)?;
                        if !(0..*self.slots.get(&slot)?).contains(&k) {
                            self.stop(index, "bounds");
                            return None;
                        }
                        let y = self.eval(*r)?;
                        if op != "=" {
                            return None;
                        }
                        *self.arrays.get_mut(&slot)?.get_mut(k as usize)? = y;
                        continue;
                    }
                    let Kind::Load(i) = self.v[*l].kind else {
                        return None;
                    };
                    if self.v[*l].ty != Ty::Int {
                        return None;
                    }
                    let y = self.eval(*r)?;
                    let z = if op == "=" {
                        y
                    } else {
                        self.binary(op.trim_end_matches('='), self.slots[&i], y, *r)?
                    };
                    self.slots.insert(i, z);
                }
                Return(e) => {
                    if let Some(x) = e {
                        self.eval(*x)?;
                    }
                    return None;
                }
                Eval(e) => {
                    self.eval(*e)?;
                }
                If(c, a, b, _) => {
                    let yes = self.eval(*c)? != 0;
                    self.block(if yes { a } else { b })?;
                }
                While(test, body, _) => loop {
                    let inv = invariants(body, self.v);
                    for &(id, _) in &inv {
                        self.eval(id)?;
                    }
                    if self.eval(*test)? == 0 {
                        break;
                    }
                    self.block(&body[inv.len()..])?;
                    if matches!(self.control.take(), Some(LoopExit::Break)) {
                        break;
                    }
                },
                For {
                    slot,
                    source,
                    end: Some(end),
                    body,
                    ..
                } => {
                    let lo = self.eval(*source)?;
                    let hi = self.eval(*end)?;
                    if hi.saturating_sub(lo) > 64 {
                        return None;
                    }
                    for k in lo..hi {
                        self.slots.insert(*slot, k);
                        self.block(body)?;
                        if matches!(self.control.take(), Some(LoopExit::Break)) {
                            break;
                        }
                    }
                }
                Scope(b) => self.block(b)?,
                _ => return None,
            }
        }
        Some(())
    }
}

pub(super) fn attach(m: &mut Module, specs: &HashMap<String, Spec>) {
    let mut clauses = HashMap::new();
    let mut remaining = 32;
    for p in &mut m.proofs {
        let mut clause = 0;
        if p.kind == "requires" {
            let next = clauses.entry(p.id).or_insert(0);
            clause = *next;
            *next += 1;
        }
        if p.discharged {
            continue;
        }
        if remaining == 0 {
            break;
        }
        remaining -= 1;
        let f = &m.functions[p.owner];
        if f.params.len() > 3
            || f.end - f.first > 512
            || f.params.iter().any(|a| {
                !matches!(
                    a.ty,
                    Ty::Int | Ty::Bool | Ty::Str | Ty::Array(_) | Ty::Vector(_)
                )
            })
        {
            continue;
        }
        let contents = collections::active(&m.values[f.first..f.end], specs);
        let mut domain = vec![0, 1, -1, i64::MAX, i64::MIN, 2, 64, 3, 4];
        for v in &m.values[f.first..f.end] {
            if let Kind::Int(n) = v.kind {
                for x in [n, n.saturating_add(1), n.saturating_sub(1)] {
                    if !domain.contains(&x) && domain.len() < 12 {
                        domain.push(x);
                    }
                }
            }
        }
        for mut i in 0..domain.len().pow(f.params.len() as u32).min(512) {
            let mut inputs = vec![];
            let mut slots = HashMap::new();
            for (j, arg) in f.params.iter().enumerate() {
                let n = domain[i % domain.len()];
                i /= domain.len();
                let label = match arg.ty {
                    Ty::Int => arg.name.clone(),
                    Ty::Bool if (0..=1).contains(&n) => arg.name.clone(),
                    _ if has_length(&arg.ty) && (0..=4096).contains(&n) => {
                        format!("len({})", arg.name)
                    }
                    _ => break,
                };
                inputs.push((label, n));
                slots.insert(j, n);
            }
            if slots.len() != f.params.len() {
                continue;
            }
            for variant in 0..if contents { 5 } else { 1 } {
                let mut model = inputs.clone();
                let mut arrays = HashMap::new();
                for (j, param) in f.params.iter().enumerate() {
                    if contents
                        && matches!(&param.ty,Ty::Array(t)|Ty::Vector(t) if matches!(**t,Ty::Int|Ty::U8))
                        && slots[&j] <= 8
                    {
                        let xs = (0..slots[&j])
                            .map(|k| {
                                let x = match variant {
                                    0 => k,
                                    1 => slots[&j] - k,
                                    2 => 0,
                                    3 => 1,
                                    _ => (k + j as i64) % 2,
                                };
                                model.push((format!("{}[{k}]", param.name), x));
                                x
                            })
                            .collect();
                        arrays.insert(j, xs);
                    }
                }
                let mut r = Replay {
                    v: &m.values,
                    slots: slots.clone(),
                    old: arrays.clone(),
                    arrays,
                    bound: None,
                    fuel: 2048,
                    target: p,
                    specs,
                    hit: false,
                    clause,
                    control: None,
                };
                r.block(&f.body);
                if r.hit {
                    p.witness = Some(model);
                    break;
                }
            }
            if p.witness.is_some() {
                break;
            }
        }
    }
}
