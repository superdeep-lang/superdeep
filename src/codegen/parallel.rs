//! Scoped parallel iteration. The caller holds the shared input and the
//! entire exclusive borrow until every disjoint range has finished.
use super::*;

impl Emitter<'_> {
    pub(super) fn parallel(&mut self, worker: &str, args: &[Arg]) {
        let dest = args[1].value;
        let output = &self.v(&dest).ty;
        let (Ty::Array(item) | Ty::Vector(item)) = output else {
            unreachable!()
        };
        let element = self.ty(item);
        // All captures are ordinary borrowed arguments. The stack tuple
        // stays live until the join and only holds their values/descriptors.
        let mut fields = vec![];
        let mut unpack = String::new();
        let mut params = vec!["i64 %i".to_string(), "ptr %item".into()];
        let mut releases = vec![];
        let context = format!("%{}", self.fresh());
        for (i, a) in args.iter().enumerate() {
            if i == 1 {
                continue;
            }
            let input = &self.v(&a.value).ty;
            let ty = self.ty(input);
            let val = self.expr(&a.value);
            if !self.borrowed(a.value) {
                releases.push((input, val.clone()));
            }
            fields.push((ty, val));
        }
        let tuple = format!(
            "{{ {} }}",
            fields
                .iter()
                .map(|(t, _)| t.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
        writeln!(self.storage, "  {context} = alloca {tuple}").unwrap();
        for (j, (t, val)) in fields.iter().enumerate() {
            let ptr = self.temp(format!(
                "getelementptr {tuple}, ptr {context}, i32 0, i32 {j}"
            ));
            self.emit(format!("store {t} {val}, ptr {ptr}"));
            writeln!(unpack, "  %arg{j} = extractvalue {tuple} %shared, {j}").unwrap();
            let i = if j == 0 { 0 } else { j + 1 };
            let arg = if matches!(self.v(&args[i].value).ty, Ty::Array(_)) {
                writeln!(unpack,"  %p{j} = extractvalue %slice %arg{j}, 0\n  %n{j} = extractvalue %slice %arg{j}, 1").unwrap();
                format!("ptr %p{j}, i64 %n{j}")
            } else {
                format!("{t} %arg{j}")
            };
            params.insert(i + 1, arg);
        }
        let arguments = params.join(", ");
        let data = self.expr(&dest);
        let base = self.temp(format!("extractvalue {} {data}, 0", self.ty(output)));
        let len = self.temp(format!("extractvalue {} {data}, 1", self.ty(output)));
        self.events.push((
            self.v(&dest).at,
            format!(
                "scoped parallel loop {worker}, disjoint output ranges, at most {} workers",
                self.workers
            ),
        ));
        let cpu_bound = self.module.cpu_bound_parallel(worker);
        self.emit(format!(
            "call void @rt.parallel(ptr @par.{worker}, ptr {context}, ptr {base}, i64 {len}, i1 {cpu_bound})"
        ));
        for (input, val) in releases {
            self.adjust(input, &val, false);
        }
        if !self.callbacks.insert(worker.into()) {
            return;
        }
        writeln!(
            self.wrappers,
            r#"
define internal void @par.{worker}(ptr %context, ptr %base, i64 %lo, i64 %hi) {{
entry:
  %shared = load {tuple}, ptr %context
{unpack}  br label %loop
loop:
  %i = phi i64 [%lo, %entry], [%next, %loop]
  %item = getelementptr {element}, ptr %base, i64 %i
  call void @sd.{worker}({arguments})
  %next = add nuw i64 %i, 1
  %end = icmp eq i64 %next, %hi
  br i1 %end, label %done, label %loop
done:
  ret void
}}"#
        )
        .unwrap();
    }
}
