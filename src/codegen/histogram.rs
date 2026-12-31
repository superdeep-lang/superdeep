//! Histogram workers count into private i64 banks. Only the final addition
//! touches caller storage, with wrapping arithmetic at the original width.
use super::*;
impl Emitter<'_> {
    pub(super) fn histogram(&mut self, source: &Id, bins: &Id) {
        let desc = self.expr(source);
        let target = self.expr(bins);
        let Ty::Array(item) = &self.v(bins).ty else {
            unreachable!()
        };
        let ty = self.ty(item);
        let data = self.temp(format!("extractvalue %slice {desc}, 0"));
        let len = self.temp(format!("extractvalue %slice {desc}, 1"));
        let out = self.temp(format!("extractvalue %slice {target}, 0"));
        let size = self.temp(format!("extractvalue %slice {target}, 1"));
        self.events.push((self.v(source).at,format!("byte histogram, 4 independent stack banks per worker, fold into {item}, parallel from 8 MiB")));
        let (init, fold, small, one, done) = (
            self.fresh(),
            self.fresh(),
            self.fresh(),
            self.fresh(),
            self.fresh(),
        );
        let full = self.temp(format!("icmp uge i64 {size}, 256"));
        let big = self.temp(format!("icmp uge i64 {len}, 4096"));
        let fast = self.temp(format!("and i1 {full}, {big}"));
        self.branch(&fast, &init, &small);
        self.label(&init);
        let tmp = format!("%{}", self.fresh());
        writeln!(self.storage, "  {tmp} = alloca [256 x i64], align 64").unwrap();
        self.emit(format!(
            "call void @rt.hist(ptr {data}, i64 {len}, ptr {tmp})"
        ));
        self.jump(&fold);
        self.label(&fold);
        let next = self.fresh();
        let j = self.temp(format!("phi i64 [0, %{init}], [%{next}, %{fold}]"));
        let src = self.temp(format!("getelementptr i64, ptr {tmp}, i64 {j}"));
        let count = self.temp(format!("load i64, ptr {src}"));
        let delta = self.cast(&Ty::Int, item, &count);
        self.add_bin(&ty, &out, &j, &delta);
        self.emit(format!("%{next} = add i64 {j}, 1"));
        let more = self.temp(format!("icmp ult i64 %{next}, 256"));
        self.branch(&more, &fold, &done);
        self.label(&small);
        let any = self.temp(format!("icmp ne i64 {len}, 0"));
        self.branch(&any, &one, &done);
        self.label(&one);
        let last = self.fresh();
        let i = self.temp(format!("phi i64 [0, %{small}], [%{last}, %{one}]"));
        let p = self.temp(format!("getelementptr i8, ptr {data}, i64 {i}"));
        let byte = self.temp(format!("load i8, ptr {p}"));
        let val = self.temp(format!("zext i8 {byte} to i64"));
        let ok = self.temp(format!("icmp ult i64 {val}, {size}"));
        self.require(&ok, "index out of bounds");
        self.add_bin(&ty, &out, &val, "1");
        self.emit(format!("%{last} = add i64 {i}, 1"));
        let more = self.temp(format!("icmp ult i64 %{last}, {len}"));
        self.branch(&more, &one, &done);
        self.label(&done);
        self.adjust(&Ty::Str, &desc, false);
    }
    fn add_bin(&mut self, ty: &str, bins: &str, val: &str, delta: &str) {
        let slot = self.temp(format!("getelementptr {ty}, ptr {bins}, i64 {val}"));
        let old = self.temp(format!("load {ty}, ptr {slot}"));
        let inc = self.temp(format!("add {ty} {old}, {delta}"));
        self.emit(format!("store {ty} {inc}, ptr {slot}"));
    }
}
