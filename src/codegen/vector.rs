//! Lower a byte pipeline to a bounded strip-mined loop. Each i8 lane
//! counts at most 255 matches. Widen before combining independent chains.
use super::*;
use crate::pipeline::Shared;
use crate::pipeline::{Method, Reduction};

pub(super) fn declarations(cpu: Target) -> String {
    let lanes = cpu.lanes();
    let v = format!("<{lanes} x i8>");
    let mut ir = String::new();
    if let Some(lookup) = cpu.shuffle() {
        writeln!(ir, "declare {v} @{lookup}({v}, {v})").unwrap();
    }
    if cpu == Target::Neon {
        writeln!(ir, "declare i32 @llvm.aarch64.neon.uaddlv.i32.v16i8({v})").unwrap();
    } else {
        writeln!(
            ir,
            "declare i16 @llvm.vector.reduce.add.v{lanes}i16(<{lanes} x i16>)"
        )
        .unwrap();
    }
    ir += "!0 = distinct !{!0,!1}\n!1 = !{!\"llvm.loop.unroll.disable\"}\n";
    ir
}
// x86 byte shuffles operate separately in each 128-bit sublane.
fn vector(a: &[u8; 16], lanes: usize) -> String {
    format!(
        "<{}>",
        a.iter()
            .cycle()
            .take(lanes)
            .map(|x| format!("i8 {x}"))
            .collect::<Vec<_>>()
            .join(", ")
    )
}
impl Emitter<'_> {
    fn lookup(&mut self, table: &[u8; 16], idx: &str) -> String {
        let lanes = self.cpu.lanes();
        let ty = format!("<{lanes} x i8>");
        let intrinsic = self.cpu.shuffle().expect("byte table requires SIMD lookup");
        self.temp(format!(
            "call {ty} @{intrinsic}({ty} {}, {ty} {idx})",
            vector(table, lanes)
        ))
    }
    fn nibbles(&mut self, x: &str, lo: &[u8; 16], hi: &[u8; 16]) -> String {
        let lanes = self.cpu.lanes();
        let ty = format!("<{lanes} x i8>");
        let l = self.temp(format!("and {ty} {x}, {}", vector(&[15; 16], lanes)));
        let h = self.temp(format!("lshr {ty} {x}, {}", vector(&[4; 16], lanes)));
        let a = self.lookup(lo, &l);
        let b = self.lookup(hi, &h);
        self.temp(format!("and {ty} {a}, {b}"))
    }
    fn classify(&mut self, x: &str, method: &Method, packed: Option<(&str, u8)>) -> String {
        let lanes = self.cpu.lanes();
        let v = format!("<{lanes} x i8>");
        let b = format!("<{lanes} x i1>");
        let splat = |n| vector(&[n; 16], lanes);
        let test = if let Some((shared, mask)) = packed.filter(|(_, mask)| *mask != 0) {
            let hits = self.temp(format!("and {v} {shared}, {}", splat(mask)));
            self.temp(format!("icmp ne {v} {hits}, zeroinitializer"))
        } else {
            match method {
                Method::UniqueLow(table) => {
                    let idx = self.temp(format!("and {v} {x}, {}", splat(15)));
                    let candidate = self.lookup(table, &idx);
                    self.temp(format!("icmp eq {v} {candidate}, {x}"))
                }
                Method::Nibble { lo, hi } => {
                    let both = self.nibbles(x, lo, hi);
                    self.temp(format!("icmp ne {v} {both}, zeroinitializer"))
                }
                Method::Ranges(runs) => {
                    let mut bits = None;
                    for &(lo, hi) in runs {
                        let bit = if lo == hi {
                            self.temp(format!("icmp eq {v} {x}, {}", splat(lo)))
                        } else {
                            let diff = self.temp(format!("sub {v} {x}, {}", splat(lo)));
                            self.temp(format!("icmp ule {v} {diff}, {}", splat(hi - lo)))
                        };
                        bits = Some(if let Some(prev) = bits {
                            self.temp(format!("or {b} {prev}, {bit}"))
                        } else {
                            bit
                        });
                    }
                    bits.unwrap_or_else(|| "zeroinitializer".to_string())
                }
            }
        };
        self.temp(format!("sext {b} {test} to {v}"))
    }
    pub(super) fn scan(&mut self, source: &Id, plan: &[Reduction]) {
        let desc = self.expr(source);

        let lanes = self.cpu.lanes();
        let v = format!("<{lanes} x i8>");
        let shift = format!(
            "<{}>",
            (lanes - 1..2 * lanes - 1)
                .map(|i| format!("i32 {i}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
        let splat = |n| vector(&[n; 16], lanes);
        let shared = self.cpu.shuffle().and_then(|_| Shared::synthesize(plan));
        let portable = self.cpu.shuffle().is_none().then(|| {
            plan.iter()
                .map(|r| Method::Ranges(crate::pipeline::Class::ranges(&r.class.table)))
                .collect::<Vec<_>>()
        });
        let method = |j: usize| {
            portable
                .as_ref()
                .map_or(&plan[j].class.method, |methods| &methods[j])
        };
        let unroll = self.cpu.unroll(plan, shared.as_ref());
        let step = unroll * lanes;
        let batch = step * 255;
        let count = plan.len();
        let prefix = self.fresh();
        let name = |s: &str, j: usize| format!("%{prefix}.{s}{j}");
        let emit_methods = plan
            .iter()
            .enumerate()
            .map(|(j, r)| {
                if r.sum_bytes {
                    "masked byte sum"
                } else if shared.as_ref().is_some_and(|s| s.select[j] != 0) {
                    "shared nibble LUT"
                } else {
                    match method(j) {
                        Method::UniqueLow(_) => "low-nibble LUT",
                        Method::Nibble { .. } => "bit-parallel nibble LUT",
                        Method::Ranges(_) => "compare",
                    }
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        self.events.push((self.v(source).at,format!("SIMD {unroll}x{lanes} byte lanes, {count} reductions ({emit_methods}), widen after <=255 steps, {:?}",self.cpu)));
        let mut tables = vec![];
        for (j, r) in plan.iter().enumerate() {
            let bytes = r.class.table.map(u8::from);
            let global = format!("@scan.{}.tail{j}", self.strings);
            self.strings += 1;
            let contents = bytes
                .iter()
                .map(|n| format!("\\{n:02X}"))
                .collect::<String>();
            writeln!(
                self.globals,
                "{global} = private unnamed_addr constant [256 x i8] c\"{contents}\""
            )
            .unwrap();
            tables.push(global);
        }
        let carry = plan.iter().find_map(|r| r.carry.as_ref());
        let kernel = format!("@scan.kernel.{}", self.strings);
        let outer_code = std::mem::take(&mut self.code);
        let outer_block = std::mem::replace(&mut self.block, "entry".into());

        let (p, n) = ("%data", "%length");
        let seed = carry.map(|_| {
            let byte = self.temp("sext i1 %initial to i8".into());
            self.temp(format!(
                "insertelement {v} zeroinitializer, i8 {byte}, i32 {}",
                lanes - 1
            ))
        });
        let entry = self.block.clone();
        let (batch_head, vector_head, reduce, tail, scalar, done) = (
            self.fresh(),
            self.fresh(),
            self.fresh(),
            self.fresh(),
            self.fresh(),
            self.fresh(),
        );
        let limit = self.temp(format!("and i64 {n}, -{step}"));
        let short = self.temp(format!("icmp eq i64 {limit}, 0"));
        self.branch(&short, &tail, &batch_head);
        self.label(&batch_head);
        let base = self.temp(format!("phi i64 [0, %{entry}], [%{prefix}.end, %{reduce}]"));
        let mut totals = vec![];
        for j in 0..count {
            totals.push(self.temp(format!(
                "phi i64 [0, %{entry}], [{}, %{reduce}]",
                name("sum", j)
            )));
        }
        if let Some(init) = &seed {
            self.emit(format!(
                "%{prefix}.start = phi {v} [{init}, %{entry}], [%{prefix}.last, %{reduce}]"
            ));
        }
        let remaining = self.temp(format!("sub i64 {limit}, {base}"));
        let big = self.temp(format!("icmp ugt i64 {remaining}, {batch}"));
        let size = self.temp(format!("select i1 {big}, i64 {batch}, i64 {remaining}"));
        self.emit(format!("%{prefix}.end = add i64 {base}, {size}"));
        self.jump(&vector_head);
        self.label(&vector_head);
        let i = self.temp(format!(
            "phi i64 [{base}, %{batch_head}], [%{prefix}.next, %{vector_head}]"
        ));
        for (j, r) in plan.iter().enumerate() {
            let ty = if r.sum_bytes { "i64" } else { &v };
            for k in 0..unroll {
                self.emit(format!("%{prefix}.a{j}_{k} = phi {ty} [zeroinitializer, %{batch_head}], [%{prefix}.b{j}_{k}, %{vector_head}]"));
            }
        }
        let mut prior = format!("%{prefix}.previous");
        if carry.is_some() {
            self.emit(format!("{prior} = phi {v} [%{prefix}.start, %{batch_head}], [%{prefix}.last, %{vector_head}]"));
        }
        for k in 0..unroll {
            let off = self.temp(format!("add i64 {i}, {}", lanes * k));
            let addr = self.temp(format!("getelementptr i8, ptr {p}, i64 {off}"));
            let x = self.temp(format!("load {v}, ptr {addr}, align 1"));
            let packed = shared
                .as_ref()
                .map(|s| (self.nibbles(&x, &s.lo, &s.hi), &s.select));
            for (j, r) in plan.iter().enumerate() {
                let mask = self.classify(
                    &x,
                    method(j),
                    packed
                        .as_ref()
                        .map(|(bits, select)| (bits.as_str(), select[j])),
                );
                if r.sum_bytes {
                    // One vector contributes at most 64 * 255. Widen the
                    // partial before accumulation, even for a full mask.
                    let selected = self.temp(format!("and {v} {mask}, {x}"));
                    let partial = if self.cpu == Target::Neon {
                        let part = self.temp(format!(
                            "call i32 @llvm.aarch64.neon.uaddlv.i32.v16i8({v} {selected})"
                        ));
                        self.temp(format!("zext i32 {part} to i64"))
                    } else {
                        let w = format!("<{lanes} x i16>");
                        let wide = self.temp(format!("zext {v} {selected} to {w}"));
                        let part = self.temp(format!(
                            "call i16 @llvm.vector.reduce.add.v{lanes}i16({w} {wide})"
                        ));
                        self.temp(format!("zext i16 {part} to i64"))
                    };
                    self.emit(format!(
                        "%{prefix}.b{j}_{k} = add i64 %{prefix}.a{j}_{k}, {partial}"
                    ));
                    continue;
                }
                let inc = if r.carry.is_some() {
                    let before = self.temp(format!(
                        "shufflevector {v} {prior}, {v} {mask}, <{lanes} x i32> {shift}"
                    ));
                    let inverse = self.temp(format!("xor {v} {mask}, {}", splat(255)));
                    prior = mask;
                    self.temp(format!("and {v} {before}, {inverse}"))
                } else {
                    mask
                };
                self.emit(format!(
                    "%{prefix}.b{j}_{k} = sub {v} %{prefix}.a{j}_{k}, {inc}"
                ));
            }
        }
        if carry.is_some() {
            self.emit(format!("%{prefix}.last = or {v} {prior}, zeroinitializer"));
        }
        self.emit(format!("%{prefix}.next = add i64 {i}, {step}"));
        let more = self.temp(format!("icmp ult i64 %{prefix}.next, %{prefix}.end"));
        self.emit(format!(
            "br i1 {more}, label %{vector_head}, label %{reduce}, !llvm.loop !0"
        ));
        self.label(&reduce);
        for (j, total) in totals.iter().enumerate() {
            let wide = if plan[j].sum_bytes {
                let mut sum = "0".to_owned();
                for k in 0..unroll {
                    sum = self.temp(format!("add i64 {sum}, %{prefix}.b{j}_{k}"));
                }
                sum
            } else if self.cpu == Target::Neon {
                let mut sum = "0".to_string();
                for k in 0..unroll {
                    let part = self.temp(format!(
                        "call i32 @llvm.aarch64.neon.uaddlv.i32.v16i8({v} %{prefix}.b{j}_{k})"
                    ));
                    sum = self.temp(format!("add i32 {sum}, {part}"));
                }
                self.temp(format!("zext i32 {sum} to i64"))
            } else {
                let w = format!("<{lanes} x i16>");
                let mut sum = "zeroinitializer".to_string();
                for k in 0..unroll {
                    let part = self.temp(format!("zext {v} %{prefix}.b{j}_{k} to {w}"));
                    sum = self.temp(format!("add {w} {sum}, {part}"));
                }
                let reduced = self.temp(format!(
                    "call i16 @llvm.vector.reduce.add.v{lanes}i16({w} {sum})"
                ));
                self.temp(format!("zext i16 {reduced} to i64"))
            };
            self.emit(format!("{} = add i64 {total}, {wide}", name("sum", j)));
        }
        let again = self.temp(format!("icmp ult i64 %{prefix}.end, {limit}"));
        self.branch(&again, &batch_head, &tail);
        self.label(&tail);
        for j in 0..count {
            self.emit(format!(
                "{} = phi i64 [0, %{entry}], [{}, %{reduce}]",
                name("start", j),
                name("sum", j)
            ));
        }
        if let Some(init) = seed {
            let vector = self.temp(format!(
                "phi {v} [{init}, %{entry}], [%{prefix}.last, %{reduce}]"
            ));
            let byte = self.temp(format!("extractelement {v} {vector}, i32 {}", lanes - 1));
            self.emit(format!("%{prefix}.seed = trunc i8 {byte} to i1"));
        }
        let full = self.temp(format!("icmp eq i64 {limit}, {n}"));
        self.branch(&full, &done, &scalar);
        self.label(&scalar);
        let pos = self.temp(format!(
            "phi i64 [{limit}, %{tail}], [%{prefix}.inc, %{scalar}]"
        ));
        for j in 0..count {
            self.emit(format!(
                "{} = phi i64 [{}, %{tail}], [{}, %{scalar}]",
                name("old", j),
                name("start", j),
                name("new", j)
            ));
        }
        if carry.is_some() {
            self.emit(format!(
                "%{prefix}.prev = phi i1 [%{prefix}.seed, %{tail}], [%{prefix}.cur, %{scalar}]"
            ));
        }
        let ptr = self.temp(format!("getelementptr i8, ptr {p}, i64 {pos}"));
        let byte = self.temp(format!("load i8, ptr {ptr}"));
        let x = self.temp(format!("zext i8 {byte} to i64"));
        for (j, r) in plan.iter().enumerate() {
            let addr = self.temp(format!("getelementptr i8, ptr {}, i64 {x}", tables[j]));
            let bit = self.temp(format!("load i8, ptr {addr}"));
            let delta = if r.sum_bytes {
                let yes = self.temp(format!("trunc i8 {bit} to i1"));
                self.temp(format!("select i1 {yes}, i64 {x}, i64 0"))
            } else if r.carry.is_some() {
                self.emit(format!("%{prefix}.cur = trunc i8 {bit} to i1"));
                let no = self.temp(format!("xor i1 %{prefix}.cur, true"));
                let start = self.temp(format!("and i1 %{prefix}.prev, {no}"));
                self.temp(format!("zext i1 {start} to i64"))
            } else {
                self.temp(format!("zext i8 {bit} to i64"))
            };
            self.emit(format!(
                "{} = add i64 {}, {delta}",
                name("new", j),
                name("old", j)
            ));
        }
        self.emit(format!("%{prefix}.inc = add i64 {pos}, 1"));
        let last = self.temp(format!("icmp eq i64 %{prefix}.inc, {n}"));
        self.branch(&last, &done, &scalar);
        self.label(&done);
        for j in 0..count {
            self.emit(format!(
                "{} = phi i64 [{}, %{tail}], [{}, %{scalar}]",
                name("result", j),
                name("start", j),
                name("new", j)
            ));
        }
        let mut result = "zeroinitializer".to_string();
        if carry.is_some() {
            let flag = self.temp(format!(
                "phi i1 [%{prefix}.seed, %{tail}], [%{prefix}.cur, %{scalar}]"
            ));
            let final_state = self.temp(format!("zext i1 {flag} to i64"));
            result = self.temp(format!(
                "insertvalue %totals zeroinitializer, i64 {final_state}, {}",
                self.counters
            ));
        }
        for j in 0..count {
            result = self.temp(format!(
                "insertvalue %totals {result}, i64 {}, {j}",
                name("result", j)
            ));
        }
        self.emit(format!("ret %totals {result}"));
        writeln!(self.globals,"define internal %totals {kernel}(ptr readonly %data, i64 %length, i1 %initial) {{\nentry:\n{}}}",self.code).unwrap();
        self.code = outer_code;
        self.block = outer_block;
        let mut table = "null";
        let mut initial = "false".to_string();
        if let Some(c) = carry {
            table = &tables[plan.iter().position(|r| r.carry.is_some()).unwrap()];
            let value = self.expr(&c.state);
            let ty = self.ty(&self.v(&c.state).ty);
            initial = self.temp(format!("icmp eq {ty} {value}, {}", c.yes));
        }
        let totals = self.temp(format!(
            "call %totals @rt.run(ptr {kernel}, %slice {desc}, i1 {initial}, ptr {table})"
        ));
        if let Some(c) = carry {
            let final_state =
                self.temp(format!("extractvalue %totals {totals}, {}", self.counters));
            let yes = self.temp(format!("trunc i64 {final_state} to i1"));
            let ty = self.ty(&self.v(&c.state).ty);
            let val = self.temp(format!("select i1 {yes}, {ty} {}, {ty} {}", c.yes, c.no));
            let dst = self.place(&c.state);
            self.emit(format!("store {ty} {val}, ptr {dst}"));
        }
        for (j, r) in plan.iter().enumerate() {
            let dst = self.place(&r.counter);
            let ty = self.ty(&self.v(&r.counter).ty);
            let initial = self.temp(format!("load {ty}, ptr {dst}"));
            let delta = self.temp(format!("extractvalue %totals {totals}, {j}"));
            let delta = if r.scale == 1 {
                delta
            } else {
                self.temp(format!("mul i64 {delta}, {}", r.scale))
            };
            let delta = if ty == "i64" {
                delta
            } else {
                self.temp(format!("trunc i64 {delta} to {ty}"))
            };
            let final_value = self.temp(format!("add {ty} {initial}, {delta}"));
            self.emit(format!("store {ty} {final_value}, ptr {dst}"));
        }
        self.adjust(&Ty::Str, &desc, false);
    }
}
