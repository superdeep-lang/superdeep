//! Promote ordinary numeric and Boolean values to SSA. Straight-line
//! assignments, compound updates, branch joins and structured loops with
//! one backedge all have explicit versions. Address-taken storage and loops
//! with abrupt control flow retain slots for LLVM to promote when possible.
use crate::sdir::*;
use std::collections::{BTreeMap, HashSet};
type Versions = BTreeMap<usize, (usize, Ty)>;

pub fn promote(m: &mut Module) {
    for f in &mut m.functions {
        let mut p = Promotion {
            v: &mut m.values,
            pinned: HashSet::new(),
            arguments: f
                .params
                .iter()
                .enumerate()
                .filter_map(|(i, p)| (!p.exclusive && scalar(&p.ty)).then_some(i))
                .collect(),
            next: 0,
        };
        for v in &p.v[f.first..f.end] {
            if let Kind::Region(body) = &v.kind {
                let mut writes = HashSet::new();
                p.writes(body, &mut writes);
                p.pinned.extend(writes);
            }
            if let Kind::Call(_, args) = &v.kind {
                for a in args.iter().filter(|a| a.exclusive) {
                    if let Kind::Load(i) = p.v[a.value].kind {
                        p.pinned.insert(i);
                    }
                }
            }
        }
        p.pin(&f.body, false);
        p.region(&mut f.body, &mut Versions::new());
    }
}
pub fn scalar(ty: &Ty) -> bool {
    ty.integer() || ty.float() || *ty == Ty::Bool
}
struct Promotion<'a> {
    arguments: HashSet<usize>,
    v: &'a mut [Value],
    pinned: HashSet<usize>,
    next: usize,
}
impl Promotion<'_> {
    fn fresh(&mut self) -> usize {
        self.next += 1;
        self.next
    }
    fn pin(&mut self, body: &Block, irregular: bool) {
        use Statement::*;
        for s in body {
            match s {
                Store(id, _, _) if irregular => {
                    if let Kind::Load(i) = self.v[*id].kind {
                        self.pinned.insert(i);
                    }
                }
                Scan { plan, .. } => {
                    for r in plan {
                        for dst in [Some(r.counter), r.carry.as_ref().map(|c| c.state)]
                            .into_iter()
                            .flatten()
                        {
                            if let Kind::Load(i) = self.v[dst].kind {
                                self.pinned.insert(i);
                            }
                        }
                    }
                }
                While(_, b, _) | For { body: b, .. } => self.pin(b, irregular || self.abrupt(b)),
                Scope(b) | Arena(b) => self.pin(b, irregular),
                If(_, a, b, _) => {
                    self.pin(a, irregular);
                    self.pin(b, irregular);
                }
                _ => (),
            }
        }
    }
    fn abrupt(&self, body: &Block) -> bool {
        use Statement::*;
        body.iter().any(|s| match s {
            Break | Continue | Return(_) => true,
            Eval(x) => matches!(&self.v[*x].kind,Kind::Call(n,_) if n=="fail"),
            If(_, a, b, _) => self.abrupt(a) || self.abrupt(b),
            Scope(b) | Arena(b) => self.abrupt(b),
            // Nested loop exits cannot skip this loop's latch.
            _ => false,
        })
    }
    fn writes(&self, body: &Block, slots: &mut HashSet<usize>) {
        use Statement::*;
        for s in body {
            match s {
                Store(l, _, _) => {
                    if let Kind::Load(i) = self.v[*l].kind {
                        slots.insert(i);
                    }
                }
                If(_, a, b, _) => {
                    self.writes(a, slots);
                    self.writes(b, slots);
                }
                Scope(b) | Arena(b) | While(_, b, _) | For { body: b, .. } => self.writes(b, slots),
                _ => (),
            }
        }
    }
    fn loop_region(
        &mut self,
        cond: Option<Id>,
        body: &mut Block,
        phis: &mut Vec<Phi>,
        env: &mut Versions,
    ) {
        let mut writes = HashSet::new();
        self.writes(body, &mut writes);
        let mut incoming = vec![];
        for (&slot, (current, ty)) in env.iter_mut() {
            if writes.contains(&slot) {
                let dest = self.fresh();
                incoming.push((
                    slot,
                    Phi {
                        dest,
                        ty: ty.clone(),
                        left: *current,
                        right: dest,
                    },
                ));
                // Both the condition and the exit see the header version,
                // including when the body executes zero times.
                *current = dest;
            }
        }
        if let Some(c) = cond {
            self.rewrite(c, env);
        }
        let mut back = env.clone();
        self.region(body, &mut back);
        for (slot, mut phi) in incoming {
            phi.right = back[&slot].0;
            phis.push(phi);
        }
    }
    fn rewrite(&mut self, id: Id, env: &Versions) {
        use Kind::*;
        match &self.v[id].kind {
            Region(_) => {
                // Branch-local definitions can use SSA. Writes visible to an
                // enclosing expression have already been pinned above.
                let Region(mut b) = std::mem::replace(&mut self.v[id].kind, Int(0)) else {
                    unreachable!()
                };
                self.region(&mut b, &mut env.clone());
                self.v[id].kind = Region(b);
            }
            Load(i) => {
                if let Some((ssa, _)) = env.get(i) {
                    self.v[id].kind = Ssa(*ssa);
                } else if self.arguments.contains(i) {
                    self.v[id].kind = Argument(*i);
                }
            }
            Array(xs) => {
                for x in xs.clone() {
                    self.rewrite(x, env);
                }
            }
            Call(_, args) => {
                for x in args.iter().map(|a| a.value).collect::<Vec<_>>() {
                    self.rewrite(x, env);
                }
            }
            Unary(_, x) | Field(x, _) => self.rewrite(*x, env),
            Binary(_, x, y) | Index(x, y) => {
                let y = *y;
                self.rewrite(*x, env);
                self.rewrite(y, env);
            }
            Slice(b, x, y) => {
                for v in [*b, *x, *y] {
                    self.rewrite(v, env);
                }
            }
            _ => (),
        }
    }
    fn region(&mut self, b: &mut Block, env: &mut Versions) {
        use Statement::*;
        for s in b {
            match s {
                Bind { slot, value, .. } => {
                    self.rewrite(*value, env);
                    let t = &self.v[*value].ty;
                    if scalar(t) && !self.pinned.contains(slot) {
                        let dest = self.fresh();
                        env.insert(*slot, (dest, self.v[*value].ty.clone()));
                        *s = Define(dest, *value);
                    }
                }
                Store(l, op, r) => {
                    self.rewrite(*r, env);
                    if let Kind::Load(i) = self.v[*l].kind {
                        if let Some((version, _)) = env.get_mut(&i) {
                            let old = *version;
                            *version = self.fresh();
                            *s = if op == "=" {
                                Define(*version, *r)
                            } else {
                                Update {
                                    dest: *version,
                                    old,
                                    op: op[..op.len() - 1].into(),
                                    rhs: *r,
                                }
                            };
                        } else if op == "=" && self.v[*l].ty == Ty::Str {
                            // x = x + y can consume the old slot just like x += y.
                            if let Kind::Binary(ref add, a, b) = self.v[*r].kind {
                                if add == "+" && matches!(self.v[a].kind,Kind::Load(j) if i==j) {
                                    *op = "+=".into();
                                    *r = b;
                                }
                            }
                        }
                    } else {
                        self.rewrite(*l, env);
                    }
                }
                Eval(x)
                | Return(Some(x))
                | Histogram { source: x, .. }
                | Scan { source: x, .. } => self.rewrite(*x, env),
                Scope(b) | Arena(b) => self.region(b, env),
                If(c, yes, no, phis) => {
                    self.rewrite(*c, env);
                    let (mut a, mut b) = (env.clone(), env.clone());
                    self.region(yes, &mut a);
                    self.region(no, &mut b);
                    for (slot, (version, ty)) in env.iter_mut() {
                        let (left, right) = (a[slot].0, b[slot].0);
                        if left != right {
                            *version = self.fresh();
                            phis.push(Phi {
                                dest: *version,
                                ty: ty.clone(),
                                left,
                                right,
                            });
                        }
                    }
                }
                While(c, b, phis) => self.loop_region(Some(*c), b, phis, env),
                For {
                    source,
                    end,
                    body,
                    phis,
                    ..
                } => {
                    self.rewrite(*source, env);
                    if let Some(x) = end {
                        self.rewrite(*x, env);
                    }
                    self.loop_region(None, body, phis, env);
                }
                _ => (),
            }
        }
    }
}
