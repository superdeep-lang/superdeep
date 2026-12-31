//! A worklist local to each destruction keeps recursive user types off
//! the machine stack. Jobs retain the original allocation descriptor until
//! every active element has been visited, including mapped Vec storage.
use super::*;

impl Emitter<'_> {
    pub(super) fn allocate(&mut self, t: &str) -> String {
        self.temp(format!("call ptr @rt.buffer(i64 1, i64 ptrtoint (ptr getelementptr ({t}, ptr null, i64 1) to i64))"))
    }
    pub(super) fn recursive_item<'t>(&'t self, t: &'t Ty, path: &mut Vec<&'t str>) -> bool {
        match t {
            Ty::Vector(t) => self.recursive_item(t, path),
            Ty::Named(n) => {
                if crate::check::is_box(t) {
                    return false;
                }
                if path.contains(&n.as_str()) {
                    return true;
                }
                path.push(n);
                let found = self.types[n]
                    .fields
                    .iter()
                    .any(|(_, t)| self.recursive_item(t, path));
                path.pop();
                found
            }
            _ => false,
        }
    }
    pub(super) fn drop_symbol(&mut self, item: &Ty) -> String {
        let i = self
            .drop_types
            .iter()
            .position(|t| t == item)
            .unwrap_or_else(|| {
                self.drop_types.push(item.clone());
                self.drop_types.len() - 1
            });
        format!("@sd.destroy.{i}")
    }
    pub(super) fn queue(&mut self, p: &str, len: &str, raw: &str, drop: &str) {
        let op = if self.dropping {
            "enqueue(ptr %work, "
        } else {
            "drain("
        };
        self.emit(format!(
            "call void @sd.{op}ptr {p}, i64 {len}, i64 {raw}, ptr {drop})"
        ));
    }
    pub(super) fn drop_helpers(&mut self) -> String {
        let mut out = String::new();
        if self.drop_types.is_empty() && self.dispatch.is_empty() {
            return out;
        }
        out += include_str!("owned.ll");
        self.dropping = true;
        let mut i = 0;
        while i < self.drop_types.len() {
            let item = self.drop_types[i].clone();
            self.storage.clear();
            self.code.clear();
            self.buffers.clear();
            self.block = "entry".into();
            if self.managed(&item) {
                self.buffers.push(DropAction::Items(
                    "%data".into(),
                    "%len".into(),
                    item.clone(),
                ));
                self.cleanup(0);
            }
            let t = self.ty(&item);
            writeln!(out,"define internal void @sd.destroy.{i}(ptr %work, ptr %data, i64 %len, i64 %raw) {{\nentry:\n{}{}  call void @rt.vec.dispose(ptr %data, i64 %raw, i64 ptrtoint (ptr getelementptr ({t}, ptr null, i64 1) to i64))\n  ret void\n}}",self.storage,self.code).unwrap();
            i += 1;
        }
        out
    }
}
