//! Parametric SDIR. The operation and operand wiring belong to a declaration.
//! Each op has an implicit type variable. During checking we bind it from
//! the concrete instance, along with type-dependent field offsets, callee
//! symbols and argument ownership modes. No type dictionary survives lowering.
use super::*;
use std::collections::HashMap;

#[derive(Default)]
pub struct Instances {
    // Global source offsets uniquely identify declarations across units.
    templates: HashMap<usize, Vec<Instruction>>,
    current: Vec<Instruction>,
    first: usize,
    defining: bool,
    pub(crate) values: Vec<Value>,
    pub(crate) bodies: Vec<(Block, Id, Vec<String>)>,
}

struct Instruction {
    at: usize,
    op: Op,
}

// Operands are relative to the start of the function. String literals and
// operators are fixed, while each call and field access has a binding slot.
enum Op {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(Vec<u8>),
    Load(usize),
    Tag,
    Region,
    Array(Vec<Id>),
    Call(Vec<Id>),
    Unary(String, Id),
    Binary(String, Id, Id),
    Index(Id, Id),
    Slice(Id, Id, Id),
    Field(Id),
}

impl Instruction {
    fn abstract_op(e: &ast::Expr) -> Self {
        use ast::Kind::*;
        let op = match &e.kind {
            Int(n) => Op::Int(*n),
            Float(x) => Op::Float(*x),
            Bool(b) => Op::Bool(*b),
            Str(s) => Op::Str(s.clone()),
            Local(slot) => Op::Load(*slot),
            Tag(_) => Op::Tag,
            Region(_) => Op::Region,
            Lambda(..) | Method(..) => unreachable!(),
            Array(items) => Op::Array(items.iter().map(|x| x.op).collect()),
            Call(_, args) => Op::Call(args.iter().map(|a| a.value.op).collect()),
            Unary(op, x) => Op::Unary(op.clone(), x.op),
            Binary(op, x, y) => Op::Binary(op.clone(), x.op, y.op),
            Index(x, i) => Op::Index(x.op, i.op),
            Slice(x, l, h) => Op::Slice(x.op, l.op, h.op),
            Field(x, ..) => Op::Field(x.op),
            Apply(..) | Name(_) => unreachable!("unresolved SDIR template operand"),
        };
        Self { at: e.at, op }
    }

    // The same generic body can resolve to different receiver modes.
    // In particular, an implicit move can insert an extra operation.
    // Reuse the prefix only while the concrete wiring still agrees.
    fn fits(&self, e: &ast::Expr) -> bool {
        use ast::Kind::*;
        if self.at != e.at {
            return false;
        }
        match (&self.op, &e.kind) {
            (Op::Int(a), Int(b)) => a == b,
            (Op::Float(a), Float(b)) => a.to_bits() == b.to_bits(),
            (Op::Bool(a), Bool(b)) => a == b,
            (Op::Str(a), Str(b)) => a == b,
            (Op::Load(a), Local(b)) => a == b,
            (Op::Tag, Tag(_)) | (Op::Region, Region(_)) => true,
            (Op::Array(ids), Array(xs)) => ids.iter().copied().eq(xs.iter().map(|x| x.op)),
            (Op::Call(ids), Call(_, args)) => {
                ids.iter().copied().eq(args.iter().map(|a| a.value.op))
            }
            (Op::Unary(op, i), Unary(n, x)) => op == n && *i == x.op,
            (Op::Binary(op, i, j), Binary(n, x, y)) => op == n && (*i, *j) == (x.op, y.op),
            (Op::Index(i, j), Index(x, y)) => (*i, *j) == (x.op, y.op),
            (Op::Slice(i, j, k), Slice(x, y, z)) => (*i, *j, *k) == (x.op, y.op, z.op),
            (Op::Field(i), Field(x, ..)) => *i == x.op,
            _ => false,
        }
    }

    fn specialize(&self, base: Id, e: &ast::Expr) -> Value {
        assert_eq!(self.at, e.at, "mismatched SDIR template binding");
        let at = |x: &Id| base + *x;
        let kind = match &self.op {
            Op::Int(n) => Kind::Int(*n),
            Op::Float(x) => Kind::Float(*x),
            Op::Bool(b) => Kind::Bool(*b),
            Op::Str(s) => Kind::Str(s.clone()),
            Op::Load(slot) => Kind::Load(*slot),
            Op::Region => {
                let ast::Kind::Region(b) = &e.kind else {
                    unreachable!()
                };
                Kind::Region(Region(base, &[]).block(b))
            }
            Op::Tag => {
                let ast::Kind::Tag(index) = e.kind else {
                    unreachable!()
                };
                Kind::Tag(index)
            }
            Op::Array(items) => Kind::Array(items.iter().map(at).collect()),
            Op::Call(operands) => {
                let ast::Kind::Call(callee, args) = &e.kind else {
                    unreachable!()
                };
                assert_eq!(args.len(), operands.len());
                Kind::Call(
                    callee.clone(),
                    operands
                        .iter()
                        .zip(args)
                        .map(|(id, arg)| Arg {
                            consumes: arg.consumes,
                            exclusive: arg.exclusive,
                            value: at(id),
                        })
                        .collect(),
                )
            }
            Op::Unary(op, x) => Kind::Unary(op.clone(), at(x)),
            Op::Binary(op, x, y) => Kind::Binary(op.clone(), at(x), at(y)),
            Op::Index(x, i) => Kind::Index(at(x), at(i)),
            Op::Slice(x, l, h) => Kind::Slice(at(x), at(l), at(h)),
            Op::Field(x) => {
                let ast::Kind::Field(_, _, index) = e.kind else {
                    unreachable!()
                };
                Kind::Field(at(x), index)
            }
        };
        Value {
            mode: e.mode,
            at: self.at,
            ty: e.ty.clone(),
            kind,
        }
    }
}

impl Instances {
    pub fn begin(&mut self, f: &ast::Function) {
        self.first = self.values.len();
        if let Some(template) = self.templates.remove(&f.at) {
            self.current = template;
            self.defining = false;
        } else {
            self.current.clear();
            self.defining = true;
        }
    }
    // The checker visits child expressions before parents. An earlier
    // operand is therefore already bound in this concrete instruction pool.
    pub fn bind(&mut self, e: &mut ast::Expr) {
        e.op = self.values.len() - self.first;
        if !self.defining && !self.current.get(e.op).is_some_and(|op| op.fits(e)) {
            self.current.truncate(e.op);
            self.defining = true;
        }
        if self.defining {
            self.current.push(Instruction::abstract_op(e))
        }
        self.values
            .push(self.current[e.op].specialize(self.first, e));
    }
    pub fn finish(&mut self, f: &ast::Function, names: Vec<String>) {
        self.current.truncate(self.values.len() - self.first);
        self.bodies.push((
            Region(self.first, &f.params).block(&f.body),
            self.values.len(),
            names,
        ));
        if !f.generics.is_empty() {
            self.templates
                .insert(f.at, std::mem::take(&mut self.current));
        }
    }
    pub fn checked(self) -> Checked {
        Checked {
            values: self.values,
            bodies: self.bodies,
        }
    }
}
