//! Both erased calling conventions use a data pointer and an immutable
//! table. The thunks preserve the concrete function ABI and its contracts.
use super::*;
use crate::syntax::DispatchOp;

impl Emitter<'_> {
    pub(super) fn tables(&mut self, p: &Module) -> String {
        let mut out = String::new();
        for (id, d) in p.dispatch.iter().enumerate() {
            let DispatchOp::Pack { methods, closure } = &d.op else {
                continue;
            };
            let data = d.params.first().map(|v| &v.ty);
            let drop = data
                .filter(|_| !crate::check::is_view(&d.ret))
                .map(|t| self.drop_symbol(t))
                .unwrap_or("null".into());
            let mut table = vec![format!("ptr {drop}")];
            for (slot, name) in methods.iter().enumerate() {
                let f = p.functions.iter().find(|f| f.name == name).unwrap();
                let env = if *closure {
                    data.map(|t| {
                        let Ty::Named(n) = t else { unreachable!() };
                        self.types[n]
                    })
                } else {
                    None
                };
                let count = env.map_or(0, |r| r.fields.len());
                let mut params = vec!["ptr %data".to_owned()];
                let mut actual = vec![];
                let mut loads = String::new();
                for (i, param) in f.params.iter().enumerate() {
                    let t = if param.exclusive {
                        "ptr".into()
                    } else {
                        self.ty(&param.ty)
                    };
                    let a = format!("{t} %a{i}");
                    actual.push(a.clone());
                    if !closure && i == 0 {
                        writeln!(loads, "  %a{i} = load {t}, ptr %data").unwrap();
                    } else if i >= f.params.len() - count {
                        let j = i + count - f.params.len();
                        writeln!(loads,"  %p{i} = getelementptr %record.{}, ptr %data, i32 0, i32 {j}\n  %a{i} = load {t}, ptr %p{i}",env.unwrap().name).unwrap();
                    } else {
                        params.push(a)
                    }
                }
                let symbol = format!("@sd.thunk.{id}.{slot}");
                table.push(format!("ptr {symbol}"));
                let t = self.ty(&f.ret);
                let (bind, ret) = if f.ret == Ty::Void {
                    ("", "void".into())
                } else {
                    ("%v = ", format!("{t} %v"))
                };
                writeln!(out,"define internal {t} {symbol}({}) {{\n{loads}  {bind}call {t} @sd.{name}({})\n  ret {ret}\n}}",params.join(", "),actual.join(", ")).unwrap()
            }
            writeln!(
                out,
                "@sd.vtable.{id} = internal constant [{} x ptr] [{}]",
                table.len(),
                table.join(", ")
            )
            .unwrap();
        }
        out
    }
    pub(super) fn indirect(&mut self, id: usize, args: &[Arg], ret: &Ty) -> String {
        match self.dispatch[id].op {
            DispatchOp::Pack { .. } => {
                let ptr = if crate::check::is_view(ret) {
                    self.place(&args[0].value)
                } else if let Some(a) = args.first() {
                    let t = self.ty(&self.v(&a.value).ty);
                    let value = self.expr(&a.value);
                    let ptr = self.allocate(&t);
                    self.emit(format!("store {t} {value}, ptr {ptr}"));
                    ptr
                } else {
                    "null".to_string()
                };
                let data = self.temp(format!("insertvalue {{ptr,ptr}} poison, ptr {ptr}, 0"));
                self.temp(format!(
                    "insertvalue {{ptr,ptr}} {data}, ptr @sd.vtable.{id}, 1"
                ))
            }
            DispatchOp::Invoke(slot) => {
                let obj = self.expr(&args[0].value);
                let data = self.temp(format!("extractvalue {{ptr,ptr}} {obj}, 0"));
                let table = self.temp(format!("extractvalue {{ptr,ptr}} {obj}, 1"));
                let addr = self.temp(format!("getelementptr ptr, ptr {table}, i64 {}", slot + 1));
                let target = self.temp(format!("load ptr, ptr {addr}"));
                let mut actual = vec![format!("ptr {data}")];
                let mut values = vec![obj];
                for a in &args[1..] {
                    let (t, val) = if a.exclusive {
                        ("ptr".into(), self.place(&a.value))
                    } else {
                        (self.ty(&self.v(&a.value).ty), self.expr(&a.value))
                    };
                    actual.push(format!("{t} {val}"));
                    values.push(val);
                }
                let call = format!("call {} {target}({})", self.ty(ret), actual.join(", "));
                let result = if *ret == Ty::Void {
                    self.emit(call);
                    String::new()
                } else {
                    self.temp(call)
                };
                for (a, v) in args.iter().zip(values) {
                    if !a.exclusive && !self.borrowed(a.value) {
                        self.adjust(&self.v(&a.value).ty, &v, false)
                    }
                }
                result
            }
        }
    }
    pub(super) fn release_object(&mut self, v: &str) {
        let data = self.temp(format!("extractvalue {{ptr,ptr}} {v}, 0"));
        let live = self.temp(format!("icmp ne ptr {data}, null"));
        let (yes, done) = (self.fresh(), self.fresh());
        self.branch(&live, &yes, &done);
        self.label(&yes);
        let table = self.temp(format!("extractvalue {{ptr,ptr}} {v}, 1"));
        let drop = self.temp(format!("load ptr, ptr {table}"));
        self.queue(&data, "1", "1", &drop);
        self.jump(&done);
        self.label(&done)
    }
}
