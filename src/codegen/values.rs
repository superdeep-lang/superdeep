//! Layout and ownership of concrete value types on the supported 64-bit ABI.
use super::*;
use crate::syntax::Record;

fn tag_bytes(r: &Record) -> usize {
    match r.fields.len() {
        0..=256 => 1,
        257..=65536 => 2,
        _ => 4,
    }
}
pub(super) fn tag(r: &Record) -> String {
    format!("i{}", tag_bytes(r) * 8)
}
impl<'a> Emitter<'a> {
    fn layout(&self, t: &Ty) -> (usize, usize) {
        match t {
            Ty::Void => (0, 1),
            Ty::Vector(_) | Ty::Str | Ty::Array(_) => (24, 8),
            _ if crate::check::is_box(t) => (8, 8),
            Ty::Named(n) => {
                let r = self.types[n];
                if r.niche() {
                    return (24, 8);
                }
                if r.is_enum {
                    let (size, align) = self.union_layout(r);
                    let align = align.max(tag_bytes(r));
                    return ((align + size).next_multiple_of(align), align);
                }
                let (mut size, mut align) = (0usize, 1);
                for (_, field) in &r.fields {
                    let (bytes, a) = self.layout(field);
                    size = size.next_multiple_of(a) + bytes;
                    align = align.max(a)
                }
                (size.next_multiple_of(align), align)
            }
            _ => {
                let bytes = (t.bits() as usize).div_ceil(8);
                (bytes, bytes)
            }
        }
    }
    fn union_layout(&self, r: &Record) -> (usize, usize) {
        let (mut size, mut align) = (0usize, 1);
        for (_, t) in &r.fields {
            let (bytes, a) = self.layout(t);
            size = size.max(bytes);
            align = align.max(a)
        }
        (size.next_multiple_of(align), align)
    }
    fn storage_type(&self, r: &Record) -> String {
        let (bytes, align) = self.union_layout(r);
        // An arbitrary-width LLVM integer can have weaker alignment than
        // a vector of the same size. Keep vector payload storage aligned.
        if align >= 16 {
            return format!("[{} x <{} x i8>]", bytes / align, align);
        }
        format!("[{} x i{}]", bytes / align, 8 * align)
    }
    pub(super) fn declare_enum(&mut self, r: &Record) {
        if r.niche() || r.unit_enum() {
            return;
        }
        writeln!(
            self.globals,
            "%record.{} = type {{ {}, {} }}",
            r.name,
            tag(r),
            self.storage_type(r)
        )
        .unwrap();
    }
    // LLVM has no union instruction. A fixed entry-block slot lets SROA
    // lower the reinterpretation, including cases with aggregate payloads.
    fn reinterpret(&mut self, from: &str, to: &str, v: &str, storage: &str) -> String {
        let p = format!("%{}", self.fresh());
        writeln!(self.storage, "  {p} = alloca {storage}").unwrap();
        self.emit(format!("store {storage} zeroinitializer, ptr {p}"));
        self.emit(format!("store {from} {v}, ptr {p}"));
        let data = self.temp(format!("load {to}, ptr {p}"));
        self.temp(format!("freeze {to} {data}"))
    }
    pub(super) fn pack(&mut self, r: &Record, i: usize, value: &str) -> String {
        if r.niche() {
            return if i == 0 {
                "zeroinitializer".into()
            } else {
                value.into()
            };
        }
        if r.unit_enum() {
            return i.to_string();
        }
        let t = format!("%record.{}", r.name);
        let tagged = self.temp(format!(
            "insertvalue {t} zeroinitializer, {} {i}, 0",
            tag(r)
        ));
        let field = &r.fields[i].1;
        if *field == Ty::Void {
            return tagged;
        }
        let data = self.storage_type(r);
        let v = self.reinterpret(&self.ty(field), &data, value, &data);
        self.temp(format!("insertvalue {t} {tagged}, {data} {v}, 1"))
    }
    fn test_case(&mut self, r: &Record, i: usize, value: &str) -> String {
        if r.niche() {
            let p = self.temp(format!(
                "extractvalue {} {value}, 0",
                self.ty(&r.fields[1].1)
            ));
            let pred = if i == 0 { "eq" } else { "ne" };
            return self.temp(format!("icmp {pred} ptr {p}, null"));
        }
        let disc = if r.unit_enum() {
            value.into()
        } else {
            self.temp(format!("extractvalue %record.{} {value}, 0", r.name))
        };
        self.temp(format!("icmp eq {} {disc}, {i}", tag(r)))
    }
    fn payload(&mut self, r: &Record, i: usize, value: &str) -> String {
        if r.niche() {
            return value.into();
        }
        let v = self.temp(format!("extractvalue %record.{} {value}, 1", r.name));
        let data = self.storage_type(r);
        self.reinterpret(&data, &self.ty(&r.fields[i].1), &v, &data)
    }
    pub(super) fn adjust_enum(&mut self, r: &Record, v: &str, retain: bool) {
        for (i, (_, t)) in r.fields.iter().enumerate() {
            if self.managed(t) {
                let test = self.test_case(r, i, v);
                let (yes, end) = (self.fresh(), self.fresh());
                self.branch(&test, &yes, &end);
                self.label(&yes);
                let data = self.payload(r, i, v);
                self.adjust(t, &data, retain);
                self.jump(&end);
                self.label(&end);
            }
        }
    }
    pub(super) fn borrowed(&self, id: Id) -> bool {
        crate::check::unique(&self.types, &self.values[id].ty)
            && (!matches!(self.values[id].kind, Kind::Call(..) | Kind::Region(_))
                || matches!(&self.values[id].kind,Kind::Call(n,_) if n.starts_with("$br")))
    }
    fn append(&mut self, desc: &str, ty: &str, v: &str) {
        let stride = format!("ptrtoint (ptr getelementptr ({ty}, ptr null, i64 1) to i64)");
        let slot = self.temp(format!("call ptr @rt.vec.slot(ptr {desc}, i64 {stride})"));
        self.emit(format!("store {ty} {v}, ptr {slot}"));
    }
    fn size_collection(&mut self, op: &str, desc: &str, ty: &Ty, n: &str) {
        let ty = self.ty(ty);
        let stride = format!("ptrtoint (ptr getelementptr ({ty}, ptr null, i64 1) to i64)");
        self.emit(format!(
            "call void @rt.vec.{op}(ptr {desc}, i64 {stride}, i64 {n})"
        ));
    }
    pub(super) fn special(&mut self, name: &str, args: &[Arg], ret: &Ty) -> Option<String> {
        if let Some(op) = name.strip_prefix("$vec_") {
            return Some(self.vector_edit(op, args, ret));
        }
        if name == "$unbox" {
            let p = self.expr(&args[0].value);
            let val = self.temp(format!("load {}, ptr {p}", self.ty(ret)));
            self.emit(format!("call void @rt.free(ptr {p})"));
            return Some(val);
        }
        if name == "$columns" {
            let row = self.types[ret.column_row().unwrap()];
            let cols = vec!["%vec {ptr @rt.empty, i64 0, i64 0}"; row.fields.len()];
            return Some(format!("{{ {} }}", cols.join(", ")));
        }
        if name == "$vec" {
            return Some("{ ptr @rt.empty, i64 0, i64 0 }".into());
        }
        if name == "move" {
            if !args[0].exclusive {
                return Some(self.expr(&args[0].value));
            }
            let ptr = self.place(&args[0].value);
            let t = self.ty(ret);
            let v = self.temp(format!("load {t}, ptr {ptr}"));
            self.emit(format!("store {t} zeroinitializer, ptr {ptr}"));
            return Some(v);
        }
        if name == "replace_at" {
            let (data, i, _) = self.index(&args[0].value, &args[1].value);
            let ty = self.ty(ret);
            let v = self.expr(&args[2].value);
            let ptr = self.temp(format!("extractvalue %vec {data}, 0"));
            let slot = self.temp(format!("getelementptr {ty}, ptr {ptr}, i64 {i}"));
            let old = self.temp(format!("load {ty}, ptr {slot}"));
            self.emit(format!("store {ty} {v}, ptr {slot}"));
            return Some(old);
        }
        if matches!(name, "reserve" | "resize") {
            let desc = self.place(&args[0].value);
            let n = self.expr(&args[1].value);
            let dest = &self.v(&args[0].value).ty;
            if let Ty::Vector(t) = dest {
                self.size_collection(name, &desc, t, &n);
            } else {
                let row = dest.column_row().unwrap();
                // Validate every column before attempting the first allocation.
                let widest = self.types[row]
                    .fields
                    .iter()
                    .map(|(_, t)| self.layout(t).0)
                    .max()
                    .unwrap();
                let valid = self.temp(format!("icmp ule i64 {n}, {}", i64::MAX / widest as i64));
                self.require(&valid, "invalid allocation size");
                for (i, (_, t)) in self.types[row].fields.iter().enumerate() {
                    let column = self.temp(format!(
                        "getelementptr {}, ptr {desc}, i32 0, i32 {i}",
                        self.ty(dest)
                    ));
                    self.size_collection(name, &column, t, &n);
                }
            }
            return Some(String::new());
        }
        if name == "push" {
            let desc = self.place(&args[0].value);
            let ty = self.ty(&self.v(&args[1].value).ty);
            let v = self.expr(&args[1].value);
            let dest = &self.v(&args[0].value).ty;
            if let Some(row) = dest.column_row() {
                for (i, (_, field)) in self.types[row].fields.iter().enumerate() {
                    let column = self.temp(format!(
                        "getelementptr {}, ptr {desc}, i32 0, i32 {i}",
                        self.ty(dest)
                    ));
                    let value = self.temp(format!("extractvalue {ty} {v}, {i}"));
                    self.append(&column, &self.ty(field), &value);
                }
                self.events.push((
                    self.v(&args[0].value).at,
                    format!(
                        "SoA append to {} scalar columns",
                        self.types[row].fields.len()
                    ),
                ));
            } else {
                self.append(&desc, &ty, &v);
            }
            return Some(String::new());
        }
        if let Some((n, case)) = name.split_once('.') {
            let r = self.types[n];
            let i = r.fields.iter().position(|(v, _)| v == case).unwrap();
            let v = args
                .first()
                .map(|a| self.expr(&a.value))
                .unwrap_or_default();
            return Some(self.pack(r, i, &v));
        }
        if name == "$try"
            || name.starts_with("$is")
            || name.starts_with("$as")
            || name.starts_with("$br")
            || (crate::check::reserved(name)
                && (name.starts_with("as_") || name.starts_with("is_")))
        {
            let id = args[0].value;
            let t = &self.v(&id).ty;
            let Ty::Named(n) = t else { unreachable!() };
            let r = self.types[n];
            let v = self.expr(&id);
            if name == "$try" {
                let good = usize::from(r.option());
                let test = self.test_case(r, good, &v);
                let (ok, fail) = (self.fresh(), self.fresh());
                self.emit(format!(
                    "br i1 {test}, label %{ok}, label %{fail}, !prof !2"
                ));
                self.label(&fail);
                let Ty::Named(out) = &self.ret else {
                    unreachable!()
                };
                let dest = self.types[out];
                let error = if r.option() {
                    String::new()
                } else {
                    self.payload(r, 1, &v)
                };
                let result = self.pack(dest, 1 - good, &error);
                self.cleanup(0);
                self.exit(&format!("{} {result}", self.ty(&self.ret)));
                self.label(&ok);
                return Some(self.payload(r, good, &v));
            }
            let i = r
                .fields
                .iter()
                .position(|(case, _)| case == &name[3..])
                .unwrap();
            // A match arm already dominates this projection with the correct tag.
            if name.starts_with("$as") {
                return Some(self.payload(r, i, &v));
            }
            let test = self.test_case(r, i, &v);
            if name.starts_with("is_") || name.starts_with("$is") {
                if !self.borrowed(id) {
                    self.adjust(t, &v, false)
                }
                return Some(test);
            }
            self.require(&test, "wrong enum variant");
            let result = self.payload(r, i, &v);
            // An owned temporary transfers its active payload. A projection
            // of a borrowed owner needs its own copy of any string handles.
            if self.borrowed(id) && !crate::check::unique(&self.types, ret) {
                self.adjust(ret, &result, true)
            }
            return Some(result);
        }
        None
    }
    // The descriptor stays owned by the caller. A shift transfers bytes,
    // so only the live prefix owns the moved elements after the operation.
    fn vector_edit(&mut self, op: &str, args: &[Arg], ret: &Ty) -> String {
        let desc = self.place(&args[0].value);
        let Ty::Vector(item) = &self.v(&args[0].value).ty else {
            unreachable!()
        };
        let t = self.ty(item);
        let stride = format!("ptrtoint (ptr getelementptr ({t}, ptr null, i64 1) to i64)");
        let length = self.temp(format!("getelementptr %vec, ptr {desc}, i32 0, i32 1"));
        let len = self.temp(format!("load i64, ptr {length}"));
        if op == "pop" {
            let Ty::Named(n) = ret else { unreachable!() };
            let empty = self.temp(format!("icmp eq i64 {len}, 0"));
            let (some, done) = (self.fresh(), self.fresh());
            let no = self.block.clone();
            self.branch(&empty, &done, &some);
            self.label(&some);
            let index = self.temp(format!("sub i64 {len}, 1"));
            self.emit(format!("store i64 {index}, ptr {length}"));
            let data = self.temp(format!("load ptr, ptr {desc}"));
            let ptr = self.temp(format!("getelementptr {t}, ptr {data}, i64 {index}"));
            let val = self.temp(format!("load {t}, ptr {ptr}"));
            let packed = self.pack(self.types[n], 1, &val);
            self.jump(&done);
            self.label(&done);
            return self.temp(format!(
                "phi {} [zeroinitializer, %{no}], [{packed}, %{some}]",
                self.ty(ret)
            ));
        }
        let index = if op == "clear" {
            "0".into()
        } else {
            let id = args[1].value;
            let i = self.expr(&id);
            let event = if self.proven.contains(&id) {
                "index proven in bounds, check omitted"
            } else {
                let cmp = if op == "remove" { "ult" } else { "ule" };
                let ok = self.temp(format!("icmp {cmp} i64 {i}, {len}"));
                self.require(&ok, "index out of bounds");
                "dynamic index checked against length"
            };
            self.events.push((self.v(&id).at, event.into()));
            i
        };
        let val = if op == "insert" {
            let v = self.expr(&args[2].value);
            self.emit(format!("call ptr @rt.vec.slot(ptr {desc}, i64 {stride})"));
            Some(v)
        } else {
            None
        };
        let data = self.temp(format!("load ptr, ptr {desc}"));
        let dst = self.temp(format!("getelementptr {t}, ptr {data}, i64 {index}"));
        let tail = self.temp(format!("sub i64 {len}, {index}"));
        if matches!(op, "truncate" | "clear") {
            self.emit(format!("store i64 {index}, ptr {length}"));
            if self.managed(item) {
                let keep = self.buffers.len();
                self.buffers
                    .push(DropAction::Items(dst, tail, (**item).clone()));
                self.cleanup(keep);
                self.buffers.pop();
            }
            return String::new();
        }
        let next = self.temp(format!("getelementptr {t}, ptr {dst}, i64 1"));
        let shift = |this: &mut Self, to: &str, from: &str, n: &str| {
            let bytes = this.temp(format!("mul i64 {n}, {stride}"));
            this.emit(format!(
                "call void @llvm.memmove.p0.p0.i64(ptr {to}, ptr {from}, i64 {bytes}, i1 false)"
            ))
        };
        if let Some(v) = val {
            shift(self, &next, &dst, &tail);
            self.emit(format!("store {t} {v}, ptr {dst}"));
            String::new()
        } else {
            let v = self.temp(format!("load {t}, ptr {dst}"));
            let count = self.temp(format!("sub i64 {tail}, 1"));
            shift(self, &dst, &next, &count);
            let n = self.temp(format!("sub i64 {len}, 1"));
            self.emit(format!("store i64 {n}, ptr {length}"));
            v
        }
    }
    pub(super) fn drop_vec(&mut self, v: &str, item: &Ty) {
        let data = self.temp(format!("extractvalue %vec {v}, 0"));
        if self.managed(item) {
            if self.recursive_item(item, &mut Vec::new()) {
                let len = self.temp(format!("extractvalue %vec {v}, 1"));
                let cap = self.temp(format!("extractvalue %vec {v}, 2"));
                let drop = self.drop_symbol(item);
                self.queue(&data, &len, &cap, &drop);
                return;
            }
            let len = self.temp(format!("extractvalue %vec {v}, 1"));
            let keep = self.buffers.len();
            self.buffers
                .push(DropAction::Items(data.clone(), len, item.clone()));
            self.cleanup(keep);
            self.buffers.pop();
        }
        let empty = self.temp(format!("icmp eq ptr {data}, @rt.empty"));
        let alloc = self.temp(format!("select i1 {empty}, ptr null, ptr {data}"));
        let raw = self.temp(format!("extractvalue %vec {v}, 2"));
        let ty = self.ty(item);
        let stride = format!("ptrtoint (ptr getelementptr ({ty}, ptr null, i64 1) to i64)");
        self.emit(format!(
            "call void @rt.vec.dispose(ptr {alloc}, i64 {raw}, i64 {stride})"
        ));
    }
}
