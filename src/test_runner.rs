//! Compile once. Each invocation gets a fresh ledger and isolated output,
//! even when a test writes arbitrary bytes or aborts outside the runtime.
use std::{fmt::Write, path::Path, process::Command, time::Instant};

#[derive(Clone, Copy)]
pub enum Mode<'a> {
    Bench(usize),
    Qa {
        int_main: bool,
        loader: &'a crate::Loader,
    },
}

pub fn dispatch(tests: &[&str], mode: Option<Mode>) -> String {
    let qa = matches!(mode, Some(Mode::Qa { .. }));
    let mut ir = String::from(
        r#"
declare i32 @atoi(ptr)
define i32 @main(i32 %argc, ptr %argv) {
  %enough = icmp sge i32 %argc, $COUNT
  br i1 %enough, label %dispatch, label %invalid
invalid:
  ret i32 3
dispatch:
  %slot = getelementptr ptr, ptr %argv, i64 1
  %arg = load ptr, ptr %slot
  %index = call i32 @atoi(ptr %arg)
  $CONFIG
  %frame = alloca %frame, align 16
  %root = alloca %ledger, align 16
  store %ledger zeroinitializer, ptr %root
  %saved = call ptr @rt.enter(ptr %frame, ptr %root)
  %status = call i32 @_setjmp(ptr %frame) returns_twice
  %normal = icmp eq i32 %status, 0
  br i1 %normal, label %start, label %failure
failure:
  $FINISH
  call void @rt.leave(ptr %saved, i1 true)
  ret i32 1
success:
  call void @rt.flush()
  $FINISH
  call void @rt.leave(ptr %saved, i1 false)
  ret i32 0
start:
  switch i32 %index, label %failure [
"#,
    );
    ir = ir.replace("$COUNT", if qa { "4" } else { "2" });
    ir = ir.replace(
        "$CONFIG",
        if qa {
            "store ptr %argv, ptr @qa.argv"
        } else {
            ""
        },
    );
    ir = ir.replace("$FINISH", if qa { "call void @qa.finish()" } else { "" });
    for i in 0..tests.len() {
        writeln!(ir, "    i32 {i}, label %test{i}").unwrap();
    }
    ir += "  ]\n";
    for (i, name) in tests.iter().enumerate() {
        if *name == "main" && matches!(mode, Some(Mode::Qa { int_main: true, .. })) {
            writeln!(ir, "test{i}:\n  %code = call i64 @sd.main()\n  %ok = icmp eq i64 %code, 0\n  br i1 %ok, label %success, label %failure").unwrap();
            continue;
        }
        if let Some(Mode::Bench(n)) = mode {
            // One warmup and one isolated process per benchmark. Keep the
            // timer inside the executable and write samples after the loop.
            writeln!(
                ir,
                r#"test{i}:
  %samples{i} = alloca i64, i32 {n}, align 8
  call void @sd.{name}()
  br label %measure{i}
measure{i}:
  %k{i} = phi i32 [0, %test{i}], [%next{i}, %measure{i}]
  %a{i} = call i64 @rt.os_clock(i1 true)
  call void @sd.{name}()
  %b{i} = call i64 @rt.os_clock(i1 true)
  %elapsed{i} = sub i64 %b{i}, %a{i}
  %dest{i} = getelementptr i64, ptr %samples{i}, i32 %k{i}
  store i64 %elapsed{i}, ptr %dest{i}
  %next{i} = add i32 %k{i}, 1
  %done{i} = icmp eq i32 %next{i}, {n}
  br i1 %done{i}, label %report{i}, label %measure{i}
report{i}:
  %ptr{i} = insertvalue %slice zeroinitializer, ptr %samples{i}, 0
  %out{i} = insertvalue %slice %ptr{i}, i64 {}, 1
  call void @rt.write(i64 2, %slice %out{i})
  br label %success"#,
                n * 8
            )
            .unwrap();
            continue;
        }
        writeln!(
            ir,
            "test{i}:\n  call void @sd.{name}()\n  br label %success"
        )
        .unwrap();
    }
    ir += "}\n";
    if qa {
        ir += include_str!("qa.ll");
    }
    ir
}

fn failure(stderr: &[u8]) -> Option<(&[u8], &[u8])> {
    let (body, trailer) = stderr.split_last_chunk::<8>()?;
    let length = usize::from_ne_bytes(*trailer);
    Some(body.split_at(body.len().checked_sub(length)?))
}

pub fn run(exe: &Path, tests: &[&str], json: bool, rounds: Option<usize>) -> Result<i32, String> {
    if let Some(rounds) = rounds {
        return benchmark(exe, tests, json, rounds);
    }
    use crate::report::quote;
    let mut results = Vec::new();
    let mut failed = 0;
    for (i, name) in tests.iter().enumerate() {
        if !json {
            println!("running {name}");
        }
        let start = Instant::now();
        let output = Command::new(exe)
            .arg(i.to_string())
            .output()
            .map_err(|e| e.to_string())?;
        let duration = start.elapsed().as_nanos();
        let ok = output.status.success();
        let mut error = "null".to_owned();
        if !json {
            print!("{}", String::from_utf8_lossy(&output.stdout));
        }
        let message = String::from_utf8_lossy(&output.stderr);
        if !ok {
            failed += 1;
            let message = if output.status.code() == Some(1) {
                if let Some((noise, err)) = failure(&output.stderr) {
                    if !json {
                        eprint!("{}", String::from_utf8_lossy(noise));
                    }
                    String::from_utf8_lossy(err).into_owned()
                } else {
                    message.to_string()
                }
            } else {
                format!("{} {message}", output.status)
            };
            error = quote(&message);
            if !json {
                eprintln!("{name}: {message}");
            }
        } else if !json {
            eprint!("{message}");
        }
        results.push(format!(
            r#"{{"name":{},"ok":{ok},"duration_ns":{duration},"error":{error}}}"#,
            quote(name)
        ));
    }
    let passed = tests.len() - failed;
    if json {
        println!(
            r#"{{"tests":[{}],"passed":{passed},"failed":{failed}}}"#,
            results.join(",")
        );
    } else {
        println!("{passed} passed, {failed} failed");
    }
    Ok(i32::from(failed != 0))
}

fn benchmark(exe: &Path, names: &[&str], json: bool, rounds: usize) -> Result<i32, String> {
    use crate::report::quote;
    let mut rows = Vec::new();
    let mut failed = 0;
    for (i, name) in names.iter().enumerate() {
        let output = Command::new(exe)
            .arg(i.to_string())
            .stdout(std::process::Stdio::null())
            .output()
            .map_err(|e| e.to_string())?;
        let tail = output.stderr.len().checked_sub(8 * rounds);
        if !output.status.success() || tail.is_none() {
            failed += 1;
            let msg = failure(&output.stderr)
                .map(|(_, msg)| msg)
                .unwrap_or(&output.stderr);
            let message = format!("{} {}", output.status, String::from_utf8_lossy(msg));
            if !json {
                eprintln!("{name}: {message}");
            }
            rows.push(format!(
                r#"{{"name":{},"ok":false,"error":{}}}"#,
                quote(name),
                quote(&message)
            ));
            continue;
        }
        let mut ns = output.stderr[tail.unwrap()..]
            .chunks_exact(8)
            .map(|s| u64::from_ne_bytes(s.try_into().unwrap()))
            .collect::<Vec<_>>();
        ns.sort_unstable();
        let median = (ns[(rounds - 1) / 2] as f64 + ns[rounds / 2] as f64) / 2.;
        let min = ns[0];
        let p95 = ns[(95 * rounds).div_ceil(100) - 1];
        let rate = if median > 0. { 1e9 / median } else { 0. };
        if !json {
            println!("{name}  {rounds} rounds  median {median} ns  min {min} ns  p95 {p95} ns  {rate:.2} ops/s");
        }
        rows.push(format!(r#"{{"name":{},"ok":true,"rounds":{rounds},"median_ns":{median},"min_ns":{min},"p95_ns":{p95},"ops_per_sec":{rate}}}"#,quote(name)));
    }
    if json {
        println!(
            r#"{{"benchmarks":[{}],"rounds":{rounds},"failed":{failed}}}"#,
            rows.join(",")
        );
    }
    Ok(i32::from(failed != 0))
}
