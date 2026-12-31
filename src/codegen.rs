//! LLVM lowering for structured Superdeep IR.
use crate::{check::Types, sdir::*};
use std::fmt::Write;
pub(crate) mod coroutine;
mod crc32;
mod dispatch;
mod foreign;
mod histogram;
mod numeric;
mod owned;
mod parallel;
pub(crate) mod platform;
mod target;
mod values;
mod vector;
use target::Target;

pub fn generate(
    p: &Module,
    target: &str,
    tests: &[&str],
    mode: Option<crate::test_runner::Mode>,
    workers: usize,
    exports: Option<&[&crate::syntax::Function]>,
    literals: Option<&mut Vec<i64>>,
) -> (String, Vec<(usize, String)>) {
    generate_for(
        p,
        target,
        tests,
        mode,
        workers,
        if target == crate::wasm::TARGET {
            Target::Portable
        } else {
            Target::native()
        },
        exports,
        literals,
        &mut [],
    )
}
fn guard_count(f: &Function, p: &Module) -> usize {
    f.body.iter().take_while(|stmt|matches!(stmt,Statement::Eval(id) if matches!(&p.values[*id].kind,Kind::Call(n,_) if n=="$requires"))).count()
}
pub fn generate_modules(
    p: &Module,
    tests: &[&str],
    mode: Option<crate::test_runner::Mode>,
    workers: usize,
    groups: &mut [crate::incremental::Group],
) -> String {
    generate_for(
        p,
        crate::TARGET,
        tests,
        mode,
        workers,
        Target::native(),
        None,
        None,
        groups,
    )
    .0
}
fn generate_for(
    p: &Module,
    target: &str,
    tests: &[&str],
    mode: Option<crate::test_runner::Mode>,
    workers: usize,
    cpu: Target,
    exports: Option<&[&crate::syntax::Function]>,
    literals: Option<&mut Vec<i64>>,
    groups: &mut [crate::incremental::Group],
) -> (String, Vec<(usize, String)>) {
    fn wide(body: &Block) -> bool {
        use Statement::*;
        body.iter().any(|s| match s {
            Scan { plan, .. } => plan.len() > 4,
            If(_, a, b, _) => wide(a) || wide(b),
            For { body, .. } | While(_, body, _) | Scope(body) | Arena(body) => wide(body),
            _ => false,
        })
    }
    let counters = if p.functions.iter().any(|f| wide(&f.body)) {
        8
    } else {
        4
    };
    let parallel = platform::needed(p)
        || workers > 1
            && p.values
                .iter()
                .any(|v| matches!(&v.kind,Kind::Call(n,_) if n.starts_with("$par$")));
    let wasm = target == crate::wasm::TARGET;
    let mut gen = Emitter {
        declarations: Default::default(),
        dispatch: p.dispatch,
        drop_types: vec![],
        dropping: false,
        qa: match mode {
            Some(crate::test_runner::Mode::Qa { loader, .. }) => Some(loader),
            _ => None,
        },
        literals,
        workers,
        callbacks: Default::default(),
        wrappers: String::new(),
        cpu,
        ret: Ty::Void,
        asynchronous: false,
        reactor: p
            .functions
            .iter()
            .any(|f| f.effects.asynchronous && (f.name == "main" || tests.contains(&f.name))),
        counters,
        wasm,
        values: &p.values,
        proven: &p.proven,
        omitted: &p.omitted,
        bound: None,
        stack_bytes: 0,
        types: p.types.iter().map(|r| (r.name.clone(), r)).collect(),
        globals: format!("{target}\n%totals = type [{} x i64]\n", counters + 1),
        strings: 0,
        code: String::new(),
        storage: String::new(),
        seq: 0,
        block: String::new(),
        buffers: vec![],
        loops: vec![],
        events: vec![],
    };
    let mut runtime = if wasm {
        concat!(include_str!("runtime_wasm.ll"), include_str!("portable.ll"))
    } else {
        include_str!(concat!(env!("OUT_DIR"), "/runtime.ll"))
    }
    .replace(
        "$LIB",
        if exports.is_some() || !tests.is_empty() {
            "true"
        } else {
            "false"
        },
    )
    .replace("$TESTING", if tests.is_empty() { "false" } else { "true" })
    .replace("$COUNTERS", &counters.to_string())
    .replace("$CONCURRENT", if parallel { "true" } else { "false" })
    .replace("$WORKERS", &workers.to_string())
    .replace("$LAST_WORKER", &(workers - 1).to_string())
    .replace("$STRIPE_MIN", "8388608");
    if p.values
        .iter()
        .any(|v| matches!(&v.kind,Kind::Call(n,_) if n=="crc32_slice"))
    {
        runtime += &if wasm { crc32::wasm() } else { crc32::native() };
    }
    for (key, message) in [
        ("$PROCESS_EXIT", "process.exit inside a native library"),
        ("$SIZE", "invalid allocation size"),
        ("$OOM", "allocation failed"),
        ("$IO", "I/O error"),
        ("$OPEN", "cannot open "),
        ("$ARG", "argument index out of bounds"),
        ("$PATH", "NUL in file path"),
    ] {
        runtime = runtime.replace(key, &gen.literal(message.as_bytes()));
    }
    gen.globals += "\n; program globals\n";
    for r in p.types {
        if r.is_enum {
            gen.declare_enum(r)
        } else {
            let fields = r
                .fields
                .iter()
                .map(|(_, t)| gen.ty(t))
                .collect::<Vec<_>>()
                .join(", ");
            writeln!(gen.globals, "%record.{} = type {{ {fields} }}", r.name).unwrap();
        }
    }
    let mut functions = vector::declarations(cpu);
    if platform::needed(p) {
        writeln!(
            functions,
            "; platform {}",
            crate::digest::sha256(crate::PLATFORM)
        )
        .unwrap();
        functions += include_str!("platform.ll");
        if p.values
            .iter()
            .any(|v| matches!(&v.kind,Kind::Call(n,_) if n=="$start"))
        {
            functions += include_str!("launch.ll");
        }
    }

    for f in p.foreign {
        gen.foreign_declaration(f)
    }
    if p.values.iter().any(
        |v| matches!(&v.kind, Kind::Call(n,_) if matches!(n.as_str(), "$vec_insert"|"$vec_remove")),
    ) {
        functions += "\ndeclare void @llvm.memmove.p0.p0.i64(ptr,ptr,i64,i1 immarg)\n";
    }
    if !wasm {
        for (name, object, decls, ops) in [
            (
                "crypto",
                crate::CRYPTO,
                include_str!("crypto.ll"),
                &["os_crypto", "os_ct_eq"][..],
            ),
            (
                "tls",
                crate::TLS,
                include_str!("tls.ll"),
                &["os_transport"][..],
            ),
        ] {
            if p.values
                .iter()
                .any(|v| matches!(&v.kind,Kind::Call(n,_) if ops.contains(&n.as_str())))
            {
                writeln!(functions, "; {name} {}", crate::digest::sha256(object)).unwrap();
                functions += decls;
            }
        }
        if p.values
            .iter()
            .any(|v| matches!(&v.kind,Kind::Call(n,_) if n=="os_run" || n=="os_run_clean" || n=="os_run_service"))
        {
            writeln!(
                functions,
                "; subprocess {}",
                crate::digest::sha256(crate::PROCESS)
            )
            .unwrap();
        } else {
            let a = runtime.find("; begin subprocess").unwrap();
            let b = runtime.find("; end subprocess").unwrap();
            runtime.replace_range(a..b + "; end subprocess".len(), "");
        }
    }
    if gen.reactor {
        functions += coroutine::DECLS;
        writeln!(
            functions,
            "; reactor {}",
            crate::digest::sha256(coroutine::OBJECT)
        )
        .unwrap();
    }
    // Identical shapes alone cannot justify sharing (signed comparisons,
    // destruction etc.). Alias only exact definitions modulo the symbol name.
    let mut bodies = std::collections::HashMap::new();
    let mut separate = vec![false; p.functions.len()];
    for g in groups.iter_mut() {
        for &i in &g.indices {
            separate[i] = true
        }
        if g.hit {
            continue;
        }
        let start = gen.globals.len();
        let strings = gen.strings;
        for &i in &g.indices {
            let f = &p.functions[i];
            let guards = guard_count(f, p);
            if guards > 0 {
                g.ir += &gen.function(f, guards, true);
            }
            g.ir += &gen.function(f, guards, false);
        }
        g.ir += &gen.globals.split_off(start);
        gen.strings = strings;
        // Stateful helpers must register again in the shared unit. The
        // resulting native object can still hit on exact emitted content.
        g.finish(
            gen.declarations.is_empty()
                && gen.callbacks.is_empty()
                && gen.drop_types.is_empty()
                && p.dispatch.is_empty()
                && gen.wrappers.is_empty(),
        );
    }
    for (i, f) in p.functions.iter().enumerate() {
        if separate[i] {
            continue;
        }
        if wasm && matches!(f.name, "read_file" | "stdin") {
            continue;
        }
        if f.effects.asynchronous {
            if gen.reactor {
                functions += &gen.function(f, 0, false);
                if f.name == "main" || tests.contains(&f.name) {
                    functions += &gen.entry(f);
                }
            }
            continue;
        }
        let guards = guard_count(f, p);
        if guards > 0 {
            functions += &gen.function(f, guards, true);
        }
        let body = gen.function(f, guards, false);
        if groups.is_empty() && f.template.is_some() && guards == 0 {
            let canonical = body.replacen(&format!("@sd.{}(", f.name), "@sd.template(", 1);
            if let Some(other) = bodies.get(&canonical) {
                let args = f
                    .params
                    .iter()
                    .map(|p| {
                        if matches!(p.ty, Ty::Array(_)) {
                            "ptr, i64".into()
                        } else if p.exclusive {
                            "ptr".into()
                        } else {
                            gen.ty(&p.ty)
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                writeln!(
                    functions,
                    "@sd.{} = internal alias {} ({args}), ptr @sd.{other}",
                    f.name,
                    gen.ty(&f.ret)
                )
                .unwrap();
                continue;
            }
            bodies.insert(canonical, f.name);
        }
        functions += &body;
    }
    functions += &gen.tables(p);
    functions += &gen.drop_helpers();
    for decl in &gen.declarations {
        writeln!(functions, "{decl}").unwrap();
    }
    if wasm {
        functions += &crate::wasm::wrappers(exports.unwrap());
    } else if let Some(api) = exports {
        let msg = gen.literal(b"invalid or overlapping C buffer range");
        functions += &crate::abi::wrappers(api, &msg);
    } else if !tests.is_empty() {
        functions += &crate::test_runner::dispatch(tests, mode);
    } else {
        functions += r#"
define i32 @main(i32 %argc, ptr %argv) {
  %n = sub i32 %argc, 1
  %count = sext i32 %n to i64
  %args = getelementptr ptr, ptr %argv, i64 1
  store i64 %count, ptr @rt.argc
  store ptr %args, ptr @rt.argv
  %terminal = call i32 @isatty(i32 1)
  %interactive = icmp ne i32 %terminal, 0
  store i1 %interactive, ptr @rt.tty
"#;
        if p.functions
            .iter()
            .any(|f| f.name == "main" && f.ret == Ty::Int)
        {
            functions += "  %status = call i64 @sd.main()\n  %code = trunc i64 %status to i32\n";
        } else {
            functions += "  call void @sd.main()\n  %code = add i32 0, 0\n";
        }
        functions += "  call void @rt.flush()\n  ret i32 %code\n}\n";
    }
    (
        format!(
            "{}\n; runtime body\n{runtime}\n; program body\n{}\n{functions}",
            gen.globals, gen.wrappers
        ),
        gen.events,
    )
}

#[derive(Clone)]
enum DropAction {
    Heap(String),
    Arena(String),
    Temp(String, Ty),
    Local(usize, Ty),
    Items(String, String, Ty),
}
struct Loop {
    again: String,
    end: String,
    keep: usize,
}
struct Emitter<'a> {
    declarations: std::collections::BTreeSet<String>,
    literals: Option<&'a mut Vec<i64>>,
    workers: usize,
    callbacks: std::collections::HashSet<String>,
    wrappers: String,
    cpu: Target,
    ret: Ty,
    asynchronous: bool,
    qa: Option<&'a crate::Loader>,
    reactor: bool,
    counters: usize,
    wasm: bool,
    values: &'a [Value],
    omitted: &'a std::collections::HashSet<(&'static str, Id)>,
    proven: &'a std::collections::HashSet<Id>,
    bound: Option<String>,
    stack_bytes: usize,
    types: Types<'a>,
    globals: String,
    dispatch: &'a [crate::syntax::Dispatch],
    drop_types: Vec<Ty>,
    dropping: bool,
    strings: usize,
    code: String,
    storage: String,
    seq: usize,
    block: String,
    buffers: Vec<DropAction>,
    loops: Vec<Loop>,
    events: Vec<(usize, String)>,
}
impl<'a> Emitter<'a> {
    fn v(&self, i: &Id) -> &'a Value {
        &self.values[*i]
    }
    fn ty(&self, t: &Ty) -> String {
        match t {
            Ty::Pointer(_) => "ptr",
            Ty::Mask(w) => return format!("<{w} x i1>"),
            Ty::Simd(_) => return format!("<{} x {}>", t.width(), self.ty(&t.lane())),
            Ty::Void => "void",
            Ty::Int | Ty::U64 => "i64",
            Ty::I32 | Ty::U32 => "i32",
            Ty::U8 => "i8",
            Ty::U16 => "i16",
            Ty::F32 => "float",
            Ty::Bool => "i1",
            Ty::Float => "double",
            Ty::Str | Ty::Array(_) => "%slice",
            Ty::Apply(..) => unreachable!(),
            Ty::Vector(_) => "%vec",
            _ if crate::check::erased(t) || crate::check::is_view(t) => "{ptr,ptr}",
            _ if crate::check::is_box(t) => "ptr",
            Ty::Named(n) if self.types[n].unit_enum() => return values::tag(self.types[n]),
            Ty::Named(n) if self.types[n].niche() => return self.ty(&self.types[n].fields[1].1),
            Ty::Named(n) => return format!("%record.{n}"),
        }
        .into()
    }
    fn literal(&mut self, bytes: &[u8]) -> String {
        self.strings += 1;
        let global = format!("@text.{}", self.strings);
        let mut value = String::new();
        for b in bytes {
            write!(value, "\\{b:02X}").unwrap();
        }
        writeln!(
            self.globals,
            "{global} = private unnamed_addr constant [{} x i8] c\"{value}\\00\"",
            bytes.len() + 1
        )
        .unwrap();
        format!("{{ ptr {global}, i64 {}, ptr null }}", bytes.len())
    }
    fn emit(&mut self, s: String) {
        writeln!(self.code, "  {s}").unwrap();
    }
    fn fresh(&mut self) -> String {
        self.seq += 1;
        format!("u{}", self.seq)
    }
    fn temp(&mut self, s: String) -> String {
        let t = format!("%{}", self.fresh());
        self.emit(format!("{t} = {s}"));
        t
    }
    fn label(&mut self, s: &str) {
        writeln!(self.code, "{s}:").unwrap();
        self.block = s.into();
    }
    fn jump(&mut self, s: &str) {
        self.emit(format!("br label %{s}"));
    }
    fn branch(&mut self, c: &str, yes: &str, no: &str) {
        self.emit(format!("br i1 {c}, label %{yes}, label %{no}"));
    }
    fn require(&mut self, condition: &str, msg: &str) {
        let message = self.literal(msg.as_bytes());
        self.emit(format!(
            "call void @rt.require(i1 {condition}, %slice {message})"
        ));
    }
    fn slot(&mut self, id: usize, ty: &str, val: &str) {
        writeln!(self.storage, "  %v{id} = alloca {ty}").unwrap();
        self.emit(format!("store {ty} {val}, ptr %v{id}"));
    }
    fn function(&mut self, f: &Function, guards: usize, wrapper: bool) -> String {
        self.ret = f.ret.clone();
        self.asynchronous = f.effects.asynchronous;
        self.stack_bytes = 0;
        self.code.clear();
        self.storage.clear();
        self.seq = 0;
        self.block = "entry".into();
        let mut params = vec![];
        if self.asynchronous {
            params.push("ptr %parent, ptr %out, i32 %spawn".into());
            self.suspend();
        }
        for (i, p) in f.params.iter().enumerate() {
            let ty = self.ty(&p.ty);
            if matches!(p.ty, Ty::Array(_)) {
                // The exclusive borrow covers the backing storage. Passing
                // only its stack descriptor as noalias would miss that fact.
                let access = if p.exclusive { "noalias" } else { "readonly" };
                params.push(format!(
                    "ptr {access} nocapture nonnull %data{i}, i64 %len{i}"
                ));
                let descriptor = self.slice(&format!("%data{i}"), &format!("%len{i}"));
                self.slot(i, &ty, &descriptor);
            } else if p.exclusive {
                params.push(format!("ptr noalias nocapture nonnull %v{i}"));
            } else {
                params.push(format!("{ty} %a{i}"));
                if !crate::ssa::scalar(&p.ty) {
                    self.slot(i, &ty, &format!("%a{i}"));
                }
            }
        }
        for (id, p) in f.params.iter().enumerate() {
            if self.asynchronous && self.managed(&p.ty)
                || p.consumes && crate::check::unique(&self.types, &p.ty)
            {
                self.buffers.push(DropAction::Local(id, p.ty.clone()))
            }
        }
        let name = if guards > 0 && !wrapper {
            format!("$fast${}", f.name)
        } else {
            f.name.to_string()
        };
        if wrapper {
            self.stmts(&f.body[..guards]);
            let actual = f
                .params
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    if matches!(p.ty, Ty::Array(_)) {
                        format!("ptr %data{i}, i64 %len{i}")
                    } else if p.exclusive {
                        format!("ptr %v{i}")
                    } else {
                        format!("{} %a{i}", self.ty(&p.ty))
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            let t = self.ty(&f.ret);
            let call = format!("call {t} @sd.$fast${}({actual})", f.name);
            if f.ret == Ty::Void {
                self.emit(call);
                self.emit("ret void".into());
            } else {
                let v = self.temp(call);
                self.emit(format!("ret {t} {v}"));
            }
        } else if !self.stmts(&f.body[guards..]) {
            self.cleanup(0);
            self.exit("void");
        }
        self.buffers.clear();
        if self.asynchronous {
            return self.coroutine(&name, &params.join(", "));
        }
        // Avoid creating giant Wasm exports that take multiple calls to
        // tier up. Keep large loop bodies as separate compilation units.
        let attr = if self.wasm && self.code.len() >= 8192 {
            " noinline"
        } else {
            ""
        };
        format!(
            "\ndefine internal {} @sd.{}({}){attr} {{\nentry:\n{}{}}}\n",
            self.ty(&f.ret),
            name,
            params.join(", "),
            self.storage,
            self.code
        )
    }
    fn managed(&self, t: &Ty) -> bool {
        match t {
            Ty::Str | Ty::Vector(_) => true,
            _ if crate::check::handle(t) => true,
            _ if crate::check::is_box(t) || crate::check::erased(t) => true,
            Ty::Named(n) => self.types[n].fields.iter().any(|(_, t)| self.managed(t)),
            _ => false,
        }
    }
    fn adjust(&mut self, t: &Ty, v: &str, retain: bool) {
        if retain && crate::check::unique(&self.types, t) {
            return;
        }
        if crate::check::handle(t) {
            self.adjust_handle(t, v, retain);
            return;
        }
        if crate::check::erased(t) {
            self.release_object(v);
            return;
        }
        if crate::check::is_box(t) {
            let Ty::Named(n) = t else { unreachable!() };
            let item = &self.types[n].fields[0].1;
            let drop = self.drop_symbol(item);
            self.queue(v, "1", "1", &drop);
            return;
        }
        if let Ty::Vector(item) = t {
            self.drop_vec(v, item);
        } else if t == &Ty::Str {
            let op = if retain { "retain" } else { "release" };
            self.emit(format!("call void @rt.{op}(%slice {v})"));
        } else if let Ty::Named(n) = t {
            let r = self.types[n];
            if r.is_enum {
                self.adjust_enum(r, v, retain);
                return;
            }
            for (i, (_, field)) in r.fields.iter().enumerate() {
                if self.managed(field) {
                    let item = self.temp(format!("extractvalue {} {v}, {i}", self.ty(t)));
                    self.adjust(field, &item, retain);
                }
            }
        }
    }
    fn cleanup(&mut self, keep: usize) {
        for i in (keep..self.buffers.len()).rev() {
            let drop = self.buffers[i].clone();
            match drop {
                DropAction::Heap(p) => self.emit(format!("call void @rt.free(ptr {p})")),
                DropAction::Arena(p) => self.emit(format!("call void @rt.arena.drop(ptr {p})")),
                DropAction::Temp(v, t) => self.adjust(&t, &v, false),
                DropAction::Local(id, t) => {
                    let v = self.temp(format!("load {}, ptr %v{id}", self.ty(&t)));
                    self.adjust(&t, &v, false);
                }
                DropAction::Items(p, n, item) => {
                    let t = self.ty(&item);
                    let (test, body, done) = (self.fresh(), self.fresh(), self.fresh());
                    let pred = self.block.clone();
                    let next = self.fresh();
                    self.jump(&test);
                    self.label(&test);
                    let latch = self.fresh();
                    let i = self.temp(format!("phi i64 [0, %{pred}], [%{next}, %{latch}]"));
                    let more = self.temp(format!("icmp ult i64 {i}, {n}"));
                    self.branch(&more, &body, &done);
                    self.label(&body);
                    let ptr = self.temp(format!("getelementptr {t}, ptr {p}, i64 {i}"));
                    let v = self.temp(format!("load {t}, ptr {ptr}"));
                    self.adjust(&item, &v, false);
                    self.jump(&latch);
                    self.label(&latch);
                    self.emit(format!("%{next} = add i64 {i}, 1"));
                    self.jump(&test);
                    self.label(&done);
                }
            }
        }
    }
    fn stmts(&mut self, body: &[Statement]) -> bool {
        let keep = self.buffers.len();
        let stopped = body.iter().any(|s| self.statement(s));
        if !stopped {
            self.cleanup(keep);
        }
        self.buffers.truncate(keep);
        stopped
    }
    fn statement(&mut self, s: &Statement) -> bool {
        use Statement::*;
        match s {
            Update { dest, old, op, rhs } => {
                let arg = self.expr(rhs);
                let kind = &self.v(rhs).ty;
                let v = self.binary(rhs, op, kind, &format!("%ssa{old}"), &arg);
                self.emit(format!("%ssa{dest} = freeze {} {v}", self.ty(kind)));
            }
            Define(dest, value) => {
                let val = self.expr(value);
                let t = self.ty(&self.v(value).ty);
                self.emit(format!("%ssa{dest} = freeze {t} {val}"));
            }
            Histogram { source, bins } => self.histogram(source, bins),
            Scan { source, plan } => self.scan(source, plan),
            Bind {
                slot,
                value,
                borrowed,
            } => {
                let val = if *borrowed {
                    let Kind::Slice(base, a, b) = self.v(value).kind else {
                        unreachable!()
                    };
                    let ptr = self.place(&base);
                    let data = self.temp(format!("load %slice, ptr {ptr}"));
                    self.view(data, &a, &b)
                } else if let Ty::Array(t) = &self.v(value).ty {
                    self.buffer(value, t)
                } else {
                    self.expr(value)
                };
                self.slot(*slot, &self.ty(&self.v(value).ty), &val);

                if !borrowed && self.managed(&self.v(value).ty) {
                    self.buffers
                        .push(DropAction::Local(*slot, self.v(value).ty.clone()));
                }
            }
            Store(lhs, op, rhs) => {
                let place = self.place(lhs);
                let t = self.ty(&self.v(lhs).ty);
                let value = if op == "=" {
                    let result = self.expr(rhs);
                    if self.managed(&self.v(lhs).ty) {
                        let old = self.temp(format!("load {t}, ptr {place}"));
                        self.adjust(&self.v(lhs).ty, &old, false);
                    }
                    result
                } else {
                    let old = self.temp(format!("load {t}, ptr {place}"));
                    let arg = self.expr(rhs);
                    self.binary(rhs, &op[..op.len() - 1], &self.v(lhs).ty, &old, &arg)
                };
                self.emit(format!("store {t} {value}, ptr {place}"));
            }
            Scope(body) => return self.stmts(body),
            Arena(body) => {
                let head = format!("%{}", self.fresh());
                writeln!(self.storage, "  {head} = alloca ptr").unwrap();
                self.emit(format!("store ptr null, ptr {head}"));
                let keep = self.buffers.len();
                self.buffers.push(DropAction::Arena(head));
                let stopped = self.stmts(body);
                if !stopped {
                    self.cleanup(keep);
                }
                self.buffers.truncate(keep);
                return stopped;
            }
            Eval(e) => {
                if matches!(&self.v(e).kind,Kind::Call(n,_) if n=="$invariant") {
                    return false;
                }
                let v = self.expr(e);
                self.adjust(&self.v(e).ty, &v, false);
                if matches!(&self.v(e).kind,Kind::Call(n,_) if n=="fail") {
                    self.emit("unreachable".into());
                    return true;
                }
            }
            Return(e) => {
                let ret = if let Some(x) = e {
                    format!("{} {}", self.ty(&self.v(x).ty), self.expr(x))
                } else {
                    "void".into()
                };
                self.cleanup(0);
                self.exit(&ret);
                return true;
            }
            If(cond, a, b, phis) => {
                let c = self.expr(cond);
                let (yes, no, done) = (self.fresh(), self.fresh(), self.fresh());
                self.branch(&c, &yes, &no);
                self.label(&yes);
                let l = self.stmts(a);
                let left = self.block.clone();
                if !l {
                    self.jump(&done);
                }
                self.label(&no);
                let r = self.stmts(b);
                let right = self.block.clone();
                if !r {
                    self.jump(&done);
                }
                if l && r {
                    return true;
                }
                self.label(&done);
                for phi in phis {
                    let mut incoming = vec![];
                    if !l {
                        incoming.push(format!("[%ssa{}, %{left}]", phi.left));
                    }
                    if !r {
                        incoming.push(format!("[%ssa{}, %{right}]", phi.right));
                    }
                    self.emit(format!(
                        "%ssa{} = phi {} {}",
                        phi.dest,
                        self.ty(&phi.ty),
                        incoming.join(", ")
                    ));
                }
            }
            While(c, body, phis) => {
                let entry = self.block.clone();
                let latch = self.fresh();
                let (test, work, end) = (self.fresh(), self.fresh(), self.fresh());
                self.jump(&test);
                self.label(&test);
                self.header_phis(phis, &entry, &latch);
                for (id, _) in crate::bounds::invariants(body, self.values) {
                    self.expr(&id);
                }
                let cond = self.expr(c);
                self.branch(&cond, &work, &end);
                self.label(&work);
                self.loops.push(Loop {
                    again: test.clone(),
                    end: end.clone(),
                    keep: self.buffers.len(),
                });
                if !self.stmts(body) {
                    if !phis.is_empty() {
                        self.jump(&latch);
                        self.label(&latch);
                    }
                    self.jump(&test);
                }
                self.loops.pop();
                self.label(&end);
            }
            For {
                slot,
                source,
                end,
                body,
                phis,
            } => self.for_loop(*slot, source, end.as_ref(), body, phis),
            Break | Continue => {
                let frame = self.loops.last().unwrap();
                let target = if matches!(s, Break) {
                    &frame.end
                } else {
                    &frame.again
                }
                .clone();
                self.cleanup(frame.keep);
                self.jump(&target);
                return true;
            }
        }
        false
    }
    fn header_phis(&mut self, phis: &[Phi], entry: &str, latch: &str) {
        for p in phis {
            self.emit(format!(
                "%ssa{} = phi {} [%ssa{}, %{entry}], [%ssa{}, %{latch}]",
                p.dest,
                self.ty(&p.ty),
                p.left,
                p.right
            ));
        }
    }
    fn for_loop(&mut self, slot: usize, source: &Id, end: Option<&Id>, body: &Block, phis: &[Phi]) {
        let outside = self.buffers.len();
        let data = self.expr(source);
        let collection = &self.v(source).ty;
        if self.managed(collection) && !self.borrowed(*source) {
            self.buffers
                .push(DropAction::Temp(data.clone(), collection.clone()));
        }
        let keep = self.buffers.len();
        let (first, limit) = if let Some(stop) = end {
            (data.clone(), self.expr(stop))
        } else {
            (
                "0".into(),
                self.temp(format!("extractvalue {} {data}, 1", self.ty(collection))),
            )
        };
        let (test, work, step, done) = (self.fresh(), self.fresh(), self.fresh(), self.fresh());
        let next = self.fresh();
        let pred = self.block.clone();
        self.jump(&test);
        self.label(&test);
        self.header_phis(phis, &pred, &step);
        let i = self.temp(format!("phi i64 [{first}, %{pred}], [%{next}, %{step}]"));
        for (id, _) in crate::bounds::invariants(body, self.values) {
            self.expr(&id);
        }
        let more = self.temp(format!("icmp slt i64 {i}, {limit}"));
        self.branch(&more, &work, &done);
        self.label(&work);
        if end.is_none() {
            self.events.push((
                self.v(source).at,
                "iteration index proven in bounds by the loop header".into(),
            ));
            let (ty, val) = self.element(&self.v(source).ty, &data, &i);
            self.slot(slot, &ty, &val);
            if let Ty::Array(item) | Ty::Vector(item) = collection {
                if self.managed(item) && !crate::check::unique(&self.types, item) {
                    self.adjust(item, &val, true);
                    self.buffers.push(DropAction::Temp(val, (**item).clone()));
                }
            }
        } else {
            self.slot(slot, "i64", &i);
        }
        self.loops.push(Loop {
            again: step.clone(),
            end: done.clone(),
            keep,
        });
        if !self.stmts(body) {
            self.cleanup(keep);
            self.jump(&step);
        }
        self.loops.pop();
        self.label(&step);
        // The exclusive upper bound is representable and i is strictly below it.
        self.emit(format!("%{next} = add nsw i64 {i}, 1"));
        self.jump(&test);
        self.buffers.truncate(keep);
        self.label(&done);
        self.cleanup(outside);
        self.buffers.truncate(outside);
    }
    fn slice(&mut self, p: &str, n: &str) -> String {
        let data = self.temp(format!("insertvalue %slice zeroinitializer, ptr {p}, 0"));
        self.temp(format!("insertvalue %slice {data}, i64 {n}, 1"))
    }
    fn buffer(&mut self, e: &Id, item: &Ty) -> String {
        let t = self.ty(item);
        let (n, init) = match &self.v(e).kind {
            Kind::Array(items) => (items.len().to_string(), None),
            Kind::Call(_, a) => (self.expr(&a[0].value), Some(self.expr(&a[1].value))),
            _ => unreachable!(),
        };
        // Small fixed scalar buffers can't escape synchronous functions.
        // Allocate once in the entry block and initialize on every execution.
        // Coroutines allocate on the arena or heap because CoroSplit only
        // relocates allocas with direct post-suspend SSA uses.
        let arena = self.buffers.iter().rev().find_map(|d| {
            if let DropAction::Arena(p) = d {
                Some(p.clone())
            } else {
                None
            }
        });
        let stride = (item.bits() as usize).div_ceil(8);
        let start = self.stack_bytes.next_multiple_of(stride);
        let count = n.parse::<usize>().ok().filter(|&n| {
            !self.asynchronous
                && (item.integer() || item.float() || item == &Ty::Bool)
                && n > 0
                && n <= (4096 - start) / stride
        });
        let p = if let Some(count) = count {
            self.stack_bytes = start + count * stride;
            let ptr = format!("%{}", self.fresh());
            writeln!(self.storage, "  {ptr} = alloca [{count} x {t}]").unwrap();
            self.events.push((
                self.v(e).at,
                format!(
                    "fixed buffer of {count} {item} elements on stack ({} bytes)",
                    count * stride
                ),
            ));
            ptr
        } else {
            let stride = format!("ptrtoint (ptr getelementptr ({t}, ptr null, i64 1) to i64)");
            if let Some(head) = arena {
                self.events
                    .push((self.v(e).at, format!("arena allocation of [{item}]")));
                self.temp(format!(
                    "call ptr @rt.arena.alloc(ptr {head}, i64 {n}, i64 {stride})"
                ))
            } else {
                let ptr = self.temp(format!("call ptr @rt.buffer(i64 {n}, i64 {stride})"));
                self.buffers.push(DropAction::Heap(ptr.clone()));
                self.events.push((
                    self.v(e).at,
                    format!("scoped heap allocation of [{item}], released on scope exits"),
                ));
                ptr
            }
        };
        if let Some(val) = init {
            if matches!(val.as_str(), "0" | "false" | "0x0000000000000000") {
                let why = if let Some(count) = count {
                    self.emit(format!(
                        "call void @llvm.memset.p0.i64(ptr {p}, i8 0, i64 {}, i1 false)",
                        count * stride
                    ));
                    "zeroed stack block, scalar fill omitted"
                } else {
                    "using zeroed storage, fill omitted"
                };
                self.events.push((self.v(e).at, why.into()));
            } else {
                let (test, fill, done) = (self.fresh(), self.fresh(), self.fresh());
                let next = self.fresh();
                let pred = self.block.clone();
                self.jump(&test);
                self.label(&test);
                let latch = self.fresh();
                let i = self.temp(format!("phi i64 [0, %{pred}], [%{next}, %{latch}]"));
                let more = self.temp(format!("icmp ult i64 {i}, {n}"));
                self.branch(&more, &fill, &done);
                self.label(&fill);
                self.adjust(item, &val, true);
                self.jump(&latch);
                self.label(&latch);
                let ptr = self.temp(format!("getelementptr {t}, ptr {p}, i64 {i}"));
                self.emit(format!("store {t} {val}, ptr {ptr}"));
                self.emit(format!("%{next} = add i64 {i}, 1"));
                self.jump(&test);
                self.label(&done);
            }
            self.adjust(item, &val, false);
        } else if let Kind::Array(items) = &self.v(e).kind {
            for (i, value) in items.iter().enumerate() {
                let val = self.expr(value);
                let ptr = self.temp(format!("getelementptr {t}, ptr {p}, i64 {i}"));
                self.emit(format!("store {t} {val}, ptr {ptr}"));
            }
        }
        if self.managed(item) {
            self.buffers
                .push(DropAction::Items(p.clone(), n.clone(), item.clone()));
        }
        self.slice(&p, &n)
    }
    fn index(&mut self, base: &Id, i: &Id) -> (String, String, bool) {
        // A trivial index expression has no opportunity to invalidate the base.
        let borrowed = self.v(base).ty == Ty::Str
            && matches!(self.v(base).kind, Kind::Load(_))
            && self.pure_index(*i);
        let data = if borrowed {
            let Kind::Load(id) = self.v(base).kind else {
                unreachable!()
            };
            self.temp(format!("load %slice, ptr %v{id}"))
        } else {
            self.expr(base)
        };
        let borrowed = borrowed || self.borrowed(*base);
        let n = self.expr(i);
        if self.proven.contains(i) {
            self.events
                .push((self.v(i).at, "index proven in bounds, check omitted".into()));
            return (data, n, borrowed);
        }
        let dest = &self.v(base).ty;
        let length = if dest.column_row().is_some() {
            "0, 1"
        } else {
            "1"
        };
        let len = self.temp(format!("extractvalue {} {data}, {length}", self.ty(dest)));
        let valid = self.temp(format!("icmp ult i64 {n}, {len}"));
        self.require(&valid, "index out of bounds");
        self.events
            .push((self.v(i).at, "dynamic index checked against length".into()));
        (data, n, borrowed)
    }
    fn element(&mut self, base: &Ty, data: &str, i: &str) -> (String, String) {
        if let Some(row) = base.column_row() {
            let ty = self.ty(&Ty::Named(row.into()));
            let mut out = String::from("poison");
            for (j, (_, field)) in self.types[row].fields.iter().enumerate() {
                let column = self.temp(format!("extractvalue {} {data}, {j}", self.ty(base)));
                let (t, v) = self.element(&Ty::Vector(Box::new(field.clone())), &column, i);
                out = self.temp(format!("insertvalue {ty} {out}, {t} {v}, {j}"));
            }
            return (ty, out);
        }
        let ty = if let Ty::Array(item) | Ty::Vector(item) = base {
            self.ty(item)
        } else {
            "i8".into()
        };
        let p = self.temp(format!("extractvalue {} {data}, 0", self.ty(base)));
        let ptr = self.temp(format!("getelementptr {ty}, ptr {p}, i64 {i}"));
        let val = self.temp(format!("load {ty}, ptr {ptr}"));
        if *base == Ty::Str {
            ("i64".into(), self.temp(format!("zext i8 {val} to i64")))
        } else {
            (ty, val)
        }
    }
    fn place(&mut self, e: &Id) -> String {
        match &self.v(e).kind {
            Kind::Load(id) => format!("%v{id}"),
            Kind::Field(base, i) => {
                let ptr = self.place(base);
                if crate::check::is_box(&self.v(base).ty) {
                    return self.temp(format!("load ptr, ptr {ptr}"));
                }
                self.temp(format!(
                    "getelementptr {}, ptr {ptr}, i32 0, i32 {i}",
                    self.ty(&self.v(base).ty)
                ))
            }
            Kind::Index(base, i) => {
                let (data, n, _) = self.index(base, i);
                let ptr = self.temp(format!(
                    "extractvalue {} {data}, 0",
                    self.ty(&self.v(base).ty)
                ));
                self.temp(format!(
                    "getelementptr {}, ptr {ptr}, i64 {n}",
                    self.ty(&self.v(e).ty)
                ))
            }
            _ => unreachable!(),
        }
    }
    fn view(&mut self, data: String, a: &Id, b: &Id) -> String {
        let lo = self.expr(a);
        let hi = self.expr(b);
        if !self.omitted.contains(&("slice", *a)) {
            let n = self.temp(format!("extractvalue %slice {data}, 1"));
            let order = self.temp(format!("icmp ule i64 {lo}, {hi}"));
            let inside = self.temp(format!("icmp ule i64 {hi}, {n}"));
            let ok = self.temp(format!("and i1 {order}, {inside}"));
            self.require(&ok, "slice out of bounds");
        }
        let len = self.temp(format!("sub i64 {hi}, {lo}"));
        let ptr = self.temp(format!("extractvalue %slice {data}, 0"));
        let start = self.temp(format!("getelementptr i8, ptr {ptr}, i64 {lo}"));
        let view = self.temp(format!("insertvalue %slice {data}, ptr {start}, 0"));
        self.temp(format!("insertvalue %slice {view}, i64 {len}, 1"))
    }
    // A plain load on the right cannot mutate or free the left operand.
    // In particular a string read directly from a vector stays borrowed.
    fn compare_borrow(&mut self, id: &Id) -> Option<String> {
        match self.v(id).kind {
            Kind::Load(i) => Some(self.temp(format!("load %slice, ptr %v{i}"))),
            Kind::Str(_) => Some(self.expr(id)),
            Kind::Index(base, i) if matches!(self.v(&base).ty, Ty::Vector(_) | Ty::Array(_)) => {
                let (data, n, _) = self.index(&base, &i);
                Some(self.element(&self.v(&base).ty, &data, &n).1)
            }
            _ => None,
        }
    }
    fn pure_index(&self, id: Id) -> bool {
        match self.values[id].kind {
            Kind::Load(_) | Kind::Int(_) | Kind::Ssa(_) | Kind::Argument(_) => true,
            Kind::Binary(_, x, y) => self.pure_index(x) && self.pure_index(y),
            Kind::Unary(_, x) => self.pure_index(x),
            _ => false,
        }
    }
    // The selected tail expression transfers one owned value across
    // each join. Drop branch locals before recording the predecessor
    // because destructors can themselves emit control flow.
    fn yielding(&mut self, b: &Block, t: &str) -> String {
        let keep = self.buffers.len();
        let (last, prefix) = b.split_last().unwrap();
        for s in prefix {
            self.statement(s);
        }
        let value = match last {
            Statement::Eval(e) => self.expr(e),
            Statement::Scope(b) => self.yielding(b, t),
            Statement::If(c, a, b, _) => {
                let test = self.expr(c);
                let (yes, no, join) = (self.fresh(), self.fresh(), self.fresh());
                self.branch(&test, &yes, &no);
                self.label(&yes);
                let x = self.yielding(a, t);
                let left = self.block.clone();
                self.jump(&join);
                self.label(&no);
                let y = self.yielding(b, t);
                let right = self.block.clone();
                self.jump(&join);
                self.label(&join);
                self.temp(format!("phi {t} [{x}, %{left}], [{y}, %{right}]"))
            }
            _ => unreachable!("checked value block"),
        };
        self.cleanup(keep);
        self.buffers.truncate(keep);
        value
    }
    fn expr(&mut self, e: &Id) -> String {
        use Kind::*;
        let t = self.ty(&self.v(e).ty);
        match &self.v(e).kind {
            Region(b) => self.yielding(b, &t),
            Int(n) if self.literals.is_some() && t == "i64" => {
                let values = self.literals.as_mut().unwrap();
                let i = values.len();
                values.push(*n);
                self.temp(format!("load volatile i64, ptr getelementptr (i64, ptr @sd.$edit_literals, i64 {i}), align 8"))
            }
            Int(n) => n.to_string(),
            Float(x) => format!("0x{:016X}", x.to_bits()),
            Bool(v) => v.to_string(),
            Str(v) => self.literal(v),
            Tag(i) => i.to_string(),
            Ssa(i) => format!("%ssa{i}"),
            Argument(i) => format!("%a{i}"),
            Load(id) => {
                let v = self.temp(format!("load {t}, ptr %v{id}"));
                self.adjust(&self.v(e).ty, &v, true);
                v
            }
            Field(base, i) => {
                let s = self.expr(base);
                let v = if crate::check::is_box(&self.v(base).ty) {
                    self.temp(format!("load {t}, ptr {s}"))
                } else {
                    self.temp(format!(
                        "extractvalue {} {s}, {i}",
                        self.ty(&self.v(base).ty)
                    ))
                };
                self.adjust(&self.v(e).ty, &v, true);
                if !self.borrowed(*base) {
                    self.adjust(&self.v(base).ty, &s, false);
                }
                v
            }
            Index(b, i) => {
                let (data, n, borrowed) = self.index(b, i);
                let v = self.element(&self.v(b).ty, &data, &n).1;
                self.adjust(&self.v(e).ty, &v, true);
                if !borrowed {
                    self.adjust(&self.v(b).ty, &data, false);
                }
                v
            }
            Slice(s, a, b) => {
                let data = self.expr(s);
                self.view(data, a, b)
            }
            Unary(op, x) => {
                let v = self.expr(x);
                self.temp(match op.as_str() {
                    "-" if self.v(e).ty.vector() && self.v(e).ty.lane().float() => {
                        format!("fneg {t} {v}")
                    }
                    "-" if self.v(e).ty.vector() => format!("sub {t} zeroinitializer, {v}"),
                    "~" if self.v(e).ty.vector() => {
                        format!("xor {t} {v}, {}", Self::splat_literal(&self.v(e).ty, -1))
                    }
                    "-" if self.v(e).ty.float() => format!("fneg {t} {v}"),
                    "-" => format!("sub {t} 0, {v}"),
                    "~" => format!("xor {t} {v}, -1"),
                    _ => format!("xor i1 {v}, true"),
                })
            }
            Binary(op, x, y) => {
                if self.v(x).ty == Ty::Str
                    && matches!(op.as_str(), "==" | "!=")
                    && matches!(self.v(y).kind, Load(_) | Str(_))
                {
                    if let Some(a) = self.compare_borrow(x) {
                        let b = self.compare_borrow(y).unwrap();
                        let eq = self.temp(format!("call i1 @rt.equal(%slice {a}, %slice {b})"));
                        return if op == "!=" {
                            self.temp(format!("xor i1 {eq}, true"))
                        } else {
                            eq
                        };
                    }
                }
                let left = self.expr(x);
                if matches!(op.as_str(), "and" | "or" | "&&" | "||") {
                    let pred = self.block.clone();
                    let (rhs, done) = (self.fresh(), self.fresh());
                    let and = op == "and" || op == "&&";
                    if and {
                        self.branch(&left, &rhs, &done)
                    } else {
                        self.branch(&left, &done, &rhs)
                    }
                    self.label(&rhs);
                    let right = self.expr(y);
                    let from = self.block.clone();
                    self.jump(&done);
                    self.label(&done);
                    self.temp(format!("phi i1 [{}, %{pred}], [{right}, %{from}]", !and))
                } else {
                    let right = self.expr(y);
                    self.binary(y, op, &self.v(x).ty, &left, &right)
                }
            }
            Call(n, args) if self.v(e).mode != crate::syntax::CallMode::Sync => {
                self.task_call(n, args, &self.v(e).ty, self.v(e).mode)
            }
            Call(n, _) if n == "$bound" => self.bound.clone().expect("quantifier binding"),
            Call(n, args) if matches!(n.as_str(), "$forall" | "$exists" | "$sorted") => {
                // Only checked boundaries need a loop. Internally the prover
                // erases the entire enclosing guard, including this region.
                let all = n != "$exists";
                let low = if n == "$sorted" {
                    "1".into()
                } else {
                    self.expr(&args[0].value)
                };
                let high = self.expr(&args[1].value);
                if n == "$sorted" {
                    let base = args[0].value;
                    let data = self.expr(&base);
                    let len = self.temp(format!(
                        "extractvalue {} {data}, 1",
                        self.ty(&self.v(&base).ty)
                    ));
                    let fits = self.temp(format!("icmp ule i64 {high}, {len}"));
                    self.require(&fits, "invalid sorted prefix");
                }
                let (test, body, step, done) =
                    (self.fresh(), self.fresh(), self.fresh(), self.fresh());
                let next = self.fresh();
                let pred = self.block.clone();
                self.jump(&test);
                self.label(&test);
                let index = self.temp(format!("phi i64 [{low}, %{pred}], [%{next}, %{step}]"));
                let within = self.temp(format!("icmp slt i64 {index}, {high}"));
                self.branch(&within, &body, &done);
                self.label(&body);
                let prev = self.bound.replace(index.clone());
                let holds = self.expr(&args[2].value);
                self.bound = prev;
                let check = self.block.clone();
                if all {
                    self.branch(&holds, &step, &done)
                } else {
                    self.branch(&holds, &done, &step)
                }
                self.label(&step);
                self.emit(format!("%{next} = add i64 {index}, 1"));
                self.jump(&test);
                self.label(&done);
                self.temp(format!("phi i1 [{all}, %{test}], [{}, %{check}]", !all))
            }
            Call(n, _) if n == "$spec_assert" => String::new(),
            Call(n, args)
                if matches!(
                    n.as_str(),
                    "$requires" | "$ensures" | "$each" | "$invariant"
                ) =>
            {
                let kind = match n.as_str() {
                    "$requires" => "requires",
                    "$ensures" => "ensures",
                    _ => "invariant",
                };
                if !self.omitted.contains(&(kind, *e)) {
                    let value = self.expr(&args[0].value);
                    self.require(&value, &format!("{kind} failed"));
                }
                String::new()
            }
            Call(n, args) if n == "crc32_slice" => {
                let seed = self.expr(&args[0].value);
                let base = args[1].value;
                let desc = self.expr(&base);
                let ty = self.ty(&self.v(&base).ty);
                let first = self.expr(&args[2].value);
                let end = self.expr(&args[3].value);
                if !self.omitted.contains(&("range", *e)) {
                    let len = self.temp(format!("extractvalue {ty} {desc}, 1"));
                    let ordered = self.temp(format!("icmp ule i64 {first}, {end}"));
                    let fits = self.temp(format!("icmp ule i64 {end}, {len}"));
                    let ok = self.temp(format!("and i1 {ordered}, {fits}"));
                    self.require(&ok, "invalid CRC32 range");
                }
                let ptr = self.temp(format!("extractvalue {ty} {desc}, 0"));
                let src = self.temp(format!("getelementptr i8, ptr {ptr}, i64 {first}"));
                let count = self.temp(format!("sub i64 {end}, {first}"));
                let seed = self.temp(format!("trunc i64 {seed} to i32"));
                let crc = self.temp(format!(
                    "call i32 @rt.crc32(i32 {seed}, ptr {src}, i64 {count})"
                ));
                // Evaluating a string yields an owned reference, including
                // temporary slices. Byte vectors and buffers are borrowed here.
                if self.v(&base).ty == Ty::Str {
                    self.adjust(&Ty::Str, &desc, false);
                }
                self.temp(format!("zext i32 {crc} to i64"))
            }
            Call(n, args) if n == "$view" || n == "copy_match" => {
                let base = args[0].value;
                let desc = self.expr(&base);
                let ty = self.ty(&self.v(&base).ty);
                let ptr = self.temp(format!("extractvalue {ty} {desc}, 0"));
                let len = self.temp(format!("extractvalue {ty} {desc}, 1"));
                if n == "$view" {
                    return self.slice(&ptr, &len);
                }
                let first = self.expr(&args[1].value);
                let end = self.expr(&args[2].value);
                let distance = self.expr(&args[3].value);
                if !self.omitted.contains(&("range", *e)) {
                    let mut ok = self.temp(format!("icmp sgt i64 {distance}, 0"));
                    for (x, y) in [(&distance, &first), (&first, &end), (&end, &len)] {
                        let test = self.temp(format!("icmp sle i64 {x}, {y}"));
                        ok = self.temp(format!("and i1 {ok}, {test}"));
                    }
                    self.require(&ok, "invalid match range");
                }
                self.emit(format!(
                    "call void @rt.copy.match(ptr {ptr}, i64 {first}, i64 {end}, i64 {distance})"
                ));
                String::new()
            }
            Call(n, args) if self.omitted.contains(&("requires", *e)) => {
                self.call(&format!("$fast${n}"), args, &self.v(e).ty, self.v(e).at)
            }
            Call(n, args) => self.call(n, args, &self.v(e).ty, self.v(e).at),
            Array(_) => unreachable!(),
        }
    }
    fn binary(&mut self, rhs: &Id, op: &str, t: &Ty, a: &str, b: &str) -> String {
        if t.vector() {
            return self.vector_binary(op, t, a, b, self.v(rhs).ty == Ty::Int);
        }
        if *t == Ty::Str {
            if op == "+" {
                let v = self.temp(format!("call %slice @rt.concat(%slice {a}, %slice {b})"));
                self.adjust(t, b, false);
                return v;
            }
            let eq = self.temp(format!("call i1 @rt.equal(%slice {a}, %slice {b})"));
            self.adjust(t, a, false);
            self.adjust(t, b, false);
            return if op == "!=" {
                self.temp(format!("xor i1 {eq}, true"))
            } else {
                eq
            };
        }
        let ty = self.ty(t);
        if t.float() {
            let inst = match op {
                "+" => "fadd",
                "-" => "fsub",
                "*" => "fmul",
                "/" => "fdiv",
                "==" => "fcmp oeq",
                "!=" => "fcmp une",
                "<" => "fcmp olt",
                "<=" => "fcmp ole",
                ">" => "fcmp ogt",
                ">=" => "fcmp oge",
                _ => unreachable!(),
            };
            return self.temp(format!("{inst} {ty} {a}, {b}"));
        }
        if matches!(op, "/" | "%") && !self.omitted.contains(&("division", *rhs)) {
            let mut bad = self.temp(format!("icmp eq {ty} {b}, 0"));
            if t.signed() {
                let limit = -(1i128 << (t.bits() - 1));
                let min = self.temp(format!("icmp eq {ty} {a}, {limit}"));
                let neg = self.temp(format!("icmp eq {ty} {b}, -1"));
                let overflow = self.temp(format!("and i1 {min}, {neg}"));
                bad = self.temp(format!("or i1 {bad}, {overflow}"));
            }
            let ok = self.temp(format!("xor i1 {bad}, true"));
            self.require(&ok, "division by zero or integer overflow");
        }
        if matches!(op, "<<" | ">>") && !self.omitted.contains(&("shift", *rhs)) {
            let ok = self.temp(format!("icmp ult {ty} {b}, {}", t.bits()));
            self.require(&ok, &format!("shift distance outside 0..{}", t.bits() - 1));
        }
        let inst = match op {
            "+" => "add",
            "-" => "sub",
            "*" => "mul",
            "/" if !t.signed() => "udiv",
            "/" => "sdiv",
            "%" if !t.signed() => "urem",
            "%" => "srem",
            "<<" => "shl",
            ">>" if !t.signed() => "lshr",
            ">>" => "ashr",
            "|" => "or",
            "&" => "and",
            "^" => "xor",
            "==" => "icmp eq",
            "!=" => "icmp ne",
            "<" if !t.signed() => "icmp ult",
            "<" => "icmp slt",
            "<=" if !t.signed() => "icmp ule",
            "<=" => "icmp sle",
            ">" if !t.signed() => "icmp ugt",
            ">" => "icmp sgt",
            ">=" if !t.signed() => "icmp uge",
            ">=" => "icmp sge",
            _ => unreachable!(),
        };
        self.temp(format!("{inst} {} {a}, {b}", self.ty(t)))
    }
    fn cast(&mut self, from: &Ty, to: &Ty, v: &str) -> String {
        let (a, b) = (self.ty(from), self.ty(to));
        if a == b {
            return v.into();
        }
        if matches!(v, "0" | "false" | "0x0000000000000000") {
            return if to.float() {
                "0x0000000000000000"
            } else {
                "0"
            }
            .into();
        }
        let inst = match (from.float(), to.float()) {
            (true, true) => {
                if to.bits() < from.bits() {
                    "fptrunc"
                } else {
                    "fpext"
                }
            }
            (false, true) => {
                if from.signed() {
                    "sitofp"
                } else {
                    "uitofp"
                }
            }
            (false, false) => {
                if to.bits() < from.bits() {
                    "trunc"
                } else if from.signed() {
                    "sext"
                } else {
                    "zext"
                }
            }
            (true, false) => {
                let hi = 2f64.powi(to.bits() as i32 - i32::from(to.signed()));
                let lo = if to.signed() { -hi } else { 0. };
                let lower = self.temp(format!("fcmp oge {a} {v}, 0x{:016X}", lo.to_bits()));
                let upper = self.temp(format!("fcmp olt {a} {v}, 0x{:016X}", hi.to_bits()));
                let ok = self.temp(format!("and i1 {lower}, {upper}"));
                self.require(&ok, "float outside integer range");
                if to.signed() {
                    "fptosi"
                } else {
                    "fptoui"
                }
            }
        };
        self.temp(format!("{inst} {a} {v} to {b}"))
    }
    fn output(&mut self, s: &str) {
        self.emit(format!("call void @rt.emit(%slice {s})"))
    }
    fn call(&mut self, name: &str, args: &[Arg], ret: &Ty, at: usize) -> String {
        if matches!(name, "$cell" | "$pull" | "$start") {
            return self.cell_call(name, &args[0], ret);
        }
        if let Some(symbol) = name.strip_prefix("$extern$") {
            return self.foreign_call(symbol, args, ret);
        }
        if crate::numeric::builtin(name) {
            return self.numeric(name, args, ret);
        }
        if let Some(worker) = name.strip_prefix("$par$") {
            self.parallel(worker, args);
            return String::new();
        }
        if let Some(n) = name.strip_prefix("$indirect$") {
            return self.indirect(n.parse().unwrap(), args, ret);
        }
        if let Some(v) = self.special(name, args, ret) {
            return v;
        }
        if name == "len" && matches!(self.v(&args[0].value).ty, Ty::Array(_) | Ty::Str) {
            if let Kind::Load(i) = self.v(&args[0].value).kind {
                let data = self.temp(format!("load %slice, ptr %v{i}"));
                return self.temp(format!("extractvalue %slice {data}, 1"));
            }
        }
        let mut vals = vec![];
        let mut typed = vec![];
        // A direct string load can borrow through a non-consuming call
        // when no subsequent evaluation can mutate the source. The checker
        // separately rejects overlap with an inout argument of this call.
        let borrow_string = |i: usize| {
            !self.types.contains_key(name)
                && self.v(&args[i].value).ty == Ty::Str
                && matches!(self.v(&args[i].value).kind, Kind::Load(_))
                && args[i + 1..].iter().all(|a| {
                    matches!(
                        self.v(&a.value).kind,
                        Kind::Load(_)
                            | Kind::Int(_)
                            | Kind::Ssa(_)
                            | Kind::Argument(_)
                            | Kind::Str(_)
                    )
                })
        };
        let borrowed: Vec<_> = (0..args.len()).map(borrow_string).collect();
        for (i, arg) in args.iter().enumerate() {
            if matches!(self.v(&arg.value).ty, Ty::Array(_)) && name != "len" {
                let desc = self.expr(&arg.value);
                let ptr = self.temp(format!("extractvalue %slice {desc}, 0"));
                let n = self.temp(format!("extractvalue %slice {desc}, 1"));
                typed.push(format!("ptr {ptr}, i64 {n}"));
                vals.push(desc);
                continue;
            }
            let (ty, val) = if arg.exclusive {
                ("ptr".into(), self.place(&arg.value))
            } else if borrowed[i] {
                let p = self.place(&arg.value);
                ("%slice".into(), self.temp(format!("load %slice, ptr {p}")))
            } else {
                (self.ty(&self.v(&arg.value).ty), self.expr(&arg.value))
            };
            typed.push(format!("{ty} {val}"));
            vals.push(val);
        }
        // Keep the innermost user assertion site through a runtime unwind.
        // Evaluate the arguments first, so a nested failure keeps its own location.
        let site = self.qa.and_then(|loader| {
            let module = name
                .strip_prefix('m')
                .and_then(|n| n.split_once('$'))
                .and_then(|(i, _)| i.parse::<usize>().ok())
                .and_then(|i| loader.sources.get(i))
                .and_then(|s| s.path.to_str());
            if (matches!(name, "assert" | "fail")
                || matches!(
                    module,
                    Some(
                        "std.qa"
                            | "std.prop"
                            | "std.model"
                            | "std.service"
                            | "std.contract"
                            | "std.load"
                            | "std.ui"
                            | "std.visual"
                            | "std.dbtest"
                    )
                ))
                && loader.user_code(at)
            {
                Some(loader.loc(at).0)
            } else {
                None
            }
        });
        let prior = site.map(|location| {
            let value = self.literal(location.as_bytes());
            let prior = self.temp("load %slice, ptr @qa.site".into());
            self.emit(format!("store %slice {value}, ptr @qa.site"));
            prior
        });
        let result = self.invoke(name, args, ret, &typed, &vals);
        if let Some(prior) = prior {
            self.emit(format!("store %slice {prior}, ptr @qa.site"));
        }
        if !self.types.contains_key(name) {
            for (i, (arg, v)) in args.iter().zip(&vals).enumerate() {
                if !borrowed[i] && !arg.exclusive && !arg.consumes && !self.borrowed(arg.value) {
                    self.adjust(&self.v(&arg.value).ty, v, false);
                }
            }
        }
        result
    }
    fn invoke(
        &mut self,
        name: &str,
        args: &[Arg],
        ret: &Ty,
        typed: &[String],
        vals: &[String],
    ) -> String {
        let ts = typed.join(", ");
        let t = self.ty(ret);
        if matches!(
            name,
            "read_all" | "write" | "close" | "open_read" | "read_file$stream"
        ) {
            self.emit("call void @rt.flush()".into());
        }
        if let Some(worker) = name.strip_prefix("$serve$") {
            return self.temp(format!("call i64 @sda_pool(ptr @task.{worker}, {ts})"));
        }
        match name {
            "os_listen_shared" => {
                return self.temp(format!("call i64 @rt.socket({ts}, i1 true, i1 true)"))
            }
            "os_close" if self.reactor => return self.temp(format!("call i64 @sda_close({ts})")),
            "extend_bytes" => self.emit(format!("call void @rt.extend({ts})")),
            "byte_string" => return self.temp(format!("call %slice @rt.byte_string({ts})")),
            "flush" => self.emit("call void @rt.flush()".into()),
            "to_str" => {
                let kind = &self.v(&args[0].value).ty;
                let v = &vals[0];
                if *kind == Ty::Bool {
                    let yes = self.literal(b"true");
                    let no = self.literal(b"false");
                    return self.temp(format!("select i1 {v}, %slice {yes}, %slice {no}"));
                }
                if kind.float() {
                    let x = self.cast(kind, &Ty::Float, v);
                    return self.temp(format!("call %slice @rt.str.float(double {x})"));
                }
                let x = self.cast(kind, &Ty::Int, v);
                return self.temp(format!(
                    "call %slice @rt.str.int(i64 {x}, i1 {})",
                    kind.signed()
                ));
            }
            "print" | "println" => {
                for (i, a) in args.iter().enumerate() {
                    if i != 0 {
                        let space = self.literal(b" ");
                        self.output(&space);
                    }
                    let v = &vals[i];
                    match self.v(&a.value).ty {
                        ref kind if kind.integer() => {
                            let v = self.cast(kind, &Ty::Int, v);
                            let print = if kind.signed() { "int" } else { "uint" };
                            self.emit(format!("call void @rt.print.{print}(i64 {v})"));
                        }
                        ref kind if kind.float() => {
                            let v = self.cast(kind, &Ty::Float, v);
                            self.emit(format!("call void @rt.print.float(double {v})"));
                        }
                        Ty::Str => self.output(v),
                        Ty::Bool => {
                            let yes = self.literal(b"true");
                            let no = self.literal(b"false");
                            let s = self.temp(format!("select i1 {v}, %slice {yes}, %slice {no}"));
                            self.output(&s);
                        }
                        _ => unreachable!(),
                    }
                }
                if name == "println" {
                    self.emit("call void @rt.line_end()".into());
                }
            }
            "len" if matches!(self.v(&args[0].value).ty, Ty::Named(_)) => {
                return self.temp(format!("extractvalue {ts}, 0, 1"))
            }
            "len" => return self.temp(format!("extractvalue {ts}, 1")),
            "hash" if self.v(&args[0].value).ty != Ty::Str => {
                let n = self.cast(&self.v(&args[0].value).ty, &Ty::Int, &vals[0]);
                return self.temp(format!("call i64 @rt.mix(i64 {n})"));
            }
            "worker_count" => return self.workers.to_string(),
            "qa_arg" => {
                return if self.qa.is_some() {
                    self.temp(format!("call %slice @qa.arg({ts})"))
                } else {
                    "zeroinitializer".into()
                }
            }
            "qa_next" => {
                return if self.qa.is_some() {
                    self.temp("atomicrmw add ptr @qa.ordinal, i64 1 monotonic".into())
                } else {
                    "0".into()
                }
            }
            "qa_record" => {
                if self.qa.is_some() {
                    self.emit(format!("call void @qa.record({ts})"));
                }
            }
            "os_sleep" | "os_exit" => self.emit(format!("call void @rt.{name}({ts})")),
            "os_crypto" | "os_ct_eq" | "os_transport" | "os_mmap" | "os_platform" | "os_run"
            | "os_run_clean" | "os_run_service" | "os_entries" | "os_getenv" | "os_cwd"
            | "os_store" | "os_sync" | "os_store_sync" | "os_stat" | "os_mkdir" | "os_remove"
            | "os_rename" | "os_clock" | "os_socket" | "os_port" | "os_accept" | "os_send"
            | "os_close" => return self.temp(format!("call {t} @rt.{name}({ts})")),
            "try_float" => {
                let Ty::Named(n) = ret else { unreachable!() };
                let value = self.temp(format!("call double @rt.try_float({ts})"));
                let valid = self.temp(format!("fcmp ord double {value}, {value}"));
                let some = self.pack(self.types[n], 1, &value);
                return self.temp(format!(
                    "select i1 {valid}, {t} {some}, {t} zeroinitializer"
                ));
            }
            "read_chunk" | "read_at" | "file_size" | "hash" | "compare" | "find_from"
            | "load_le64" | "find_byte" | "find_pairs" | "find_ranges" => {
                return self.temp(format!("call {t} @rt.{name}({ts})"))
            }
            _ if Ty::named(name).integer() || Ty::named(name).float() => {
                return self.cast(&self.v(&args[0].value).ty, ret, &vals[0])
            }
            "sqrt" => return self.temp(format!("call {t} @llvm.sqrt.f{}({ts})", ret.bits())),
            "arg_count" => return self.temp("load i64, ptr @rt.argc".into()),
            "arg" | "read_all" => return self.temp(format!("call %slice @rt.{name}({ts})")),
            "read_file$stream" => {
                self.events.push((
                    self.v(&args[0].value).at,
                    "fused file input, positioned reads for large regular files".into(),
                ));
                return self.temp(format!("call %slice @rt.stream({ts})"));
            }
            "open_read" => return self.temp(format!("call i64 @rt.open({ts})")),
            "close" => {
                let fd = self.temp(format!("call i32 @rt.fd({ts})"));
                let status = self.temp(format!("call i32 @rt.close(i32 {fd})"));
                let ok = self.temp(format!("icmp eq i32 {status}, 0"));
                self.require(&ok, "close failed");
            }
            "write" => self.emit(format!("call void @rt.write({ts})")),
            "fail" => self.emit(format!("call void @rt.die({ts})")),
            "assert" => self.require(&vals[0], "assertion failed"),
            _ if name.starts_with("$box$") => {
                let ty = self.ty(&self.v(&args[0].value).ty);
                let p = self.allocate(&ty);
                self.emit(format!("store {}, ptr {p}", typed[0]));
                return p;
            }
            _ if self.types.contains_key(name) => {
                let mut result = "poison".to_owned();
                for (i, value) in typed.iter().enumerate() {
                    result = self.temp(format!("insertvalue {t} {result}, {value}, {i}"));
                }
                return result;
            }
            _ => {
                let inst = format!("call {t} @sd.{name}({ts})");
                if ret == &Ty::Void {
                    self.emit(inst)
                } else {
                    return self.temp(inst);
                }
            }
        }
        String::new()
    }
}
