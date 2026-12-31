//! Type-erased cells carry the concrete SD destructor across the pthread ABI.
//! Taking a cell transfers its payload. Discarding one runs the destructor.
use super::*;

pub(crate) fn needed(p: &Module) -> bool {
    p.foreign.iter().any(|f| f.name.contains("sd31_")) ||
    p.values.iter().any(|v| matches!(&v.kind,Kind::Call(n,_) if matches!(n.as_str(),"os_platform"|"os_mmap"|"$cell"|"$pull"|"$start")))
}

impl Emitter<'_> {
    fn cell(&mut self, t: &Ty, v: &str) -> String {
        let ty = self.ty(t);
        let data = self.allocate(&ty);
        self.emit(format!("store {ty} {v}, ptr {data}"));
        let drop = self.drop_symbol(t);
        let dispose = drop.replace("destroy", "dispose");
        self.declarations.insert(format!("define internal void {dispose}(ptr %p) {{\n  call void @sd.drain(ptr %p, i64 1, i64 1, ptr {drop})\n  ret void\n}}"));
        self.temp(format!("call ptr @sd31_cell(ptr {data}, ptr {dispose})"))
    }
    pub(super) fn adjust_handle(&mut self, t: &Ty, v: &str, retain: bool) {
        let Ty::Named(n) = t else { unreachable!() };
        let ty = self.ty(t);
        let raw = self.temp(format!("extractvalue {ty} {v}, 0"));
        if n.starts_with("$syssync$Guard$") {
            let live = self.temp(format!("icmp ne ptr {raw}, null"));
            let (yes, done) = (self.fresh(), self.fresh());
            self.branch(&live, &yes, &done);
            self.label(&yes);
            let value = self.temp(format!("extractvalue {ty} {v}, 1"));
            let cell = self.cell(&self.types[n].fields[1].1, &value);
            self.emit(format!("call void @sd31_unlock(ptr {raw}, ptr {cell})"));
            self.jump(&done);
            self.label(&done);
        } else {
            let op = if retain { "ref" } else { "drop" };
            self.emit(format!("call void @sd31_{op}(ptr {raw})"));
        }
    }
    pub(super) fn cell_call(&mut self, name: &str, arg: &Arg, ret: &Ty) -> String {
        let value = self.expr(&arg.value);
        match name {
            "$cell" => self.cell(&self.v(&arg.value).ty, &value),
            "$start" => {
                let data = self.temp(format!("extractvalue {{ptr,ptr}} {value}, 0"));
                let table = self.temp(format!("extractvalue {{ptr,ptr}} {value}, 1"));
                self.temp(format!(
                    "call ptr @sd31_spawn(ptr @sd.launch, ptr {data}, ptr {table})"
                ))
            }
            _ => {
                let data = self.temp(format!("call ptr @sd31_take(ptr {value})"));
                let result = self.temp(format!("load {}, ptr {data}", self.ty(ret)));
                self.emit(format!("call void @rt.free(ptr {data})"));
                result
            }
        }
    }
}
