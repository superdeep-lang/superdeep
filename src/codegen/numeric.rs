//! LLVM primitive operations. No array temporaries or helper ABI for SIMD.
use super::*;
impl Emitter<'_> {
    fn primitive(&mut self, name: &str, ret: &str, args: &[(&str, &str)]) -> String {
        // The runtime already declares these, including the population count
        // shared by the Linux affinity probe and math.popcnt64.
        if !matches!(
            name,
            "llvm.sqrt.f32" | "llvm.sqrt.f64" | "llvm.cttz.i32" | "llvm.ctpop.i64"
        ) {
            let sig = args.iter().map(|a| a.0).collect::<Vec<_>>().join(", ");
            self.declarations
                .insert(format!("declare {ret} @{name}({sig})"));
        }
        let actual = args
            .iter()
            .map(|(t, v)| format!("{t} {v}"))
            .collect::<Vec<_>>()
            .join(", ");
        self.temp(format!("call {ret} @{name}({actual})"))
    }
    fn suffix(t: &Ty) -> String {
        let l = t.lane();
        let scalar = format!("{}{}", if l.float() { "f" } else { "i" }, l.bits());
        if t.vector() {
            format!("v{}{scalar}", t.width())
        } else {
            scalar
        }
    }
    pub(super) fn splat_literal(t: &Ty, n: i64) -> String {
        format!(
            "<{}>",
            vec![format!("i{} {n}", t.lane().bits()); t.width()].join(", ")
        )
    }
    fn splat(&mut self, t: &Ty, v: &str) -> String {
        let ty = self.ty(t);
        let a = self.temp(format!(
            "insertelement {ty} poison, {} {v}, i32 0",
            self.ty(&t.lane())
        ));
        self.temp(format!(
            "shufflevector {ty} {a}, {ty} poison, <{} x i32> zeroinitializer",
            t.width()
        ))
    }
    fn amount(&mut self, t: &Ty, v: &str) -> String {
        let bits = t.lane().bits();
        let a = if bits == 64 {
            v.into()
        } else {
            self.temp(format!("trunc i64 {v} to i{bits}"))
        };
        if t.vector() {
            self.splat(t, &a)
        } else {
            a
        }
    }
    pub(super) fn vector_binary(
        &mut self,
        op: &str,
        t: &Ty,
        a: &str,
        b: &str,
        scalar: bool,
    ) -> String {
        let ty = self.ty(t);
        let l = t.lane();
        let s = l.signed();
        if matches!(op, "<<" | ">>") {
            let distances = if scalar {
                self.amount(t, b)
            } else {
                b.to_owned()
            };
            let masked = self.temp(format!(
                "and {ty} {distances}, {}",
                Self::splat_literal(t, i64::from(l.bits() - 1))
            ));
            let shift = if op == "<<" {
                "shl"
            } else if s {
                "ashr"
            } else {
                "lshr"
            };
            return self.temp(format!("{shift} {ty} {a}, {masked}"));
        }
        // Guard the entire division before any lane could create LLVM poison.
        if op == "/" && l.integer() {
            let mask = self.ty(&Ty::Mask(t.width()));
            let mut valid = self.temp(format!("icmp ne {ty} {b}, zeroinitializer"));
            if s {
                let x = self.temp(format!(
                    "icmp ne {ty} {a}, {}",
                    Self::splat_literal(t, i32::MIN as i64)
                ));
                let y = self.temp(format!("icmp ne {ty} {b}, {}", Self::splat_literal(t, -1)));
                let ok = self.temp(format!("or {mask} {x}, {y}"));
                valid = self.temp(format!("and {mask} {valid}, {ok}"));
            }
            let ok = self.primitive(
                &format!("llvm.vector.reduce.and.v{}i1", t.width()),
                "i1",
                &[(&mask, &valid)],
            );
            self.require(&ok, "invalid SIMD division");
        }
        let k = if l.float() {
            match op {
                "+" => "fadd",
                "-" => "fsub",
                "*" => "fmul",
                "/" => "fdiv",
                "==" => "fcmp oeq",
                "!=" => "fcmp une",
                "<" => "fcmp olt",
                ">" => "fcmp ogt",
                "<=" => "fcmp ole",
                ">=" => "fcmp oge",
                _ => unreachable!(),
            }
        } else {
            match op {
                "+" => "add",
                "-" => "sub",
                "*" => "mul",
                "/" if s => "sdiv",
                "/" => "udiv",
                "&" => "and",
                "|" => "or",
                "^" => "xor",
                "==" => "icmp eq",
                "!=" => "icmp ne",
                "<" if s => "icmp slt",
                ">" if s => "icmp sgt",
                "<=" if s => "icmp sle",
                ">=" if s => "icmp sge",
                "<" => "icmp ult",
                ">" => "icmp ugt",
                "<=" => "icmp ule",
                ">=" => "icmp uge",
                _ => unreachable!(),
            }
        };
        self.temp(format!("{k} {ty} {a}, {b}"))
    }
    fn vector_memory(&mut self, args: &[Arg], ret: &Ty) -> String {
        let base = args[0].value;
        let offset = args[1].value;
        let bt = self.v(&base).ty.clone();
        let desc = self.ty(&bt);
        let write = args[0].exclusive;
        let t = if write {
            &self.v(&args[2].value).ty
        } else {
            ret
        }
        .clone();
        let ty = self.ty(&t);
        let data = if write {
            let p = self.place(&base);
            self.temp(format!("load {desc}, ptr {p}"))
        } else {
            self.expr(&base)
        };
        let pos = self.expr(&offset);
        let value = write.then(|| self.expr(&args[2].value));
        if self.proven.contains(&offset) {
            self.events.push((
                self.v(&offset).at,
                "index proven in bounds, check omitted".into(),
            ));
        } else {
            let len = self.temp(format!("extractvalue {desc} {data}, 1"));
            // Length is nonnegative. Subtracting a small width cannot wrap.
            let end = self.temp(format!("sub i64 {len}, {}", t.width()));
            let lo = self.temp(format!("icmp sge i64 {pos}, 0"));
            let hi = self.temp(format!("icmp sle i64 {pos}, {end}"));
            let ok = self.temp(format!("and i1 {lo}, {hi}"));
            self.require(&ok, "SIMD index out of bounds");
            self.events.push((
                self.v(&offset).at,
                "dynamic index checked against length".into(),
            ));
        }
        let ptr = self.temp(format!("extractvalue {desc} {data}, 0"));
        let addr = self.temp(format!(
            "getelementptr {}, ptr {ptr}, i64 {pos}",
            self.ty(&t.lane())
        ));
        if let Some(v) = value {
            self.emit(format!("store {ty} {v}, ptr {addr}, align 1"));
            String::new()
        } else {
            let result = self.temp(format!("load {ty}, ptr {addr}, align 1"));
            if !self.borrowed(base) {
                self.adjust(&bt, &data, false)
            }
            result
        }
    }
    pub(super) fn numeric(&mut self, name: &str, args: &[Arg], ret: &Ty) -> String {
        let op = name.split('$').nth(2).unwrap();
        if matches!(op, "load" | "store") {
            return self.vector_memory(args, ret);
        }
        if args.is_empty() {
            if let Some(v) = crate::numeric::constant(op) {
                let v = if *ret == Ty::F32 { v as f32 as f64 } else { v };
                return format!("0x{:016X}", v.to_bits());
            }
            return "null".into();
        }
        let xs = args.iter().map(|a| self.expr(&a.value)).collect::<Vec<_>>();
        let x = &xs[0];
        let t = self.v(&args[0].value).ty.clone();
        let ty = self.ty(&t);
        let out = self.ty(ret);
        let l = t.lane();
        let suffix = Self::suffix(&t);
        let w = t.width();
        let prefix = if l.float() {
            "f"
        } else if l.signed() {
            "s"
        } else {
            "u"
        };
        let bit = match op {
            "is_null" => return self.temp(format!("icmp eq ptr {x}, null")),
            "new" if xs.len() > 1 => {
                let mut r = "poison".to_string();
                for (i, v) in xs.iter().enumerate() {
                    r = self.temp(format!("insertelement {out} {r}, {ty} {v}, i32 {i}"))
                }
                return r;
            }
            "new" if l == Ty::U8 => {
                let q = self.temp(format!(
                    "shufflevector {ty} {x}, {ty} poison, <4 x i32> <i32 0,i32 1,i32 2,i32 3>"
                ));
                return self.temp(format!("zext <4 x i8> {q} to {out}"));
            }
            "new" if l.float() => {
                return self.primitive("llvm.fptosi.sat.v8i32.v8f32", &out, &[(&ty, x)])
            }
            "new" => return self.temp(format!("sitofp {ty} {x} to {out}")),
            "splat" => return self.splat(ret, x),
            "extract" | "lane" | "replace" => {
                let i = &xs[1];
                if !self.proven.contains(&args[1].value) {
                    let ok = self.temp(format!("icmp ult i64 {i}, {w}"));
                    self.require(&ok, "SIMD lane out of bounds");
                }
                return if op == "replace" {
                    self.temp(format!(
                        "insertelement {ty} {x}, {} {}, i64 {i}",
                        self.ty(&l),
                        xs[2]
                    ))
                } else {
                    self.temp(format!("extractelement {ty} {x}, i64 {i}"))
                };
            }
            "any" | "all" => {
                let k = if op == "any" { "or" } else { "and" };
                return self.primitive(
                    &format!("llvm.vector.reduce.{k}.v{w}i1"),
                    "i1",
                    &[(&ty, x)],
                );
            }
            "movemask" => {
                let v = self.temp(format!("bitcast {ty} {x} to i{w}"));
                return self.temp(format!("zext i{w} {v} to i64"));
            }
            "select" => {
                return self.temp(format!("select {ty} {x}, {out} {}, {out} {}", xs[1], xs[2]))
            }
            "hsum" if l.float() => {
                return self.primitive(
                    &format!("llvm.vector.reduce.fadd.{suffix}"),
                    &out,
                    &[(&out, "-0.0"), (&ty, x)],
                )
            }
            "hsum" | "hmin" | "hmax" => {
                let k = if op == "hsum" {
                    "add".into()
                } else {
                    format!("{prefix}{}", &op[1..])
                };
                return self.primitive(
                    &format!("llvm.vector.reduce.{k}.{suffix}"),
                    &out,
                    &[(&ty, x)],
                );
            }
            "f32_to_bits" | "f32_from_bits" | "f64_to_bits" | "f64_from_bits" => {
                return self.temp(format!("bitcast {ty} {x} to {out}"))
            }
            "is_nan" | "is_inf" | "is_finite" => {
                let mask = match op {
                    "is_nan" => "3",
                    "is_inf" => "516",
                    _ => "504",
                };
                return self.primitive(
                    &format!("llvm.is.fpclass.{suffix}"),
                    "i1",
                    &[(&ty, x), ("i32", mask)],
                );
            }
            "rotl" | "rotr" | "rotl32" | "rotr32" | "rotl64" | "rotr64" => {
                let n = self.amount(&t, &xs[1]);
                let k = if op.starts_with("rotl") {
                    "fshl"
                } else {
                    "fshr"
                };
                return self.primitive(
                    &format!("llvm.{k}.{suffix}"),
                    &ty,
                    &[(&ty, x), (&ty, x), (&ty, &n)],
                );
            }
            "abs" if l.integer() && !l.signed() => return x.clone(),
            "abs" if l.integer() => "abs",
            "clz32" | "clz64" => "ctlz",
            "ctz32" | "ctz64" => "cttz",
            _ => "",
        };
        if !bit.is_empty() {
            return self.primitive(
                &format!("llvm.{bit}.{suffix}"),
                &ty,
                &[(&ty, x), ("i1", "false")],
            );
        }
        let mut actual = xs
            .iter()
            .map(|a| (ty.as_str(), a.as_str()))
            .collect::<Vec<_>>();
        if matches!(
            op,
            "tan" | "asin" | "acos" | "atan" | "atan2" | "cbrt" | "hypot"
        ) {
            let sym = format!("{op}{}", if l == Ty::F32 { "f" } else { "" });
            if !t.vector() {
                return self.primitive(&sym, &ty, &actual);
            }
            let lt = self.ty(&l);
            let mut r = "poison".to_string();
            for i in 0..w {
                let lanes = xs
                    .iter()
                    .map(|a| self.temp(format!("extractelement {ty} {a}, i32 {i}")))
                    .collect::<Vec<_>>();
                let p = lanes
                    .iter()
                    .map(|a| (lt.as_str(), a.as_str()))
                    .collect::<Vec<_>>();
                let v = self.primitive(&sym, &lt, &p);
                r = self.temp(format!("insertelement {ty} {r}, {lt} {v}, i32 {i}"))
            }
            return r;
        }
        let extreme = |k: &str| {
            if l.float() {
                format!("{k}num")
            } else {
                format!("{prefix}{k}")
            }
        };
        let tmp;
        let k = match op {
            "min" | "max" => extreme(op),
            "clamp" => {
                tmp = self.primitive(
                    &format!("llvm.{}.{suffix}", extreme("max")),
                    &ty,
                    &actual[..2],
                );
                actual = vec![(&ty, &tmp), (&ty, &xs[2])];
                extreme("min")
            }
            "abs" => "fabs".into(),
            "bswap32" | "bswap64" => "bswap".into(),
            "popcnt32" | "popcnt64" => "ctpop".into(),
            _ => op.to_string(),
        };
        self.primitive(&format!("llvm.{k}.{suffix}"), &ty, &actual)
    }
}
