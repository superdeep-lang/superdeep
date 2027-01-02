//! Select instructions from checked, addressable SDIR, before SSA promotion.
//! Each expression has a stable stack home. The accumulator also holds the
//! result at a region join. Only inout arguments carry a slot address.
use super::{machine::Branch, object::Object};
use crate::{
    check,
    sdir::*,
    syntax::{CallMode, DispatchOp},
};
use std::collections::HashSet;
type Res = Result<(), String>;

pub(super) struct Program<'a> {
    pub m: &'a Module<'a>,
    pub functions: HashSet<&'a str>,
    pub types: check::Types<'a>,
    pub workers: usize,
    pub platform: HashSet<&'a str>,
}
pub(super) fn symbol(n: &str) -> String {
    format!("sd_fn_{n}")
}
#[derive(Default)]
struct Loop {
    arena_depth: usize,
    guards: usize,
    breaks: Vec<Branch>,
    continues: Vec<Branch>,
}
struct Emitter<'a, 'o> {
    p: &'a Program<'a>,
    f: &'a Function<'a>,
    o: &'o mut Object,
    tmp: usize,
    compound: usize,
    regions: usize,
    limit: usize,
    entry_frame: Option<usize>,
    loops: Vec<Loop>,
    arenas: Vec<usize>,
    guards: Vec<usize>,
}
fn guard(t: &Ty) -> bool {
    matches!(t,Ty::Named(n) if n=="$systty$Raw" || n.starts_with("$systhread$JoinHandle$"))
}
fn frame_slots(m: &Module, f: &Function) -> usize {
    let regions = m.values[f.first..f.end]
        .iter()
        .filter(|v| matches!(v.kind, Kind::Region(_)))
        .count();
    f.names.len() * 2 + f.end - f.first + 11 + regions
}
impl<'a> Program<'a> {
    pub fn start(&self, name: &str, o: &mut Object) -> Res {
        let f = self
            .m
            .functions
            .iter()
            .find(|f| f.name == name)
            .ok_or("missing entry")?;
        if f.effects.asynchronous {
            o.symbol_address(symbol(name));
            o.save(1);
            o.number((frame_slots(self.m, f) + 32) as i64);
            o.save(2);
            o.call_slots("sd_root", &[1, 2]);
        } else {
            o.call(&symbol(name));
        }
        Ok(())
    }
    pub fn emit(&'a self, f: &'a Function<'a>, o: &mut Object) -> Res {
        if f.params.len() > 32 {
            return Err(format!("calling convention for {}", f.name));
        }
        let tmp = f.names.len() + f.end - f.first;
        // Nested value regions can contain a compound store while an outer
        // store still needs its old value.
        let slots = frame_slots(self.m, f);
        if f.effects.asynchronous {
            o.begin_task(symbol(f.name), slots + 32)?;
        } else {
            let extra = if self.m.dispatch.is_empty() { 0 } else { 32 };
            o.begin(symbol(f.name), slots + extra)?;
        }
        // A channel can retain a value in an opaque platform cell even
        // after its producer has joined. Never sweep through that boundary.
        let entry_frame = (!self.platform.contains("$extern$sd31_channel")
            && !f.effects.asynchronous
            && f.name == "main"
            && f.params.is_empty()
            && f.body.iter().any(|s| matches!(s, Statement::While(..))))
        .then_some(slots.next_multiple_of(2) + 2 + if self.m.dispatch.is_empty() { 0 } else { 32 });
        if entry_frame.is_some() {
            // Initialize every possible root, including conditionally bound locals.
            o.number(0);
            for slot in 0..f.names.len() {
                o.save(slot);
            }
        }
        if !f.effects.asynchronous {
            for i in 0..f.params.len() {
                o.parameter(i)
            }
        }
        let mut e = Emitter {
            p: self,
            f,
            o,
            tmp,
            compound: 0,
            regions: 0,
            limit: slots,
            entry_frame,
            loops: vec![],
            arenas: vec![],
            guards: vec![],
        };
        e.block(&f.body)?;
        if o.out_of_range {
            return Err(format!("branch out of range in {}", f.name));
        }
        o.number(0);
        o.ret();
        Ok(())
    }
}
impl Emitter<'_, '_> {
    fn home(&self, id: Id) -> usize {
        self.f.names.len() + (id - self.f.first)
    }
    fn exclusive(&self, i: usize) -> bool {
        self.f.params.get(i).is_some_and(|p| p.exclusive)
    }
    fn args(&mut self, n: &str, slots: &[usize]) -> Res {
        if slots.len() > 32 {
            return Err(format!("more than 32 arguments to {n}"));
        }
        self.o.call_slots(n, slots);
        Ok(())
    }
    fn literal(&mut self, b: &[u8]) {
        self.o
            .string(format!("sd_data_{}_{}", self.f.name, self.o.data.len()), b)
    }
    fn require(&mut self, msg: &str) -> Res {
        let ok = self.o.jump(Some(true));
        self.literal(msg.as_bytes());
        self.o.save(self.tmp);
        self.args("sd_fail", &[self.tmp])?;
        self.o.here(ok);
        Ok(())
    }
    fn index(&mut self, x: Id, i: Id) -> Res {
        self.expr(x)?;
        self.expr(i)?;
        let dynamic = !self.p.m.proven.contains(&i);
        if self.p.m.values[x].ty == Ty::Str {
            self.args(
                if dynamic { "sd_char" } else { "sd_byte" },
                &[self.home(x), self.home(i)],
            )
        } else {
            self.args(
                if dynamic { "sd_index" } else { "sd_field" },
                &[self.home(x), self.home(i)],
            )
        }
    }
    fn field(&mut self, slot: usize, i: usize) -> Res {
        self.o.number(i as i64);
        self.o.save(self.tmp);
        self.args("sd_field", &[slot, self.tmp])
    }
    fn place(&mut self, id: Id) -> Res {
        let m = self.p.m;
        match m.values[id].kind {
            Kind::Load(i) => {
                if self.exclusive(i) {
                    self.o.load(i)
                } else {
                    self.o.address(i)
                }
            }
            Kind::Field(x, i) => {
                if check::unique(&self.p.types, &m.values[x].ty) {
                    self.expr(x)?
                } else {
                    self.place(x)?;
                    self.args("sd_detach", &[self.home(x)])?;
                    self.o.save(self.home(x))
                }
                self.field(self.home(x), i)?
            }
            Kind::Index(x, i) if matches!(m.values[x].ty, Ty::Array(_) | Ty::Vector(_)) => {
                self.index(x, i)?
            }
            Kind::Call(ref name, ref args) if name == "$view" && args.len() == 1 => {
                // The checker only synthesizes a view of an exclusive local
                // byte vector. Arrays and vectors share a descriptor here.
                let x = args[0].value;
                self.place(x)?;
                self.o.load(self.home(x));
            }
            _ => return Err("unsupported mutable projection".into()),
        }
        self.o.save(self.home(id));
        Ok(())
    }
    fn binary(&mut self, op: &str, x: usize, y: usize, ty: &Ty) -> Res {
        if matches!(ty, Ty::Float | Ty::F32 | Ty::Simd("f32x8")) {
            let i = ["+", "-", "*", "/", "==", "!=", "<", "<=", ">", ">="]
                .iter()
                .position(|s| *s == op)
                .ok_or("unsupported binary64 operation")?;
            self.o.number(i as i64);
            self.o.save(self.tmp);
            return self.args(
                match ty {
                    Ty::Float => "sd_float_binary",
                    Ty::F32 => "sd_f32_binary",
                    _ => "sd_v_binary",
                },
                &[x, y, self.tmp],
            );
        }
        if ty == &Ty::Str {
            if op == "+" {
                return self.args("sd_concat", &[x, y]);
            }
            if !matches!(op, "==" | "!=" | "<" | "<=" | ">" | ">=") {
                return Err("string arithmetic".into());
            }
            self.args("sd_compare", &[x, y])?;
            self.o.save(self.tmp);
            self.o.number(0);
            self.o.save(self.tmp + 1);
            self.o.load(self.tmp);
            self.o.other(self.tmp + 1)
        } else if matches!(ty, Ty::Named(n) if self.p.types[n].unit_enum())
            && matches!(op, "==" | "!=")
        {
            self.field(x, 0)?;
            self.o.deref();
            self.o.save(self.tmp + 1);
            self.field(y, 0)?;
            self.o.deref();
            self.o.other(self.tmp + 1)
        } else if ty.integer() && !ty.signed() {
            if let Some(i) = ["/", "%", "<<", ">>", "<", "<=", ">", ">="]
                .iter()
                .position(|s| *s == op)
            {
                self.o.number(i as i64);
                self.o.save(self.tmp);
                self.o.number(ty.bits() as i64);
                self.o.save(self.tmp + 1);
                return self.args("sd_unsigned", &[x, y, self.tmp, self.tmp + 1]);
            }
            self.o.load(x);
            self.o.other(y)
        } else if !matches!(ty, Ty::Int | Ty::Bool) {
            return Err(format!("binary {op} on {ty:?}"));
        } else if let Some(i) = ["/", "%", "<<", ">>"].iter().position(|&s| s == op) {
            self.o.number(i as i64);
            self.o.save(self.tmp);
            return self.args("sd_math", &[x, y, self.tmp]);
        } else {
            self.o.load(x);
            self.o.other(y)
        }
        self.o.op(op)
    }
    fn narrow(&mut self, ty: &Ty) -> Res {
        if matches!(ty, Ty::U8 | Ty::U16 | Ty::U32) {
            self.o.save(self.tmp);
            self.o.number(ty.bits() as i64);
            self.o.save(self.tmp + 1);
            self.args("sd_narrow", &[self.tmp, self.tmp + 1])?;
        }
        Ok(())
    }
    fn expr(&mut self, id: Id) -> Res {
        let m = self.p.m;
        let v = &m.values[id];
        let dest = self.home(id);
        use Kind::*;
        if !matches!(
            v.ty,
            Ty::Int
                | Ty::Float
                | Ty::F32
                | Ty::Simd("f32x8")
                | Ty::Mask(8)
                | Ty::Pointer(true)
                | Ty::U8
                | Ty::U16
                | Ty::U32
                | Ty::U64
                | Ty::Bool
                | Ty::Str
                | Ty::Void
                | Ty::Vector(_)
                | Ty::Array(_)
                | Ty::Named(_)
        ) {
            return Err(format!("value type {:?}", v.ty));
        }
        match &v.kind {
            Int(n) => self.o.number(*n),
            Float(n) if v.ty == Ty::F32 => self.o.number((*n as f32).to_bits() as i64),
            Float(n) => self.o.number(n.to_bits() as i64),
            Bool(b) => self.o.number(*b as i64),
            Str(b) => self.literal(b),
            Load(i) => {
                self.o.load(*i);
                if self.exclusive(*i) {
                    self.o.deref()
                }
            }
            Region(b) => {
                self.regions += 1;
                self.block(b)?;
                self.regions -= 1;
            }
            Call(name, args) => self.call(id, name, args)?,
            Binary(op, x, y) if matches!(op.as_str(), "and" | "or") => {
                self.expr(*x)?;
                let end = self.o.jump(Some(op == "or"));
                self.expr(*y)?;
                self.o.here(end)
            }
            Binary(op, x, y) => {
                self.expr(*x)?;
                if let ("+", Ty::Int, Int(n @ 0..=4095)) = (op.as_str(), &v.ty, &m.values[*y].kind)
                {
                    self.o.add_small(*n as u32);
                } else {
                    self.expr(*y)?;
                    self.binary(op, self.home(*x), self.home(*y), &m.values[*x].ty)?
                }
            }
            Unary(op, x) if op == "-" && v.ty == Ty::Simd("f32x8") => {
                self.expr(*x)?;
                self.args("sd_v_neg", &[self.home(*x)])?;
            }
            Unary(op, x) if matches!(v.ty, Ty::Mask(_) | Ty::Simd(_)) => {
                return Err(format!("vector unary {op} at {x}"))
            }
            Unary(op, x) if op == "-" && matches!(v.ty, Ty::F32 | Ty::Float) => {
                self.expr(*x)?;
                self.o.number(if v.ty == Ty::F32 {
                    0x8000_0000
                } else {
                    i64::MIN
                });
                self.o.other(self.home(*x));
                self.o.op("^")?;
            }
            Unary(op, x) => {
                self.expr(*x)?;
                self.o.number(match op.as_str() {
                    "-" => 0,
                    "~" => -1,
                    _ => 1,
                });
                self.o.other(self.home(*x));
                self.o.op(if op == "-" { "-" } else { "^" })?
            }
            Field(x, i) => {
                self.expr(*x)?;
                self.field(self.home(*x), *i)?;
                self.o.deref()
            }
            Index(x, i) if m.values[*x].ty.column_row().is_some() => {
                self.expr(*x)?;
                self.expr(*i)?;
                self.args("sd_row", &[self.home(*x), self.home(*i)])?;
            }
            Index(x, i) => {
                self.index(*x, *i)?;
                if m.values[*x].ty != Ty::Str {
                    self.o.deref()
                }
            }
            Slice(x, lo, hi) if m.values[*x].ty == Ty::Str => {
                self.expr(*x)?;
                self.expr(*lo)?;
                self.expr(*hi)?;
                self.args("sd_slice", &[self.home(*x), self.home(*lo), self.home(*hi)])?
            }
            Array(xs) => {
                for &x in xs {
                    self.expr(x)?
                }
                let slots: Vec<_> = xs.iter().map(|&x| self.home(x)).collect();
                self.record(dest, None, &slots)?
            }
            Tag(t) => self.record(dest, Some(*t), &[])?,
            _ => return Err(format!("unsupported expression in {}", self.f.name)),
        }
        self.narrow(&v.ty)?;
        self.o.save(dest);
        Ok(())
    }
    fn record(&mut self, dest: usize, tag: Option<usize>, fields: &[usize]) -> Res {
        self.o
            .number((fields.len() + usize::from(tag.is_some())) as i64);
        self.o.save(self.tmp);
        self.args("sd_words", &[self.tmp])?;
        self.o.save(dest);
        if let Some(i) = tag {
            self.o.number(i as i64);
            self.o.save(self.tmp + 1)
        }
        for (i, s) in tag
            .map(|_| self.tmp + 1)
            .into_iter()
            .chain(fields.iter().copied())
            .enumerate()
        {
            self.field(dest, i)?;
            self.o.save(self.tmp + 2);
            self.o.other(self.tmp + 2);
            self.o.load(s);
            self.o.store()
        }
        self.o.load(dest);
        Ok(())
    }
    fn call(&mut self, id: Id, name: &str, args: &[Arg]) -> Res {
        let m = self.p.m;
        let dest = self.home(id);
        let contract = match name {
            "$requires" => Some("requires"),
            "$ensures" => Some("ensures"),
            "$each" | "$invariant" => Some("invariant"),
            _ => None,
        };
        if name == "$spec_assert" || contract.is_some_and(|s| m.omitted.contains(&(s, id))) {
            return Ok(());
        }
        let mut a = vec![];
        for arg in args {
            if arg.exclusive && name != "move" {
                self.place(arg.value)?
            } else {
                self.expr(arg.value)?
            }
            a.push(self.home(arg.value))
        }
        if let Some(kind) = contract {
            return self.require(&format!("{kind} failed"));
        }
        if m.values[id].mode != CallMode::Sync {
            return self.task_call(id, name, &a);
        }
        if let Some(worker) = name.strip_prefix("$serve$") {
            if !self.o.task || a.len() != 4 {
                return Err("pool ABI".into());
            }
            self.callback(worker, 2)?;
            return self.args("sd_pool", &[self.tmp, self.tmp + 1, a[0], a[1], a[2], a[3]]);
        }
        if let Some(worker) = name.strip_prefix("$par$") {
            let Some(f) = m.functions.iter().find(|f| f.name == worker) else {
                return Err("missing parallel body".into());
            };
            if a.len() != 2
                || f.params.len() != 3
                || !f.params[2].exclusive
                || !args[1].exclusive
                || f.ret != Ty::Void
            {
                return Err("parallel capture shape".into());
            }
            self.o.symbol_address(symbol(worker));
            self.o.save(self.tmp);
            self.o.number(self.p.workers as i64);
            self.o.save(self.tmp + 1);
            self.o.number(self.p.m.cpu_bound_parallel(worker) as i64);
            self.o.save(self.tmp + 2);
            return self.args(
                "sd_parallel",
                &[self.tmp, a[0], a[1], self.tmp + 1, self.tmp + 2],
            );
        }
        if self.p.functions.contains(name) {
            return self.args(&symbol(name), &a);
        }
        if let Some(n) = name.strip_prefix("$extern$") {
            let f = m
                .foreign
                .iter()
                .find(|f| f.name == name)
                .ok_or("unknown extern")?;
            if self.p.platform.contains(name) {
                return match n {
                    "sd31_raw" | "sd31_isatty" | "sd31_event" | "sd31_join" | "sd31_channel"
                    | "sd31_close" | "sd31_recv" | "sd31_send" | "sd31_gpu_open"
                    | "sd31_gpu_info" | "sd31_gpu_len" | "sd31_gpu_alloc" | "sd31_gpu_kernel"
                    | "sd31_gpu_run" | "sd31_gpu_get_u32" | "sd31_gpu_put_u32"
                    | "sd31_gpu_get_f32" | "sd31_gpu_put_f32" => {
                        self.args(&format!("sd_dev_{}", &n[5..]), &a)
                    }
                    _ => Err(format!("platform ABI for {n}")),
                };
            }
            if !matches!(f.ret, Ty::Int | Ty::Void)
                || f.params.iter().any(|p| p.ty != Ty::Int || p.exclusive)
                || f.foreign.as_ref().is_some_and(|v| !v.is_empty())
                || n.starts_with("sd_")
                || n == "main"
            {
                return Err(format!("foreign ABI for {n}"));
            }
            return self.args(n, &a);
        }
        if let Some(d) = m.dispatch.iter().position(|d| d.name == name) {
            return match m.dispatch[d].op {
                DispatchOp::Pack { .. } => self.record(dest, Some(d), &a),
                DispatchOp::Invoke(slot) => self.invoke(slot, &a, &m.values[args[0].value].ty),
            };
        }
        let ty = |i: usize| &m.values[args[i].value].ty;
        match name {
            "f32" if ty(0) == &Ty::Float => self.args("sd_f32_from_float", &a)?,
            "f32" if ty(0) == &Ty::Int => self.args("sd_f32_from_int", &a)?,
            "f32" if ty(0).integer() && !ty(0).signed() => self.args("sd_f32_from_uint", &a)?,
            "f32" if ty(0) == &Ty::F32 => self.o.load(a[0]),
            "float" | "f64" if ty(0) == &Ty::F32 => self.args("sd_f32_float", &a)?,
            "int" | "i64" if ty(0) == &Ty::F32 => {
                self.args("sd_f32_float", &a)?;
                self.o.save(self.tmp);
                self.args("sd_to_int", &[self.tmp])?;
            }
            "$math$f32_from_bits" | "$math$f32_to_bits" => self.o.load(a[0]),
            "$math$ctz64" => self.args("sd_ctz64", &a)?,
            "$math$INF32" => self.o.number(f32::INFINITY.to_bits() as i64),
            "$simd$load$f32x8" => self.args("sd_v_load", &a)?,
            "$simd$splat$f32x8" => self.args("sd_v_splat", &a)?,
            "$simd$store" if ty(2) == &Ty::Simd("f32x8") => self.args("sd_v_store", &a)?,
            "$simd$select" if ty(1) == &Ty::Simd("f32x8") => self.args("sd_v_select", &a)?,
            "$simd$sqrt" | "$simd$fma" | "$simd$hsum" if ty(0) == &Ty::Simd("f32x8") => {
                self.args(
                    match name {
                        "$simd$fma" => "sd_v_fma",
                        "$simd$sqrt" => "sd_v_sqrt",
                        _ => "sd_v_sum",
                    },
                    &a,
                )?;
            }
            n if n.starts_with("$math$")
                && !a.is_empty()
                && matches!(ty(0), Ty::F32 | Ty::Float) =>
            {
                let code = [
                    "sqrt",
                    "floor",
                    "sin",
                    "cos",
                    "exp",
                    "fma",
                    "clamp",
                    "is_finite",
                ]
                .iter()
                .position(|&op| op == &n[6..])
                .ok_or_else(|| format!("math operation {n}"))?;
                self.o.number(code as i64);
                self.o.save(self.tmp);
                self.o.number(0);
                self.o.save(self.tmp + 1);
                a.resize(3, self.tmp + 1);
                self.args(
                    if ty(0) == &Ty::F32 {
                        "sd_math32"
                    } else {
                        "sd_math64"
                    },
                    &[self.tmp, a[0], a[1], a[2]],
                )?;
            }
            "os_mmap" => self.args("sd_os_mmap", &a)?,
            "$ptr$is_null" => {
                self.o.number(0);
                self.o.other(a[0]);
                self.o.op("==")?;
            }
            "$cell" => self.args("sd_cell", &a)?,
            "$pull" => self.args("sd_pull", &a)?,
            "$start" => {
                let Kind::Call(pack, _) = &m.values[args[0].value].kind else {
                    return Err("thread closure".into());
                };
                let d = m
                    .dispatch
                    .iter()
                    .find(|d| d.name == *pack)
                    .ok_or("thread dispatch")?;
                let DispatchOp::Pack {
                    methods,
                    closure: true,
                } = &d.op
                else {
                    return Err("thread callback".into());
                };
                let Ty::Named(env) = &d.params.first().ok_or("thread environment")?.ty else {
                    return Err("thread captures".into());
                };
                if self.p.types[env].fields.len() != 1 || methods.len() != 1 {
                    return Err("thread captures".into());
                }
                self.o.symbol_address(symbol(&methods[0]));
                self.o.save(self.tmp);
                self.args("sd_start", &[self.tmp, a[0]])?;
            }
            "print" | "println" => {
                for (i, &s) in a.iter().enumerate() {
                    if i != 0 {
                        self.o.call("sd_space")
                    }
                    self.args(
                        match ty(i) {
                            Ty::Int => "sd_number",
                            Ty::Float => "sd_float_print",
                            Ty::U8 | Ty::U16 | Ty::U32 | Ty::U64 => "sd_uint",
                            Ty::Str => "sd_text",
                            Ty::Bool => "sd_bool",
                            _ => return Err("output type".into()),
                        },
                        &[s],
                    )?
                }
                if name == "println" {
                    self.o.call("sd_line")
                }
            }
            "assert" => self.require("assertion failed")?,
            "fail" => self.args("sd_fail", &a)?,
            "sqrt" if ty(0) == &Ty::Float => self.args("sd_sqrt", &a)?,
            "$columns" => {
                let row = m.values[id].ty.column_row().ok_or("column row")?;
                self.o.number(self.p.types[row].fields.len() as i64);
                self.o.save(self.tmp);
                self.args("sd_columns", &[self.tmp])?;
            }
            "len" if ty(0).column_row().is_some() => self.args("sd_rows", &a)?,
            "push" if ty(0).column_row().is_some() => self.args("sd_append_row", &a)?,
            "resize" if matches!(ty(0), Ty::Vector(_)) => self.args("sd_resize", &a)?,
            "crc32_slice" => {
                self.o.number((ty(1) == &Ty::Str) as i64);
                self.o.save(self.tmp);
                a.push(self.tmp);
                self.args("sd_crc", &a)?;
            }
            "reserve" if matches!(ty(0), Ty::Vector(_)) => self.args("sd_reserve", &a)?,
            "find_byte" if ty(0) == &Ty::Str => self.args("sd_find", &a)?,
            "load_le64" => self.args("sd_load_le64", &a)?,
            "find_pairs" | "find_ranges" => self.args(&format!("sd_{name}"), &a)?,
            "find_from" => self.args("sd_find_from", &a)?,
            "compare" => self.args("sd_compare", &a)?,
            "buffer" if !self.arenas.is_empty() && matches!(m.values[id].ty, Ty::Array(_)) => {
                self.o.address(*self.arenas.last().unwrap());
                self.o.save(self.tmp);
                self.args("sd_arena_fill", &[self.tmp, a[0], a[1]])?;
            }
            "buffer" if matches!(m.values[id].ty, Ty::Array(_)) => self.args("sd_fill", &a)?,
            "read_chunk" => self.args("sd_chunk", &a)?,
            "read_at" | "file_size" | "os_sync" | "os_store" | "os_store_sync" | "os_stat"
            | "os_remove" | "os_mkdir" | "os_rename" | "os_clock" | "os_sleep" | "os_transport"
            | "os_platform" | "os_run" | "os_run_clean" | "os_run_service" | "os_crypto"
            | "os_ct_eq" | "os_cwd" | "os_getenv" | "copy_match" => {
                self.args(&format!("sd_{name}"), &a)?
            }
            "os_socket" | "os_listen_shared" | "os_accept" | "os_port" | "os_send" => {
                self.args(&format!("sd_{name}"), &a)?
            }
            "os_close" if m.functions.iter().any(|f| f.effects.asynchronous) => {
                self.args("sda_close", &a)?
            }
            "os_close" => self.args("sd_os_close", &a)?,
            "to_str" if ty(0) == &Ty::Bool => {
                self.o.load(a[0]);
                let no = self.o.jump(Some(false));
                self.literal(b"true");
                let end = self.o.jump(None);
                self.o.here(no);
                self.literal(b"false");
                self.o.here(end);
            }
            "write" => self.args("sd_write", &a)?,
            "byte_string" => self.args("sd_bytes", &a)?,
            "extend_bytes" => self.args("sd_extend", &a)?,
            "u8" | "u16" | "u32" | "u64" | "int" | "i64"
                if a.len() == 1 && (ty(0).integer() || ty(0) == &Ty::Bool) =>
            {
                self.o.load(a[0])
            }
            "to_str" if ty(0).integer() && !ty(0).signed() => self.args("sd_udecimal", &a)?,
            "try_float" => self.args("sd_try_float", &a)?,
            "float" | "f64" if ty(0) == &Ty::Int => self.args("sd_from_int", &a)?,
            "float" | "f64" if ty(0).integer() && !ty(0).signed() => {
                self.args("sd_from_uint", &a)?
            }
            "float" | "f64" if ty(0) == &Ty::Float => self.o.load(a[0]),
            "int" | "i64" if ty(0) == &Ty::Float => self.args("sd_to_int", &a)?,
            "to_str" if ty(0) == &Ty::Float => self.args("sd_float_string", &a)?,
            "arg_count" => self.args("sd_arg_count", &a)?,
            "arg" => self.args("sd_arg", &a)?,
            "open_read" => self.args("sd_open", &a)?,
            "read_all" => self.args("sd_read", &a)?,
            "close" => self.args("sd_close", &a)?,
            "flush" => self.o.number(0), // sd_text and sd_number write directly.
            "to_str" if ty(0) == &Ty::Int => self.args("sd_decimal", &a)?,
            "$try" => {
                let Ty::Named(n) = ty(0) else {
                    return Err("invalid propagation".into());
                };
                let option = self.p.types[n].option();
                self.field(a[0], 0)?;
                self.o.deref();
                // None and Err keep their original tag and payload. The type
                // checker requires identical error types across this return.
                let good = self.o.jump(Some(option));
                self.drop_guards(0)?;
                self.exit_arenas(0)?;
                self.o.load(a[0]);
                self.o.ret();
                self.o.here(good);
                self.field(a[0], 1)?;
                self.o.deref();
            }
            "worker_count" => self.o.number(self.p.workers as i64),
            "move" => {
                if args[0].exclusive && guard(ty(0)) {
                    let Kind::Load(i) = m.values[args[0].value].kind else {
                        return Err("move from nested native guard".into());
                    };
                    if self.exclusive(i) {
                        return Err("transfer of borrowed guard".into());
                    }
                    self.o.number(0);
                    self.o.save(i);
                }
                self.o.load(a[0]);
            }
            "len" if matches!(ty(0), Ty::Str | Ty::Array(_) | Ty::Vector(_)) => {
                self.o.load(a[0]);
                self.o.deref()
            }
            "hash" if matches!(ty(0), Ty::Str | Ty::Int) => self.args(
                if *ty(0) == Ty::Str {
                    "sd_hash"
                } else {
                    "sd_mix"
                },
                &a,
            )?,
            "push" if matches!(ty(0), Ty::Vector(_)) => self.args("sd_push", &a)?,
            "replace_at" => self.args("sd_replace", &a)?,
            "$vec" if a.is_empty() => self.record(dest, None, &[])?,
            _ if self.p.types.contains_key(name) => self.record(dest, None, &a)?,
            _ if name.contains('.') => {
                let (r, n) = name.split_once('.').unwrap();
                let t = self
                    .p
                    .types
                    .get(r)
                    .filter(|t| t.is_enum)
                    .ok_or("unsupported constructor")?;
                let i = t
                    .fields
                    .iter()
                    .position(|(s, _)| s == n)
                    .ok_or("unknown variant")?;
                self.record(dest, Some(i), &a)?
            }
            _ if ["$as", "$br", "$is", "as_", "is_"]
                .iter()
                .any(|p| name.starts_with(p))
                && a.len() == 1 =>
            {
                let Ty::Named(n) = ty(0) else {
                    return Err("not an enum".into());
                };
                let t = self
                    .p
                    .types
                    .get(n)
                    .filter(|t| t.is_enum)
                    .ok_or("unsupported projection")?;
                let i = t
                    .fields
                    .iter()
                    .position(|(s, _)| s == &name[3..])
                    .ok_or("unknown variant")?;
                self.field(a[0], 0)?;
                self.o.deref();
                self.o.save(dest);
                self.o.number(i as i64);
                self.o.other(dest);
                self.o.op("==")?;
                if !name.starts_with("$is") && !name.starts_with("is_") {
                    self.require("wrong enum variant")?;
                    self.field(a[0], 1)?;
                    self.o.deref()
                }
            }
            _ => return Err(format!("call to {name}")),
        }
        Ok(())
    }
    fn callback(&mut self, name: &str, count: usize) -> Res {
        let m = self.p.m;
        let f = m
            .functions
            .iter()
            .find(|f| f.name == name && f.effects.asynchronous && f.params.len() == count)
            .ok_or("async callback ABI")?;
        self.o.symbol_address(symbol(name));
        self.o.save(self.tmp);
        self.o.number((frame_slots(m, f) + 32) as i64);
        self.o.save(self.tmp + 1);
        Ok(())
    }
    fn task_call(&mut self, id: Id, name: &str, a: &[usize]) -> Res {
        if !self.o.task || a.len() > 32 {
            return Err(format!("async call to {name}"));
        }
        if matches!(name, "async_join" | "cancel_children") {
            self.o.number((name == "cancel_children") as i64);
            self.o.save(self.tmp);
            self.args("sd_join", &[self.tmp])?;
            self.o.suspend();
            self.o.number(0);
        } else if let Some(op) = name.strip_prefix("os_async_") {
            let zero = self.tmp + 1;
            self.o.number(0);
            self.o.save(zero);
            let (code, fd, size, data) = match op {
                "sleep" => (0, zero, zero, zero),
                "accept" => (1, a[0], zero, zero),
                "read" => (2, a[0], a[1], zero),
                "write" => (3, a[0], zero, a[1]),
                "connect" => (4, a[1], zero, a[0]),
                "wait_read" => (5, a[0], zero, zero),
                "wait_write" => (6, a[0], zero, zero),
                _ => return Err(format!("unknown async operation {op}")),
            };
            self.o.number(code);
            self.o.save(self.tmp);
            self.args("sd_io", &[self.tmp, fd, size, data, *a.last().unwrap()])?;
            self.o.suspend();
            self.o.call(if op == "read" {
                "sd_received"
            } else {
                "sd_result"
            });
        } else {
            self.callback(name, a.len())?;
            let spawn = self.p.m.values[id].mode == CallMode::Spawn;
            let dest = self.home(id);
            if spawn {
                self.o.number(0);
            } else {
                self.o.address(dest);
            }
            self.o.save(self.tmp + 2);
            for (i, &s) in a.iter().enumerate() {
                self.o.load(s);
                self.o.save(self.limit + i);
            }
            self.o.address(self.limit);
            self.o.save(self.tmp + 3);
            self.o.number(a.len() as i64);
            self.o.save(self.tmp + 4);
            self.args(
                "sd_launch",
                &[
                    self.tmp,
                    self.tmp + 1,
                    self.tmp + 2,
                    self.tmp + 3,
                    self.tmp + 4,
                ],
            )?;
            if !spawn {
                self.o.suspend();
                self.o.load(dest);
            } else {
                self.o.number(0);
            }
        }
        Ok(())
    }
    fn invoke(&mut self, slot: usize, a: &[usize], receiver: &Ty) -> Res {
        // A pack id selects a statically resolved thunk. Only the taken branch
        // reads the concrete capture fields.
        let mut done = vec![];
        for (id, d) in self.p.m.dispatch.iter().enumerate() {
            // A borrowed trait parameter can receive an owned pack of
            // that same trait. Closures still require an exact signature.
            let borrowed = matches!((&d.ret, receiver), (Ty::Named(owned),Ty::Named(view))
                if view.starts_with("$view$") && owned.strip_prefix("$dyn$") == view.strip_prefix("$view$"));
            if &d.ret != receiver && !borrowed {
                continue;
            }
            let DispatchOp::Pack { methods, closure } = &d.op else {
                continue;
            };
            let Some(n) = methods.get(slot) else { continue };
            self.field(a[0], 0)?;
            self.o.deref();
            self.o.save(self.tmp + 1);
            self.o.number(id as i64);
            self.o.other(self.tmp + 1);
            self.o.op("==")?;
            let skip = self.o.jump(Some(false));
            if !d.params.is_empty() {
                self.field(a[0], 1)?;
                self.o.deref();
                self.o.save(self.tmp + 1)
            }
            let mut actual = vec![];
            if !closure {
                actual.push(self.tmp + 1)
            }
            actual.extend_from_slice(&a[1..]);
            if *closure && !d.params.is_empty() {
                let Ty::Named(env) = &d.params[0].ty else {
                    return Err("closure capture".into());
                };
                let count = self.p.types[env].fields.len();
                if count > 32 {
                    return Err("large environment".into());
                }
                for i in 0..count {
                    self.field(self.tmp + 1, i)?;
                    self.o.deref();
                    self.o.save(self.limit + i);
                    actual.push(self.limit + i)
                }
            }
            self.args(&symbol(n), &actual)?;
            done.push(self.o.jump(None));
            self.o.here(skip);
        }
        self.o.number(0);
        self.require("invalid dispatch")?;
        for b in done {
            self.o.here(b)
        }
        Ok(())
    }

