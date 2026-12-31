//! Native imports have no Superdeep wrapper. Descriptors stay on this side
//! of the boundary. Every byte view occupies two adjacent C arguments.
use super::*;
impl Emitter<'_> {
    fn c_type(&self, t: &Ty, result: bool) -> String {
        let ty = self.ty(t);
        if matches!(t, Ty::Bool | Ty::U8 | Ty::U16) {
            if result {
                format!("zeroext {ty}")
            } else {
                format!("{ty} zeroext")
            }
        } else {
            ty
        }
    }
    pub(super) fn foreign_declaration(&mut self, f: &crate::syntax::Function) {
        for link in f.foreign.as_ref().unwrap() {
            if link
                .platform
                .as_deref()
                .is_some_and(|os| os != std::env::consts::OS)
            {
                continue;
            }
            let kind = if link.framework { "framework" } else { "link" };
            self.declarations
                .insert(format!("; sdeep.{kind} {}", link.library));
        }
        let params = f
            .params
            .iter()
            .map(|p| match p.ty {
                Ty::Str | Ty::Array(_) | Ty::Vector(_) => "ptr, i64".into(),
                _ => self.c_type(&p.ty, false),
            })
            .collect::<Vec<_>>()
            .join(", ");
        let symbol = f.name.strip_prefix("$extern$").unwrap();
        self.declarations.insert(format!(
            "declare {} @{symbol}({params})",
            self.c_type(&f.ret, true)
        ));
    }
    pub(super) fn foreign_call(&mut self, symbol: &str, args: &[Arg], ret: &Ty) -> String {
        let mut values = vec![];
        let mut drop = vec![];
        for a in args {
            let id = a.value;
            let t = self.v(&id).ty.clone();
            let ty = self.ty(&t);
            let v = if a.exclusive {
                let ptr = self.place(&id);
                self.temp(format!("load {ty}, ptr {ptr}"))
            } else {
                self.expr(&id)
            };
            if matches!(t, Ty::Str | Ty::Array(_) | Ty::Vector(_)) {
                let p = self.temp(format!("extractvalue {ty} {v}, 0"));
                let n = self.temp(format!("extractvalue {ty} {v}, 1"));
                values.push(format!("ptr {p}, i64 {n}"));
                if !a.exclusive && !self.borrowed(id) {
                    drop.push((t, v))
                }
            } else {
                values.push(format!("{} {v}", self.c_type(&t, false)))
            }
        }
        let call = format!(
            "call {} @{symbol}({})",
            self.c_type(ret, true),
            values.join(", ")
        );
        let result = if *ret == Ty::Void {
            self.emit(call);
            String::new()
        } else {
            self.temp(call)
        };
        for (t, v) in drop {
            self.adjust(&t, &v, false)
        }
        result
    }
}
