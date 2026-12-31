//! LLVM switch-resume coroutines. A child writes its typed result into the
//! suspended parent's frame. Spawned children only own values, never out slots.
use super::*;
use crate::syntax::CallMode;
pub const OBJECT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/reactor.o"));
pub(super) const DECLS: &str = r#"
declare token @llvm.coro.id(i32, ptr, ptr, ptr)
declare i64 @llvm.coro.size.i64()
declare ptr @llvm.coro.begin(token, ptr)
declare i8 @llvm.coro.suspend(token, i1)
declare i1 @llvm.coro.end(ptr, i1, token)
declare void @llvm.coro.resume(ptr)
declare ptr @sda_create(i64, ptr, i32)
declare void @sda_schedule(ptr)
declare void @sda_run()
declare void @sda_finish(ptr)
declare void @sda_join(ptr, i32)
declare void @sda_io(ptr, i32, i64, ptr, i64, i64)
declare i64 @sda_result(ptr)
declare ptr @sda_buffer(ptr)
declare i64 @sda_close(i64)
declare i64 @sda_pool(ptr, i64, i64, i64, i64)
define void @sda_resume(ptr %frame) {
  call void @llvm.coro.resume(ptr %frame)
  ret void
}
"#;
impl Emitter<'_> {
    pub(super) fn entry(&self, f: &Function) -> String {
        let t = self.ty(&f.ret);
        let (out, ret) = if f.ret == Ty::Void {
            (String::new(), "ret void".into())
        } else {
            (
                format!("%result = alloca {t}"),
                format!("%r = load {t}, ptr %result\n  ret {t} %r"),
            )
        };
        let slot = if f.ret == Ty::Void { "null" } else { "%result" };
        format!(
            r#"
define internal {t} @sd.{0}() {{
  {out}
  call void @task.{0}(ptr null, ptr {slot}, i32 0)
  call void @sda_run()
  {ret}
}}
"#,
            f.name
        )
    }
    pub(super) fn coroutine(&self, name: &str, params: &str) -> String {
        // Keep all static allocas in the entry block. CoroSplit relocates
        // those that cross a suspension, including mutable locals and results.
        format!(
            r#"
define internal void @task.{name}({params}) presplitcoroutine {{
entry:
{}  %cid = call token @llvm.coro.id(i32 16, ptr null, ptr null, ptr null)
  %size = call i64 @llvm.coro.size.i64()
  %memory = call ptr @sda_create(i64 %size, ptr %parent, i32 %spawn)
  %frame = call ptr @llvm.coro.begin(token %cid, ptr %memory)
  call void @sda_schedule(ptr %frame)
{}complete:
  call void @sda_finish(ptr %frame)
  br label %suspended
suspended:
  call i1 @llvm.coro.end(ptr %frame, i1 false, token none)
  ret void
destroy:
  unreachable
}}
"#,
            self.storage, self.code
        )
    }
    pub(super) fn exit(&mut self, ret: &str) {
        if !self.asynchronous {
            self.emit(format!("ret {ret}"));
            return;
        }
        if ret != "void" {
            self.emit(format!("store {ret}, ptr %out"));
        }
        self.jump("complete");
    }
    pub(super) fn suspend(&mut self) {
        let status = self.temp("call i8 @llvm.coro.suspend(token none, i1 false)".into());
        let next = self.fresh();
        // Cancellation is cooperative. Only the normal resume edge runs
        // destructors. The scheduler never calls coro.destroy on a live frame.
        self.emit(format!(
            "switch i8 {status}, label %suspended [i8 0, label %{next} i8 1, label %destroy]"
        ));
        self.label(&next);
    }
    pub(super) fn task_call(
        &mut self,
        name: &str,
        args: &[Arg],
        ret: &Ty,
        mode: CallMode,
    ) -> String {
        if matches!(name, "async_join" | "cancel_children") {
            self.emit(format!(
                "call void @sda_join(ptr %frame, i32 {})",
                i32::from(name == "cancel_children")
            ));
            self.suspend();
            return String::new();
        }
        let vals: Vec<_> = args.iter().map(|a| self.expr(&a.value)).collect();
        if let Some(op) = name.strip_prefix("os_async_").filter(|op| {
            matches!(
                *op,
                "sleep" | "accept" | "wait_read" | "wait_write" | "read" | "write" | "connect"
            )
        }) {
            let mut data = "null".to_string();
            let mut size = "0".to_string();
            let (code, fd) = match op {
                "sleep" => (0, "-1"),
                "accept" => (1, vals[0].as_str()),
                "wait_read" => (5, vals[0].as_str()),
                "wait_write" => (6, vals[0].as_str()),
                "read" => {
                    size = vals[1].clone();
                    (2, vals[0].as_str())
                }
                "write" | "connect" => {
                    let val = &vals[usize::from(op == "write")];
                    data = self.temp(format!("extractvalue %slice {val}, 0"));
                    size = self.temp(format!("extractvalue %slice {val}, 1"));
                    if op == "write" {
                        (3, vals[0].as_str())
                    } else {
                        (4, vals[1].as_str())
                    }
                }
                _ => unreachable!(),
            };
            let ms = vals.last().unwrap();
            self.emit(format!("call void @sda_io(ptr %frame, i32 {code}, i64 {fd}, ptr {data}, i64 {size}, i64 {ms})"));
            self.suspend();
            for (a, v) in args.iter().zip(&vals) {
                self.adjust(&self.v(&a.value).ty, v, false);
            }
            let n = self.temp("call i64 @sda_result(ptr %frame)".into());
            if op != "read" {
                return n;
            }
            let ok = self.temp(format!("icmp sge i64 {n}, 0"));
            let (good, bad, done) = (self.fresh(), self.fresh(), self.fresh());
            self.branch(&ok, &good, &bad);
            self.label(&good);
            let p = self.temp("call ptr @sda_buffer(ptr %frame)".into());
            let result = self.temp(format!(
                "call %slice @rt.owned(ptr {p}, i64 {n}, i64 {size}, i1 false)"
            ));
            self.jump(&done);
            self.label(&bad);
            self.jump(&done);
            self.label(&done);
            return self.temp(format!(
                "phi %slice [ {result}, %{good} ], [ zeroinitializer, %{bad} ]"
            ));
        }
        let ty = self.ty(ret);
        let result = if *ret == Ty::Void {
            "null".to_string()
        } else {
            let slot = format!("%{}", self.fresh());
            writeln!(self.storage, "  {slot} = alloca {ty}").unwrap();
            slot
        };
        let spawn = mode == CallMode::Spawn;
        let mut params = format!("ptr %frame, ptr {result}, i32 {}", i32::from(spawn));
        for (a, v) in args.iter().zip(vals) {
            write!(params, ", {} {v}", self.ty(&self.v(&a.value).ty)).unwrap();
        }
        self.emit(format!("call void @task.{name}({params})"));
        if !spawn {
            self.suspend();
        }
        if *ret == Ty::Void {
            String::new()
        } else {
            self.temp(format!("load {ty}, ptr {result}"))
        }
    }
}