    fn tail(&mut self, start: usize, stop: Branch) {
        let state = self.loops.pop().unwrap();
        let back = self.o.jump(None);
        self.o.patch(back, start);
        self.o.here(stop);
        for b in state.breaks {
            self.o.here(b)
        }
    }
    fn invariants(&mut self, body: &Block) -> Res {
        for (id, _) in crate::bounds::invariants(body, &self.p.m.values) {
            self.expr(id)?;
        }
        Ok(())
    }
    fn drop_guards(&mut self, keep: usize) -> Res {
        for i in (keep..self.guards.len()).rev() {
            self.args("sd_guard_drop", &[self.guards[i]])?;
        }
        Ok(())
    }
    fn exit_arenas(&mut self, keep: usize) -> Res {
        for i in (keep..self.arenas.len()).rev() {
            self.args("sd_arena_end", &[self.arenas[i]])?;
        }
        Ok(())
    }
    // Ordinary branch blocks can contain a service loop. Never collect
    // inside a value expression, lexical arena or iterator with live spills.
    fn async_safe_point(&mut self) -> Res {
        if self.f.effects.asynchronous && self.regions == 0 && self.compound == 0 {
            self.o.number(self.f.names.len() as i64);
            self.o.save(self.tmp);
            self.args("sd_task_collect", &[self.tmp])?;
        }
        Ok(())
    }
    fn block(&mut self, b: &Block) -> Res {
        use Statement::*;
        let guards = self.guards.len();
        for s in b {
            match s {
                Bind {
                    slot,
                    value,
                    borrowed,
                } => {
                    self.expr(*value)?;
                    self.o.save(*slot);
                    if !borrowed && guard(&self.p.m.values[*value].ty) {
                        self.guards.push(*slot);
                    }
                }
                Eval(id) if matches!(&self.p.m.values[*id].kind, Kind::Call(n,_) if n=="$invariant") =>
                    {}
                Eval(id) => {
                    self.expr(*id)?;
                    if guard(&self.p.m.values[*id].ty)
                        && matches!(&self.p.m.values[*id].kind, Kind::Call(..))
                    {
                        self.args("sd_guard_drop", &[self.home(*id)])?;
                    }
                }
                Store(x, op, y) => {
                    self.place(*x)?;
                    if op != "=" {
                        self.o.deref();
                        if self.tmp + 9 + self.compound >= self.limit {
                            return Err("nested spill limit".into());
                        }
                        self.o.save(self.tmp + 9 + self.compound);
                        self.compound += 1
                    }
                    self.expr(*y)?;
                    if op != "=" {
                        self.compound -= 1;
                        self.binary(
                            op.trim_end_matches('='),
                            self.tmp + 9 + self.compound,
                            self.home(*y),
                            &self.p.m.values[*x].ty,
                        )?;
                        self.narrow(&self.p.m.values[*x].ty)?
                    }
                    self.o.other(self.home(*x));
                    self.o.store()
                }
                Return(v) => {
                    if let Some(id) = v {
                        self.expr(*id)?;
                        self.drop_guards(0)?;
                        self.exit_arenas(0)?;
                        self.o.load(self.home(*id));
                    } else {
                        self.drop_guards(0)?;
                        self.exit_arenas(0)?;
                        self.o.number(0)
                    }
                    self.o.ret()
                }
                Scope(body) => self.block(body)?,
                Arena(body) => {
                    if self.tmp + 9 + self.compound >= self.limit {
                        return Err("arena nesting".into());
                    }
                    let slot = self.tmp + 9 + self.compound;
                    self.compound += 1;
                    self.o.number(0);
                    self.o.save(slot);
                    self.arenas.push(slot);
                    self.block(body)?;
                    self.exit_arenas(self.arenas.len() - 1)?;
                    self.arenas.pop();
                    self.compound -= 1;
                }
                If(c, t, f, _) => {
                    self.expr(*c)?;
                    let no = self.o.jump(Some(false));
                    self.block(t)?;
                    let end = self.o.jump(None);
                    self.o.here(no);
                    self.block(f)?;
                    self.o.here(end)
                }
                While(c, body, _) => {
                    let start = self.o.code.len();
                    self.async_safe_point()?;
                    // Only a top-level statement boundary has no enclosing
                    // expression, loop temporaries or borrowed field addresses.
                    if let Some(words) = self.entry_frame.filter(|_| std::ptr::eq(b, &self.f.body))
                    {
                        self.o.address(0);
                        self.o.save(self.tmp);
                        self.o.number(self.f.names.len() as i64);
                        self.o.save(self.tmp + 1);
                        self.o.number(words as i64);
                        self.o.save(self.tmp + 2);
                        self.args("sd_collect", &[self.tmp, self.tmp + 1, self.tmp + 2])?;
                    }
                    self.invariants(body)?;
                    self.expr(*c)?;
                    let stop = self.o.jump(Some(false));
                    self.loops.push(Loop {
                        arena_depth: self.arenas.len(),
                        guards: self.guards.len(),
                        ..Loop::default()
                    });
                    self.block(body)?;
                    for b in self.loops.last_mut().unwrap().continues.drain(..) {
                        self.o.patch(b, start)
                    }
                    self.tail(start, stop)
                }
                For {
                    slot,
                    source,
                    end: Some(end),
                    body,
                    ..
                } => {
                    self.expr(*source)?;
                    self.o.save(*slot);
                    self.expr(*end)?;
                    let start = self.o.code.len();
                    self.async_safe_point()?;
                    self.invariants(body)?;
                    self.o.load(*slot);
                    self.o.other(self.home(*end));
                    self.o.op("<")?;
                    let stop = self.o.jump(Some(false));
                    self.loops.push(Loop {
                        arena_depth: self.arenas.len(),
                        guards: self.guards.len(),
                        ..Loop::default()
                    });
                    self.block(body)?;
                    for b in self.loops.last_mut().unwrap().continues.drain(..) {
                        self.o.here(b)
                    }
                    self.o.number(1);
                    self.o.other(*slot);
                    self.o.op("+")?;
                    self.o.save(*slot);
                    self.tail(start, stop)
                }
                For {
                    slot,
                    source,
                    end: None,
                    body,
                    ..
                } if matches!(
                    self.p.m.values[*source].ty,
                    Ty::Str | Ty::Array(_) | Ty::Vector(_)
                ) =>
                {
                    self.expr(*source)?;
                    // A distinct spill per nested iteration keeps the immutable
                    // source alive even when its original binding is changed.
                    let index = self.tmp + 9 + self.compound;
                    if index >= self.limit {
                        return Err("nested spill limit".into());
                    }
                    self.compound += 1;
                    self.o.number(0);
                    self.o.save(index);
                    let start = self.o.code.len();
                    self.invariants(body)?;
                    self.o.load(self.home(*source));
                    self.o.deref();
                    self.o.other(index);
                    self.o.op(">")?;
                    let stop = self.o.jump(Some(false));
                    if self.p.m.values[*source].ty == Ty::Str {
                        self.args("sd_byte", &[self.home(*source), index])?;
                    } else {
                        self.args("sd_index", &[self.home(*source), index])?;
                        self.o.deref();
                    }
                    self.o.save(*slot);
                    self.loops.push(Loop {
                        arena_depth: self.arenas.len(),
                        guards: self.guards.len(),
                        ..Loop::default()
                    });
                    self.block(body)?;
                    for b in self.loops.last_mut().unwrap().continues.drain(..) {
                        self.o.here(b)
                    }
                    self.o.load(index);
                    self.o.add_small(1);
                    self.o.save(index);
                    self.tail(start, stop);
                    self.compound -= 1;
                }
                Break | Continue => {
                    self.drop_guards(self.loops.last().ok_or("outside loop")?.guards)?;
                    let depth = self.loops.last().ok_or("outside loop")?.arena_depth;
                    self.exit_arenas(depth)?;
                    let l = self.loops.last_mut().unwrap();
                    let jumps = if matches!(s, Break) {
                        &mut l.breaks
                    } else {
                        &mut l.continues
                    };
                    jumps.push(self.o.jump(None))
                }
                _ => return Err(format!("unsupported statement in {}", self.f.name)),
            }
        }
        self.drop_guards(guards)?;
        self.guards.truncate(guards);
        Ok(())
    }
}
