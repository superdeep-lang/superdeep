//! Treat the compiler and its generated executables as separate processes.
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
};
const COMPILER: &str = env!("CARGO_BIN_EXE_deep");
static ID: AtomicUsize = AtomicUsize::new(0);
struct Project(PathBuf);
impl Project {
    fn new(source: &str) -> Self {
        let p = env::temp_dir().join(format!(
            "sdeep-tests-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::SeqCst)
        ));
        fs::create_dir(&p).unwrap();
        fs::write(p.join("main.sd"), source).unwrap();
        Self(p)
    }
    fn compile(&self, action: &str, flags: &[&str]) -> Output {
        Command::new(COMPILER)
            .current_dir(&self.0)
            .arg(action)
            .arg("main.sd")
            .args(flags)
            .output()
            .unwrap()
    }
    fn run(&self, release: bool) -> Output {
        self.compile("run", if release { &["--release"] } else { &[] })
    }
}
impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}
fn ok(out: Output) -> String {
    assert!(out.status.success(), "{}", stderr(&out));
    String::from_utf8(out.stdout).unwrap()
}
fn check_both(source: &str, expected: &str) {
    let p = Project::new(source);
    for release in [false, true] {
        assert_eq!(ok(p.run(release)), expected)
    }
}
fn example(name: &str, args: &[&str], input: &[u8]) -> Output {
    let mut p = Command::new(COMPILER)
        .args(["run", name, "--release", "--"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    p.stdin.take().unwrap().write_all(input).unwrap();
    p.wait_with_output().unwrap()
}

#[test]
fn cli_alias_and_source_conventions() {
    let project = Project::new("import helper fn main(){println(helper.answer())}");
    fs::write(
        project.0.join("helper.sd"),
        "pub fn answer()->int{return 42}",
    )
    .unwrap();
    for command in [COMPILER, env!("CARGO_BIN_EXE_superdeep")] {
        let invoke = |args: &[&str]| {
            ok(Command::new(command)
                .current_dir(&project.0)
                .args(args)
                .output()
                .unwrap())
        };
        assert_eq!(
            invoke(&["--version"]),
            format!("deep {}\n", env!("CARGO_PKG_VERSION"))
        );
        let help = invoke(&["--help"]);
        assert!(help.contains("Superdeep") && help.contains("deep sdir FILE.sd"));
        assert!(help.contains("deep (alias: superdeep)") && !help.contains("sdeep "));
        assert!(invoke(&["sdir", "main.sd"]).contains("fn main -> void"));
        assert_eq!(invoke(&["run", "main.sd"]), "42\n");
        invoke(&["ir", "main.sd"]);
        let ir = fs::read_to_string(project.0.join("main.ll")).unwrap();
        assert!(ir.contains("define internal void @sd.main()"));
    }
    let invalid = Project::new(r#"import "helper.txt" fn main(){}"#).compile("check", &[]);
    assert!(!invalid.status.success());
    assert!(stderr(&invalid).contains("expected a relative .sd import"));
}

#[test]
fn branches_short_circuit_and_mutual_recursion() {
    check_both(
        r#"
        fn even(n:int) -> bool { if n == 0 { return true } return odd(n-1) }
        fn odd(n:int) -> bool { if n == 0 { return false } return even(n-1) }
        fn touch(inout x:int) -> bool { x += 1 return true }
        fn main() {
            var calls=0
            assert(true or touch(inout calls))
            assert(not (false and touch(inout calls)))
            assert(calls == 0 and touch(inout calls))
            if even(16) and not even(7) { println(calls, odd(11)) }
        }
    "#,
        "1 true\n",
    );
}

#[test]
fn arithmetic_precedence_and_numbers() {
    check_both(r#"
        fn main() {
            println(1 + 2 * 3, (1 + 2) * 3, -7 / 2, -7 % 2)
            println(5 & 3, 2 | 1, 7 ^ 3, ~0, 1 << 10, -4 >> 1)
            println(9223372036854775807 + 1, 1.25e2 / 2.0, int(-4.75), 2.0 * float(4))
            println(parse_int("-9223372036854775808"), parse_int("+9223372036854775807"))
            assert(int(true) == 1 && false || sqrt(4.0) == 2.0)
        }
    "#,"7 9 -3 -1\n1 3 4 -1 1024 -2\n-9223372036854775808 62.5 -4 8\n-9223372036854775808 9223372036854775807\n");
}

#[test]
fn nested_structs_enums_and_scoped_arrays() {
    check_both(
        r#"
        enum Color { Black, Red }
        struct Point { x: int, y: int }
        struct Entry { p: Point, c: Color, name: str }
        fn bump(inout xs: [Entry]) {
            for i in 0..len(xs) {
                xs[i].p.x += i
                xs[i].c = Color.Red
            }
        }
        fn main() {
            let first = Entry(Point(1,2), Color.Black, "origin")
            var rows = buffer(3, first)
            bump(inout rows)
            let last = rows[2]
            assert(first.c == Color.Black)
            assert(rows[1].c == Color.Red)
            println(last.name, last.p.x, first.p.x)
            var flags = [false, true, false]
            flags[2] = flags[1]
            println(flags[2])
        }
    "#,
        "origin 3 1\ntrue\n",
    );
}

#[test]
fn cleanup_on_every_control_edge() {
    check_both(
        r#"
        fn pick(n:int) -> str {
            for i in 0..n {
                let xs=buffer(n,"yes" + "!")
                var stack=buffer(2,0)
                assert(stack[0]==0)
                stack[0]=99
                if i<2 {continue}
                if i==3 {return xs[i]}
            }
            return "no"
        }
        fn main(){
            var sum=0
            for i in 0..5 {
                var j=0
                while true {
                    let a=buffer(600,i)
                    j+=1
                    if j==1 {continue}
                    if j==4 {break}
                    sum+=a[j]
                }
            }
            for n in 9..1 { fail("unreachable") }
            println(sum,pick(6),pick(2))
        }
    "#,
        "20 yes! no\n",
    );
}

#[test]
fn byte_strings_preserve_nuls_utf8_and_subslices() {
    check_both(
        r#"
        fn main(){
            let s = "a\0b" + "東京"
            assert(s[1]==0 and s[2]=='b')
            assert(s[3..len(s)]=="東京")
            assert(not starts_with("a","ab"))
            println(len(s),find(s,"b"),find(s,"z"),find(s,""))
            write(1,s[0..3])
        }
    "#,
        "9 2 -1 0\na\0b",
    );
}

#[test]
fn compile_errors_have_locations() {
    for (body, needle) in [
        ("let a = 1 a = 4", "immutable"),
        ("let a = 1 + true", "expected int"),
        ("if 3 {}", "expected bool"),
        ("var a = [1,true]", "expected int"),
        ("let a = b", "unknown variable"),
        ("let a = missing(1)", "unknown function"),
        ("let v = 1 let v = 3", "already in scope"),
        ("let x = [2] let y=x", "cannot be copied"),
        ("let a = []", "empty buffer"),
        ("let a = 999999999999999999999", "out of range"),
        ("var b = \"a\" b[0] = 2", "writable"),
        ("continue", "outside a loop"),
        ("return 1", "void function"),
        ("println(\"bad\\z\")", "invalid escape"),
        ("return; println(0)", "unreachable"),
        ("let q = 1 @ 3", "unexpected character"),
        ("let s = 'é'", "one byte"),
    ] {
        let p = Project::new(&format!("fn main() {{\n  {body}\n}}"));
        let o = p.compile("check", &[]);
        assert_eq!(o.status.code(), Some(1), "{body}");
        let msg = stderr(&o);
        assert!(
            msg.contains("main.sd:2:") && msg.contains('^') && msg.contains(needle),
            "{msg}"
        );
    }
}

#[test]
fn no_escaping_buffers_or_conflicting_borrows() {
    for (source, needle) in [
        (
            "fn f()->[int]{let a=[0] return a} fn main(){}",
            "cannot escape",
        ),
        ("struct S { a:[int] } fn main(){}", "cannot be stored"),
        ("struct A { b:B } struct B { a:A } fn main(){}", "recursive"),
        (
            "fn f(x:int)->int{if x>0{return 1}} fn main(){}",
            "every path",
        ),
        (
            "fn f(inout a:int,b:int){} fn main(){var a=1 f(inout a,a+1)}",
            "overlaps",
        ),
        (
            "fn f(inout a:int,inout b:int){} fn main(){var a=1 f(inout a,inout a)}",
            "overlaps",
        ),
        (
            "fn f(inout a:[int],b:[int]){} fn main(){var a=[1] f(inout a,a)}",
            "overlaps",
        ),
        ("fn f(inout a:int){} fn main(){var a=3 f(a)}", "inout mode"),
        ("fn f(a:[int]){a[0]=7} fn main(){}", "immutable"),
        ("fn main(x:int){}", "takes no parameters"),
        ("fn f() {}", "needs fn main"),
    ] {
        let o = Project::new(source).compile("check", &[]);
        assert_eq!(o.status.code(), Some(1));
        assert!(stderr(&o).contains(needle), "{}", stderr(&o));
    }
}

#[test]
fn dynamic_checks_survive_optimization() {
    for (body, needle) in [
        ("let xs = [1,2] println(xs[-1])", "index out of bounds"),
        ("var a=buffer(0,0) a[0]=1", "index out of bounds"),
        ("let b=buffer(-1,0)", "allocation size"),
        ("println(1 / 0)", "division"),
        ("println(-9223372036854775808 % -1)", "overflow"),
        ("println(3 << 64)", "shift"),
        ("println(int(1.0/0.0))", "float outside"),
        ("println(\"ok\"[1..0])", "slice"),
        (
            "println(parse_int(\"9223372036854775808\"))",
            "integer out of range",
        ),
        ("println(arg(0))", "argument index"),
        (
            "var s=\"ab\" for i in 0..len(s){s=\"\" print(s[i])}",
            "index out of bounds",
        ),
        (
            "let a=[1,2] for i in -1..len(a){print(a[i])}",
            "index out of bounds",
        ),
        (
            "var n=1 let a=buffer(n,0) n=2 for i in 0..n {print(a[i])}",
            "index out of bounds",
        ),
    ] {
        let p = Project::new(&format!("fn main(){{{body}}}"));
        let o = p.run(true);
        assert_eq!(o.status.code(), Some(1), "{body}");
        assert!(stderr(&o).contains(needle), "{body}: {}", stderr(&o));
    }
}

#[test]
fn check_proofs_and_native_artifacts() {
    let p = Project::new(
        "fn main()->int { var xs=[1,2,3] for i in 0..len(xs){xs[i]+=i} println(xs[2]) return 7 }",
    );
    let report = ok(p.compile("explain", &[]));
    assert!(report.contains("on stack") && report.contains("check omitted"));
    ok(p.compile("ir", &[]));
    let ir = fs::read_to_string(p.0.join("main.ll")).unwrap();
    assert!(ir.contains("target triple") && ir.contains("target datalayout"));
    ok(p.compile("asm", &[]));
    assert!(fs::metadata(p.0.join("main.s")).unwrap().len() > 0);
    ok(p.compile("build", &["--release", "-o", "program"]));
    fs::remove_file(p.0.join("main.sd")).unwrap();
    let out = Command::new(p.0.join("program")).output().unwrap();
    assert_eq!(out.status.code(), Some(7));
    assert_eq!(out.stdout, b"5\n");
}

#[test]
fn imported_diagnostics_and_source_protection() {
    let p = Project::new("import \"lib.sd\" import \"lib.sd\" fn main(){println(lib.value())}");
    let path = p.0.join("lib.sd");
    fs::write(&path, "pub fn value()->int { return false }").unwrap();
    let bad = p.compile("check", &[]);
    assert!(stderr(&bad).contains("lib.sd:1:"));
    fs::write(&path, "pub fn value()->int { return 81 }").unwrap();
    let bad = p.compile("ir", &["-o", "lib.sd"]);
    assert!(stderr(&bad).contains("overwrite"));
    assert_eq!(ok(p.run(false)), "81\n");
}

#[test]
fn calculator_reads_arguments_and_pipes() {
    assert_eq!(
        ok(example(
            "examples/calc/main.sd",
            &["2 * (3 + 9) - 4 / -2"],
            b""
        )),
        "26\n"
    );
    assert_eq!(
        ok(example("examples/calc/main.sd", &[], b"22 % 4 + 4 * -3\n")),
        "-10\n"
    );
    let bad = example("examples/calc/main.sd", &["(2 + 3"], b"");
    assert!(stderr(&bad).contains("closing parenthesis"))
}

#[test]
fn sort_matches_reference_on_repeated_and_mixed_values() {
    let mut xs: Vec<i64> = (0..600).map(|i| ((i * 167 + 33) * i % 139) - 68).collect();
    xs.extend([i64::MIN, 0, i64::MAX]);
    let strings: Vec<_> = xs.iter().map(i64::to_string).collect();
    let args: Vec<_> = strings.iter().map(String::as_str).collect();
    let result = ok(example("examples/sort.sd", &args, b""));
    xs.sort();
    assert_eq!(
        result
            .lines()
            .map(|s| s.parse::<i64>().unwrap())
            .collect::<Vec<_>>(),
        xs
    );
}

#[test]
fn real_files_pipes_and_failure_status() {
    let data = b"one\ttwo\nthree  \r\n".repeat(2000);
    let pipe = ok(example("examples/words.sd", &[], &data));
    assert_eq!(pipe, format!("4000 6000 {}\n", data.len()));
    let p = Project::new("");
    let path = p.0.join(Path::new("input file.txt"));
    fs::write(&path, &data).unwrap();
    let name = path.to_str().unwrap();
    assert_eq!(
        ok(example("examples/words.sd", &[name], b"")),
        format!("{} {name}\n", pipe.trim())
    );
    let missing = example("examples/words.sd", &["missing-file-sdeep-test"], b"");
    assert!(!missing.status.success() && stderr(&missing).contains("cannot open"));
}

#[test]
fn spectral_norm() {
    let value = ok(example("examples/spectral.sd", &["100"], b""));
    assert!((value.trim().parse::<f64>().unwrap() - 1.2742199912349306).abs() < 1e-12);
}

#[test]
fn user_tests_are_separate_from_program_entry() {
    let p = Project::new(
        "fn main(){fail(\"main ran\")} fn test_one(){assert(true)} fn test_two(){assert(1 < 2)}",
    );
    assert_eq!(
        ok(p.compile("test", &["--release"])),
        "running test_one\nrunning test_two\n2 passed, 0 failed\n"
    );
    let p = Project::new("fn test_fail(){assert(false)}");
    let o = p.compile("test", &[]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("assertion failed"));
    let p = Project::new("fn main(){}");
    assert!(!p.compile("test", &[]).status.success());
}

#[test]
fn frequency_table_handles_collisions_and_utf8() {
    let out = example("examples/frequency.sd", &[], "a\ti a 猫\ni 猫 a".as_bytes());
    assert_eq!(ok(out), "3 a\n2 i\n2 猫\n");
    let tests = Command::new(COMPILER)
        .args(["test", "examples/frequency.sd"])
        .output()
        .unwrap();
    assert!(ok(tests).contains("1 passed"));
}

#[test]
fn exclusive_access_in_assignments_and_line_endings() {
    for (src,reason) in [
        ("fn f(inout a:[int])->int{a[0]=100 return 1} fn main(){var a=[5] a[0]+=f(inout a)}","overlaps assignment"),
        ("struct S{x:int} fn f(inout a:S)->int{a.x=500 return 1} fn main(){var a=S(10) a.x=int(f(inout a))}","overlaps assignment"),
        ("fn f(inout a:[int])->int{return 0} fn main(){var a=[5] a[f(inout a)]=1}","overlaps assignment"),
        ("fn main(){let a=10\nlet b=a // trailing comment\n-3\nprintln(b)}","expected assignment"),
        ("fn main(){let x=u32(3)+1}","expected u32"),
    ]{
        let result=Project::new(src).compile("check",&[]);
        assert!(!result.status.success()&&stderr(&result).contains(reason),"{}",stderr(&result));
    }
    check_both(
        "fn f(){return\n} fn main(){let a=10 -\n3\nf()\nprintln(a)}",
        "7\n",
    );
}
#[test]
fn sized_values_and_zero_fill() {
    let src = r#"struct Pair { x: i32, y: f32 }
    fn main() {
        var b=buffer(600,u8(0))
        var flags=buffer(600,false)
        var floats=buffer(600,0.0)
        b[599]=u8(255)+u8(2)
        let pair=Pair(i32(2147483647)+i32(1),sqrt(f32(2.25)))
        println(b[0],b[599],flags[510],floats[22],pair.x,pair.y)
        println(u64(-1),u16(-1),u32(-1)>>u32(31),i32(-4)>>i32(1))
        println(i64(u32(-1)),u32(3.8),f64(u8(255)),f32(1.25)*f32(2.0))
        println(u64(-1)/u64(2),u8(255)%u8(7),u32(-1)>u32(0))
    }"#;
    check_both(src,"0 1 false 0 -2147483648 1.5\n18446744073709551615 65535 1 -2\n4294967295 3 255 2.5\n9223372036854775807 3 true\n");
    let log = ok(Project::new(src).compile("explain", &[]));
    assert_eq!(log.matches("fill omitted").count(), 3);
    for expr in [
        "u32(-1.0)",
        "u8(256.0)",
        "i32(-2147483648)/i32(-1)",
        "u8(1)<<u8(8)",
        "u64(1)%u64(0)",
    ] {
        let out = Project::new(&format!("fn main(){{println({expr})}}")).run(true);
        assert!(!out.status.success(), "{expr}");
    }
}
#[test]
fn ownership_across_views_records_mutation_and_arena_exits() {
    check_both(
        r#"
        struct S{v:str}
        fn get(n:int)->S{
            arena {
                var items=buffer(n,S("one"+"two"))
                items[1].v+=items[1].v
                for x in items{
                    items[0].v="x"
                    if x.v=="onetwo"{return S(x.v[2..5]+items[1].v)}
                }
            }
            return S("bad")
        }
        fn append(inout x:str){ x+="!" }
        fn main(){
            var text="a"+"b"
            let old=text[1..2]
            text+=text
            append(inout text)
            for i in 0..5{
                arena{
                    var entries=buffer(6000,get(4))
                    if i==0 {continue}
                    arena { let tmp=buffer(70000,u8(0)) assert(tmp[120]==u8(0)) }
                    if i==2 {break}
                    println(entries[5999].v)
                }
            }
            println(text,old)
            for i in 0..50000 {text+="z"}
            println(len(text),old)
        }
    "#,
        "etwonetwoonetwo\nabab! b\n50005 b\n",
    );
}
#[test]
fn range_proofs_survive_only_valid_edges() {
    let safe = Project::new(
        r#"
    fn main(){
        var n=8
        if arg_count()>0 {n=16}
        let data=buffer(n,7)
        var i=0
        while i<len(data) and data[i]==7 { i+=1 }
        for k in 0..n{assert(data[k]==7)}
        let mask=len(data)-1
        assert(data[(0-1)&mask]==7)
    }"#,
    );
    assert_eq!(
        ok(safe.compile("explain", &[]))
            .matches("check omitted")
            .count(),
        3
    );
    ok(safe.run(true));
    for body in [
        "var x=0 var y=0 let a=[1] for i in 0..3 {println(a[x]) x=y y+=1}",
        "let a=[0] var i=0 while i<len(a){i+=1 println(a[i])}",
        "var a=\"abc\" for i in 0..len(a){if i==1 {a=\"\"} println(a[i])}",
        "var n=1 let a=buffer(n,0) n=2 for i in 0..n {println(a[i])}",
        "let a=buffer(0,7) let mask=len(a)-1 println(a[123&mask])",
        "let a=[1] var i=0 while i<len(a){if i==0 {i=0-1 continue} println(a[i])}",
        "let a=[1] var i=0 while change(inout i) and i<len(a){println(a[i])}",
    ] {
        let src = format!("fn change(inout i:int)->bool{{i=0-1 return true}} fn main(){{{body}}}");
        let out = Project::new(&src).run(true);
        assert!(
            !out.status.success() && stderr(&out).contains("index out of bounds"),
            "{body} {}",
            stderr(&out)
        );
    }
}

#[test]
fn simd_fusion_luts_tail_and_carry() {
    let p = Project::new(
        r#"
    fn interesting(x:int)->bool{return x==1 or x==17 or x==49 or x==66 or x==127 or x==255}
    fn main(){
        for k in 0..arg_count(){
            let s=read_file(arg(k))
            var a=2 var b=3 var c=4
            for x in s {if interesting(x){a+=1}}
            for x in s {if x==0{b+=1}}
            var prev=false
            for x in s{
                if is_space(x) {prev=true}
                else if prev {c+=1 prev=false}
            }
            println(a,b,c,prev)
        }
    }
    "#,
    );
    let report = ok(p.compile("explain", &[]));
    assert!(report.contains("2 reductions") && report.matches("SIMD").count() == 2);
    #[cfg(target_arch = "aarch64")]
    assert!(report.contains("bit-parallel nibble LUT") && report.contains("low-nibble LUT"));
    let mut expected = String::new();
    let mut files = vec![];
    for n in [
        0, 1, 15, 16, 17, 63, 64, 65, 127, 128, 129, 256, 16319, 16320, 16321, 32639, 32640, 32641,
        65537, 8388627,
    ] {
        let data: Vec<u8> = (0..n)
            .map(|i| {
                if n == 32640 {
                    0
                } else {
                    ((i * 73 + 7) % 256) as u8
                }
            })
            .collect();
        let (mut a, mut b, mut c, mut prev) = (2, 3, 4, false);
        for &x in &data {
            a += i32::from(matches!(x, 1 | 17 | 49 | 66 | 127 | 255));
            b += i32::from(x == 0);
            let space = x == 32 || (9..=13).contains(&x);
            c += i32::from(prev && !space);
            prev = space;
        }
        expected += &format!("{a} {b} {c} {prev}\n");
        let f = p.0.join(n.to_string());
        fs::write(&f, data).unwrap();
        files.push(f);
    }
    for flags in [
        &[][..],
        &["--release"][..],
        &["--release", "--no-pipeline"][..],
    ] {
        ok(p.compile("build", flags));
        let out = Command::new(p.0.join("main"))
            .args(&files)
            .output()
            .unwrap();
        assert_eq!(ok(out), expected);
    }
}

#[test]
fn stream_boundary_aliases_and_descriptor_offsets() {
    let p = Project::new(
        r#"
    fn words(s:str)->int{
        var k=0 var prev=true
        for x in s{if is_space(x){prev=true}else if prev{k+=1 prev=false}}
        return k
    }
    fn main(){
        let file=arg(0)
        println(words(read_file(file)))
        let fd=open_read(file)
        let s=read_all(fd)
        let x=s[1..len(s)]
        let rest=read_all(fd)
        close(fd)
        println(words(s),words(x),len(rest),x[0],x[len(x)-1])
    }"#,
    );
    let report = ok(p.compile("explain", &[]));
    assert_eq!(report.matches("fused file input").count(), 1);
    let n = 8 * 1024 * 1024 + 5;
    let mut data = vec![b'x'; n];
    for i in 1..32 {
        data[i * 262144 - (i % 3)] = b' ';
    }
    for expected in ["32\n32 32 0 120 120\n", "1\n1 1 0 120 120\n"] {
        fs::write(p.0.join("large"), &data).unwrap();
        assert_eq!(
            ok(p.compile("run", &["--release", "--", "large"])),
            expected
        );
        data.fill(b'x');
    }
}

#[test]
fn unsupported_loops_keep_effects_and_lifetimes() {
    let p = Project::new(
        r#"
        fn noisy(b:int)->bool {print(b) return true}
        fn main(){
            var s="a"+"b"
            var k=0
            for b in s { if noisy(b){k+=1} s="short" }
            println(k,s)
            var names=["a"+"x","b"+"y"]
            for n in names { names[0]="z" print(n) }
        }
    "#,
    );
    assert!(!ok(p.compile("explain", &[])).contains("SIMD"));
    assert_eq!(ok(p.run(true)), "97982 short\naxby");
}

#[test]
fn scalar_ssa_and_all_callers_must_agree() {
    let src = r#"
        fn fetch(a:[int],i:int)->int {return a[i]}
        fn select_value(test:bool)->int{
            var n=2
            if test {n=4} else {n=6}
            var q=9
            if test {return n} else {q=n+1}
            return q
        }
        fn main(){
            let xs=[11,12]
            println(fetch(xs,1),select_value(true),select_value(false))
        }
    "#;
    let p = Project::new(src);
    let text = ok(p.compile("sdir", &[]));
    assert!(text.contains("Phi {") && text.contains("Ssa("));
    assert!(!ok(p.compile("explain", &[])).contains("dynamic index"));
    check_both(src, "12 4 7\n");
    let unsafe_call = Project::new(&src.replace(
        "select_value(false))",
        "select_value(false)) println(fetch(xs,2))",
    ));
    assert!(ok(unsafe_call.compile("explain", &[])).contains("dynamic index"));
    assert!(stderr(&unsafe_call.run(true)).contains("index out of bounds"));
}

#[test]
fn counted_checks_and_physical_widths() {
    for (src, expected) in [
        ("examples/sort.sd", 0),
        ("examples/spectral.sd", 0),
        ("examples/frequency.sd", 2),
    ] {
        let log = ok(Command::new(COMPILER)
            .args(["explain", src])
            .output()
            .unwrap());
        assert_eq!(log.matches("dynamic index").count(), expected, "{log}");
    }
    let p = Project::new("struct R{a:u8,b:u16,c:i32,d:u32,e:f32,f:f64} fn main(){println(1)}");
    ok(p.compile("ir", &[]));
    let ir = fs::read_to_string(p.0.join("main.ll")).unwrap();
    assert!(ir.contains("%record.R = type { i8, i16, i32, i32, float, double }"));
    assert!(!ir.contains("@rt.strings"));
}

#[test]
fn interrupted_and_short_io_is_retried() {
    // Instrument a throwaway copy of the generated runtime. Each first
    // attempt fails with EINTR. Subsequent calls make one byte of progress.
    let p = Project::new("fn main(){write(1,stdin())}");
    ok(p.compile("ir", &[]));
    let path = p.0.join("main.ll");
    let mut ir = fs::read_to_string(&path).unwrap();
    let errno = if cfg!(target_os = "macos") {
        "__error"
    } else {
        "__errno_location"
    };
    for op in ["read", "write"] {
        ir = ir.replace(
            &format!("call i64 @{op}("),
            &format!("call i64 @test.{op}("),
        );
        ir += &format!(
            r#"
@test.first.{op} = internal global i1 true
define i64 @test.{op}(i32 %fd, ptr %p, i64 %n) {{
  %first = load i1, ptr @test.first.{op}
  br i1 %first, label %interrupt, label %short
interrupt:
  store i1 false, ptr @test.first.{op}
  %error = call ptr @{errno}()
  store i32 4, ptr %error
  ret i64 -1
short:
  %result = call i64 @{op}(i32 %fd, ptr %p, i64 1)
  ret i64 %result
}}
"#
        );
    }
    fs::write(&path, ir).unwrap();
    ok(Command::new("clang")
        .current_dir(&p.0)
        .args(["-O2", "main.ll", "-lm", "-pthread", "-o", "retry"])
        .output()
        .unwrap());
    let mut child = Command::new(p.0.join("retry"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"one byte at a time\n")
        .unwrap();
    assert_eq!(
        ok(child.wait_with_output().unwrap()),
        "one byte at a time\n"
    );
}

#[test]
fn buffered_print_preserves_order_bytes_and_error_exits() {
    let p = Project::new(
        r#"
    fn main(){
        print("a")
        write(1,"b")
        print("c")
        flush()
        println(-9223372036854775808,u64(-1),i32(-2147483648),u32(-1),0,0.25,true)
        for i in 0..20000 {println(i,"token")}
        print(read_file("large"))
        print("tail")
        fail("expected failure")
    }"#,
    );
    let big = "😀\0a".repeat(20000);
    fs::write(p.0.join("large"), &big).unwrap();
    let mut expected =
        "abc-9223372036854775808 18446744073709551615 -2147483648 4294967295 0 0.25 true\n"
            .to_string();
    for i in 0..20000 {
        expected += &format!("{i} token\n");
    }
    expected += &big;
    expected += "tail";
    for release in [false, true] {
        let out = p.run(release);
        assert_eq!(out.status.code(), Some(1));
        assert_eq!(stderr(&out), "expected failure\n");
        assert!(out.stdout == expected.as_bytes());
    }
}

#[test]
fn byte_facts_do_not_apply_to_arbitrary_integer_iterations() {
    let p = Project::new(
        r#"
    fn main(){
        arena{
            var a=buffer(3840,u8(0))
            var b=buffer(256,u8(0))
            var c=buffer(4,0)
            let text="01234"
            for x in text{b[x]+=u8(1)}
            println(b[text[0]],a[3839],c[0])
        }
    }"#,
    );
    let report = ok(p.compile("explain", &[]));
    assert!(
        report.contains("on stack (3840 bytes)")
            && report.contains("on stack (256 bytes)")
            && report.contains("arena allocation of [int]"),
        "{report}"
    );
    assert!(!report.contains("dynamic index"), "{report}");
    assert_eq!(ok(p.run(true)), "1 0 0\n");
    for code in [
        "var bins=buffer(255,0) for b in stdin(){bins[b]+=1}",
        "var bins=buffer(256,0) let values=[256] for b in values{bins[b]+=1}",
        "var bins=buffer(2,0) let s=\"ab\" for b in s{bins[b]+=1}",
    ] {
        let p = Project::new(&format!("fn main(){{{code}}}"));
        let report = ok(p.compile("explain", &[]));
        assert!(
            !report.contains("byte histogram") && report.contains("dynamic index"),
            "{report}"
        );
        ok(p.compile("build", &["--release"]));
        let mut child = Command::new(p.0.join("main"))
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if code.contains("stdin") {
            child.stdin.take().unwrap().write_all(&[255]).unwrap();
        }
        let out = child.wait_with_output().unwrap();
        assert!(stderr(&out).contains("index out of bounds"));
    }
}

#[test]
fn histogram_banks_preserve_existing_counts_wrap_and_tail() {
    let p = Project::new(
        r#"
        fn main(){
            for i in 0..arg_count(){
                var bins=buffer(257,u8(253))
                let input=read_file(arg(i))
                for x in input{bins[x]=bins[x]+u8(1)}
                for n in bins {println(n)}
            }
        }
    "#,
    );
    assert!(ok(p.compile("explain", &[])).contains("4 independent"));
    let mut args = vec![];
    let mut expected = String::new();
    for len in [0, 1, 4095, 4096, 4097, 4098, 4099, 65539, 8388617] {
        let bytes: Vec<u8> = (0..len)
            .map(|i| if i % 5 == 0 { 255 } else { i as u8 })
            .collect();
        let mut bins = [253u8; 257];
        for &x in &bytes {
            bins[x as usize] = bins[x as usize].wrapping_add(1);
        }
        for n in bins {
            expected += &format!("{n}\n");
        }
        let path = p.0.join(len.to_string());
        fs::write(&path, bytes).unwrap();
        args.push(path);
    }
    for flags in [&["--release"][..], &["--release", "--no-pipeline"][..]] {
        ok(p.compile("build", flags));
        assert_eq!(
            ok(Command::new(p.0.join("main")).args(&args).output().unwrap()),
            expected
        );
    }
}

#[test]
fn canonical_loops_stream_narrow_and_carry_across_partitions() {
    let p = Project::new(
        r#"
    enum State{Inside,Between}
    struct Counts{a:i32,b:u32,c:u64,w:u16}
    fn count(s:str)->Counts{
        var c=Counts(i32(2147483647),u32(-1),u64(-1),u16(65534))
        var state=State.Between
        for x in s{
            if x==10{c.a=c.a+i32(1)}
            if x==255{c.b=u32(1)+c.b}
            if x<128{c.c+=u64(1)}
            if not is_space(x){
                if State.Between==state{
                    state=State.Inside
                    c.w=c.w+u16(1)
                }
            }else{state=State.Between}
        }
        return c
    }
    fn main(){
        let data=read_file(arg(0))
        let r=count(data)
        println(r.a,r.b,r.c,r.w)
    }"#,
    );
    let log = ok(p.compile("explain", &[]));
    assert!(
        log.contains("4 reductions") && log.contains("fused file input"),
        "{log}"
    );
    let bytes: Vec<_> = (0..8388627).map(|i| (i * 107 + 83) as u8).collect();
    let mut a = i32::MAX;
    let mut b = u32::MAX;
    let mut c = u64::MAX;
    let mut w = 65534u16;
    let mut prev = true;
    for &x in &bytes {
        a = a.wrapping_add(i32::from(x == 10));
        b = b.wrapping_add(u32::from(x == 255));
        c = c.wrapping_add(u64::from(x < 128));
        let space = matches!(x, 9..=13 | 32);
        w = w.wrapping_add(u16::from(prev && !space));
        prev = space;
    }
    fs::write(p.0.join("data"), bytes).unwrap();
    for flags in [
        &["--release", "--workers", "4"][..],
        &["--release", "--no-pipeline"][..],
        &["--workers", "3"][..],
    ] {
        ok(p.compile("build", flags));
        let out = Command::new(p.0.join("main"))
            .current_dir(&p.0)
            .arg("data")
            .output()
            .unwrap();
        assert_eq!(ok(out), format!("{a} {b} {c} {w}\n"));
    }
}

#[test]
fn no_stream_forwarding_across_aliases_or_effects() {
    for usage in [
        "println(n(s),s[0])",
        "print(\"before\") println(n(s))",
        "let copy=s println(n(copy))",
        "if true {println(n(s))}",
    ] {
        let src=format!("fn n(s:str)->int{{var n=0 for b in s{{if b==10{{n=n+1}}}} return n}} fn main(){{let s=read_file(arg(0)) {usage}}}");
        let p = Project::new(&src);
        let log = ok(p.compile("explain", &[]));
        assert!(
            log.contains("SIMD") && !log.contains("fused file input"),
            "{usage} {log}"
        );
    }
    // A superficially similar counter has a different source value.
    let p =
        Project::new("fn main(){var a=7 var b=0 for x in \"aaa\" {if x==97{b=a+1}} println(b)}");
    assert!(!ok(p.compile("explain", &[])).contains("SIMD"));
    assert_eq!(ok(p.run(true)), "8\n");
}

#[test]
fn shared_classes_and_eight_counters_cover_the_entire_byte_domain() {
    let p = Project::new(include_str!("../examples/classes.sd"));
    let log = ok(p.compile("explain", &[]));
    if !log.contains("Portable") {
        assert_eq!(log.matches("shared nibble LUT").count(), 4);
    }
    let data: Vec<u8> = (0..65599).map(|i| i as u8).collect();
    fs::write(p.0.join("data"), &data).unwrap();
    let count = |set: &[u8]| data.iter().filter(|x| set.contains(x)).count();
    let expected = format!(
        "{} {} {} {}\n",
        count(b"{}[]:,"),
        count(b"\"\\"),
        count(b" \t\n\x0b\x0c\r"),
        count(b"0123456789")
    );
    assert_eq!(ok(p.compile("run", &["--release", "--", "data"])), expected);
    let p = Project::new(
        r#"
        fn main(){
            let s=read_file(arg(0))
            var a=0 var b=0 var c=0 var d=0 var e=0 var f=0 var g=0 var h=0
            for x in s{
                if x==1{a+=1} if x==2{b+=1} if x==3{c+=1} if x==4{d+=1}
                if x==5{e+=1} if x==6{f+=1} if x==7{g+=1} if x==8{h+=1}
            }
            println(a,b,c,d,e,f,g,h)
        }
    "#,
    );
    assert!(ok(p.compile("explain", &[])).contains("8 reductions"));
    let data: Vec<u8> = (0..8388613).map(|i| (1 + i % 8) as u8).collect();
    fs::write(p.0.join("data"), &data).unwrap();
    assert_eq!(
        ok(p.compile("run", &["--release", "--", "data"])),
        "1048577 1048577 1048577 1048577 1048577 1048576 1048576 1048576\n"
    );
}

#[test]
fn loop_header_versions_handle_zero_trips_nested_updates_and_skip_edges() {
    let src = r#"
        fn sum(n:int)->int {
            var x=10
            var i=0
            while i<n and x>=0{
                for j in 0..i {
                    if j%2==0 {x+=j+1} else {x=x-1}
                }
                i+=1
            }
            return x+i
        }
        fn skipped(n:int)->int{
            var x=1
            for i in 0..n{if i==1{continue} x*=2 if x==8{break}}
            return x
        }
        fn occurrences(n:int)->int{
            var bins=buffer(256,0)
            for b in "abcabc"[0..n] { bins[b]+=1 }
            return bins['a']
        }
        fn main(){println(sum(0),sum(4),skipped(12),occurrences(5))}
    "#;
    let p = Project::new(src);
    let dump = ok(p.compile("sdir", &[]));
    assert!(
        dump.contains("Argument(0)") && dump.contains("Update {") && dump.contains("phis: [Phi")
    );
    // The sum increments by 0, 1, 0 and 3, then adds the trip count.
    check_both(src, "10 18 8 2\n");
}

#[test]
fn byte_escapes_and_borrowed_parameter_index() {
    let p = Project::new(
        r#"fn at(s:str, i:int)->int{return s[i]}
    fn main(){println(at("\x00\xff",1),'\xAf',len("\x008"))}"#,
    );
    assert_eq!(ok(p.run(true)), "255 175 2\n");
    ok(p.compile("ir", &[]));
    let ir = fs::read_to_string(p.0.join("main.ll")).unwrap();
    let body = ir
        .split("@sd.at(")
        .nth(1)
        .unwrap()
        .split("\n}")
        .next()
        .unwrap();
    assert!(!body.contains("rt.retain") && !body.contains("rt.release"));
    assert!(
        ir.contains("@rt.stdout = internal thread_local")
            && ir.contains("@rt.used = internal thread_local")
    );
    for literal in [r#""\x""#, r#"'\xg4'"#, r#""\xa""#] {
        let q = Project::new(&format!("fn main(){{println({literal})}}"));
        assert!(stderr(&q.compile("check", &[])).contains("two hex digits"));
    }
}

#[test]
fn module_interfaces_isolate_names_and_bounds() {
    let p = Project::new(
        r#"import left
        import right
        fn main(){let b=[41] println(left.fetch[int](b,0),right.fetch(),left.color())}"#,
    );
    let left = r#"pub enum Color { Red, Blue }
        fn helper(a:[int],i:int)->int{return a[i]}
        pub fn fetch[T](a:[T],i:int)->T{return a[i]}
        pub fn color()->bool{return Color.Blue!=Color.Red}
        fn use_helper()->int{let a=[3] return helper(a,0)}"#;
    fs::write(p.0.join("left.sd"), left).unwrap();
    fs::write(
        p.0.join("right.sd"),
        "fn helper()->int{return 42} pub fn fetch()->int{return helper()}",
    )
    .unwrap();
    assert_eq!(ok(p.run(true)), "41 42 true\n");
    let dump = ok(p.compile("sdir", &[]));
    let lines: Vec<_> = dump
        .split("\nfn m1$")
        .skip(1)
        .filter(|body| body.starts_with("helper ") || body.starts_with("fetch$"))
        .filter_map(|body| body.lines().find(|l| l.contains("Index(")))
        .collect();
    assert_eq!(lines.len(), 2, "{dump}");
    assert!(
        lines[0].contains("in bounds") && !lines[1].contains("in bounds"),
        "{lines:?}"
    );
    for (src, msg) in [
        ("import left fn main(){left.helper()}", "private"),
        ("import right fn main(){fetch()}", "unknown function"),
        ("import left fn main(){left.fetch()}", "type arguments"),
        (
            "import left fn main(){let c=Color.Blue}",
            "unknown variable",
        ),
        (
            "struct Hidden{x:int} pub fn f(x:Hidden){} fn main(){}",
            "private",
        ),
        (
            "struct Hidden{x:int} pub fn f[T](x:Hidden,y:T){} fn main(){}",
            "private",
        ),
        (
            "fn nest[T](){nest[Vec[T]]()} fn main(){nest[int]()}",
            "specialization limit",
        ),
    ] {
        fs::write(p.0.join("main.sd"), src).unwrap();
        let bad = p.compile("check", &[]);
        assert_eq!(bad.status.code(), Some(1), "{src}");
        assert!(stderr(&bad).contains(msg), "{}", stderr(&bad));
    }
}

#[test]
fn specialized_bodies_share_only_equivalent_operations() {
    let p = Project::new(
        r#"
        fn identity[T](v:T)->T{return v}
        fn smaller[T](a:T,b:T)->bool{return a<b}
        fn unused[T](){}
        fn main(){
            println(identity[int](1),identity[i64](2),identity[u64](u64(3)))
            println(smaller[i32](i32(-1),i32(0)),smaller[u32](u32(-1),u32(0)))
        }"#,
    );
    assert_eq!(ok(p.run(false)), "1 2 3\ntrue false\n");
    ok(p.compile("ir", &[]));
    let ir = fs::read_to_string(p.0.join("main.ll")).unwrap();
    assert_eq!(ir.matches("define internal i64 @sd.identity$").count(), 1);
    assert_eq!(ir.matches("internal alias i64 (i64)").count(), 1);
    assert_eq!(ir.matches("define internal i1 @sd.smaller$").count(), 2);
    assert!(!ir.contains("@sd.unused"));
}

#[test]
fn packed_variants_checked_projection_and_propagation() {
    let src = r#"
        enum Event[T]{Idle,Item(T),Fail(str)}
        struct Pair[T]{a:T,b:T}
        fn small(v:Option[str])->Option[int]{
            let s=v?
            return Option[int].Some(len(s))
        }
        fn transfer(v:Result[int,str])->Result[Pair[int],str]{
            arena {
                var a=Vec[str]()
                push(inout a,"a"+"b")
                let b=buffer(9000,Option[str].Some(a[0]))
                let n=v?
                return Result[Pair[int],str].Ok(Pair[int](n,len(b)))
            }
        }
        fn main(){
            println(is_None(small(Option[str].None)),as_Some(small(Option[str].Some(""))))
            let empty=Option[Vec[int]].Some(Vec[int]())
            println(is_Some(empty),len(as_Some(move(empty))))
            println(as_Err(transfer(Result[int,str].Err("err"+"or"))))
            let p=as_Ok(transfer(Result[int,str].Ok(4)))
            var events=Vec[Event[Pair[int]]]()
            push(inout events,Event[Pair[int]].Idle)
            push(inout events,Event[Pair[int]].Item(p))
            push(inout events,Event[Pair[int]].Fail("f"+"!"))
            println(is_Idle(events[0]),as_Item(events[1]).b,as_Fail(events[2]))
        }"#;
    check_both(src, "true 0\ntrue 0\nerror\ntrue 9000 f!\n");
    let p = Project::new(src);
    ok(p.compile("ir", &[]));
    let ir = fs::read_to_string(p.0.join("main.ll")).unwrap();
    assert!(ir.contains("!prof !2") && ir.contains("!\"branch_weights\""));
    assert!(ir.contains("@sd.small(%slice ") && ir.contains("alloca %vec"));
    assert!(ir
        .lines()
        .any(|s| s.starts_with("%record.Event$") && s.contains("type { i8, [3 x i64]")));
    let bad = Project::new("fn main(){println(as_Some(Option[str].None))}").run(true);
    assert!(!bad.status.success() && stderr(&bad).contains("wrong enum variant"));
}

#[test]
fn owned_values_nested_growth_and_move_parameters() {
    let src = r#"
        import std.map
        struct Bundle[T]{items:Vec[T],label:str}
        fn wrap[T](move items:Vec[T])->Bundle[T]{return Bundle[T](move(items),"own"+"ed")}
        fn add(inout b:Bundle[str]){push(inout b.items,"more")}
        fn consume(move b:Bundle[str]){println(b.label,len(b.items),b.items[0],b.items[500])}
        fn main(){
            var v=Vec[str]()
            for i in 0..500 {push(inout v,"a"+"b")}
            var b=wrap[str](move(v))
            add(inout b)
            consume(move(b))
            var m=Map[int,Vec[str]]()
            for i in 0..100 {
                var row=Vec[str]()
                push(inout row,"new"+" row")
                map.put[int,Vec[str]](inout m,i%25,move(row))
            }
            println(len(m),map.contains[int,Vec[str]](m,7))
            let previous=map.exchange[int,Vec[str]](inout m,7,Vec[str]())
            let unwrapped=as_Some(move(previous))
            for name in unwrapped {assert(name=="new row")}
            var grid=Vec[Vec[str]]()
            for i in 0..100 {
                var row=Vec[str]()
                push(inout row,"a"+"b")
                push(inout grid,move(row))
            }
            for row in grid {assert(row[0]=="ab")}
            grid[3][0]="changed"
            println(grid[3][0],grid[2][0])
        }"#;
    check_both(src, "owned 501 ab more\n25 true\nchanged ab\n");
    let p = Project::new(src);
    ok(p.compile("ir", &[]));
    let ir = fs::read_to_string(p.0.join("main.ll")).unwrap();
    assert_eq!(ir.matches("define internal void @rt.vec.grow(").count(), 1);
}

#[test]
fn map_rehash_and_replacement_keep_views_alive() {
    check_both(
        r#"import std.map
        fn main(){
            var m=Map[int,str]()
            for i in 0..4097{map.put[int,str](inout m,i*32,"old"+"!")}
            let old=map.get[int,str](m,32)
            for i in 0..4097{
                assert(map.key_at[int,str](m,i)==i*32)
                map.put[int,str](inout m,i*32,"new"+"!")
            }
            println(len(m),is_None(map.get[int,str](m,1)),as_Some(old),as_Some(map.get[int,str](m,32)))
            var names=Map[str,int]()
            map.put[str,int](inout names,"x\x00y",7)
            map.put[str,int](inout names,"x",8)
            println(len(names),as_Some(map.get[str,int](names,"x"+"\0y")))
        }"#,
        "4097 true old! new!\n2 7\n",
    );
}

#[test]
fn reject_ownership_violations_before_codegen() {
    for (src,needle) in [
        ("fn main(){var v=Vec[int]() for x in v {push(inout v,x)}}","during iteration"),
        ("fn main(){let v=Vec[int]() let copy=v}","cannot copy"),
        ("fn main(){var a=Vec[int]() push(inout a,1) let x=move(a) println(len(a))}","moved"),
        ("fn f(a:Vec[str])->Vec[str]{return move(a)} fn main(){}","only move"),
        ("fn main(){let v=Vec[int]() for i in 0..2 {let x=move(v)}}","only move"),
        ("fn main(){var a=Vec[int]() if true {let b=move(a)} println(len(a))}","moved"),
        ("fn main(){var a=Vec[int]() push(inout a,len(a))}","overlaps"),
        ("fn change(inout a:Vec[int])->int{push(inout a,4) return 0} fn main(){var a=Vec[int]() println(a[change(inout a)])}","overlaps"),
        ("fn change(inout a:Vec[int])->int{push(inout a,4) return 0} fn read(a:Vec[int],i:int){} fn main(){var a=Vec[int]() read(a,change(inout a))}","overlaps"),
        ("fn main(){let a=Vec[int]() let b=Option[Vec[int]].Some(a)}","cannot copy"),
        ("fn main(){let a=Option[Vec[int]].Some(Vec[int]()) let b=as_Some(a)}","cannot copy"),
        ("fn main(){var a=buffer(2,Vec[str]())}","invalid buffer"),
        ("fn main(){let a=Vec[[int]]()}","storable"),
        ("import std.map fn map[T](m:Map[T,int]){println(len(m.keys))} fn main(){map[int](Map[int,int]())}","private"),
        ("import std.map fn main(){var a=Map[str,int]() println(len(a.keys))}","private"),
        ("import std.map fn main(){let x=map.Map[str,int](1,2,3)}","opaque"),
        ("fn main(){let v=Result[int,str].Ok(1)?}","requires"),
        ("fn f()->Result[int,int]{let x=Result[int,str].Ok(2)? return Result[int,int].Ok(x)} fn main(){}","incompatible"),
        ("fn f()->Option[int]{println(Option[int].Some(1)?) return Option[int].None} fn main(){}","initializer"),
    ]{
        let out=Project::new(src).compile("check",&[]);
        assert_eq!(out.status.code(),Some(1),"{src} {}",stderr(&out));
        assert!(stderr(&out).contains(needle),"{src} {}",stderr(&out));
    }
}

#[test]
fn vector_search_matches_scalar_across_tail_sizes() {
    check_both(
        r#"
        fn main(){
            var pad=""
            for i in 0..137 {
                let s=pad+"abxaabca\x00b"+pad
                for start in 0..len(s)+1 {
                    let suffix=s[start..len(s)]
                    let expected=find(suffix,"abca")
                    let hit=find_from(s,"abca",start)
                    if expected<0 {assert(hit == -1)} else {assert(hit==start+expected)}
                }
                assert(find_from(s,"\x00b",0)==i+8)
                assert(find_from(s,"",len(s))==len(s))
                assert(find_from(s,"",len(s)+1)==-1)
                assert(find_from(s,"x",-1)==-1)
                assert(find_byte(s,256,0)==-1)
                pad+="a"
            }
            println("ok")
        }"#,
        "ok\n",
    );
}

#[test]
fn real_log_search_handles_split_patterns_and_unterminated_lines() {
    let p = Project::new("");
    let exe = p.0.join("search");
    let path = p.0.join("log");
    ok(Command::new(COMPILER)
        .args(["build", "apps/sgrep.sd", "--release", "-o"])
        .arg(&exe)
        .output()
        .unwrap());
    let mut data = b"one\nmatch twice match\ntwo\n".to_vec();
    let start = data.len();
    data.resize(524288 - 2, b'x');
    data.extend_from_slice(b"match\0abc\n");
    let end = data.len();
    data.extend(vec![b'z'; 1_150_000]);
    data.extend_from_slice(b"\nthree\nmatch");
    fs::write(&path, &data).unwrap();
    let out = Command::new(&exe).arg("match").arg(&path).output().unwrap();
    let mut expected = b"match twice match\n".to_vec();
    expected.extend_from_slice(&data[start..end]);
    expected.extend_from_slice(b"match\n");
    assert!(out.status.success() && out.stdout == expected);
    assert_eq!(
        ok(Command::new(&exe)
            .args(["-c", "match", "three"])
            .arg(&path)
            .output()
            .unwrap()),
        "4\n"
    );
    assert_eq!(
        Command::new(&exe)
            .arg("absent")
            .arg(&path)
            .status()
            .unwrap()
            .code(),
        Some(1)
    );
    assert_eq!(
        ok(example("apps/sgrep.sd", &["", "-"], b"x\n\ny")),
        "x\n\ny\n"
    );
    let missing = example(
        "apps/sgrep.sd",
        &["x", p.0.join("no-file").to_str().unwrap()],
        b"",
    );
    assert_eq!(missing.status.code(), Some(2));
    assert!(stderr(&missing).contains("cannot open"));
}

#[test]
fn station_aggregation_streams_rounds_and_reports_bad_input() {
    let mut rows = "São Paulo;-1.2\nÅ;2.1\nA;-0.2\n".repeat(23000);
    rows.push_str(&"São Paulo;-1.3\r\nÅ;2.2\nA;0.1\n".repeat(22999));
    rows.push_str("São Paulo;-1.3\nÅ;2.2\nA;0.1");
    assert_eq!(
        ok(example("apps/onebrc.sd", &["-"], rows.as_bytes())),
        "{A=-0.2/0.0/0.1, São Paulo=-1.3/-1.2/-1.2, Å=2.1/2.2/2.2}\n"
    );
    let bad = example("apps/onebrc.sd", &["-"], b"correct;1.0\nbroken;2.34\n");
    assert_eq!(bad.status.code(), Some(2));
    assert!(bad.stdout.is_empty() && stderr(&bad).contains("trailing data"));
}

#[test]
fn sdir_template_rebinds_fields_callees_and_ownership() {
    let src = r#"
        struct First { value:int, extra:bool }
        struct Last { extra:bool, value:int }
        fn project[T](x:T)->int{return x.value}
        fn forward[T](move x:T)->T{return move(x)}
        fn relay[T](move x:T)->T{return forward[T](move(x))}
        fn main(){
            println(project[First](First(7,true)),project[Last](Last(false,9)))
            var xs=Vec[str]()
            push(inout xs,"at"+"om")
            let out=relay[Vec[str]](move(xs))
            println(relay[int](12),out[0],relay[str]("ok"+"!"))
        }
    "#;
    check_both(src, "7 9\n12 atom ok!\n");
    let dump = ok(Project::new(src).compile("sdir", &[]));
    let instances: Vec<_> = dump
        .split("\nfn project$")
        .skip(1)
        .map(|s| s.lines().nth(1).unwrap())
        .collect();
    assert_eq!(instances.len(), 2);
    assert!(instances[0].contains("instance of template") && instances[0] == instances[1]);
}

fn rejected(src: &str, message: &str) {
    let out = Project::new(src).compile("check", &[]);
    assert_eq!(out.status.code(), Some(1), "{src} {}", stderr(&out));
    assert!(stderr(&out).contains(message), "{src} {}", stderr(&out));
}

#[test]
fn exhaustive_matches_and_inferred_calls() {
    let src = r#"
        import std.map
        struct Box[T]{ data:T }
        enum Signal{ Stop, Go }
        fn box[T](x:T)->Box[T]{return Box(x)}
        fn first[T](x:[T])->Option[T]{
            if len(x)==0{return Option.None}
            return Option.Some(x[0])
        }
        fn tick(inout n:int)->Result[int,str]{n+=1 return Result.Ok(n)}
        fn show[T](x:Option[T])->T{
            match x { Some(v)=>{return v}, None=>{fail("empty")} }
        }
        fn main(){
            var n=0
            match tick(inout n){
                Ok(i)=>{println(i,n)}
                Err(_)=>{fail("bad")}
            }
            var m:Map[str,Box[int]]=Map()
            map.put(inout m,"answer",box(42))
            let input=["de"+"ep"]
            println(show(map.get(m,"answer")).data,show(first(input)))
            let s=Signal.Go
            match s{Stop=>{fail("stop")} Go=>{println("go")}}
        }
    "#;
    check_both(src, "1 1\n42 deep\ngo\n");
    let p = Project::new(src);
    ok(p.compile("ir", &[]));
    assert!(!fs::read_to_string(p.0.join("main.ll"))
        .unwrap()
        .contains("wrong enum variant"));
}

#[test]
fn match_transfers_unique_payloads_and_handles_loop_exits() {
    check_both(
        r#"
        fn take[T](move a:Option[T])->T {
            match move(a) {Some(v)=>{return move(v)} None=>{fail("empty")}}
        }
        fn main(){
            for i in 0..10 {
                var v:Vec[str]=Vec()
                push(inout v,"a"+"b")
                let x:Result[Vec[str],str]=Result.Ok(move(v))
                match move(x){
                    Err(msg)=>{fail(msg)}
                    Ok(items)=>{
                        if i==0{continue}
                        let y=take(Option.Some(move(items)))
                        println(y[0])
                        break
                    }
                }
            }
            println(take(Option.Some(8)))
        }
    "#,
        "ab\n8\n",
    );
}

#[test]
fn invalid_matches_and_ambiguous_inference() {
    for (src, msg) in [
        ("match Option.Some(1){Some(x)=>{}}", "missing None"),
        (
            "match Option.Some(1){None=>{} None=>{} Some(_)=>{}}",
            "duplicate match",
        ),
        ("match Option.Some(1){Other=>{}}", "unknown variant"),
        (
            "match Option.Some(1){Some=>{} None=>{}}",
            "expected payload",
        ),
        (
            "match Option.Some(1){None(x)=>{} Some(_)=>{}}",
            "no payload",
        ),
        ("match 1{A=>{}}", "requires an enum"),
        ("let x=Option.None", "cannot infer"),
        ("let x=Result.Ok(1)", "cannot infer"),
        (
            "let x=Option.Some(Vec[int]()) match x{None=>{} Some(_)=>{}}",
            "cannot copy",
        ),
        (
            "let x=Option.Some(Vec[int]()) match move(x){None=>{} Some(_)=>{}} println(is_None(x))",
            "moved",
        ),
        ("let x:Option[int]=Option.Some(true)", "conflicting"),
    ] {
        rejected(&format!("fn main(){{{src}}}"), msg);
    }
    rejected(
        "fn same[T](a:T,b:T){} fn main(){same(1,true)}",
        "conflicting",
    );
}

#[test]
fn vector_bounds_survive_only_proven_lengths() {
    let src = r#"
        fn sum(v:Vec[int])->int {
            var s=0
            for i in 0..len(v){s+=v[i]}
            return s
        }
        fn main(){
            var v=Vec[int]()
            push(inout v,3)
            for i in 0..len(v){v[i]+=1}
            println(sum(v))
        }
    "#;
    let log = ok(Project::new(src).compile("explain", &[]));
    assert_eq!(log.matches("check omitted").count(), 2, "{log}");
    check_both(src, "4\n");
    for edit in [
        "v=Vec[int]()",
        "clear(inout v)",
        "if i==0{clear(inout v) continue}",
        "if i==0{v=Vec[int]()}",
    ] {
        let src=format!("fn clear(inout xs:Vec[int]){{xs=Vec[int]()}} fn main(){{var v=Vec[int]() push(inout v,1) push(inout v,2) for i in 0..len(v){{{edit} println(v[i])}}}}");
        let p = Project::new(&src);
        assert!(
            ok(p.compile("explain", &[])).contains("dynamic index"),
            "{src}"
        );
        assert!(
            stderr(&p.run(true)).contains("index out of bounds"),
            "{src}"
        );
    }
}

#[test]
fn machine_readable_reports() {
    let p = Project::new("fn id[T](x:T)->T{return x} fn main(){let v=[1] println(id(v[0]))}");
    let describe = ok(p.compile("describe", &["--json"]));
    assert!(describe.contains(r#""generics":["T"]"#));
    let explain = ok(p.compile("explain", &["--json", "--workers", "3"]));
    assert!(explain.contains(r#""workers":3"#) && explain.contains(r#""kind":"bounds.proven""#));
    let bad = Project::new("fn main(){println(\"oops\",unknown)}").compile("explain", &["--json"]);
    assert_eq!(bad.status.code(), Some(1));
    assert!(stderr(&bad).contains(r#""kind":"error""#) && stderr(&bad).contains(r#"\"oops\""#));
}

#[test]
fn scoped_parallel_ranges_and_shared_values() {
    let p = Project::new(
        r#"
        fn update(i:int, input:[int], inout value:int){value+=i+input[0]}
        fn inner(i:int, bias:int, inout value:int){value+=bias+i}
        fn work(i:int, shared:str, inout item:Vec[str]){
            var nums=[0,0]
            par_for(inner,i,inout nums)
            assert(nums[1]==i+1)
            push(inout item,shared[1..4])
            push(inout item,shared+"!")
        }
        fn main(){
            let x=[10]
            var zero=buffer(0,0)
            par_for(update,x,inout zero)
            var a=buffer(1003,1)
            par_for(update,x,inout a)
            for i in 0..len(a){assert(a[i]==i+11)}
            var out=Vec[Vec[str]]()
            for i in 0..37{push(inout out,Vec())}
            par_for(work,"data"+"set",inout out)
            for item in out {assert(item[0]=="ata" and item[1]=="dataset!")}
            println(len(out),a[999])
        }
    "#,
    );
    for n in ["1", "3", "32"] {
        assert_eq!(
            ok(p.compile("run", &["--release", "--workers", n])),
            "37 1010\n"
        );
    }
    assert_eq!(ok(p.run(false)), "37 1010\n");
    assert!(ok(p.compile("explain", &[])).contains("disjoint output ranges"));
}

#[test]
fn parallel_alias_and_callback_isolation() {
    rejected(
        "fn work(i:int, a:[int], inout v:int){} fn main(){var xs=[1] par_for(work,xs,inout xs)}",
        "overlaps",
    );
    rejected(
        "fn bad(i:int, inout a:int, inout x:int){} fn main(){var a=[1] par_for(bad,1,inout a)}",
        "expected par_for",
    );
    rejected(
        "fn work(i:int, x:int, inout y:int){} fn main(){let xs=[1] par_for(work,1,inout xs)}",
        "immutable",
    );
    // Direct calls alone would justify eliding a[i]. A runtime callback can
    // receive larger indices because its iteration count comes from the output.
    let p=Project::new("fn work(i:int,a:[int],inout v:int){v=a[i]} fn main(){let xs=[7] var x=0 work(0,xs,inout x) var ys=[1,2] par_for(work,xs,inout ys)}");
    assert!(ok(p.compile("explain", &[])).contains("dynamic index"));
    assert!(stderr(&p.run(true)).contains("index out of bounds"));
}

#[test]
fn soa_layout_growth_and_length_invariants() {
    let src = r#"
        struct Point[T]{ x:T, active:bool, y:f32 }
        fn count[T](s:SoA[T])->int{return len(s)}
        fn main(){
            var a:SoA[Point[int]]=SoA()
            for i in 0..2049{push(inout a,Point(i,true,f32(2.0)))}
            for i in 0..len(a){if a.active[i]{a.x[i]+=1}}
            let result=move(a)
            for i in 0..len(result){let p=result[i] assert(p.x==i+1 and p.y==f32(2.0))}
            println(count(result),result.x[2048])
        }
    "#;
    check_both(src, "2049 2049\n");
    let p = Project::new(src);
    ok(p.compile("ir", &[]));
    let ir = fs::read_to_string(p.0.join("main.ll")).unwrap();
    assert!(ir.contains("type { %vec, %vec, %vec }"));
    assert!(ok(p.compile("explain", &[])).contains("SoA append to 3 scalar columns"));
    for edit in ["push(inout a.x,1)", "a.x=Vec[int]()"] {
        rejected(
            &format!("struct P{{x:int}} fn main(){{var a=SoA[P]() {edit}}}"),
            "individual SoA column",
        );
    }
    rejected(
        "struct P{x:str} fn main(){let a=SoA[P]()}",
        "numeric or bool",
    );
    let p = Project::new("struct P{x:int} fn main(){let a=SoA[P]() println(a[0].x)}");
    assert!(stderr(&p.run(true)).contains("index out of bounds"));
}

#[test]
fn parallel_apps_preserve_record_order_and_errors() {
    let p = Project::new("");
    let file = p.0.join("input");
    let mut bytes = b"first_HIT\r\n".to_vec();
    bytes.extend(vec![b'x'; 8 * 1024 * 1024 + 3]);
    bytes.extend_from_slice(b"\nsecond_HIT\nthird_HIT");
    fs::write(&file, bytes).unwrap();
    let path = file.to_str().unwrap();
    assert_eq!(
        ok(example("apps/sgrep.sd", &["HIT", path], b"")),
        "first_HIT\r\nsecond_HIT\nthird_HIT\n"
    );
    assert_eq!(
        ok(example("apps/sgrep.sd", &["-c", "HIT", "third", path], b"")),
        "3\n"
    );
    let mut rows = b"B;-2.0\nA;3.0\nB;2.0\n".repeat(480000);
    rows.extend_from_slice(b"A;3.0");
    fs::write(&file, &rows).unwrap();
    assert_eq!(
        ok(example("apps/onebrc.sd", &[path], b"")),
        "{A=3.0/3.0/3.0, B=-2.0/0.0/2.0}\n"
    );
    rows.extend_from_slice(b"\nA;x");
    fs::write(&file, rows).unwrap();
    let failure = example("apps/onebrc.sd", &[path], b"");
    assert_eq!(failure.status.code(), Some(2));
    assert!(stderr(&failure).contains("missing temperature"));
}

#[test]
fn borrowed_string_views_keep_escaping_values_alive() {
    let src = r#"
        fn view(s:str)->str{
            let piece=s[1..4]
            return piece
        }
        fn mutate(inout s:str)->str{s="new" return "old"}
        fn replace(inout v:Vec[str])->str{
            v=Vec[str]()
            return "abc"
        }
        fn main(){
            let part=view("xa"+"bcy")
            var v=Vec[str]()
            push(inout v,part)
            assert(v[0]==part)
            assert(v[0]==replace(inout v))
            var x="o"+"ld"
            assert(x==mutate(inout x))
            println(part,x)
        }
    "#;
    check_both(src, "abc new\n");
}

#[test]
fn json_bounds_count_iteration_and_explicit_proofs() {
    let p = Project::new("fn main(){let a=[1,2] for x in a{println(x)} println(a[0])}");
    let out = ok(p.compile("explain", &["--json"]));
    assert!(
        out.contains(r#""bounds":{"checked":0,"proven":2}"#),
        "{out}"
    );
    assert_eq!(out.matches(r#""kind":"bounds.proven""#).count(), 2);
}

#[test]
fn inferred_array_elements_and_soa_rows() {
    check_both(
        r#"
        struct Pair[T]{ a:T, b:T }
        fn zero[T]()->Pair[T]{return Pair(0,0)}
        fn main(){
            let a=[Option.Some(1),Option.None,Option.Some(2)]
            assert(is_None(a[1]))
            var rows=SoA[Pair[int]]()
            push(inout rows,zero())
            println(rows.a[0],as_Some(a[2]))
        }
    "#,
        "0 2\n",
    );
    rejected(
        "fn main(){let a=[Option.Some(1),Option.Some(true)]}",
        "conflicting",
    );
}

#[test]
fn c_and_python_call_a_real_shared_library() {
    let p = Project::new(include_str!("ffi/main.sd"));
    fs::write(p.0.join("caller.c"), include_str!("ffi/caller.c")).unwrap();
    fs::write(p.0.join("caller.py"), include_str!("ffi/caller.py")).unwrap();
    let lib = if cfg!(target_os = "macos") {
        "libmain.dylib"
    } else {
        "libmain.so"
    };
    ok(p.compile("build", &["--lib", "--release"]));
    ok(p.compile("bind", &["--c"]));
    ok(p.compile("bind", &["--python"]));
    let header = fs::read_to_string(p.0.join("main.h")).unwrap();
    assert!(header.contains("const double *") && !header.contains("sdeep_local"));
    ok(Command::new("clang")
        .current_dir(&p.0)
        .args([
            "-std=c99", "-Wall", "-Werror", "-pthread", "caller.c", lib, "-o", "caller",
        ])
        .arg(format!("-Wl,-rpath,{}", p.0.display()))
        .output()
        .unwrap());
    assert_eq!(
        ok(Command::new(p.0.join("caller")).output().unwrap()),
        "C OK\n"
    );
    assert_eq!(
        ok(Command::new("python3")
            .current_dir(&p.0)
            .env_remove("SDEEP_LIBRARY")
            .arg("caller.py")
            .output()
            .unwrap()),
        "Python OK\n"
    );
}

#[test]
fn sanitized_c_abi() {
    let out = ok(Command::new("python3")
        .args([
            "bench/sanitize.py",
            "--compiler",
            COMPILER,
            "--kind",
            "address",
            "--ffi-only",
        ])
        .output()
        .unwrap());
    assert!(out.contains("address C ABI passed"));
}

#[test]
fn unsupported_exports_fail_before_linking_or_binding() {
    for src in [
        "pub fn last_error() -> int {return 1}",
        "pub fn f(x:Vec[int]){}",
        "struct R{x:int} pub fn f(x:SoA[R]){}",
        "import std.map pub fn f(x:Map[int,int]){}",
        "pub fn f()->str{return \"unsafe\"}",
        "pub fn f()->Vec[int]{return Vec[int]()}",
        "pub fn f[T](x:T){}",
        "pub fn f(inout x:int){}",
        "pub fn f(move x:str){}",
        "pub fn f(x:[str]){}",
        "pub fn f(x:[bool]){}",
    ] {
        let p = Project::new(src);
        for (action, flag) in [
            ("build", "--lib"),
            ("bind", "--c"),
            ("bind", "--python"),
            ("bind", "--ts"),
            ("bind", "--node"),
        ] {
            let bad = p.compile(action, &[flag]);
            assert_eq!(bad.status.code(), Some(1), "{src}");
            assert!(stderr(&bad).contains("C ABI"), "{}", stderr(&bad));
        }
    }
    let p = Project::new("fn helper(){}");
    assert!(stderr(&p.compile("build", &["--lib"])).contains("at least one pub fn"));
}

#[test]
fn disjoint_parallel_columns_and_scope_guards() {
    let p = Project::new(include_str!("parallel_columns.sd"));
    for workers in ["1", "10"] {
        assert_eq!(
            ok(p.compile("run", &["--workers", workers, "--release"])),
            "10007\n"
        );
    }
    let log = ok(p.compile("explain", &[]));
    // The callback can also be called with an unrelated, shorter input.
    assert_eq!(log.matches("dynamic index").count(), 1, "{log}");
    assert_eq!(log.matches("check omitted").count(), 3, "{log}");
    for (call, msg) in [
        ("par_for(work,p.v,inout p.v)", "overlaps"),
        ("clear(inout p.x)", "individual SoA"),
        ("push(inout p.x,3)", "individual SoA"),
        ("p.x=Vec[int]()", "individual SoA"),
        ("let work=99 par_for(work,p.v,inout p.x)", "shadows"),
    ] {
        rejected(&format!("struct P{{x:int,v:int}} fn work(i:int,v:Vec[int],inout x:int){{}} fn clear(inout x:Vec[int]){{x=Vec[int]()}} fn main(){{var p=SoA[P]() {call}}}"),msg)
    }
}

#[test]
fn structured_checks_report_source_and_prelude() {
    let p = Project::new("import other\nfn main(){other.f()}");
    let sub = p.0.join("other.sd");
    fs::write(&sub, "pub fn f(){\n    println(\"bad\", missing)\n}").unwrap();
    let bad = p.compile("check", &["--json"]);
    assert_eq!(bad.status.code(), Some(1));
    assert!(bad.stderr.is_empty());
    let s = String::from_utf8(bad.stdout).unwrap();
    assert!(
        s.contains(r#""ok":false"#)
            && s.contains(r#"other.sd","line":2,"column":20"#)
            && s.contains(r#"\"bad\", missing"#),
        "{s}"
    );
    fs::write(sub, "pub fn f(){}").unwrap();
    assert!(ok(p.compile("check", &["--json"])).contains(r#""ok":true"#));
    let d = ok(p.compile("describe", &["--json"]));
    assert!(d.contains(r#""prelude":false,"kind":"fn","name":"main""#));
    assert!(d.contains(r#""prelude":true,"kind":"enum","name":"Option""#));
}

#[test]
fn native_cache_skips_clang_and_tracks_imports_flags_and_corruption() {
    use std::os::unix::fs::PermissionsExt;
    let p = Project::new("import lib fn main(){println(lib.number())}");
    let sub = p.0.join("lib.sd");
    fs::write(&sub, "pub fn number()->int{return 1}").unwrap();
    let shim = p.0.join("clang");
    fs::write(
        &shim,
        "#!/bin/sh\necho invoked >> calls\nPATH=\"$REAL_PATH\" exec clang \"$@\"\n",
    )
    .unwrap();
    fs::set_permissions(&shim, fs::Permissions::from_mode(0o755)).unwrap();
    let run = |args: &[&str]| {
        let path = env::var("PATH").unwrap();
        ok(Command::new(COMPILER)
            .current_dir(&p.0)
            .env("REAL_PATH", &path)
            .env("PATH", format!("{}:{path}", p.0.display()))
            .env("TMPDIR", &p.0)
            .args(args)
            .output()
            .unwrap())
    };
    let count = || {
        fs::read_to_string(p.0.join("calls"))
            .unwrap()
            .lines()
            .count()
    };
    run(&["build", "main.sd", "-o", "program"]);
    assert_eq!(run(&["run", "main.sd"]), "1\n");
    assert_eq!(count(), 1);
    let root = fs::read_dir(&p.0)
        .unwrap()
        .flatten()
        .find(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("sdeep-artifacts-")
        })
        .unwrap()
        .path();
    let entry = fs::read_dir(root).unwrap().next().unwrap().unwrap().path();
    fs::write(entry.join("image"), b"incomplete").unwrap();
    assert_eq!(run(&["run", "main.sd"]), "1\n");
    assert_eq!(run(&["run", "main.sd"]), "1\n");
    assert_eq!(count(), 2);
    fs::write(&sub, "pub fn number()->int{return 2}").unwrap();
    assert_eq!(run(&["run", "main.sd"]), "2\n");
    run(&["run", "main.sd", "--release"]);
    run(&["run", "main.sd", "--release"]);
    assert_eq!(count(), 4);
    run(&["build", "main.sd", "--no-cache", "--release"]);
    assert_eq!(count(), 5);
}

#[test]
fn reserve_preserves_lengths_data_and_column_invariants() {
    check_both(
        r#"
        struct P{x:int, y:bool}
        fn main(){
            var v=Vec[str]()
            reserve(inout v,0)
            push(inout v,"te"+"st")
            reserve(inout v,10000)
            reserve(inout v,2)
            var p=SoA[P]()
            reserve(inout p,20)
            for i in 0..50{push(inout p,P(i,true))}
            reserve(inout p,1000)
            println(len(v),v[0],len(p),p[49].x,p.y[0])
        }
    "#,
        "1 test 50 49 true\n",
    );
    rejected(
        "struct P{x:int} fn main(){var p=SoA[P]() reserve(inout p.x,300)}",
        "individual SoA",
    );
    for bad in ["-1", "9223372036854775807"] {
        let p = Project::new(&format!(
            "fn main(){{var a=Vec[int]() reserve(inout a,{bad})}}"
        ));
        assert!(stderr(&p.run(true)).contains("invalid allocation size"));
    }
}

#[test]
fn resize_zeroes_new_scalars_and_updates_bounds() {
    check_both(include_str!("resize.sd"), "42 65537 99\n");
    let p = Project::new("struct P{x:int,y:int} fn main(){var p=SoA[P]() resize(inout p,100) for i in 0..len(p){p.x[i]=i} for i in 0..len(p){p.y[i]=p.x[i]}}");
    let report = ok(p.compile("explain", &["--json"]));
    assert!(
        report.contains("\"checked\":0") && report.contains("\"proven\":3"),
        "{report}"
    );
    for src in [
        "var p=SoA[P]() resize(inout p,2) resize(inout p,1) println(p.y[1])",
        "var p=Vec[int]() resize(inout p,2) for i in 0..len(p){resize(inout p,0) println(p[i])}",
    ] {
        let p = Project::new(&format!("struct P{{x:int,y:int}} fn main(){{{src}}}"));
        assert!(stderr(&p.run(true)).contains("out of bounds"));
    }
    for size in ["-1", "1152921504606846976"] {
        for ty in ["Vec[float]", "SoA[P]"] {
            let p = Project::new(&format!(
                "struct P{{x:u8,y:int}} fn main(){{var v={ty}() resize(inout v,{size})}}"
            ));
            assert!(stderr(&p.run(true)).contains("invalid allocation size"));
        }
    }
    for ty in ["Vec[str]", "Vec[Vec[int]]", "Vec[P]"] {
        rejected(
            &format!("struct P{{x:int}} fn main(){{var p={ty}() resize(inout p,2)}}"),
            "expected resize",
        );
    }
    rejected(
        "struct P{x:int} fn main(){var p=SoA[P]() resize(inout p.x,2)}",
        "individual SoA",
    );
    rejected(
        "fn main(){var a=Vec[int]() resize(inout a,len(a))}",
        "overlaps",
    );
}

#[test]
fn json_validates_and_queries_with_and_without_vectorization() {
    let p = Project::new(include_str!("json.sd"));
    for opts in [
        &[][..],
        &["--release"][..],
        &["--release", "--no-pipeline"][..],
    ] {
        assert_eq!(ok(p.compile("run", opts)), "JSON OK\n");
    }
    let report = ok(p.compile("explain", &[]));
    assert!(report.contains("4 reductions"), "{report}");
    if !report.contains("Portable") {
        assert!(report.contains("shared nibble LUT"));
    }
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("ssse3") {
        let asm = ok(p.compile("asm", &["-o", "-"]));
        assert!(asm.contains("pshufb"), "{report}");
    }
}

#[test]
fn json_aggregation_from_native_c_and_python() {
    let p = Project::new("");
    let compile = |action: &str, flags: &[&str]| {
        Command::new(COMPILER)
            .current_dir(&p.0)
            .args([
                action,
                concat!(env!("CARGO_MANIFEST_DIR"), "/bench/transactions.sd"),
            ])
            .args(flags)
            .output()
            .unwrap()
    };
    let lib = if cfg!(target_os = "macos") {
        "libtransactions.dylib"
    } else {
        "libtransactions.so"
    };
    ok(compile("build", &["--lib", "--release", "-o", lib]));
    ok(compile("bind", &["--c", "-o", "transactions.h"]));
    ok(compile("bind", &["--python", "-o", "transactions.py"]));
    fs::write(p.0.join("caller.c"), include_str!("ffi/caller_json.c")).unwrap();
    fs::write(p.0.join("caller.py"), include_str!("ffi/caller_json.py")).unwrap();
    ok(Command::new("clang")
        .current_dir(&p.0)
        .args([
            "-std=c99", "-Wall", "-Werror", "caller.c", lib, "-o", "caller",
        ])
        .arg(format!("-Wl,-rpath,{}", p.0.display()))
        .output()
        .unwrap());
    assert_eq!(
        ok(Command::new(p.0.join("caller"))
            .current_dir(&p.0)
            .output()
            .unwrap()),
        "C JSON OK\n"
    );
    assert_eq!(
        ok(Command::new("python3")
            .current_dir(&p.0)
            .env("SDEEP_LIBRARY", p.0.join(lib))
            .arg("caller.py")
            .output()
            .unwrap()),
        "Python JSON OK\n"
    );
}

#[test]
fn bun_typescript_calls_native_library() {
    let p = Project::new(include_str!("ffi/main.sd"));
    ok(p.compile("bind", &["--ts"]));
    let ts = fs::read_to_string(p.0.join("main.ts")).unwrap();
    assert!(
        ts.contains("Float64Array") && ts.contains("sdeep_echo") && !ts.contains("sdeep_local")
    );
    if matches!(Command::new("bun").arg("--version").output(), Err(e) if e.kind()==std::io::ErrorKind::NotFound)
    {
        eprintln!("Bun unavailable, checked generator output only");
        return;
    }
    ok(p.compile("build", &["--lib", "--release"]));
    fs::write(p.0.join("caller.ts"), include_str!("ffi/caller.ts")).unwrap();
    assert_eq!(
        ok(Command::new("bun")
            .current_dir(&p.0)
            .env_remove("SDEEP_LIBRARY")
            .arg("caller.ts")
            .output()
            .unwrap()),
        "Bun OK\n"
    );
}

#[test]
fn json_matches_seeded_python_inputs() {
    let p = Project::new(
        r#"
        import std.json
        pub fn accepts(s: bytes) -> bool { return is_Ok(json.parse(s)) }
        pub fn matches(s: bytes, target: bytes) -> bool {
            let parsed = json.parse(s)
            if is_Err(parsed) { return false }
            let d = as_Ok(move(parsed))
            let item = json.string(d,0)
            return is_Some(item) and as_Some(item) == target
        }
    "#,
    );
    ok(p.compile("build", &["--lib", "--release"]));
    ok(p.compile("bind", &["--python"]));
    fs::write(p.0.join("oracle.py"), include_str!("ffi/json_oracle.py")).unwrap();
    assert_eq!(
        ok(Command::new("python3")
            .current_dir(&p.0)
            .env_remove("SDEEP_LIBRARY")
            .env_remove("PYTHONOPTIMIZE")
            .arg("oracle.py")
            .output()
            .unwrap()),
        "JSON oracle OK\n"
    );
}

#[test]
fn json_parallel_numbers_and_transaction_boundaries() {
    let p = Project::new(include_str!("json_parallel.sd"));
    assert_eq!(
        ok(p.compile("run", &["--workers", "10", "--release"])),
        "parallel JSON OK\n"
    );
    let data = p.0.join("rows");
    // Exactly 8 MiB before the suffix, one record spanning several splits.
    let row = r#"{"active":true,"amount":1}"#;
    let mut prefix = format!("{row}\r\n").into_bytes();
    prefix.resize(8388608 - row.len() - 1, b' ');
    prefix.extend_from_slice(row.as_bytes());
    prefix.push(b'\n');
    for workers in ["1", "10"] {
        let bin = p.0.join("transactions");
        ok(Command::new(COMPILER)
            .args([
                "build",
                "bench/transactions.sd",
                "--release",
                "--workers",
                workers,
                "-o",
            ])
            .arg(&bin)
            .output()
            .unwrap());
        for (suffix, expected) in [
            ("", "2\n"),
            (row, "3\n"),
            ("\n", "-1\n"),
            ("{bad}", "-1\n"),
            (r#"{"active":false,"amount":-1}"#, "-1\n"),
            (
                r#"{"active":true,"amount":9223372036854775805}"#,
                "9223372036854775807\n",
            ),
            (r#"{"active":true,"amount":9223372036854775806}"#, "-1\n"),
        ] {
            fs::write(&data, [&prefix[..], suffix.as_bytes()].concat()).unwrap();
            assert_eq!(
                ok(Command::new(&bin).arg(&data).output().unwrap()),
                expected
            );
        }
    }
}

#[test]
fn node_addon_calls_native_library() {
    let p = Project::new(include_str!("ffi/main.sd"));
    ok(p.compile("bind", &["--node"]));
    let ts = fs::read_to_string(p.0.join("main.node.d.ts")).unwrap();
    assert!(ts.contains("Float64Array") && ts.contains("bigint") && !ts.contains("local"));
    let mut includes: Vec<_> = env::var_os("NODE_INCLUDE_DIR")
        .map(PathBuf::from)
        .into_iter()
        .collect();
    let Ok(node) = Command::new("node")
        .args(["-p", "process.execPath"])
        .output()
    else {
        eprintln!("Node unavailable, checked generator output only");
        return;
    };
    let path = PathBuf::from(ok(node).trim());
    if let Some(prefix) = path.parent().and_then(Path::parent) {
        includes.push(prefix.join("include/node"));
    }
    includes.extend(
        [
            "/usr/include/node",
            "/usr/local/include/node",
            "/opt/homebrew/include/node",
        ]
        .map(PathBuf::from),
    );
    let Some(include) = includes.iter().find(|p| p.join("node_api.h").is_file()) else {
        eprintln!("Node headers unavailable, checked generator output only");
        return;
    };
    let flags = if cfg!(target_os = "macos") {
        &[
            "-bundle",
            "-undefined",
            "dynamic_lookup",
            "-Wl,-rpath,@loader_path",
        ][..]
    } else {
        &["-shared", "-Wl,-rpath,$ORIGIN"][..]
    };
    ok(p.compile("build", &["--lib", "--release"]));
    fs::write(p.0.join("caller.cjs"), include_str!("ffi/caller.cjs")).unwrap();
    ok(Command::new("clang")
        .current_dir(&p.0)
        .args(flags)
        .args(["-std=c99", "-Wall", "-Werror", "-fPIC", "-I"])
        .arg(include)
        .args(["main.node.c", "-L.", "-lmain", "-o", "main.node"])
        .output()
        .unwrap());
    assert_eq!(
        ok(Command::new("node")
            .current_dir(&p.0)
            .arg("caller.cjs")
            .output()
            .unwrap()),
        "Node OK\n"
    );
}

#[test]
fn posix_files_environment_time_and_exit() {
    let p = Project::new(include_str!("os.sd"));
    for flags in [&[][..], &["--release"][..]] {
        ok(p.compile("build", flags));
        let exe = p.0.join("main");
        assert_eq!(
            ok(Command::new(&exe)
                .current_dir(&p.0)
                .env("SDEEP_TEST", "hello")
                .env_remove("SDEEP_MISSING_7")
                .output()
                .unwrap()),
            "OS OK\n"
        );
        let out = Command::new(&exe).arg("exit").output().unwrap();
        assert_eq!(out.status.code(), Some(23));
        assert_eq!(out.stdout, b"flushed");
    }
}

#[test]
fn tcp_loopback_and_http_json() {
    let p = Project::new(include_str!("net.sd"));
    for host in ["127.0.0.1", "::1"] {
        if host == "::1" && std::net::TcpListener::bind("[::1]:0").is_err() {
            eprintln!("IPv6 loopback unavailable");
            continue;
        }
        assert_eq!(ok(p.compile("run", &["--release", "--", host])), "TCP OK\n");
    }
    let service = Project::new(include_str!("../examples/http_json.sd"));
    ok(service.compile("build", &["--release"]));
    assert_eq!(
        ok(Command::new("python3")
            .args(["-B", "tests/http_json.py"])
            .arg(service.0.join("main"))
            .output()
            .unwrap()),
        "HTTP OK\n"
    );
}

#[test]
fn formatter_preserves_literals_comments_and_behavior() {
    let src = "fn  main( ) {\r\n   // hi\r\nlet x=1+2 // sum\r\nprintln( \"//  {} λ\" ,x)\r\n}";
    let p = Project::new(src);
    let path = p.0.join("main.sd");
    assert!(!p.compile("fmt", &["--check"]).status.success());
    assert_eq!(fs::read_to_string(&path).unwrap(), src);
    let expected = ok(p.run(false));
    ok(p.compile("fmt", &[]));
    let formatted = fs::read_to_string(&path).unwrap();
    assert_eq!(
        formatted,
        "fn main() {\n    // hi\n    let x = 1 + 2 // sum\n    println(\"//  {} λ\", x)\n}\n"
    );
    ok(p.compile("fmt", &["--check"]));
    ok(p.compile("fmt", &[]));
    assert_eq!(fs::read_to_string(path).unwrap(), formatted);
    assert_eq!(ok(p.run(false)), expected);
    let bad = Project::new("fn main( {");
    assert!(!bad.compile("fmt", &[]).status.success());
    assert_eq!(
        fs::read_to_string(bad.0.join("main.sd")).unwrap(),
        "fn main( {"
    );
}

#[test]
fn project_defaults_overrides_and_library_mode() {
    let p = Project::new("fn main(){}");
    let root = p.0.join("demo");
    let init = |args: &[&str]| {
        Command::new(COMPILER)
            .current_dir(&p.0)
            .arg("init")
            .args(args)
            .output()
            .unwrap()
    };
    assert!(!init(&[]).status.success());
    assert_eq!(
        fs::read_to_string(p.0.join("main.sd")).unwrap(),
        "fn main(){}"
    );
    assert!(!p.0.join("superdeep.toml").exists());
    ok(init(&["demo"]));
    assert!(!init(&["demo"]).status.success());
    let run = |args: &[&str]| {
        Command::new(COMPILER)
            .current_dir(&root)
            .args(args)
            .output()
            .unwrap()
    };
    ok(run(&["check"]));
    assert_eq!(ok(run(&["run"])), "Hello, world!\n");
    assert!(ok(run(&["test"])).contains("1 passed"));
    ok(run(&["build"]));
    assert!(root.join("main").is_file());
    let manifest = root.join("superdeep.toml");
    fs::write(
        &manifest,
        "name = \"demo\"\nentry = 'custom.sd'\nworkers = 3 # default\n",
    )
    .unwrap();
    fs::write(
        root.join("custom.sd"),
        "fn main(){println(worker_count(),arg(0))}",
    )
    .unwrap();
    assert_eq!(ok(run(&["run", "--", "a"])), "3 a\n");
    assert_eq!(ok(run(&["run", "--workers", "4", "--", "b"])), "4 b\n");
    fs::write(&manifest, "[project]\nentry=\"custom.sd\"\nlib=true\n").unwrap();
    fs::write(
        root.join("custom.sd"),
        "pub fn plus(n:int)->int{return n+1} fn test_plus(){assert(plus(1)==2)}",
    )
    .unwrap();
    assert!(ok(run(&["check", "--json"])).contains("custom.sd"));
    ok(run(&["build"]));
    assert!(root
        .join(if cfg!(target_os = "macos") {
            "libcustom.dylib"
        } else {
            "libcustom.so"
        })
        .is_file());
    assert!(ok(run(&["test"])).contains("1 passed"));
    assert!(!run(&["run"]).status.success());
    for bad in [
        "workers=0",
        "workers=33",
        "lib=1",
        "lib=true\nlib=false",
        "unknown=true",
        "entry=123",
        "[other]",
    ] {
        fs::write(&manifest, bad).unwrap();
        assert!(!run(&["check"]).status.success(), "{bad}");
        ok(run(&["check", "main.sd"]));
    }
}

#[test]
fn methods_branches_and_scoped_lambdas() {
    let src = include_str!("ergonomics.sd");
    check_both(src, "ergonomics OK\n");
    let p = Project::new(src);
    let report = ok(p.compile("describe", &["--json"]));
    assert!(report.contains(r#""kind":"method","name":"get","owner":"Box""#));
    assert!(report.contains(r#""name":"self","type":"Box[T]","mode":"inout""#));
    ok(p.compile("fmt", &[]));
    ok(p.compile("fmt", &["--check"]));
    assert_eq!(ok(p.run(true)), "ergonomics OK\n");
    let project = Project::new("import models fn main(){println(models.create().value())}");
    fs::write(project.0.join("models.sd"),"pub struct Model { n:int } impl Model { pub fn value(self)->int{return self.n} } pub fn create()->Model{return Model(42)}").unwrap();
    assert_eq!(ok(project.run(true)), "42\n");
}

#[test]
fn nested_index_method_receivers() {
    check_both(
        r#"
        struct Box[T] { value: T }
        impl[T] Box[T] { fn get(self) -> T { return self.value } }
        struct Indices { b: Vec[int] }
        fn main() {
            let xs = [Box(10), Box(20), Box(30)]
            let ys = [2, 0, 1]
            let zs = [1, 2, 0]
            let i = 0
            var a = Indices(Vec[int]())
            push(inout a.b, 1)
            println(xs[ys[i]].get(), xs[ys[zs[i]]].get(), xs[a.b[i]].get())
        }
        "#,
        "30 10 20\n",
    );
    for invalid in ["xs[[i]]", "xs[ys[i,j]]", "xs[i,j]"] {
        rejected(
            &format!("fn main(){{ let xs=[1] println({invalid}.get()) }}"),
            "expected a single index expression",
        );
    }
}

#[test]
fn value_branch_effects_and_lifetimes() {
    check_both(
        r#"
        fn read(x:int)->int{return x}
        fn main(){
            var x=0
            var total=0
            for i in 0..20 {
                let delta = if i % 2 == 0 { x += 1 x } else { x += 2 x }
                total += read(if delta > 0 { delta } else { 0 })
            }
            assert(x == 30 and total == 310)
            let suffix = if x > 1 { let a = "a" + to_str(total) a[1..len(a)] } else { "no" }
            let z = if true { match Option.Some(42) { Some(n) => n, None => 0 } } else { 0 }
            println(suffix,z)
        }
    "#,
        "310 42\n",
    );
    let p=Project::new("fn main(){var a=Vec[int]() resize(inout a,2) let i=if true{resize(inout a,0) 0}else{1} println(a[i])}");
    for release in [false, true] {
        let out = p.run(release);
        assert!(!out.status.success() && stderr(&out).contains("index out of bounds"));
    }
}

#[test]
fn methods_and_branches_reject_invalid_ownership_and_escape() {
    for (src, expected) in [
        ("struct A{x:int} impl A{fn set(inout self){self.x=1}} fn main(){let a=A(0) a.set()}","immutable"),
        ("struct A{x:int} impl A{fn take(move self){}} fn main(){let a=A(1) a.take() println(a.x)}","moved"),
        ("struct A{x:int} impl A{fn set(inout self,x:int){self.x=x}} fn main(){var a=A(1) a.set(a.x)}","overlaps"),
        ("struct A{x:int} impl A{fn bad(x:int){}} fn main(){}","requires self"),
        ("fn main(){let n=if true{1}else{false}}","expected"),
        ("fn main(){let n=if true{1}}","every branch"),
        ("fn main(){let x=match Option.Some(1){Some(n)=>n}}","non-exhaustive"),
        ("fn main(){let v=Vec[int]() let x=if true{v}else{v}}","unique"),
        ("fn main(){let v=Vec[int]() let x=if true{move(v)}else{Vec[int]()} println(len(v))}","moved"),
        ("fn main(){let f=|i| i+1}","scoped lambda"),
        ("fn escape()->int{return |i| i} fn main(){}","scoped lambda"),
        ("fn main(){var a=[1] par_for(|i| a[i],inout a)}","overlaps"),
        ("fn main(){var x=1 var a=[1] par_for(|i,inout v|{x+=1 v=x},inout a)}","immutable"),
        ("fn main(){var a=[1] par_for(|i| false,inout a)}","expected"),
        ("fn main(){var a=Vec[int]() push(inout a,1) println(a[if true{resize(inout a,0) 0}else{0}])}","overlaps"),
    ] {
        let out=Project::new(src).compile("check",&[]);
        assert!(!out.status.success() && stderr(&out).contains(expected),"{src}\n{}",stderr(&out));
    }
}

#[test]
fn generic_calls_rebind_different_receiver_modes() {
    check_both(
        r#"
        struct A { x:int }
        struct B { x:int }
        impl A { fn get(self)->int {return self.x} }
        impl B { fn get(move self)->int {return self.x} }
        fn consume[T](move t:T)->int {return t.get()}
        fn reverse[T](move t:T)->int {return t.get()+10}
        fn main(){
            var values=[0,0]
            par_for(|i| { if i==0 {consume(A(1))}else{consume(B(2))} },inout values)
            println(values[0],values[1],reverse(B(1)),reverse(A(2)))
        }
    "#,
        "1 2 11 12\n",
    );
}
#[test]
fn regex_priority_and_pathological_repetition() {
    check_both(include_str!("regex.sd"), "regex OK\n");
}

#[test]
fn regex_cli_streaming_and_parallel() {
    let p = Project::new("");
    let exe = p.0.join("sgrep");
    ok(Command::new(COMPILER)
        .args(["build", "apps/sgrep.sd", "--release", "-o"])
        .arg(&exe)
        .output()
        .unwrap());
    let path = p.0.join("input");
    let mut log = b"start ERROR42\n".to_vec();
    log.extend(b"other\n".repeat(1_500_000));
    log.extend_from_slice(b"mid ERROR17\nend ERROR23");
    fs::write(&path, log).unwrap();
    let query = |args: &[&str]| Command::new(&exe).args(args).arg(&path).output().unwrap();
    assert_eq!(
        ok(query(&["-E", r"ERROR\d+$"])),
        "start ERROR42\nmid ERROR17\nend ERROR23\n"
    );
    assert_eq!(ok(query(&["-c", "-E", r"ERROR[1-2][0-9]"])), "2\n");
    assert_eq!(ok(query(&["-c", "-E", "(WARN|ERROR)"])), "3\n");
    assert_eq!(ok(query(&["-c", "-E", "[0-9]+$"])), "3\n");
    assert_eq!(ok(query(&["-c", "-E", "^(start|mid|end)"])), "3\n");
    assert_eq!(query(&["-E", "ERROR["]).status.code(), Some(2));
    assert_eq!(query(&["-E", "^missing"]).status.code(), Some(1));
    assert_eq!(query(&["ERROR[1-2][0-9]"]).status.code(), Some(1));
    assert_eq!(
        ok(example(
            "apps/sgrep.sd",
            &["-E", "^$", "^a", "ab", "-"],
            b"ab\n\nb\na"
        )),
        "ab\n\na\n"
    );
    assert_eq!(
        ok(example("apps/sgrep.sd", &["-E", "-c", "", "-"], b"\nX\n")),
        "2\n"
    );
}

#[test]
fn regex_and_binary64_against_python() {
    let p = Project::new(include_str!("ffi/oracle9.sd"));
    ok(p.compile("build", &["--lib", "--release"]));
    ok(p.compile("bind", &["--python"]));
    fs::write(p.0.join("oracle.py"), include_str!("ffi/oracle9.py")).unwrap();
    let output = ok(Command::new("python3")
        .current_dir(&p.0)
        .env_remove("SDEEP_LIBRARY")
        .env_remove("PYTHONOPTIMIZE")
        .args(["-B", "oracle.py"])
        .output()
        .unwrap());
    assert!(output.contains("regex oracle OK 520 11440"));
    assert!(output.contains("binary64 oracle OK"));
    fs::write(p.0.join("regex12.py"), include_str!("ffi/regex12.py")).unwrap();
    let extra = ok(Command::new("python3")
        .current_dir(&p.0)
        .env_remove("SDEEP_LIBRARY")
        .env_remove("PYTHONOPTIMIZE")
        .args(["-B", "regex12.py"])
        .output()
        .unwrap());
    assert!(extra.contains("prefilter oracle OK 26000 10000"));
}

#[test]
fn migration_matches_and_recovers_in_process() {
    let p = Project::new(include_str!("../examples/migrate/accel.sd"));
    let lib = if cfg!(target_os = "macos") {
        "libmain.dylib"
    } else {
        "libmain.so"
    };
    ok(p.compile("build", &["--lib", "--release", "-o", lib]));
    ok(p.compile("bind", &["--python", "-o", "accel.py"]));
    let dir = Path::new("examples/migrate");
    let run = |name: &str, recovery: bool, data: &[u8]| {
        let mut cmd = Command::new("python3");
        cmd.env_remove("SDEEP_LIBRARY")
            .env("PYTHONPATH", &p.0)
            .arg("-B")
            .arg(dir.join(name));
        if recovery {
            cmd.arg("--demo-recovery");
        }
        let mut child = cmd
            .arg("-")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(data).unwrap();
        child.wait_with_output().unwrap()
    };
    let sample = include_bytes!("../examples/migrate/sample.ndjson");
    let expected = ok(run("pipeline_py.py", false, sample));
    assert_eq!(
        expected,
        "{\"events\":4,\"selected\":3,\"errors\":1,\"score\":12}\n"
    );
    let result = run("pipeline_sdeep.py", true, sample);
    assert!(
        stderr(&result).contains("invalid event on line 1"),
        "{}",
        stderr(&result)
    );
    assert_eq!(ok(result), expected);
    for bad in [
        b"{".as_slice(),
        b"{}",
        b"null",
        br#"{"path":9,"status":400,"latency_ms":0}"#,
        br#"{"path":"/","status":200,"latency_ms":-1}"#,
    ] {
        let input = [sample.as_slice(), bad].concat();
        for script in ["pipeline_py.py", "pipeline_sdeep.py"] {
            let out = run(script, false, &input);
            assert_eq!(out.status.code(), Some(2));
            assert_eq!(stderr(&out), "invalid event on line 5\n");
        }
    }
}
#[test]
fn contract_audit() {
    let src = include_str!("contracts.sd");
    check_both(src, "396 67 4 7\n");
    let p = Project::new(src);
    let description = ok(p.compile("describe", &["--json"]));
    assert!(description.contains(r#""verified":true,"requires":["#));
    for action in ["verify", "explain"] {
        let report = ok(p.compile(action, &["--json"]));
        for kind in [
            "requires",
            "ensures",
            "invariant",
            "bounds",
            "slice",
            "division",
        ] {
            assert!(report.contains(&format!("\"kind\":\"{kind}\"")));
        }
    }
    ok(p.compile("fmt", &[]));
    ok(p.compile("fmt", &["--check"]));
    ok(p.compile("ir", &["-o", "out.ll"]));
    let ir = fs::read_to_string(p.0.join("out.ll")).unwrap();
    assert!(ir.contains("@sd.$fast$at("));
    let sum = ir
        .split("define internal i64 @sd.sum(")
        .nth(1)
        .unwrap()
        .split("\n}")
        .next()
        .unwrap();
    assert!(sum.contains("@sd.$fast$at(") && !sum.contains("@rt.fail"));
}

#[test]
fn verifier_counterexamples() {
    for (src,why) in [
        ("verified fn bad(x:int)->int ensures(result>x){return x+1}","unproven ensures"),
        ("verified fn bad(x:int)->int ensures(result<x){return x-1}","unproven ensures"),
        ("verified fn bad(x:int)->int ensures(result>=0){return x*x}","unproven ensures"),
        ("verified fn bad(s:str,i:int) requires(i<len(s)){println(s[i])}","unproven bounds"),
        ("verified fn bad(s:str,i:int) requires(i>=0){println(s[0..i])}","unproven slice"),
        ("verified fn bad(x:int,y:int) requires(y!=0){println(x%y)}","unproven division"),
        ("verified fn bad(){var v=Vec[int]() resize(inout v,2) resize(inout v,0) println(v[1])}","unproven bounds"),
        ("fn zap(inout i:int){i=9} verified fn bad(){var i=0 zap(inout i) println(\"x\"[i])}","unproven bounds"),
        ("fn zap(inout v:Vec[int]){resize(inout v,0)} verified fn bad(inout v:Vec[int]) requires(len(v)>0){zap(inout v) println(v[0])}","unproven bounds"),
        ("fn f(i:int) requires(i>=0) requires(i<1){} verified fn bad(){f(1)}","unproven requires"),
        ("verified fn bad(){var i=0 while i<3{invariant(i<2) i+=1 continue}}","unproven invariant"),
        ("verified fn bad(){var i=0 while i<3{invariant(i>=0) i=0-1 break} println(\"x\"[i])}","unproven bounds"),
        ("verified fn bad(){var a=[0] par_for(|i| 1/i,inout a)}","unproven division"),
        ("fn f(x:int) requires(println(x)){}","pure"),
        ("fn f(inout x:int) requires(len(move(x))>0){}","pure"),
        ("fn f(x:int) requires(x){}","expected"),
        ("fn f(){invariant(true)}","loop body"),
        ("fn f(){let i=if true{invariant(Vec[int]()) 1}else{2}}","loop body"),
    ] {rejected(&format!("{src} fn main(){{}}"),why);}
    let p = Project::new("fn f(i:int,s:str) requires(i>=0){println(s[i])} fn main(){}");
    let out = p.compile("verify", &["--json"]);
    assert_eq!(out.status.code(), Some(1));
    let s = String::from_utf8(out.stdout).unwrap();
    assert!(
        s.contains("\"ok\":false")
            && s.contains("0 <= i < len(s)")
            && s.contains("\"known_facts\":[\"0 <= i\"")
    );
}

#[test]
fn checked_callees_cannot_forge_proofs() {
    for (src,trap) in [
        ("fn lie()->int ensures(result==0){return 100} verified fn main(){println(\"a\"[lie()])}","ensures failed"),
        ("fn f(x:int) requires(x>=0) requires(x<2){} fn main(){f(2)}","requires failed"),
        ("fn main(){var i=0 while i<2{invariant(i<2) i+=1 continue}}","invariant failed"),
        ("fn main(){var i=1 while false{invariant(i==0) i+=1}}","invariant failed"),
        ("fn f(inout x:int) ensures(x>0){x=0} fn main(){var x=1 f(inout x)}","ensures failed"),
    ] {
        for release in [false,true]{
            let out=Project::new(src).run(release);
            assert!(!out.status.success()&&stderr(&out).contains(trap),"{src} {}",stderr(&out));
        }
    }
}
#[test]
fn agent_examples_are_verified() {
    for doc in [
        include_str!("../AGENTS.md"),
        include_str!("../skills/superdeep/SKILL.md"),
    ] {
        let mut blocks = doc.split("```");
        blocks.next();
        let mut count = 0;
        while let Some(code) = blocks.next() {
            let p = Project::new(
                code.strip_prefix("sd\n")
                    .expect("use standalone sd examples"),
            );
            ok(p.compile("verify", &[]));
            ok(p.compile("run", &["--fast"]));
            count += 1;
            blocks.next().expect("unclosed example");
        }
        assert!(count > 0);
    }
}

#[test]
fn static_trait_dispatch() {
    let p = Project::new(include_str!("traits.sd"));
    ok(p.compile("fmt", &[]));
    ok(p.compile("fmt", &["--check"]));
    ok(p.compile("verify", &[]));
    let report = ok(p.compile("describe", &["--json"]));
    for field in [
        r#""kind":"trait""#,
        r#""bounds":{"R":"Reader[int]"}"#,
        r#""implements":"Reader[T]""#,
    ] {
        assert!(report.contains(field), "{field}");
    }
    assert_eq!(ok(p.compile("run", &["--fast"])), "42 42 3\n");
    assert_eq!(ok(p.run(true)), "42 42 3\n");
    ok(p.compile("ir", &["-o", "out.ll"]));
    let ir = fs::read_to_string(p.0.join("out.ll")).unwrap();
    assert!(ir.contains("call i64 @sd.$fast$$impl$Cell$read$") && !ir.contains("vtable"));
    let q=Project::new("import model\nfn read[T:model.Read](x:T)->int{return x.value()} fn main(){println(read(model.Item(23)))}");
    fs::write(q.0.join("model.sd"),"pub trait Read{fn value(self)->int} pub struct Item{n:int} impl Read for Item{pub fn value(self)->int{return self.n}}").unwrap();
    assert_eq!(ok(q.compile("run", &["--fast"])), "23\n");
}

#[test]
fn trait_contract_and_ownership_attacks() {
    let def="trait A{verified fn read(self,n:int)->int requires(n>0) ensures(result==n)} struct X{n:int}";
    for (src,why) in [
        ("impl A for X{fn wrong(self){}}","missing method"),
        ("impl A for X{fn read(inout self,n:int)->int{return n}}","signature mismatch"),
        ("impl A for X{fn read(self,n:int)->int requires(n>1){return n}}","contract mismatch"),
        ("impl A for X{fn read(self,n:int)->int{return 0}}","unproven ensures"),
        ("fn bad[T:A](x:T){x.typo()}","no method"),
        ("trait Never{fn get(self)->Unknown}","unknown type"),
        ("trait P{fn pos(self)->int ensures(result>0)} impl P for X{fn pos(self)->int{return 0}}","unproven ensures"),
        ("fn bad[T:Missing](x:T){}","unknown trait"),
        ("fn bad[T:A](x:T){x.read()}","argument count"),
        ("impl X{fn read(self,n:int)->int{return n}} fn g[T:A](x:T){} fn call(){g(X(0))}","does not implement"),
        ("impl A for X{fn read(self,n:int)->int{return n}} verified fn fail_it(){X(0).read(0)}","unproven requires"),
        ("trait Take{fn take(move self)} impl Take for X{fn take(move self){}} fn use_it(){let x=X(0) x.take() x.take()}","moved"),
        ("trait Set{fn set(inout self,x:int)} impl Set for X{fn set(inout self,x:int){self.n=x}} fn use_it(){var x=X(0) x.set(x.n)}","overlaps"),
        ("trait B[T]{fn take(self,x:T)} impl B[int] for X{fn take(self,x:int){}} fn need[T:B[str]](x:T){} fn run(){need(X(0))}","does not implement"),
    ] {rejected(&format!("{def} {src} fn main(){{}}"),why);}
}

#[test]
fn fast_cache_survives_edits() {
    let p = Project::new(
        "import helper\nfn test_ok(){assert(helper.value()>0)} fn main(){println(helper.value())}",
    );
    for n in [1, 2, 1] {
        fs::write(
            p.0.join("helper.sd"),
            format!("pub fn value()->int{{return {n}}}"),
        )
        .unwrap();
        let a = ok(p.compile("run", &["--fast"]));
        assert_eq!(a, format!("{n}\n"));
        assert_eq!(a, ok(p.run(true)));
        assert_eq!(a, ok(p.compile("run", &["--fast", "--no-cache"])));
        ok(p.compile("test", &["--fast"]));
    }
    assert!(!p.compile("run", &["--release", "--fast"]).status.success());
    let bad = Project::new("verified fn main(){println(2/0)}");
    assert!(stderr(&bad.compile("build", &["--fast"])).contains("unproven division"));
    let lib = Project::new(include_str!("ffi/main.sd"));
    ok(lib.compile("build", &["--fast", "--lib"]));
    ok(lib.compile("bind", &["--python"]));
    fs::write(lib.0.join("caller.py"), include_str!("ffi/caller.py")).unwrap();
    ok(Command::new("python3")
        .current_dir(&lib.0)
        .env_remove("SDEEP_LIBRARY")
        .env_remove("PYTHONOPTIMIZE")
        .args(["-B", "caller.py"])
        .output()
        .unwrap());
}
#[test]
fn flate_has_no_unproven_indices() {
    let source = include_str!("../std/flate.sd");
    let p = Project::new(&format!("{source}\nfn main() {{}}"));
    let dump = ok(p.compile("sdir", &[]));
    let (decoder, _) = dump.split_once("fn main ->").unwrap();
    let indices: Vec<_> = decoder
        .lines()
        .filter(|l| l.contains(" = Index("))
        .collect();
    assert!(!indices.is_empty());
    for index in indices {
        assert!(index.ends_with("[in bounds]"), "{index}");
    }
    let report = ok(p.compile("verify", &["--json"]));
    for line in decoder.lines().filter(|l| l.starts_with("fn ")) {
        let name = line.split_whitespace().nth(1).unwrap();
        assert!(
            report.contains(&format!(r#""name":"{name}","verified":true"#)),
            "{name}"
        );
    }
}

#[test]
fn verified_decompression_oracle() {
    let direct = Project::new(include_str!("../std/flate.sd"));
    ok(direct.compile("verify", &[]));

    for profile in [vec!["--lib"], vec!["--release", "--lib"]] {
        let p = Project::new(include_str!("../examples/flate/codec.sd"));
        let report = ok(p.compile("verify", &["--json"]));
        assert!(report.contains("\"name\":\"m1$symbol\",\"verified\":true"));
        ok(p.compile("build", &profile));
        ok(p.compile("bind", &["--python", "-o", "codec.py"]));
        fs::write(p.0.join("oracle.py"), include_str!("ffi/flate_oracle.py")).unwrap();
        let output = ok(Command::new("python3")
            .current_dir(&p.0)
            .env_remove("SDEEP_LIBRARY")
            .env_remove("PYTHONOPTIMIZE")
            .args(["-B", "oracle.py"])
            .output()
            .unwrap());
        let count = output.strip_prefix("flate oracle OK ").unwrap();
        assert!(
            count
                .split_whitespace()
                .next()
                .unwrap()
                .parse::<usize>()
                .unwrap()
                >= 48_855
        );
    }
}
#[test]
fn step13_contracts_and_effects() {
    let p = Project::new(include_str!("step13.sd"));
    for flags in [
        &[][..],
        &["--release"],
        &["--fast"],
        &["--fast", "--no-cache"],
    ] {
        assert_eq!(ok(p.compile("run", flags)), "99 99 24 10 17 2 sample-ok\n");
    }
    let d = ok(p.compile("describe", &["--json"]));
    assert!(
        d.contains("\"invariants\":[\"")
            && d.contains("old(len(v))")
            && d.contains("\"total\":true")
    );
    let proofs = ok(p.compile("verify", &["--json"]));
    for k in ["termination", "overflow", "ensures", "requires"] {
        assert!(proofs.contains(&format!(r#""kind":"{k}""#)));
    }
    ok(p.compile("fmt", &["--check"]));
    let p = Project::new("struct P {x:int invariant(x>0)} fn main(){let p=P(0) println(p.x)}");
    for flags in [&["--fast"][..], &["--release"]] {
        let bad = p.compile("run", flags);
        assert!(
            !bad.status.success() && stderr(&bad).contains("requires failed"),
            "{}",
            stderr(&bad)
        );
    }
    check_both("verified fn replace(inout n:int)->int ensures(result==old(n)) ensures(n==old(n)+2){let prev=n n+=2 return prev} verified fn main(){var x=1 let y=replace(inout x) let xs=[2,4,6,8] println(xs[x],xs[y])}", "8 4\n");
}

#[test]
fn step13_rejects_unsound_proofs() {
    for (src, expected) in [
        ("fn f(x:int) requires(old(x)>0){}", "old(expr)"),
        ("fn f(x:int) ensures(old(old(x))>0){}", "old(expr)"),
        (
            "fn f(x:int)->int ensures(old(result)>0){return x}",
            "unknown contract parameter",
        ),
        ("fn f(x:str) ensures(old(x)==x){}", "old requires"),
        (
            "verified fn f(inout x:int) ensures(x==old(x)){x+=1}",
            "unproven ensures",
        ),
        (
            "verified fn clear(inout v:Vec[int]) ensures(len(v)==old(len(v))){resize(inout v,0)}",
            "unproven ensures",
        ),
        (
            "struct P{x:int invariant(x>0)} verified fn f(){let p=P(-1)}",
            "unproven requires",
        ),
        (
            "struct P{x:int invariant(x>0)} fn f(){var p=P(4) p.x=0}",
            "entire struct",
        ),
        (
            "struct P{x:int invariant(x>0)} fn f(){var ps=[P(1)] ps[0].x=0}",
            "entire struct",
        ),
        (
            "struct P{x:int invariant(x>0)} fn f(){var ps=SoA[P]()}",
            "SoA",
        ),
        ("pure fn f(){println(3)}", "pure"),
        ("pure fn f(inout n:int){n+=1}", "pure"),
        (
            "fn other(){fail(\"oops\")} no_panic fn f(){other()}",
            "no_panic",
        ),
        ("no_panic fn f(x:int){assert(x==1)}", "unproven assert"),
        ("no_panic fn f(x:int)->int{return 1<<x}", "unproven shift"),
        ("checked fn f(x:int)->int{return -x}", "unproven overflow"),
        ("checked fn f(inout x:int){x*=2}", "unproven overflow"),
        ("total fn f(){g()} total fn g(){f()}", "recursive cycle"),
        (
            "total fn f(){while true {continue}}",
            "unproven termination",
        ),
        (
            "total fn f(n:int){var i=0 while i<n{if i==5{continue} i+=1}}",
            "unproven termination",
        ),
        ("fn f(){let a=|x|x+1 println(a(2,3))}", "closure arguments"),
        ("fn f(){let a=|x|a(x) println(a(1))}", "recursive"),
        (
            "fn f(){let a=[1] let b=|i|a[i] println(b(0))}",
            "closure captures",
        ),
    ] {
        let p = Project::new(&format!("{src} fn main(){{}}"));
        let bad = p.compile("check", &[]);
        assert!(
            !bad.status.success() && stderr(&bad).contains(expected),
            "{src}: {}",
            stderr(&bad)
        );
    }
}

#[test]
fn step13_counterexamples() {
    let p = Project::new(
        r#"
        checked fn overflow(x:int)->int{return x+1}
        verified fn bad(s:str,i:int)->int requires(i>=0){return s[i]}
        verified fn wrap(x:int)->int ensures(result>x){return x+1}
        verified fn limited(n:int)->int requires(n>0){return 12/n}
        verified fn caller(n:int)->int requires(n>=0){return limited(n)}
        verified fn false_alarm(n:int)->int ensures(result>=0){return n & 1}
    "#,
    );
    let out = p.compile("verify", &["--json"]);
    assert!(!out.status.success());
    let report = String::from_utf8(out.stdout).unwrap();
    for (name, model) in [
        ("overflow", r#"{"x":9223372036854775807}"#),
        ("bad", r#"{"len(s)":0,"i":0}"#),
        ("wrap", r#"{"x":9223372036854775807}"#),
        ("caller", r#"{"n":0}"#),
        ("false_alarm", "null"),
    ] {
        let proof = report
            .split(&format!(r#""function":"{name}""#))
            .nth(1)
            .unwrap()
            .split("\"suggestion\"")
            .next()
            .unwrap();
        assert!(
            proof.contains(&format!(r#""counterexample":{model}"#)),
            "{proof}"
        );
    }
}

#[test]
fn step13_pipeline_oracle() {
    let p = Project::new(
        r#"
        fn count(s:str)->int {return s.filter(|x| x==10).count()}
        fn main(){
            var state=73
            for i in 0..10000 {
                state=(state*251+11)%32749
                let a=[state, i-200, state%17, -state, 0, i, 9]
                let offset=i%17
                let plus=|x|x+offset
                println(a.filter(|x|x>0).map(plus).filter(|x|x<8192).sum(),a.map(|x|x*2).filter(|x|x>=30).count(),a.sum())
            }
            println(count("a\nb\n"))
        }
    "#,
    );
    let mut expect = String::new();
    let mut state = 73;
    for i in 0..10000 {
        state = (state * 251 + 11) % 32749;
        let a = [state, i - 200, state % 17, -state, 0, i, 9];
        let sum: i64 = a
            .iter()
            .filter(|&&x| x > 0)
            .map(|x| x + i % 17)
            .filter(|&x| x < 8192)
            .sum();
        let count = a.iter().filter(|&&x| x * 2 >= 30).count();
        expect += &format!("{sum} {count} {}\n", a.iter().sum::<i64>());
    }
    expect += "2\n";
    for flags in [
        &["--fast"][..],
        &["--release"],
        &["--release", "--no-pipeline"],
    ] {
        assert_eq!(ok(p.compile("run", flags)), expect);
    }
    assert!(ok(p.compile("sdir", &[])).contains("Scan"));
}

#[test]
fn step13_fast_edits_revalidate_guards() {
    let p = Project::new("import cfg verified fn main(){let a=[7,19] println(a[cfg.index()])}");
    for n in [0, 1, 2, 0] {
        fs::write(
            p.0.join("cfg.sd"),
            format!("pub verified fn index()->int ensures(result=={n}){{return {n}}}"),
        )
        .unwrap();
        let result = p.compile("run", &["--fast"]);
        if n == 2 {
            assert!(!result.status.success() && stderr(&result).contains("unproven bounds"));
        } else {
            assert_eq!(ok(result), if n == 0 { "7\n" } else { "19\n" });
        }
    }
}
#[test]
fn step13_incremental_verification() {
    use std::io::{BufRead, BufReader};
    let p = Project::new("");
    let mut child = Command::new(COMPILER)
        .current_dir(&p.0)
        .args(["verify", "main.sd", "--json", "--session"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut read = BufReader::new(child.stdout.take().unwrap());
    for (i, n) in ["1", "1", "0", "?", "2"].into_iter().enumerate() {
        fs::write(
            p.0.join("main.sd"),
            format!(
                "verified fn stable()->int{{return 4/2}} verified fn change()->int{{return 4/{n}}}"
            ),
        )
        .unwrap();
        writeln!(child.stdin.as_mut().unwrap()).unwrap();
        let mut line = String::new();
        assert!(read.read_line(&mut line).unwrap() > 0);
        assert!(
            line.contains(if matches!(i, 2 | 3) {
                r#""ok":false"#
            } else {
                r#""ok":true"#
            }),
            "{line}"
        );
        if i == 0 {
            assert!(line.contains(r#""reused_functions":0"#));
        }
        if i == 1 {
            assert!(!line.contains(r#""reused_functions":0"#));
        }
        if i == 2 {
            assert!(line.contains(r#""counterexample":{}"#));
        }
    }
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
}
#[test]
fn step13_weighted_scan_tails_and_overflow() {
    let p = Project::new(
        r#"
        fn weighted(s:str)->int {
            return s.filter(|x| x>=7 and x<=247).map(|v|v * 9223372036854775807 - 17).sum()
        }
        fn nonlinear(s:str)->int { return s.map(|x|x*x).sum() }
        fn main(){
            let data=read_file(arg(0))
            for i in 0..10000 {
                let n=(i*947)%2053
                let s=data[0..n]
                println(weighted(s),nonlinear(s))
            }
            println(weighted(data))
        }
    "#,
    );
    let data: Vec<u8> = (0..8_400_035)
        .map(|i| ((i * 43 + 29) % 256) as u8)
        .collect();
    fs::write(p.0.join("bytes"), &data).unwrap();
    let mut sums = vec![(0i64, 0i64)];
    let mut value = 0i64;
    let mut square = 0;
    for &x in &data {
        let x = x as i64;
        if (7..=247).contains(&x) {
            value = value.wrapping_add(x.wrapping_mul(i64::MAX).wrapping_sub(17));
        }
        square += x * x;
        if sums.len() <= 2053 {
            sums.push((value, square));
        }
    }
    let mut expected = String::new();
    for i in 0..10000 {
        let (a, b) = sums[(i * 947) % 2053];
        expected += &format!("{a} {b}\n");
    }
    expected += &format!("{value}\n");
    assert_eq!(
        ok(p.compile("explain", &[]))
            .matches("masked byte sum")
            .count(),
        1
    );
    for flags in [
        &["--release", "--workers", "4", "--", "bytes"][..],
        &["--release", "--no-pipeline", "--", "bytes"],
    ] {
        assert_eq!(ok(p.compile("run", flags)), expected);
    }
}
#[test]
fn no_panic_rejects_implicit_allocations() {
    let large = format!("let xs=[{}]", vec!["1"; 513].join(","));
    for modifier in ["no_panic", "total"] {
        for (body, why) in [
            ("let b=a+a", "string concatenation"),
            ("var s=a for i in 0..60 {s+=s}", "string concatenation"),
            (
                "var s=a let x=if true {s+=a 1}else{2}",
                "string concatenation",
            ),
            ("arena {let i=1}", "arena allocation"),
            ("while false {if true {arena {}}}", "arena allocation"),
            ("let xs=[1]", "array literals"),
            (large.as_str(), "array literals"),
        ] {
            let p = Project::new(&format!("{modifier} fn bad(a:str){{{body}}} fn main(){{}}"));
            for action in ["verify", "check"] {
                let out = p.compile(action, &[]);
                assert!(
                    !out.status.success()
                        && stderr(&out).contains(&format!("no_panic forbids {why}")),
                    "{modifier} {action}: {}",
                    stderr(&out)
                );
            }
        }
    }
    check_both("total fn size(xs:[int])->int{return len(xs)+1} fn main(){arena {let xs=[3,4] var s=\"a\" s+=\"b\" println(s+\"c\",size(xs))}}","abc 3\n");
}
#[test]
fn step15_collection_contracts() {
    let p = Project::new(include_str!("step15.sd"));
    ok(p.compile("verify", &["--json"]));
    for flags in [&[][..], &["--release"], &["--fast"]] {
        assert_eq!(ok(p.compile("run", flags)), "3 -1\n4\n");
    }
    let proof=Project::new("verified fn main(){let xs=[1,2,3] assert(sorted(xs)) assert(forall k in 0..len(xs) => xs[k]>0) assert(exists i in 0..len(xs) => xs[i]==2)}");
    ok(proof.compile("verify", &[]));
    ok(proof.compile("ir", &[]));
    let ir = fs::read_to_string(proof.0.join("main.ll")).unwrap();
    let main = ir
        .split("@sd.main(")
        .nth(1)
        .unwrap()
        .split("\n}")
        .next()
        .unwrap();
    assert!(!main.contains("br ") && !main.contains("@rt.require"));
    let adjacent = Project::new("verified fn ordered(a:[int]) requires(sorted(a)) ensures(forall i in 0..len(a)-1 => a[i]<=a[i+1]){}");
    ok(adjacent.compile("verify", &[]));
    let prefix="verified fn fill(inout a:[int],first:int) requires(0<=first and first<=len(a)) ensures(preserved(old(a),a,first)){for i in first..len(a){a[i]=1}} fn main(){}";
    ok(Project::new(prefix).compile("verify", &[]));
    // A non-proving caller enters via the checked boundary.
    for condition in [
        "sorted(xs)",
        "forall k in 0..len(xs) => xs[k]>=0",
        "exists k in 0..len(xs) => xs[k]==9",
    ] {
        let p=Project::new(&format!("fn requires_input(xs:[int]) requires({condition}) {{}} fn main(){{let xs=[1,-1] requires_input(xs)}}"));
        let bad = p.run(true);
        assert!(
            !bad.status.success() && stderr(&bad).contains("requires failed"),
            "{}",
            stderr(&bad)
        );
    }
}

#[test]
fn step15_collection_attacks() {
    let broken_search = include_str!("step15.sd").replace("return mid", "return -1");
    let bad = Project::new(&broken_search).compile("verify", &["--json"]);
    let report = String::from_utf8(bad.stdout).unwrap();
    assert!(
        !bad.status.success() && report.contains(r#""counterexample":{"len(xs)":"#),
        "{report}"
    );
    for src in [
        "verified fn bad(inout a:[int]) ensures(sorted(a)){}",
        "verified fn bad(inout a:[int]) requires(len(a)>0) ensures(preserved(old(a),a,len(a))){a[0]=7}",
        "verified fn bad(inout a:[int]) requires(len(a)>0) ensures(preserved(old(a),a,1)){for i in 0..len(a){a[i]=8}}",
        "verified fn bad(inout a:[int]) requires(len(a)>1) requires(sorted(a)) ensures(sorted(a)){a[0]=3}",
        "verified fn bad(inout a:[int]) ensures(forall k in 0..len(a) => a[k]==k){var j=0 while j<len(a){invariant(0<=j and j<=len(a)) invariant(forall k in 0..j => a[k]==k) a[j]=7 j+=1}}",
        "verified fn bad(a:[int]) ensures(exists i in 0..len(a) => a[i]==9){}",
        "verified fn bad(inout a:[int]) requires(len(a)>0) requires(forall k in 0..len(a) => a[k]==0) ensures(forall k in 0..len(a) => a[k]==0){a[0]=8}",
    ] {
        let p=Project::new(src);
        let out=p.compile("verify",&["--json"]);
        let report=String::from_utf8(out.stdout).unwrap();
        assert!(!out.status.success() && report.contains(r#""counterexample":{"len(a)":"#),"{src}\n{report}");
    }
    for src in [
        "fn bad(a:[int])->bool{return forall i in 0..len(a) => a[i]==0}",
        "verified fn bad(inout a:[int], b:[int]) requires(len(a)==len(b)) requires(sorted(b)) ensures(sorted(a)){}",
        "verified fn bad(inout a:[int], n:int) requires(len(a)>1) ensures(preserved(old(a),a,1)){if n>0 {a[0]=3}}",
        "fn smash(inout a:[int]){a[0]=9} verified fn bad(inout a:[int]) requires(len(a)>0) ensures(preserved(old(a),a,1)){smash(inout a)}",
        "verified fn bad(inout a:[int], b:[int]) ensures(preserved(old(b),a,len(a))){}",
        "verified fn bad(inout a:[int]) requires(len(a)>0) ensures(preserved(old(a),a,1)){let x=if true{a[0]=1 0}else{1}}",
        "verified fn bad(inout a:[int]) requires(len(a)>0) ensures(preserved(old(a),a,1)){var i=0 while i<2{i+=1 a[0]=i continue}}",
        "verified fn bad(inout a:Vec[int]) requires(len(a)>0) ensures(preserved(old(a),a,1)){resize(inout a,0) resize(inout a,1)}",
        "verified fn bad(inout a:[u8]) requires(len(a)>1) ensures(preserved(old(a),a,len(a))){copy_match(inout a,1,len(a),1)}",
        "verified fn bad(a:[int]) ensures(forall k in 0..len(a)+1 => a[k]==a[k]){}",
        "verified fn bad(a:[int]) ensures(forall k in 0..len(a) => a[k]==0){assert(sorted(a))}",
        "verified fn bad(inout a:[int]) requires(len(a)>0) requires(sorted(a)) ensures(sorted(a)){a[0]+=1}",
    ] {
        assert!(!Project::new(src).compile("verify",&[]).status.success(),"{src}");
    }
}

#[test]
fn step15_guarded_propagation() {
    check_both(
        r#"
    no_panic fn one(x:Option[int])->Option[int]{let v=x? return Option.Some(v+1)}
    total fn relay(x:Result[int,str])->Result[int,str]{let v=x? return Result.Ok(v)}
    fn main(){
        println(as_Some(one(Option.Some(4))),is_None(one(Option.None)))
        let text="error"+to_str(42)
        println(as_Ok(relay(Result.Ok(7))),as_Err(relay(Result.Err(text))))
    }"#,
        "5 true\n7 error42\n",
    );
    for effect in ["no_panic", "total"] {
        for (ty, projection) in [
            ("Option[int]", "as_Some"),
            ("Result[int,int]", "as_Ok"),
            ("Result[int,int]", "as_Err"),
        ] {
            let p = Project::new(&format!(
                "{effect} fn bad(x:{ty})->int{{return {projection}(x)}}"
            ));
            let out = p.compile("verify", &[]);
            assert!(
                !out.status.success() && stderr(&out).contains("no_panic"),
                "{}",
                stderr(&out)
            );
        }
    }
}

#[test]
fn step15_bulk_match() {
    // A stored block with an exact three-byte payload.
    check_both(
        r#"
    import std.flate
    fn main() {
        let data = "\x01\x03\x00\xfc\xffabc"
        var v = Vec[u8]()
        resize(inout v, 2)
        match flate.inflate_into(data, inout v) {
            Err(message) => { println(message) },
            Ok(n) => { fail("accepted a short buffer") }
        }
        resize(inout v, 3)
        match flate.inflate_into(data, inout v) {
            Err(message) => { fail(message) },
            Ok(n) => { println(n, int(v[0]), int(v[2])) }
        }
        match flate.inflate(data) {
            Err(message) => { fail(message) },
            Ok(out) => { println(len(out), int(out[1])) }
        }
    }"#,
        "output limit exceeded\n3 97 99\n3 98\n",
    );
    let src="verified fn expand(inout a:[u8], d:int, n:int) requires(0<d and d<=n and n<=len(a)){copy_match(inout a,d,n,d)}";
    let p = Project::new(&format!(
        r#"{src}
    fn main(){{
        var a=buffer(320,u8(0))
        for d in 1..64 {{
            for n in d..320 {{
                for i in 0..n {{a[i]=u8(if i<d {{i+1}} else {{0}})}}
                expand(inout a,d,n)
                for i in 0..n {{assert(int(a[i])==i%d+1)}}
            }}
        }}
        println(1)
    }}"#
    ));
    assert_eq!(ok(p.run(true)), "1\n");
    ok(p.compile("ir", &[]));
    let report = fs::read_to_string(p.0.join("main.ll")).unwrap();
    assert!(report.contains("call void @rt.copy.match"));
    for (first, end, distance) in [(0, 1, 1), (1, 3, 1), (1, 0, 1), (1, 1, 0), (1, 2, -1)] {
        let p = Project::new(&format!(
            "fn main(){{var a=buffer(2,u8(0)) copy_match(inout a,{first},{end},{distance})}}"
        ));
        assert!(!p.compile("verify", &[]).status.success());
        let out = p.run(false);
        assert!(!out.status.success() && stderr(&out).contains("invalid match range"));
    }
}
#[test]
fn step16_crc32() {
    let p = Project::new(
        r#"
        pub pure total fn checksum(seed:int, data:bytes, first:int, end:int)->int
        requires(0 <= first and first <= end and end <= len(data))
        ensures(0 <= result and result <= 4294967295) {
            return crc32_slice(seed, data, first, end)
        }
    "#,
    );
    ok(p.compile("verify", &[]));
    ok(p.compile("ir", &["--lib"]));
    let ir = fs::read_to_string(p.0.join("main.ll")).unwrap();
    assert!(!ir.contains("invalid CRC32 range"));
    let library = if cfg!(target_os = "macos") {
        "libtest.dylib"
    } else {
        "libtest.so"
    };
    ok(p.compile("build", &["--lib", "--release", "-o", library]));
    let out = ok(Command::new("python3")
        .args(["-B", "tests/ffi/crc32.py"])
        .arg(p.0.join(library))
        .output()
        .unwrap());
    assert!(out.contains("12288 CRC ranges OK"));
    let example = Project::new(
        r#"
        verified fn main() {
            let a = "123456789"
            let seed = crc32_slice(0,a,0,3)
            println(crc32_slice(seed,a,3,len(a)))
            let bytes = [u8(49),u8(50),u8(51)]
            println(crc32_slice(0,bytes,0,3))
        }"#,
    );
    for flags in [&["--fast"][..], &["--release"]] {
        assert_eq!(
            ok(example.compile("run", flags)),
            "3421780262\n2286445522\n"
        );
    }
    for (first, end) in [(-1, 0), (1, 0), (0, 4)] {
        let p = Project::new(&format!(
            r#"fn main(){{println(crc32_slice(0,"abc",{first},{end}))}}"#
        ));
        assert!(!p.compile("verify", &[]).status.success());
        let out = p.run(false);
        assert!(!out.status.success() && stderr(&out).contains("invalid CRC32 range"));
    }
}

#[test]
fn step16_quantifier_updates() {
    ok(Project::new(
        r#"
        verified fn adjacent(xs:[float]) requires(forall i in 0..len(xs)-1 => xs[i] <= xs[i+1]) {}
        verified fn put_first(inout a:[int]) requires(len(a)>0)
            requires(forall k in 0..len(a) => a[k]==0)
            ensures(forall k in 1..len(a) => a[k]==0) { a[0]=1 }
        verified fn offset(inout a:[int], i:int) requires(0<=i and i<len(a))
            requires(forall k in i..len(a) => a[k]==0)
            ensures(forall k in i+1..len(a) => a[k]==0) { a[i]=1 }
    "#,
    )
    .compile("verify", &[]));
    for src in [
        "verified fn bad(a:[float]) requires(sorted(a)) {}",
        "verified fn bad(inout a:[int]) requires(len(a)>0) requires(forall i in 0..len(a)=>a[i]==0) ensures(forall i in 0..len(a)=>a[i]==0){a[0]=1}",
        "verified fn bad(inout a:[int]) requires(len(a)>1) requires(forall i in 0..len(a)=>a[i]==0) ensures(forall i in 1..len(a)=>a[i]==0){a[0]=1 a[1]=2}",
        "verified fn bad(inout a:[int]) requires(len(a)>0) requires(exists i in 0..len(a)=>a[i]==0) ensures(exists i in 1..len(a)=>a[i]==0){a[0]=1}",
        "verified fn bad(inout a:[int]) requires(len(a)>1) requires(forall i in 0..len(a)=>a[i]==0) ensures(forall i in 1..len(a)=>a[i]==0){a[1]=7}",
    ] {
        assert!(!Project::new(src).compile("verify",&[]).status.success(),"{src}");
    }
}
#[test]
fn step16_lsp_stdio() {
    let p = Project::new("");
    let result = Command::new("python3")
        .args(["-B", "tests/lsp.py", COMPILER])
        .arg(&p.0)
        .output()
        .unwrap();
    assert!(result.stderr.is_empty(), "{}", stderr(&result));
    assert_eq!(ok(result), "LSP OK\n");
}

#[test]
fn step16_owned_growth() {
    // Two members with independent history, each expanding to "abcd" * 2048.
    check_both(
        r#"
        import std.flate
        fn main() {
            let member = "\x1f\x8b\x08\x00\x00\x00\x00\x00\x02\x03\xed\xc3\x01\x09\x00\x00\x08\x03\xb0\xac\xd7\xf7\xcf\x60\x0e\x61\x83\x65\xb6\x51\x55\x55\x55\x55\x55\x55\x55\x5f\x3f\x4f\x59\x0c\x3b\x00\x20\x00\x00"
            let data = member + member
            let hints = [-1, 0, 1, 1023, 8192, 16383, 16384, 20000, 9223372036854775807]
            for hint in hints {
                match flate.owned(data, true, hint) {
                    Err(message) => { fail(message) },
                    Ok(out) => {
                        assert(len(out) == 16384)
                        for i in 0..len(out) { assert(int(out[i]) == 'a' + i % 4) }
                    }
                }
            }
            match flate.gunzip(data) {
                Err(message) => { fail(message) },
                Ok(out) => { println(len(out), int(out[16383])) }
            }
        }"#,
        "16384 100\n",
    );
}

#[test]
fn step17_defensive_inputs() {
    let p = Project::new("");
    let result = Command::new("python3")
        .args(["-B", "tests/hardening.py", COMPILER])
        .arg(&p.0)
        .output()
        .unwrap();
    assert!(result.stderr.is_empty(), "{}", stderr(&result));
    assert_eq!(ok(result), "12300 seeded cases OK\n");
    check_both(include_str!("step17.sd"), "limits OK\n");
}

#[test]
fn step17_locked_packages_and_certificates() {
    let p = Project::new("");
    let result = Command::new("python3")
        .args(["-B", "tests/packages.py", COMPILER])
        .arg(&p.0)
        .output()
        .unwrap();
    assert!(result.stderr.is_empty(), "{}", stderr(&result));
    assert_eq!(ok(result), "packages and certificates OK\n");
}

#[test]
fn step18_frames_ownership_and_join() {
    check_both(include_str!("step18.sd"), "joined\nasync OK\n");
    let p = Project::new(include_str!("step18.sd"));
    let ir = ok(p.compile("sdir", &[]));
    assert!(ir.contains("async fn main") && ir.contains("spawn Call") && ir.contains("await Call"));
    ok(p.compile("ir", &[]));
    let llvm = fs::read_to_string(p.0.join("main.ll")).unwrap();
    assert!(llvm.contains("@llvm.coro.suspend") && llvm.contains("presplitcoroutine"));
    // A returning scope still owes the scheduler its outstanding children.
    check_both(
        "async fn log(n:int){println(n)} async fn main(){spawn log(9)}",
        "9\n",
    );
}

#[test]
fn step18_reject_task_escapes_and_invalid_effects() {
    for (source, reason) in [
        ("async fn f(){} fn main(){await f()}", "async fn"),
        ("async fn f(){} fn main(){spawn f()}", "async fn"),
        ("fn f(){} async fn main(){await f()}", "expects an async fn"),
        ("async fn f(){} async fn main(){f()}", "requires await"),
        ("async fn f()->int{return 2} async fn main(){spawn f()}", "returning void"),
        ("fn main(){async_join()}", "task scope"),
        ("async fn f(inout v:int){} async fn main(){var n=0; spawn f(inout n)}","cannot borrow"),
        ("async fn f(v:[int]){} async fn main(){let a=[1]; spawn f(a)}","cannot borrow"),
        ("async fn f(v:Vec[int]){} async fn main(){let a=Vec[int](); spawn f(a)}","cannot borrow"),
        ("async fn f(move v:Vec[int]){} async fn main(){let a=Vec[int](); spawn f(move(a)); println(len(a))}","moved"),
        ("pure async fn main(){async_join()}","incompatible"),
        ("async no_panic fn main(){async_join()}","incompatible"),
        ("total async fn main(){async_join()}","incompatible"),
        ("async fn f(){} pure fn main(){await f()}","async fn"),
        ("async fn f(){} no_panic fn main(){await f()}","async fn"),
        ("async fn f(){} total fn main(){await f()}","async fn"),
    ] {
        let p = Project::new(source);
        let result = p.compile("check", &["--json"]);
        let msg=String::from_utf8(result.stdout).unwrap();
        assert_eq!(result.status.code(),Some(1),"{source}: {msg}");
        assert!(msg.contains(reason)&&msg.contains(r#""line":1,"column":"#),"{source}: {msg}");
    }
}

#[test]
fn step18_proofs_survive_suspension() {
    for (guard, success) in [("", false), ("if i<0 or i>=len(s){return 0}", true)] {
        let source=format!("async fn tick(){{}} pub async fn get(s:str,i:int)->int{{{guard} await tick();return s[i]}} async fn main(){{println(await get(\"x\",0))}}");
        let p = Project::new(&source);
        let result = p.compile("verify", &["--json"]);
        let msg = String::from_utf8(result.stdout).unwrap();
        assert_eq!(result.status.success(), success, "{msg}");
        assert!(msg.contains(r#""kind":"bounds""#), "{msg}");
    }
}

#[test]
fn step18_network_lsp_and_format() {
    let p = Project::new("");
    let result = Command::new("python3")
        .args(["-B", "tests/async18.py", "--compiler", COMPILER])
        .arg(&p.0)
        .output()
        .unwrap();
    assert!(result.stderr.is_empty(), "{}", stderr(&result));
    assert_eq!(ok(result), "async network OK\n");
}

#[test]
fn step18_async_buffers_survive_suspension() {
    let source = r#"
        import std.time

        fn sync_stack(x: int) -> int {
            let a = [x, x + 1, x + 2, x + 3]
            return a[0] + a[3]
        }

        async fn worker(id: int) {
            let a = [id, id + 1, id + 2, id + 3]
            let f = [float(id), float(id) + 0.5]
            let flags = [id % 2 == 0, id % 2 == 1]
            let buf = buffer(512, id)
            await time.async_sleep_ms(1)
            assert(a[0] == id and a[1] == id + 1 and a[2] == id + 2 and a[3] == id + 3)
            assert(f[0] == float(id) and f[1] == float(id) + 0.5)
            assert(flags[0] == (id % 2 == 0) and flags[1] == (id % 2 == 1))
            assert(buf[0] == id and buf[255] == id and buf[511] == id)
        }

        async fn early_return(x: int) -> int {
            let a = [x, x * 2, x * 3]
            await time.async_sleep_ms(0)
            if x > 0 { return a[2] }
            return a[0]
        }

        async fn main() {
            assert(sync_stack(5) == 13)
            for i in 0..40 {
                spawn worker(i)
            }
            var i = 0
            while i < 64 {
                let row = [i, i + 100]
                await time.async_sleep_ms(0)
                assert(row[0] == i and row[1] == i + 100)
                i += 1
                if i == 32 { continue }
                if i == 50 { break }
            }
            arena {
                let scratch = [11, 22, 33, 44]
                let block = buffer(256, 7)
                await time.async_sleep_ms(0)
                assert(scratch[1] == 22 and block[255] == 7)
            }
            assert(await early_return(4) == 12)
            async_join()
            println("buffers OK")
        }
    "#;
    let p = Project::new(source);
    for flags in [&[][..], &["--fast"], &["--release"]] {
        assert_eq!(ok(p.compile("run", flags)), "buffers OK\n");
    }
    ok(p.compile("ir", &["-o", "out.ll"]));
    let ir = fs::read_to_string(p.0.join("out.ll")).unwrap();
    let sync_ir = ir
        .split("define internal i64 @sd.sync_stack(")
        .nth(1)
        .unwrap()
        .split("\n}")
        .next()
        .unwrap();
    assert!(sync_ir.contains("alloca [4 x i64]"), "{sync_ir}");
    let async_ir = ir
        .split("define internal void @task.worker(")
        .nth(1)
        .unwrap()
        .split("\n}")
        .next()
        .unwrap();
    assert!(
        !async_ir.contains("alloca [4 x i64]")
            && !async_ir.contains("alloca [512 x i64]")
            && async_ir.contains("@rt.buffer(")
            && async_ir.contains("@rt.free("),
        "{async_ir}"
    );
}

fn step19_binary(tmp: &Project, module: &str, name: &str) -> PathBuf {
    let binary = tmp.0.join(name);
    ok(Command::new(COMPILER)
        .args(["build", module, "--release", "-o"])
        .arg(&binary)
        .output()
        .unwrap());
    binary
}

#[test]
fn step19_db_replay_and_compaction() {
    let tmp = Project::new("");
    let binary = step19_binary(&tmp, "tests/step19_db.sd", "test-db");
    assert_eq!(
        ok(Command::new(binary)
            .arg(tmp.0.join("test.wal"))
            .output()
            .unwrap()),
        "sdeepdb OK\n"
    );
}

#[test]
fn step19_db_cli_and_corruption() {
    let tmp = Project::new("");
    let binary = step19_binary(&tmp, "apps/sdeepdb/main.sd", "sdeepdb");
    let file = tmp.0.join("log");
    let run = |args: &[&str]| {
        Command::new(&binary)
            .arg(&file)
            .args(args)
            .output()
            .unwrap()
    };
    for pair in [["b", "2"], ["a", "1"], ["c", "3"], ["aa", "4"], ["a", "5"]] {
        ok(run(&["put", pair[0], pair[1]]));
    }
    assert_eq!(ok(run(&["get", "a"])), "5\n");
    assert_eq!(ok(run(&["prefix", "a"])), "a\t5\naa\t4\n");
    assert_eq!(ok(run(&["scan", "aa", "c"])), "aa\t4\nb\t2\n");
    ok(run(&["delete", "aa"]));
    assert_eq!(run(&["get", "aa"]).status.code(), Some(2));
    let expected = ok(run(&["prefix", ""]));
    fs::write(tmp.0.join("log.new"), b"interrupted snapshot").unwrap();
    ok(run(&["compact"]));
    assert_eq!(ok(run(&["prefix", ""])), expected);
    assert_eq!(
        fs::read(tmp.0.join("log.new")).unwrap(),
        b"interrupted snapshot"
    );
    let clean = fs::read(&file).unwrap();
    let payload = clean.windows(2).position(|w| w == b"a5").unwrap();
    for pos in [1, payload, clean.len() - 2] {
        let mut damaged = clean.clone();
        damaged[pos] ^= 1;
        fs::write(&file, &damaged).unwrap();
        let bad = run(&["get", "a"]);
        assert!(
            !bad.status.success() && stderr(&bad).contains("WAL"),
            "{}",
            stderr(&bad)
        );
        assert_eq!(fs::read(&file).unwrap(), damaged);
    }
}

#[test]
fn step19_db_proofs() {
    for module in ["frame", "index", "db", "main"] {
        let root = format!("apps/sdeepdb/{module}.sd");
        let report = ok(Command::new(COMPILER)
            .args(["verify", &root, "--json"])
            .output()
            .unwrap());
        assert!(
            report.contains(r#""discharged":true"#) && !report.contains(r#""discharged":false"#),
            "{report}"
        );
        if module == "main" {
            for f in ["lower_bound", "page", "checksum", "decode"] {
                assert!(report.contains(&format!(r#"${f}","verified":true"#)), "{f}");
            }
        }
    }
}

#[test]
fn step19_selfhost_formatter_parity() {
    fn collect(dir: &Path, files: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                collect(&path, files);
            } else if path.extension().is_some_and(|s| s == "sd") {
                files.push(path);
            }
        }
    }
    let tmp = Project::new("");
    let binary = step19_binary(&tmp, "selfhost/main.sd", "sdfmt");
    let mut files = Vec::new();
    for dir in ["apps", "std", "bench", "tests", "examples", "selfhost"] {
        collect(Path::new(dir), &mut files);
    }
    assert!(files.len() >= 68);
    let copy = tmp.0.join("input.sd");
    let special = tmp.0.join("edge.sd");
    fs::write(
        &special,
        "fn main(){\r\n // keep  \r\n let x= -1+2;println(\"//\",x)\r\n}",
    )
    .unwrap();
    files.push(special);
    let mut batch = Vec::new();
    for file in &files {
        fs::copy(file, &copy).unwrap();
        ok(Command::new(COMPILER)
            .arg("fmt")
            .arg(&copy)
            .output()
            .unwrap());
        let expected = fs::read_to_string(&copy).unwrap();
        assert_eq!(
            ok(Command::new(&binary).arg(file).output().unwrap()),
            expected,
            "{}",
            file.display()
        );
        batch.extend_from_slice(expected.as_bytes());
    }
    assert_eq!(
        ok(Command::new(COMPILER)
            .args(["fmt", "--stdout"])
            .args(&files)
            .output()
            .unwrap())
        .as_bytes(),
        batch
    );
    assert_eq!(
        ok(Command::new(&binary).args(&files).output().unwrap()).as_bytes(),
        batch
    );
    for (src, location) in [
        ("fn main() {\n let x = }", ":2:10:"),
        ("fn main( { }", ":1:10:"),
        ("fn main(){\n  println(\"oops\n}", ":2:11:"),
        ("fn main(){\n  let n = 1e+\n}", ":2:11:"),
        ("fn main(){\n  @\n}", ":2:3:"),
        ("fn main(){\n", ":2:1:"),
        ("fn main(){ let a = [1, 2) }", ":1:25:"),
    ] {
        fs::write(&copy, src).unwrap();
        let error = Command::new(&binary).arg(&copy).output().unwrap();
        assert!(
            !error.status.success() && error.stdout.is_empty() && stderr(&error).contains(location),
            "{src}: {}",
            stderr(&error)
        );
        assert_eq!(fs::read_to_string(&copy).unwrap(), src);
    }
}

#[test]
fn step19_crc_releases_temporary_strings() {
    let p = Project::new(
        r#"
        fn main() {
            let data = "1234" + "56789"
            assert(crc32_slice(0, data[0..9], 0, 9) == 3421780262)
            assert(crc32_slice(0, data + "!", 0, 9) == 3421780262)
        }
    "#,
    );
    for release in [false, true] {
        ok(p.run(release));
    }
    let ir = p.0.join("crc.ll");
    ok(p.compile("ir", &["-o", ir.to_str().unwrap()]));
    let text = fs::read_to_string(ir).unwrap();
    let mut calls = 0;
    for tail in text.split("call i32 @rt.crc32(").skip(1) {
        assert!(tail
            .lines()
            .nth(1)
            .unwrap()
            .contains("call void @rt.release"));
        calls += 1;
    }
    assert_eq!(calls, 2);
}

#[test]
fn step20_wasm_browser_bindings() {
    let dir = Project::new("");
    for (file, name) in [
        ("examples/wasm_demo/sim.sd", "sim"),
        ("examples/wasm_demo/compute.sd", "compute"),
        ("tests/step20_wasm.sd", "extra"),
    ] {
        let output = dir.0.join(name);
        for (args, ext) in [
            (
                vec!["build", file, "--target", "wasm32", "--release"],
                "wasm",
            ),
            (vec!["bind", file, "--wasm"], "mjs"),
            (vec!["ir", file, "--target", "wasm32"], "ll"),
        ] {
            ok(Command::new(COMPILER)
                .args(args)
                .arg("-o")
                .arg(output.with_extension(ext))
                .output()
                .unwrap());
        }
        let ir = fs::read_to_string(output.with_extension("ll")).unwrap();
        assert!(
            ir.contains("wasm32-unknown-unknown")
                && ir.contains("wasm-export-name")
                && ir.contains("llvm.wasm.memory.grow")
        );
        assert!(!ir.contains("@pthread") && !ir.contains("@rt.open("));
    }
    ok(Command::new(COMPILER)
        .args(["verify", "examples/wasm_demo/sim.sd"])
        .output()
        .unwrap());
    for host in ["node", "bun"] {
        if Command::new(host).arg("--version").output().is_err() {
            eprintln!("{host} unavailable");
            continue;
        }
        assert_eq!(
            ok(Command::new(host)
                .arg("tests/step20.mjs")
                .arg(&dir.0)
                .output()
                .unwrap()),
            "wasm OK\n"
        );
    }
}

#[test]
fn step20_wasm_rejects_os_calls() {
    for source in [
        "import std.fs\npub fn test() -> bool {return fs.exists(\"x\")}",
        "import std.net\npub fn test() {}",
        "import std.process\npub fn test() {process.exit(1)}",
        "pub async fn test() {}",
        "pub fn test() {println(123)}",
        "pub fn test() -> str {return read_file(\"data\")}",
    ] {
        let p = Project::new(source);
        for action in ["ir", "build"] {
            let out = p.compile(action, &["--target", "wasm32"]);
            assert!(
                !out.status.success() && stderr(&out).contains("wasm32"),
                "{}: {}",
                source,
                stderr(&out)
            );
        }
    }
}

#[test]
fn step20_process_pipes_exit_and_timeout() {
    assert_eq!(
        ok(example("tests/step20_process.sd", &[], b"")),
        "process OK\n"
    );
}

#[test]
fn step20_cli_and_python_parity() {
    assert_eq!(ok(example("tests/step20_cli.sd", &[], b"")), "cli OK\n");
    let project = Project::new("");
    let exe = project.0.join("jobs");
    ok(Command::new(COMPILER)
        .args(["build", "examples/pycli/tool.sd", "--release", "-o"])
        .arg(&exe)
        .output()
        .unwrap());
    let jobs = "examples/pycli/jobs.json";
    for args in [
        vec!["-h"],
        vec![jobs],
        vec!["-v", "--min=100", "--match", "^linux", "--", jobs],
        vec!["--verbose", "--out", "jobs.tsv", jobs],
    ] {
        let mut outputs = vec![];
        for mut cmd in [Command::new(&exe), {
            let mut py = Command::new("python3");
            py.args(["-B", "examples/pycli/tool.py"]);
            py
        }] {
            let path = project.0.join("jobs.tsv");
            for arg in &args {
                if *arg == "jobs.tsv" {
                    cmd.arg(&path);
                } else {
                    cmd.arg(arg);
                }
            }
            let stdout = ok(cmd.output().unwrap());
            let bytes = fs::read(&path).ok();
            if bytes.is_some() {
                fs::remove_file(&path).unwrap();
            }
            outputs.push((stdout, bytes));
        }
        assert_eq!(outputs[0], outputs[1]);
    }
}

#[test]
fn step20_runner_recovery_filter_and_json() {
    let p = Project::new(
        r#"
        fn test_first(){var data=Vec[str]() push(inout data,"owned") fail(data[0]+" \"failure\"")}
        fn test_middle(){println("json noise") write(2,"stderr noise") assert(false)}
        fn test_last(){assert(true)}
    "#,
    );
    for flags in [
        vec!["--json"],
        vec!["--json", "--fast"],
        vec!["--json", "--release"],
    ] {
        let out = p.compile("test", &flags);
        assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
        let report = String::from_utf8(out.stdout).unwrap();
        assert_eq!(report.lines().count(), 1);
        assert!(!report.contains("noise"));
        assert_eq!(report.matches("\"duration_ns\":").count(), 3);
        for field in [
            r#""error":"owned \"failure\"""#,
            r#""error":"assertion failed""#,
            r#""name":"test_last","ok":true"#,
            r#""passed":1,"failed":2"#,
        ] {
            assert!(report.contains(field), "{report}");
        }
    }
    let out = p.compile("test", &[]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).ends_with("1 passed, 2 failed\n"));
    assert_eq!(
        ok(p.compile("test", &["--filter", "last"])),
        "running test_last\n1 passed, 0 failed\n"
    );
    assert_eq!(
        p.compile("test", &["--filter", "absent", "--json"])
            .status
            .code(),
        Some(2)
    );
    assert!(
        ok(p.compile("test", &["--filter", "absent", "--allow-empty", "--json"]))
            .contains("\"tests\":[]")
    );
}

#[test]
fn step20_property_generation_and_shrinking() {
    assert_eq!(
        ok(example("tests/step20_prop.sd", &[], b"")),
        "properties OK\n"
    );
    let p = Project::new(&format!(
        "{}\n{}",
        include_str!("step20_prop.sd"),
        r#"
        fn test_number(){prop.check_int(Limit(7), 42, 8, 10, 99)}
        fn test_text(){prop.check_str(Length(0), 123, 8, 9)}
        fn test_vector(){prop.check_vec(Small(6), 77, 16, 12, 50, 100)}
    "#
    ));
    let out = p.compile("test", &["--json"]);
    let report = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    for field in [
        "seed=42 trial=0 input=10",
        "seed=123 trial=0 input=\"",
        "seed=77 trial=",
        "input=[50]",
        "\"failed\":3",
    ] {
        assert!(report.contains(field), "{report}");
    }
}

#[test]
fn step21_bytes_and_lazy_regex() {
    check_both(include_str!("step21.sd"), "step21 OK\n");
    for body in [
        "var b = bytes.new(1) b.push_slice(\"abc\", 0, 4)",
        "var b = bytes.new(0) b.push_byte(256)",
        "println(load_le64(\"short\", 0))",
        "println(load_le64(\"12345678\", -1))",
    ] {
        let p = Project::new(&format!("import std.bytes\nfn main(){{{body}}}"));
        ok(p.compile("check", &[]));
        assert!(!p.run(true).status.success());
    }
}

#[test]
fn step21_reject_invalid_server_callbacks() {
    for source in [
        "fn work(fd:int,x:int){} async fn main(){serve_on(work,0,1,2,3)}",
        "async fn work(fd:int,x:int){} fn main(){serve_on(work,0,1,2,3)}",
        "async fn work(fd:int,x:str){} async fn main(){serve_on(work,0,1,2,3)}",
        "async fn work(fd:int,x:int)->int{return 0} async fn main(){serve_on(work,0,1,2,3)}",
    ] {
        let output = Project::new(source).compile("check", &[]);
        assert!(!output.status.success() && stderr(&output).contains("serve_on"));
    }
}

#[test]
fn step22_derive_and_interpolation() {
    check_both(include_str!("step22.sd"), "step22 OK\n");
    let p = Project::new(
        r#"import shapes
        fn main(){
            let p=shapes.Point(9)
            assert(p==as_Ok(shapes.Point.from_json(p.to_json())))
            println(f"{p}")
        }"#,
    );
    fs::write(
        p.0.join("shapes.sd"),
        "@derive(Json,Debug,Eq) pub struct Point{x:int}",
    )
    .unwrap();
    assert_eq!(ok(p.run(false)), "Point(x=9)\n");
}

#[test]
fn step22_derive_errors_and_selfhost_parity() {
    let dir = Project::new("");
    let binary = step19_binary(&dir, "selfhost/main.sd", "fmt");
    let file = dir.0.join("main.sd");
    for (src, why) in [
        ("@derive(Clone) struct S{x:int}", "expected Eq"),
        ("@derive(Eq,Eq) struct S{x:int}", "duplicate derive"),
        ("@derive(Json) fn main(){}", "derive requires"),
        (r#"fn main(){println(f"{}")}"#, "empty interpolation"),
        (r#"fn main(){println(f"{1")}"#, "unterminated interpolation"),
        (r#"fn main(){println(f"oops }")}"#, "unmatched"),
        (r#"fn main(){println(f"{1 2}")}"#, "end of interpolation"),
    ] {
        rejected(src, why);
        fs::write(&file, src).unwrap();
        assert!(
            !Command::new(&binary)
                .arg(&file)
                .output()
                .unwrap()
                .status
                .success(),
            "{src}"
        );
    }
    rejected(r#"fn main(){println(f"{unknown}")}"#, "unknown variable");
    rejected("struct P{x:int} fn main(){assert(P(1)==P(2))}", "operator");
    let sample = r#"@derive( Debug ,Eq)struct P{x:int}
fn main(){let p=P(1) println(f"{{ {p} {1+2} }}")}"#;
    fs::write(&file, sample).unwrap();
    let expected = ok(Command::new(COMPILER)
        .args(["fmt", "--stdout"])
        .arg(&file)
        .output()
        .unwrap());
    assert_eq!(
        expected,
        ok(Command::new(binary).arg(&file).output().unwrap())
    );
    assert!(expected.starts_with("@derive(Debug, Eq) struct P"));
}

fn step22_driver(task: &str) {
    let dir = Project::new("");
    ok(Command::new("python3")
        .args(["-B", "tests/step22.py", COMPILER])
        .arg(&dir.0)
        .arg(task)
        .output()
        .unwrap());
}
#[test]
fn step22_bench_filter_json() {
    step22_driver("bench")
}
#[test]
fn step22_transitive_pins_and_cycles() {
    step22_driver("packages")
}
#[test]
fn step22_lsp_derive_and_interpolation() {
    step22_driver("editor")
}

#[test]
fn step22_wasm_compute_parity() {
    let p = Project::new(&format!(
        "{}\npub fn seeded(data:bytes,seed:int,n:int)->int {{return crc32_slice(seed,data,3,n+3)}}",
        include_str!("../examples/wasm_demo/compute.sd")
    ));
    ok(p.compile(
        "build",
        &["--target", "wasm32", "--release", "-o", "kernel.wasm"],
    ));
    ok(p.compile("bind", &["--wasm", "-o", "kernel.mjs"]));
    for host in ["node", "bun"] {
        if Command::new(host).arg("--version").output().is_err() {
            continue;
        }
        assert_eq!(
            ok(Command::new(host)
                .arg("tests/step22.mjs")
                .arg(p.0.join("kernel"))
                .output()
                .unwrap()),
            "step22 wasm OK\n"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn tls_bio_setup_preserves_shared_context() {
    let tmp = Project::new("");
    let exe = tmp.0.join("bio");
    ok(Command::new("clang")
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "tests/step79.c"])
        .args(["-l:libssl.so.3", "-l:libcrypto.so.3"])
        .args(["-ldl", "-pthread", "-o"])
        .arg(&exe)
        .output()
        .unwrap());
    ok(Command::new(exe).output().unwrap());
}

#[test]
fn step23_crypto_tls_http() {
    let tmp = Project::new("");
    let binary = step19_binary(&tmp, "tests/step23_crypto_tls_http.sd", "transport");
    let output = ok(Command::new("python3")
        .args(["-B", "tests/step23.py"])
        .arg(&binary)
        .output()
        .unwrap());
    assert_eq!(output, "step23 loopback OK\n");
    let command = if cfg!(target_os = "macos") {
        "otool"
    } else {
        "ldd"
    };
    for program in [&binary, Path::new(COMPILER)] {
        let mut cmd = Command::new(command);
        if cfg!(target_os = "macos") {
            cmd.arg("-L");
        }
        let dependencies = ok(cmd.arg(program).output().unwrap());
        assert!(
            !dependencies.contains("libssl") && !dependencies.contains("libcrypto"),
            "{dependencies}"
        );
    }
    let ordinary = Project::new("fn main(){println(42)}");
    let ir = ok(ordinary.compile("ir", &[]));
    assert!(!ir.contains("sdt_call") && !ir.contains("sdc_crypto"));
}

#[test]
fn step23_sql_transactions() {
    let tmp = Project::new("");
    let binary = step19_binary(&tmp, "tests/step23_sql.sd", "sqltest");
    assert_eq!(
        ok(Command::new(binary)
            .arg(tmp.0.join("sql.wal"))
            .output()
            .unwrap()),
        "step23 SQL OK\n"
    );
}

#[test]
fn step23_sql_cli_and_proofs() {
    let tmp = Project::new("");
    let root = "apps/ssqlite/main.sd";
    let report = ok(Command::new(COMPILER)
        .args(["verify", root, "--json"])
        .output()
        .unwrap());
    assert!(report.contains(r#""discharged":true"#) && !report.contains(r#""discharged":false"#));
    for f in [
        "lower_bound",
        "decode",
        "encode",
        "cmp",
        "ordered",
        "restore",
        "page",
    ] {
        assert!(report.contains(&format!(r#"${f}","verified":true"#)), "{f}");
    }
    let binary = step19_binary(&tmp, root, "ssqlite");
    let file = tmp.0.join("cli.wal");
    let run = |sql: &str| Command::new(&binary).arg(&file).arg(sql).output().unwrap();
    ok(run(
        "CREATE TABLE log(k TEXT PRIMARY KEY); BEGIN; INSERT INTO log VALUES('durable'); COMMIT;",
    ));
    ok(run("BEGIN; INSERT INTO log VALUES('uncommitted')"));
    assert_eq!(ok(run("compact; select * from log")), "durable\n");
    let bad = run("select not_a_column from log");
    assert!(!bad.status.success() && stderr(&bad).contains("unknown column"));
    let mut bytes = fs::read(&file).unwrap();
    let offset = bytes.windows(7).position(|s| s == b"durable").unwrap();
    bytes[offset] ^= 1;
    fs::write(&file, &bytes).unwrap();
    let corrupt = run("select * from log");
    assert!(!corrupt.status.success() && stderr(&corrupt).contains("bad WAL payload"));
    assert_eq!(fs::read(file).unwrap(), bytes);
}

#[test]
fn qa_coordinator_is_built_once_for_concurrent_callers() {
    use std::os::unix::fs::PermissionsExt;

    // Listing skips compilation of the user's suite. Only the coordinator
    // can invoke Clang, even when both CLI names share a cold cache.
    let p = Project::new("fn test_ok() {}");
    let shim = p.0.join("clang");
    fs::write(
        &shim,
        "#!/bin/sh\necho invoked >> calls\nPATH=\"$REAL_PATH\" exec clang \"$@\"\n",
    )
    .unwrap();
    fs::set_permissions(&shim, fs::Permissions::from_mode(0o755)).unwrap();
    let path = env::var("PATH").unwrap();
    let launch = |exe: &str| {
        Command::new(exe)
            .current_dir(&p.0)
            .env("REAL_PATH", &path)
            .env("PATH", format!("{}:{path}", p.0.display()))
            .env("TMPDIR", &p.0)
            .args(["qa", "main.sd", "--list", "--json"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let children = [COMPILER, env!("CARGO_BIN_EXE_superdeep"), COMPILER].map(launch);
    for child in children {
        let report = ok(child.wait_with_output().unwrap());
        assert!(report.contains("\"status\":\"listed\"") && report.contains("test_ok"));
    }
    let warm = ok(launch(COMPILER).wait_with_output().unwrap());
    assert!(warm.contains("\"status\":\"listed\""));
    assert_eq!(fs::read_to_string(p.0.join("calls")).unwrap(), "invoked\n");
}

#[test]
fn step24_native_qa_gates_and_controls() {
    let result = Command::new("python3")
        .args(["-B", "tests/step24.py", COMPILER])
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", stderr(&result));
    assert!(String::from_utf8_lossy(&result.stdout).contains("passed with controls"));
}

#[test]
fn step25_replay_impact_and_native_adapters() {
    let result = Command::new("python3")
        .args(["-B", "tests/step25.py", COMPILER])
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", stderr(&result));
    assert!(String::from_utf8_lossy(&result.stdout).contains("passed with controls"));
}

#[test]
fn step26_contracts_recovery_and_live_services() {
    let result = Command::new("python3")
        .args(["-B", "tests/step26.py", COMPILER])
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", stderr(&result));
    assert!(String::from_utf8_lossy(&result.stdout).contains("passed with controls"));
}

#[test]
fn step27_browser_proofs_and_visual_evidence() {
    let result = Command::new("python3")
        .args(["-B", "tests/step27.py", COMPILER])
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", stderr(&result));
    assert!(String::from_utf8_lossy(&result.stdout).contains("Step 27 core passed"));
}

#[test]
fn step28_stateful_mutation_and_repair_gates() {
    let result = Command::new("python3")
        .args(["-B", "tests/step28.py", COMPILER])
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", stderr(&result));
    assert!(String::from_utf8_lossy(&result.stdout).contains("Step 28 core passed"));
}

#[test]
fn checked_searches_and_read_only_fields() {
    let p = Project::new(
        r#"struct Row { data: str }
        verified fn first(r: Row) -> int {
            let i = find_byte(r.data, 'x', 0)
            if i < 0 { fail("missing x") }
            return r.data[i]
        }
        verified fn hit(data: str) -> int {
            let i = find_from(data, "xy", 0)
            if i >= 0 { return data[i] }
            return 0
        }
        fn main() { println(first(Row("xy")) + hit("xy")) }"#,
    );
    assert_eq!(ok(p.run(false)), "240\n");
    for source in [
        r#"verified fn bad(data: str) -> int {
            let i = find_from(data, "", len(data))
            if i >= 0 { return data[i] }
            return 0
        }"#,
        r#"struct Row { data: str }
        verified fn bad(inout r: Row) -> int {
            if len(r.data) > 0 {
                r.data = ""
                return r.data[0]
            }
            return 0
        }"#,
    ] {
        let out = Project::new(&format!("{source} fn main() {{}}")).compile("check", &[]);
        assert!(
            !out.status.success() && stderr(&out).contains("unproven bounds"),
            "{}",
            stderr(&out)
        );
    }
}

#[test]
fn step29_trees_callbacks_widgets_and_collections() {
    let p = Project::new(include_str!("step29.sd"));
    for flags in [&[][..], &["--fast"], &["--release"]] {
        assert_eq!(ok(p.compile("run", flags)), "step29 OK\n");
    }
    ok(p.compile("verify", &["--json"]));
    let report = ok(p.compile("explain", &["--json"]));
    assert!(report.contains("\"checked\":0"));
    ok(p.compile("ir", &[]));
    let ir = fs::read_to_string(p.0.join("main.ll")).unwrap();
    assert!(
        ir.contains("@sd.drain(") && ir.contains("@sd.vtable.") && ir.contains("call void %visit(")
    );
    let body = ir
        .split("define internal i64 @sd.static_width$")
        .nth(1)
        .unwrap()
        .split("\n}")
        .next()
        .unwrap();
    assert!(
        body.contains("call i64 @sd.$impl$Rect$basic(") && !body.contains("call i64 %"),
        "{body}"
    );
}

#[test]
fn step29_reject_invalid_layout_moves_and_escapes() {
    for (src,why) in [
        ("struct Bad{next:Bad} fn main(){}", "infinite size"),
        ("struct Bad{x:Other} enum Other{Again(Bad)} fn main(){}", "infinite size"),
        ("fn main(){let x=Box.new(3) let y=x}", "cannot copy"),
        ("fn main(){let x=Box.new(3) let y=unbox(move(x)) println(x.value)}","moved value"),
        ("fn main(){let x=Box.new(3) let y=unbox(x)}","cannot copy"),
        ("fn f(inout a:int)->fn(int)->int{return |x|x+a}", "escaping closure"),
        ("fn f()->fn(int)->int{let a=buffer(2,3) return |x|a[x]}", "escaping closure"),
        ("fn f()->fn(int)->int{var a=Vec[int]() return |x|a[x]} fn main(){}", "cannot copy"),
        ("fn main(){var a=Vec[int]() let f=move |x:int|a[x] println(len(a))}", "moved value"),
        ("trait T{fn f(self)->int} struct A{i:int} fn main(){let a=Box[dyn T].new(A(1))}","does not implement"),
        ("trait T{fn f(self)->int} struct A{i:int} impl T for A{}", "missing method"),
        ("trait T{fn f(self)->int} fn bad(x:dyn T)->dyn T{return x}", "cannot return borrowed dyn"),
        ("trait T{fn f(self)->int} struct A{x:dyn T}","borrowed parameter"),
        ("trait T{fn f(self)->int} fn escape(x:dyn T)->fn()->int{return ||x.f()}","escaping closure"),
        ("trait T{fn f(self,x:int)->int requires(x>0){return x}} struct A{i:int} impl T for A{fn f(self,x:int)->int requires(x>1){return x}}","trait contract mismatch"),
        ("fn main(){var a=Vec[int]() insert(inout a,0,true)}","expected int"),
        ("fn main(){let f:fn(int)->int=|x|true}", "expected int"),
        ("fn main(){let f:fn(int)->int=|x|x let a=f}", "cannot copy"),
    ] {rejected(src,why);}
}

#[test]
fn step29_indirect_contracts_and_mutation_guards() {
    let fixture = "trait T{fn f(self,n:int)->int requires(n>0){return n}} struct A{i:int}";
    for body in ["", "fn f(self,n:int)->int{return self.i+n}"] {
        let p=Project::new(&format!("{fixture} impl T for A{{{body}}} fn main(){{let x=Box[dyn T].new(A(2)) println(x.f(0))}}"));
        let out = p.run(true);
        assert!(
            !out.status.success() && stderr(&out).contains("requires failed"),
            "{}",
            stderr(&out)
        );
    }
    for edit in [
        "remove(inout v,1)",
        "insert(inout v,-1,2)",
        "truncate(inout v,2)",
        "pop(inout v) println(v[0])",
        "clear(inout v) println(v[0])",
        "remove(inout v,0) println(v[0])",
    ] {
        let p = Project::new(&format!(
            "fn main(){{var v=Vec[int]() push(inout v,3) {edit}}}"
        ));
        let result = p.compile("run", &["--fast"]);
        assert!(
            !result.status.success() && stderr(&result).contains("bounds"),
            "{edit} {}",
            stderr(&result)
        );
        assert!(!p.compile("verify", &["--json"]).status.success());
    }
    let p = Project::new("fn f(x:int)->int{return x+1} fn main(){let a=f assert(a(1)==2)}");
    ok(p.run(false));
}

#[test]
fn step29_editor() {
    let p = Project::new("");
    ok(Command::new("python3")
        .args(["-B", "tests/step29.py", COMPILER])
        .arg(&p.0)
        .output()
        .unwrap());
}

#[test]
fn step29_imported_default_and_borrowed_widget() {
    let p = Project::new(
        r#"import catalog
        struct Tag { value:int }
        impl catalog.Named for Tag {}
        fn rank()->int{return 4}
        fn read(widget:dyn catalog.Named)->int{return widget.priority()}
        fn main(){
            let tag=Tag(1)
            let item=Box[dyn catalog.Named].new(tag)
            assert(read(item)==37 and read(tag)==37)
        }"#,
    );
    fs::write(
        p.0.join("catalog.sd"),
        "fn rank()->int{return 37}\npub trait Named{fn priority(self)->int{return rank()}}",
    )
    .unwrap();
    ok(p.run(false));
}

#[test]
fn step30_numeric_and_imports() {
    let view = Project::new(
        r#"
import native
fn main() {
    var data = Vec[u8]()
    push(inout data, u8(22))
    assert(native.adler32_z(u64(1),data)==u64(1507351))
    native.bzero(inout data)
    assert(native.adler32_z(u64(1),data)==u64(65537))
}
"#,
    );
    fs::write(
        view.0.join("native.sd"),
        r#"
@link("z")
pub extern "C" fn adler32_z(seed: u64, bytes: Vec[u8]) -> u64;
pub extern "C" fn bzero(inout bytes: Vec[u8]);
"#,
    )
    .unwrap();
    ok(view.run(false));

    let p = Project::new(include_str!("step30.sd"));
    for flags in [&[][..], &["--fast"], &["--release"]] {
        assert_eq!(ok(p.compile("run", flags)), "step30 OK\n");
    }
    let report = ok(p.compile("explain", &["--json"]));
    assert!(report.contains("\"checked\":0"));
    let desc = ok(p.compile("describe", &["--json"]));
    for item in [
        "\"kind\":\"extern\"",
        "\"abi\":\"C\"",
        "\"library\":\"z\"",
        "\"platform\":\"macos\"",
        "\"uncontrolled\":true",
    ] {
        assert!(desc.contains(item), "{item}");
    }
    ok(p.compile("ir", &[]));
    let ir = fs::read_to_string(p.0.join("main.ll")).unwrap();
    // Linux CPU detection and math.popcnt64 share a single LLVM declaration.
    assert_eq!(ir.matches("declare i64 @llvm.ctpop.i64(").count(), 1);
    for instr in [
        "@llvm.fma.v4f64",
        "@llvm.fshr.v8i32",
        "@llvm.fptosi.sat.v8i32.v8f32",
        "@llvm.cttz.i32",
        "@llvm.sin.f32",
        "@llvm.log.f64",
        "call double @hypot(",
        "call void @bzero(ptr",
        "; sdeep.link z",
    ] {
        assert!(ir.contains(instr), "{instr}");
    }
    let body = ir
        .split("@sd.twice(")
        .nth(1)
        .unwrap()
        .split("\n}")
        .next()
        .unwrap();
    assert_eq!(
        body.lines()
            .filter(|l| l.contains("load <8 x float>") && l.ends_with(", align 1"))
            .count(),
        1
    );
    assert_eq!(
        body.lines()
            .filter(|l| l.contains("store <8 x float>") && l.ends_with(", align 1"))
            .count(),
        1
    );
    assert_eq!(body.matches("icmp sle i64").count(), 1, "{body}");
    assert!(!body.contains("@rt.require"), "{body}");
}

#[test]
fn step30_reject_bad_abi_effects_and_operands() {
    for mode in ["pure", "no_panic", "total"] {
        rejected(&format!("extern \"C\" fn getpid() -> i32; {mode} fn f() -> i32 {{return getpid()}} fn main(){{}}"),"uncontrolled");
    }
    for (src,why) in [
        (r#"@link("-o") extern "C" fn f();"#,"invalid link name"),
        (r#"@link("m","plan9") extern "C" fn f();"#,"invalid link platform"),
        (r#"extern "C" fn f(x: [int]);"#,"byte views"),
        (r#"extern "C" fn f(inout x: str);"#,"byte views"),
        (r#"extern "C" fn f() -> str;"#,"return type"),
        (r#"extern "C" fn f(x: u32x8);"#,"byte views"),
        (r#"extern "C" fn f(x: Ptr); fn g(){f(0)}"#,"Ptr"),
        (r#"extern "C" fn f(); fn g(){let cb=f}"#,"direct call"),
        ("fn g(){let z=u32x8.splat(1)}","invalid simd"),
        ("fn g(){let z=u32x8.splat(u32(1))+u32x4.splat(u32(2))}","SIMD"),
        ("import std.simd\nfn g(){var v=[u32(1)] simd.store(v,0,u32x4.splat(u32(2)))}","inout"),
        ("import std.simd\nfn g(){let a=u32x4.splat(u32(2)) let b=f32x8.splat(f32(3)) let c=simd.select(a==a,b,b)}","invalid simd"),
    ]{rejected(&format!("{src}\nfn main(){{}}"),why)}
    let p = Project::new("extern \"C\" fn getpid() -> i32; pub fn f()->i32{return getpid()}");
    let wasm = p.compile("ir", &["--target", "wasm32"]);
    assert!(
        !wasm.status.success() && stderr(&wasm).contains("extern C"),
        "{}",
        stderr(&wasm)
    );
}

#[test]
fn step30_checked_spans_and_lanes() {
    for call in [
        "let a=u8x16.load(\"0123456789abcdef\",1)",
        "let a=u8x16.load(\"0123456789abcdef\",-1)",
        "let a=simd.lane(u32x4.splat(u32(3)),4)",
        "var v=[u32(1)] simd.store(inout v,0,u32x4.splat(u32(5)))",
        "let i=9223372036854775807 if i+16<=16 {let a=u8x16.load(\"0123456789abcdef\",i)}",
        "var v=Vec[u32]() resize(inout v,8) if len(v)==8 {resize(inout v,1) let a=u32x8.load(v,0)}",
    ] {
        let p = Project::new(&format!("import std.simd\nfn main(){{{call}}}"));
        for flags in [&[][..], &["--release"]] {
            let run = p.compile("run", flags);
            assert!(
                !run.status.success() && stderr(&run).contains("out of bounds"),
                "{call} {}",
                stderr(&run)
            );
        }
    }
    let p=Project::new("verified fn f(x:str,i:int) requires(i>=0 and i+16<=len(x)){let t=u8x16.load(x,i)} fn main(){}");
    let result = p.compile("verify", &[]);
    assert!(
        stderr(&result).contains("unproven bounds"),
        "{}",
        stderr(&result)
    );
}

#[test]
fn step30_deterministic_qa() {
    let p=Project::new("extern \"C\" fn getpid()->i32; fn read_pid()->i32{return getpid()} fn test_pid(){let pid=read_pid()}");
    let result = p.compile("qa", &["--deterministic", "--json"]);
    let text = String::from_utf8(result.stdout).unwrap();
    assert!(
        !result.status.success()
            && text.contains("uncontrolled input")
            && text.contains("getpid")
            && text.contains("\"executed\":0"),
        "{text}"
    );
}

#[test]
fn step30_editor() {
    let p = Project::new("");
    ok(Command::new("python3")
        .args(["-B", "tests/step30.py", COMPILER])
        .arg(&p.0)
        .output()
        .unwrap());
}

#[test]
fn step31_threads_channels_and_scoped_ownership() {
    for (src, error) in [
        ("let h=thread.spawn(|| -> int {return 1})","move closure"),
        ("let h=thread.spawn(move || -> int {return 1}) join(h)","unique value"),
        ("let h=thread.spawn(move || -> int {return 1}) join(move h) join(move h)","moved value"),
        ("let b=[1,2] let h=thread.spawn(move || -> int {return b[0]})","captures a buffer"),
        ("let p=null_ptr() let h=thread.spawn(move || -> bool {return is_null(p)})","not transferable"),
        ("let h=thread.spawn(move || -> Ptr {return null_ptr()})","not transferable"),
        ("let q=sync.channel[Ptr](1) sync.send(q,null_ptr())","not transferable"),
        ("let m=sync.mutex(1) let g=sync.lock(m) let h=thread.spawn(move || -> int {return g.value})","not transferable"),
        ("let h=thread.spawn(move || -> int {return 2}) let d=thread.spawn(move || -> int {return join(move h)})","not transferable"),
        ("let q=sync.Channel[int](null_mut_ptr())","storage is private"),
        ("let m=sync.mutex(1) let g=sync.lock(m) let p=g.raw","storage is private"),
        ("let a=sync.atomic(2) let h=thread.spawn(move || -> int {return sync.load(a)}) sync.load(a)","moved value"),
        ("let m=sync.mutex(Vec[int]()) let g=sync.lock(m) let item=g.value","unique value"),
        ("let j:fn()->int=||1 let h=thread.spawn(move || -> int {return j()})","not transferable"),
    ] {
        rejected(&format!("import std.thread\nimport std.sync\nfn main(){{{src}}}"),error)
    }
    rejected("import std.thread\nfn bad(inout n:int){let h=thread.spawn(move || -> int {return n})} fn main(){}","inout");
}

#[test]
fn step31_native_loopbacks_terminal_codec_and_editor() {
    let dir = Project::new("");
    let binary = step19_binary(&dir, "tests/step31.sd", "native");
    ok(Command::new("python3")
        .args(["-B", "tests/step31.py"])
        .arg(&binary)
        .arg(COMPILER)
        .output()
        .unwrap());
}

#[test]
fn step31_scope_exit_and_owned_payloads() {
    let p = Project::new(
        r#"
import std.sync
import std.thread
fn early(m:sync.Mutex[str]) {
    var g=sync.lock(m)
    g.value += "1"
    return
}
fn main(){
    let m=sync.mutex("value-" + to_str(3))
    early(m)
    assert(sync.lock(m).value=="value-31")
    var items=Vec[str]()
    push(inout items,"value-"+to_str(31))
    let h=thread.spawn(move || -> str {return items[0]})
    println(join(move h))
}
"#,
    );
    for flags in [&[][..], &["--fast"], &["--release"]] {
        let out = p.compile("run", flags);
        assert_eq!(out.stdout, b"value-31\n", "{}", stderr(&out));
        ok(out);
    }
}

fn step32(mode: &str) {
    let p = Project::new("");
    ok(Command::new("python3")
        .args(["-B", "tests/step32.py", COMPILER, mode])
        .arg(&p.0)
        .output()
        .unwrap());
}
#[test]
fn step32_objects_and_recovery() {
    step32("objects")
}
#[test]
fn step32_transitive_invalidation() {
    step32("invalidation")
}
#[test]
fn step32_editor_overlays_and_fixes() {
    step32("editor")
}

#[test]
fn step33_private_and_consuming_gpu_handles() {
    for (body,why) in [
        ("let d=gpu.Device(null_mut_ptr())", "storage is private"),
        ("let d=as_Ok(gpu.open(\"cpu\")) let p=d.raw","storage is private"),
        ("let d=as_Ok(gpu.open(\"cpu\")) let b=as_Ok(gpu.alloc_f32(d,1)) gpu.close(move b) b.len()","moved value"),
        ("let d=as_Ok(gpu.open(\"cpu\")) gpu.close(move d) gpu.device_name(d)","moved value"),
        ("let d=as_Ok(gpu.open(\"cpu\")) var b=as_Ok(gpu.alloc_u32(d,1)) b.upload(0,Vec[f32]())","expected"),
        ("let d=as_Ok(gpu.open(\"cpu\")) let task=thread.spawn(move || -> str {return gpu.backend_name(d)})","not transferable"),
        ("let d=gpu.open(42)","expected str"),
    ] {
        rejected(&format!("import std.gpu\nimport std.thread\nfn main(){{{body}}}"),why);
    }
}

#[test]
fn step33_flagships_and_shared_tls() {
    let dir = Project::new("");
    step19_binary(&dir, "tests/step33.sd", "gpu");
    step19_binary(&dir, "bench/step33/https.sd", "https");
    for app in ["infer", "tui", "sdu", "web_mcp", "raytracer"] {
        step19_binary(&dir, &format!("examples/flagship/{app}.sd"), app);
    }
    ok(Command::new("python3")
        .args(["-B", "tests/step33.py"])
        .arg(&dir.0)
        .output()
        .unwrap());
}

fn step34(mode: &str) {
    let p = Project::new("");
    ok(Command::new("python3")
        .args(["-B", "tests/step34.py", COMPILER, mode])
        .arg(&p.0)
        .output()
        .unwrap());
}
#[test]
fn step49_native_process_and_bytes() {
    step34("adapters")
}
#[test]
fn step48_native_binary64() {
    step34("numbers")
}
#[test]
fn step47_native_storage_and_invariants() {
    step34("storage")
}
#[test]
fn step46_native_words_buffers_and_io() {
    step34("expanded")
}
#[test]
fn step40_native_arguments_and_propagation() {
    step34("arguments")
}
#[test]
fn step34_native_language_matrix() {
    step34("matrix")
}
#[test]
fn step34_exits_contracts_and_fallback() {
    step34("failures")
}
#[test]
fn step34_interface_objects_and_damage() {
    step34("edits")
}
#[test]
fn step34_differential_50_module_chain() {
    step34("chain")
}

#[test]
fn step34_overlay_navigation_and_diagnostics() {
    step34("overlays")
}

#[test]
fn step35_finite_search_faults_and_histories() {
    let out = Command::new(COMPILER)
        .args(["run", "tests/step35.sd"])
        .output()
        .unwrap();
    assert_eq!(ok(out), "step35 OK\n");
}

#[test]
fn step36_mcp_stream_and_output_backpressure() {
    let out = Command::new(COMPILER)
        .args(["run", "tests/step36.sd"])
        .output()
        .unwrap();
    assert_eq!(ok(out), "step36 OK\n");
}

#[cfg(unix)]
#[test]
fn step36_directory_shards_do_not_follow_links() {
    let p = Project::new("");
    let tree = p.0.join("tree");
    fs::create_dir_all(tree.join("sub")).unwrap();
    fs::write(tree.join("sub/a"), b"abc").unwrap();
    fs::hard_link(tree.join("sub/a"), tree.join("b")).unwrap();
    std::os::unix::fs::symlink("..", tree.join("sub/back")).unwrap();
    std::os::unix::fs::symlink("b", tree.join("alias")).unwrap();
    let run = |path: &Path| {
        Command::new(COMPILER)
            .args(["run", "examples/flagship/sdu.sd", "--"])
            .arg(path)
            .arg("--json")
            .output()
            .unwrap()
    };
    assert_eq!(ok(run(&tree)), "{\"files\":2,\"bytes\":6}\n");
    assert!(!run(&tree.join("sub/back")).status.success());
}

#[test]
fn step38_wide_imports_revalidate_content_and_visibility() {
    ok(Command::new("python3")
        .args(["-B", "tests/step38.py", COMPILER])
        .output()
        .unwrap());
}

#[test]
fn step39_machine_commands() {
    ok(Command::new("python3")
        .args(["-B", "tests/step39.py", COMPILER])
        .output()
        .unwrap());
}

#[test]
fn step93_verification_and_repair() {
    let mut command = Command::new("python3");
    command.args(["-B", "tests/step93.py", COMPILER]);
    if !cfg!(debug_assertions) {
        command.arg("--release");
    }
    let output = ok(command.output().unwrap());
    assert!(
        output.contains("binding, permissions and limits passed"),
        "{output}"
    );
}

#[test]
fn step91_generated_toolkits_and_agent_repair() {
    let mut command = Command::new("python3");
    command.args(["-B", "tests/step91.py", COMPILER]);
    if !cfg!(debug_assertions) {
        command.arg("--release");
    }
    let output = ok(command.output().unwrap());
    assert!(output.ends_with("Step 91 passed\n"), "{output}");
}

#[test]
fn step41_protocol_profiles() {
    ok(Command::new("python3")
        .args(["-B", "tests/step41.py", COMPILER])
        .output()
        .unwrap());
}

#[test]
fn step42_service_and_package_rollback() {
    ok(Command::new("python3")
        .args(["-B", "tests/step42.py", COMPILER])
        .output()
        .unwrap());
}

#[test]
fn step43_strong_fairness_and_observations() {
    for flags in [vec![], vec!["--fast"], vec!["--release"]] {
        assert_eq!(
            ok(Command::new(COMPILER)
                .args(["run", "tests/step43.sd"])
                .args(flags)
                .output()
                .unwrap()),
            "fairness and refinement OK\n"
        );
    }
}

#[test]
fn step45_https_batch_budget_and_reuse() {
    ok(Command::new("python3")
        .args(["-B", "tests/step45.py", COMPILER])
        .output()
        .unwrap());
}

#[test]
fn onboarding_checks_real_compilation_and_reports_missing_tools() {
    let p = Project::new("fn main() {}");
    for binary in [COMPILER, env!("CARGO_BIN_EXE_superdeep")] {
        let run = |args: &[&str]| {
            Command::new(binary)
                .current_dir(&p.0)
                .args(args)
                .output()
                .unwrap()
        };
        let report = ok(run(&["doctor", "--game", "--json"]));
        assert!(
            report.contains("\"kind\":\"doctor\"")
                && report.contains("\"name\":\"native\",\"ok\":true")
                && report.contains("\"name\":\"wasm32\",\"ok\":true")
        );
        let bad = Command::new(binary)
            .args(["doctor", "--json"])
            .env("PATH", &p.0)
            .current_dir(&p.0)
            .output()
            .unwrap();
        assert!(!bad.status.success());
        let diagnostic = String::from_utf8(bad.stdout).unwrap();
        assert!(diagnostic.contains("\"ok\":false") && diagnostic.contains("Clang"));
        assert!(!run(&["doctor", "--game", "--game"]).status.success());
        let skill = ok(run(&["guide", "skill"]));
        assert!(skill.contains(env!("CARGO_PKG_VERSION")) && !skill.contains("@VERSION@"));
    }
}

#[test]
fn game_starter_rebuilds_and_preserves_edits_and_failures() {
    let p = Project::new("fn main() {}");
    let run = |args: &[&str]| {
        Command::new(COMPILER)
            .current_dir(&p.0)
            .args(args)
            .output()
            .unwrap()
    };
    assert!(!run(&["init", "--game", "--agent"]).status.success());
    ok(run(&["init", "--game"]));
    assert!(!run(&["init", "--game"]).status.success());
    assert_eq!(
        fs::read_to_string(p.0.join("AGENTS.md")).unwrap(),
        ok(run(&["guide", "skill"]))
    );
    ok(run(&["game"]));
    let page = p.0.join("play.html");
    let source = p.0.join("orbit.sd");
    let html = fs::read_to_string(&page).unwrap();
    assert!(
        html.contains("WebAssembly")
            && !html.contains("@@WASM@@")
            && !html.contains("@@BINDINGS@@")
    );
    let original = fs::read_to_string(&source).unwrap();
    fs::write(&source, original.replace("score >= 6", "score >= 7")).unwrap();
    assert!(!run(&["game"]).status.success());
    assert_eq!(fs::read_to_string(&page).unwrap(), html);
    fs::write(&source, original).unwrap();
    ok(run(&["game"]));
    fs::write(&page, "edited").unwrap();
    assert!(!run(&["game"]).status.success());
    assert_eq!(fs::read_to_string(&page).unwrap(), "edited");
}

fn run_with_cache(dir: &Path, cache: &Path, trace: bool, args: &[&str]) -> Output {
    let mut cmd = Command::new(COMPILER);
    cmd.current_dir(dir)
        .args(args)
        .env("TMPDIR", cache)
        .env_remove("SDEEP_PHASE_TRACE");
    if trace {
        cmd.env("SDEEP_INCREMENTAL_TRACE", "1");
    } else {
        cmd.env_remove("SDEEP_INCREMENTAL_TRACE");
    }
    cmd.output().unwrap()
}

fn normalize_differential_json(args: &[&str], bytes: &[u8]) -> Vec<u8> {
    if !args.contains(&"--json") {
        return bytes.to_vec();
    }
    let key = match args.first().copied() {
        Some("verify") => "\"reused_functions\":",
        Some("test") => "\"duration_ns\":",
        _ => return bytes.to_vec(),
    };
    let mut text = String::from_utf8_lossy(bytes).into_owned();
    let mut search_from = 0;
    while let Some(rel) = text[search_from..].find(key) {
        let start = search_from + rel + key.len();
        let end = text[start..]
            .find(|c: char| !c.is_ascii_digit())
            .map_or(text.len(), |n| start + n);
        text.replace_range(start..end, "*");
        search_from = start + 1;
    }
    text.into_bytes()
}

fn assert_cold_warm_match(dir: &Path, warm_cache: &Path, args: &[&str], expect_ok: bool) -> Output {
    let cold_cache = env::temp_dir().join(format!(
        "sdeep-cold-{}-{}",
        std::process::id(),
        ID.fetch_add(1, Ordering::SeqCst)
    ));
    fs::create_dir(&cold_cache).unwrap();
    let warm = run_with_cache(dir, warm_cache, false, args);
    let cold = run_with_cache(dir, &cold_cache, false, args);
    let _ = fs::remove_dir_all(&cold_cache);
    assert_eq!(
        warm.status.success(),
        expect_ok,
        "warm status mismatch for {:?}\nstdout: {}\nstderr: {}",
        args,
        String::from_utf8_lossy(&warm.stdout),
        stderr(&warm)
    );
    assert_eq!(
        warm.status.code(),
        cold.status.code(),
        "warm vs cold exit code mismatch for {:?}",
        args
    );
    assert_eq!(
        normalize_differential_json(args, &warm.stdout),
        normalize_differential_json(args, &cold.stdout),
        "warm vs cold stdout mismatch for {:?}",
        args
    );
    assert_eq!(
        warm.stderr, cold.stderr,
        "warm vs cold stderr mismatch for {:?}",
        args
    );
    warm
}

#[test]
fn phase1_single_file_stdlib_checked_cache_and_differential_invalidation() {
    let p = Project::new(
        r#"
import std.flate
import std.bytes

verified fn clamp_byte(x: int) -> int
    requires(x >= 0)
    ensures(result >= 0 and result <= 255) {
    if x > 255 { return 255 }
    return x
}

fn main() {
    var b = bytes.new(16)
    b.push_str("alpha")
    match flate.gunzip("bad") {
        Err(msg) => { println(clamp_byte(len(msg)), b.as_str()) }
        Ok(_) => { fail("unexpected gzip") }
    }
}
"#,
    );
    let warm = p.0.join("warm-cache");
    fs::create_dir(&warm).unwrap();

    // Cold check misses checked cache for std.flate; warm check hits it.
    let first = run_with_cache(&p.0, &warm, true, &["check", "main.sd"]);
    assert!(first.status.success(), "{}", stderr(&first));
    assert!(stderr(&first).contains("incremental checked miss std.flate"));
    let second = run_with_cache(&p.0, &warm, true, &["check", "main.sd"]);
    assert!(second.status.success(), "{}", stderr(&second));
    assert!(stderr(&second).contains("incremental checked hit std.flate"));

    // Leaf edit in main.sd still reuses cached std.flate and matches cold runs.
    let edited = fs::read_to_string(p.0.join("main.sd"))
        .unwrap()
        .replace("\"alpha\"", "\"beta\"");
    fs::write(p.0.join("main.sd"), &edited).unwrap();
    let edit_trace = run_with_cache(&p.0, &warm, true, &["check", "main.sd"]);
    assert!(edit_trace.status.success(), "{}", stderr(&edit_trace));
    assert!(stderr(&edit_trace).contains("incremental checked hit std.flate"));
    assert!(stderr(&edit_trace).contains("incremental checked miss "));
    let verified = assert_cold_warm_match(&p.0, &warm, &["verify", "main.sd", "--json"], true);
    let verified_text = String::from_utf8(verified.stdout).unwrap();
    assert!(
        !verified_text.contains("\"reused_functions\":0"),
        "expected warm verify to reuse cached stdlib functions: {verified_text}"
    );
    assert_cold_warm_match(&p.0, &warm, &["explain", "main.sd", "--json"], true);
    assert_cold_warm_match(&p.0, &warm, &["run", "main.sd", "--fast"], true);

    // Pull in a previously unused @on-demand std.flate function (flate.gzip),
    // changing the embedded stdlib unit's live function set.
    let on_demand = r#"
import std.flate
fn main() {
    let gz = as_Ok(flate.gzip("hello-superdeep"))
    match flate.gunzip(byte_string(gz)) {
        Ok(raw) => { println(len(raw)) }
        Err(msg) => { fail(msg) }
    }
}
"#;
    fs::write(p.0.join("main.sd"), on_demand).unwrap();
    assert_cold_warm_match(&p.0, &warm, &["verify", "main.sd", "--json"], true);
    // Second warm verify after priming the expanded @on-demand scope must reuse
    // all embedded std.flate functions (including array-bearing ones) identically.
    let expanded = assert_cold_warm_match(&p.0, &warm, &["verify", "main.sd", "--json"], true);
    let expanded_text = String::from_utf8(expanded.stdout).unwrap();
    assert!(
        !expanded_text.contains("\"reused_functions\":0"),
        "expected expanded @on-demand warm verify to reuse std.flate proofs: {expanded_text}"
    );
    assert_cold_warm_match(&p.0, &warm, &["explain", "main.sd", "--json"], true);
    let out = assert_cold_warm_match(&p.0, &warm, &["run", "main.sd", "--fast"], true);
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "15\n");

    // Invalid programs (type error, ownership error, unproven contract with witness)
    // must match cold diagnostics identically.
    for (bad, action, flags) in [
        (
            "import std.flate\nfn main() { let n: int = \"bad\" }\n",
            "check",
            &["--json"][..],
        ),
        (
            "import std.flate\nfn main() { var v = Vec[int]() let w = move(v) println(len(v)) }\n",
            "check",
            &["--json"][..],
        ),
        (
            "import std.flate\nverified fn bad(x: int) -> int ensures(result >= 0) { return x }\nfn main() { println(bad(1)) }\n",
            "verify",
            &["--json"][..],
        ),
    ] {
        fs::write(p.0.join("main.sd"), bad).unwrap();
        let mut args = vec![action, "main.sd"];
        args.extend_from_slice(flags);
        let out = assert_cold_warm_match(&p.0, &warm, &args, false);
        if action == "verify" {
            let text = String::from_utf8(out.stdout).unwrap();
            assert!(
                text.contains("\"discharged\":false") && text.contains("\"counterexample\":{"),
                "{text}"
            );
        }
    }
}

#[test]
fn phase1_native_fallback_reuses_frontend_and_handles_compact_restart() {
    // Part A: single-file app with std.bytes + control flow/SSA + f32 print fallback
    // must reuse the frontend in place, preserve --strict-native rejection, and match LLVM.
    let p = Project::new(
        r#"
import std.bytes
fn compute(n: int, inout acc: int) -> str {
    var b = bytes.new(16)
    b.push_str("sum:")
    var i = 0
    while i < n {
        if i % 2 == 0 {
            acc += i
            b.push_str("e")
        } else {
            acc += 1
            b.push_str("o")
        }
        i += 1
    }
    return b.as_str()
}
fn test_fallback_case() {
    var total = 0
    assert(compute(6, inout total) == "sum:eoeoeo" and total == 9)
}
fn main() {
    var total = 0
    let label = compute(6, inout total)
    println(label, total, len(label), f32(1.5))
}
"#,
    );
    let warm = p.0.join("warm-cache");
    fs::create_dir(&warm).unwrap();

    // Strict native must still reject the fallback construct.
    let strict = run_with_cache(
        &p.0,
        &warm,
        false,
        &[
            "build",
            "main.sd",
            "--fast",
            "--strict-native",
            "-o",
            "strict_out",
        ],
    );
    assert!(!strict.status.success());
    assert!(stderr(&strict).contains("strict native"));

    // Fast build falls back to LLVM while reusing the frontend in place.
    let first = run_with_cache(
        &p.0,
        &warm,
        true,
        &["build", "main.sd", "--fast", "--json", "-o", "app_fast"],
    );
    assert!(first.status.success(), "{}", stderr(&first));
    let log1 = stderr(&first);
    assert!(log1.contains("native fallback to LLVM:"), "{log1}");
    assert!(log1.contains("native fallback reused frontend"), "{log1}");
    let parse_lines = log1
        .lines()
        .filter(|l| l.starts_with("incremental parse "))
        .count();
    let warm_build = run_with_cache(
        &p.0,
        &warm,
        true,
        &["build", "main.sd", "--fast", "--json", "-o", "app_fast"],
    );
    assert!(warm_build.status.success(), "{}", stderr(&warm_build));
    let log2 = stderr(&warm_build);
    assert!(log2.contains("native fallback reused frontend"), "{log2}");
    let parse_lines_warm = log2
        .lines()
        .filter(|l| l.starts_with("incremental parse "))
        .count();
    assert_eq!(parse_lines, parse_lines_warm, "{log1}\n---\n{log2}");
    let report = String::from_utf8(warm_build.stdout).unwrap();
    assert!(
        report.contains("\"backend\":\"llvm\"")
            && report.contains("\"profile\":\"fast\"")
            && !report.contains("\"fallback\":null"),
        "{report}"
    );
    let fast_out = ok(Command::new(p.0.join("app_fast")).output().unwrap());
    let llvm_out = ok(run_with_cache(
        &p.0,
        &warm,
        false,
        &["run", "main.sd", "--backend=llvm"],
    ));
    let rel_out = ok(run_with_cache(
        &p.0,
        &warm,
        false,
        &["run", "main.sd", "--release"],
    ));
    assert_eq!(fast_out, "sum:eoeoeo 9 10 1.5\n");
    assert_eq!(fast_out, llvm_out);
    assert_eq!(fast_out, rel_out);
    assert_cold_warm_match(
        &p.0,
        &warm,
        &[
            "test", "main.sd", "--fast", "--filter", "fallback", "--json",
        ],
        true,
    );

    // Part B: multi-file plain-int graph with populated compact/native object caches
    // MUST restart the frontend when an edited leaf triggers native fallback so LLVM
    // receives full bodies for unchanged compact modules.
    let q = Project::new("import mid\nfn main() { println(mid.call_leaf(10)) }\n");
    fs::write(
        q.0.join("mid.sd"),
        "import leaf\npub fn call_leaf(x: int) -> int { return leaf.bump(x) + 100 }\n",
    )
    .unwrap();
    fs::write(
        q.0.join("leaf.sd"),
        "pub fn bump(x: int) -> int { return x + 5 }\n",
    )
    .unwrap();
    let qcache = q.0.join("cache");
    fs::create_dir(&qcache).unwrap();
    // Populate surface + native object cache across all 3 modules.
    let prime = run_with_cache(
        &q.0,
        &qcache,
        false,
        &[
            "build",
            "main.sd",
            "--fast",
            "--strict-native",
            "-o",
            "native_ok",
        ],
    );
    assert!(prime.status.success(), "{}", stderr(&prime));
    assert_eq!(
        ok(Command::new(q.0.join("native_ok")).output().unwrap()),
        "115\n"
    );

    // Edit leaf.sd to trigger LLVM fallback while main.sd and mid.sd stay compact + cached.
    fs::write(
        q.0.join("leaf.sd"),
        "pub fn bump(x: int) -> int { println(f32(2.5)) return x + 7 }\n",
    )
    .unwrap();
    let fb = run_with_cache(
        &q.0,
        &qcache,
        true,
        &["build", "main.sd", "--fast", "--json", "-o", "compact_fb"],
    );
    assert!(fb.status.success(), "{}", stderr(&fb));
    let fb_log = stderr(&fb);
    assert!(fb_log.contains("native fallback to LLVM:"), "{fb_log}");
    assert!(
        fb_log.contains("native fallback restarted frontend"),
        "{fb_log}"
    );
    assert_eq!(
        ok(Command::new(q.0.join("compact_fb")).output().unwrap()),
        "2.5\n117\n"
    );
    assert_eq!(
        ok(run_with_cache(
            &q.0,
            &qcache,
            false,
            &["run", "main.sd", "--release"]
        )),
        "2.5\n117\n"
    );
}

#[test]
fn phase1_differential_dependency_edits_and_changed_contracts() {
    let p = Project::new(
        r#"
import mid
import std.bytes
verified fn main() {
    var b = bytes.new(8)
    b.push_str("ok")
    println(mid.score(4), b.as_str())
}
"#,
    );
    let mid = p.0.join("mid.sd");
    let leaf = p.0.join("leaf.sd");
    fs::write(
        &mid,
        r#"
import leaf
pub verified fn score(n: int) -> int
    requires(n >= 1 and n <= 1000)
    ensures(result >= 2) {
    let p = leaf.Positive(n)
    if p.value == -999999 { return 2 }
    return leaf.double(n)
}
"#,
    )
    .unwrap();
    fs::write(
        &leaf,
        r#"
pub struct Positive { value: int invariant(value >= 1) }
pub verified fn double(x: int) -> int
    requires(x >= 1 and x <= 1000)
    ensures(result >= 2 and result <= 1002) {
    return x + 1
}
"#,
    )
    .unwrap();
    let warm = p.0.join("warm-cache");
    fs::create_dir(&warm).unwrap();

    // Prime warm cache and verify cold == warm.
    assert_cold_warm_match(&p.0, &warm, &["verify", "main.sd", "--json"], true);
    let out1 = assert_cold_warm_match(&p.0, &warm, &["run", "main.sd", "--fast"], true);
    assert_eq!(String::from_utf8(out1.stdout).unwrap(), "5 ok\n");

    // 1. Dependency body edit (interface unchanged, runtime output changes).
    fs::write(
        &leaf,
        r#"
pub struct Positive { value: int invariant(value >= 1) }
pub verified fn double(x: int) -> int
    requires(x >= 1 and x <= 1000)
    ensures(result >= 2 and result <= 1002) {
    return x + 2
}
"#,
    )
    .unwrap();
    assert_cold_warm_match(&p.0, &warm, &["verify", "main.sd", "--json"], true);
    let out2 = assert_cold_warm_match(&p.0, &warm, &["run", "main.sd", "--fast"], true);
    assert_eq!(String::from_utf8(out2.stdout).unwrap(), "6 ok\n");

    // 2. Strengthened callee requires invalidates caller proof in mid.sd.
    fs::write(
        &leaf,
        r#"
pub struct Positive { value: int invariant(value >= 1) }
pub verified fn double(x: int) -> int
    requires(x >= 5 and x <= 1000)
    ensures(result >= 2 and result <= 1002) {
    return x + 2
}
"#,
    )
    .unwrap();
    assert_cold_warm_match(&p.0, &warm, &["check", "main.sd", "--json"], false);
    assert_cold_warm_match(&p.0, &warm, &["verify", "main.sd", "--json"], false);

    // 3. Weakened callee ensures invalidates caller ensures in mid.sd.
    fs::write(
        &leaf,
        r#"
pub struct Positive { value: int invariant(value >= 1) }
pub verified fn double(x: int) -> int
    requires(x >= 1 and x <= 1000)
    ensures(result >= 0 and result <= 1002) {
    return x
}
"#,
    )
    .unwrap();
    assert_cold_warm_match(&p.0, &warm, &["verify", "main.sd", "--json"], false);

    // 4. Strengthened struct invariant invalidates construction in mid.sd.
    fs::write(
        &leaf,
        r#"
pub struct Positive { value: int invariant(value >= 10) }
pub verified fn double(x: int) -> int
    requires(x >= 1 and x <= 1000)
    ensures(result >= 2 and result <= 1002) {
    return x + 2
}
"#,
    )
    .unwrap();
    assert_cold_warm_match(&p.0, &warm, &["verify", "main.sd", "--json"], false);

    // 5. Restore valid leaf, then introduce ownership error in mid.sd.
    fs::write(
        &leaf,
        r#"
pub struct Positive { value: int invariant(value >= 1) }
pub verified fn double(x: int) -> int
    requires(x >= 1 and x <= 1000)
    ensures(result >= 2 and result <= 1002) {
    return x + 2
}
"#,
    )
    .unwrap();
    assert_cold_warm_match(&p.0, &warm, &["verify", "main.sd", "--json"], true);
    let good_mid = fs::read_to_string(&mid).unwrap();
    fs::write(
        &mid,
        r#"
import leaf
fn touch(inout a: int, b: int) -> int { a += b return a }
pub verified fn score(n: int) -> int
    requires(n >= 1 and n <= 1000)
    ensures(result >= 2) {
    var x = n
    return leaf.double(touch(inout x, x))
}
"#,
    )
    .unwrap();
    assert_cold_warm_match(&p.0, &warm, &["check", "main.sd", "--json"], false);

    // Restore mid.sd and confirm recovery matches cold.
    fs::write(&mid, good_mid).unwrap();
    assert_cold_warm_match(&p.0, &warm, &["verify", "main.sd", "--json"], true);
    assert_cold_warm_match(&p.0, &warm, &["run", "main.sd", "--fast"], true);
}

#[test]
fn phase1_differential_generic_instantiation_order_and_proof_invalidation() {
    let p = Project::new(
        r#"
import helper
import std.map

verified fn use_pick(xs: [int]) -> int requires(len(xs) >= 1) {
    let i = helper.pick_index(xs)
    return xs[i]
}

fn main() {
    let a = Option[int].Some(11)
    let b = Option[str].Some("hi")
    var m: Map[str, int] = Map()
    map.put(inout m, as_Some(b), as_Some(a))
    let xs = [10, 20, 30]
    println(as_Some(map.get(m, "hi")), as_Some(helper.wrap(7)), use_pick(xs))
}
"#,
    );
    let helper = p.0.join("helper.sd");
    fs::write(
        &helper,
        r#"
pub fn wrap(x: int) -> Option[int] {
    return Option[int].Some(x + 1)
}
pub verified fn pick_index(xs: [int]) -> int requires(len(xs) >= 1) {
    return 0
}
"#,
    )
    .unwrap();
    let warm = p.0.join("warm-cache");
    fs::create_dir(&warm).unwrap();

    // Order A: Option[int] instantiated before Option[str].
    let a_out = assert_cold_warm_match(&p.0, &warm, &["run", "main.sd", "--fast"], true);
    assert_eq!(String::from_utf8(a_out.stdout).unwrap(), "11 8 10\n");
    assert_cold_warm_match(&p.0, &warm, &["verify", "main.sd", "--json"], true);

    // Order B: Reorder generic instantiations in main.sd (Result[str, int], Option[str]
    // before Option[int]) while helper.sd stays untouched.
    fs::write(
        p.0.join("main.sd"),
        r#"
import helper
import std.map

verified fn use_pick(xs: [int]) -> int requires(len(xs) >= 1) {
    let i = helper.pick_index(xs)
    return xs[i]
}

fn main() {
    let r: Result[str, int] = Result.Ok("ok")
    let b = Option[str].Some(as_Ok(r))
    let a = Option[int].Some(22)
    var m: Map[str, int] = Map()
    map.put(inout m, as_Some(b), as_Some(a))
    let xs = [10, 20, 30]
    println(as_Some(map.get(m, "ok")), as_Some(helper.wrap(9)), use_pick(xs))
}
"#,
    )
    .unwrap();
    let b_out = assert_cold_warm_match(&p.0, &warm, &["run", "main.sd", "--fast"], true);
    assert_eq!(String::from_utf8(b_out.stdout).unwrap(), "22 10 10\n");
    assert_cold_warm_match(&p.0, &warm, &["verify", "main.sd", "--json"], true);

    // Proof invalidation: edit helper.pick_index body (signature unchanged!) so its
    // inferred return-index summary no longer guarantees 0 <= result < len(xs).
    // main.sd is untouched and must fail verification on warm cache just like cold.
    fs::write(
        &helper,
        r#"
pub fn wrap(x: int) -> Option[int] {
    return Option[int].Some(x + 1)
}
pub verified fn pick_index(xs: [int]) -> int requires(len(xs) >= 1) {
    return 1
}
"#,
    )
    .unwrap();
    assert_cold_warm_match(&p.0, &warm, &["check", "main.sd", "--json"], false);
    assert_cold_warm_match(&p.0, &warm, &["verify", "main.sd", "--json"], false);
}

#[cfg(target_os = "linux")]
fn check_pinned(exe: &Path, args: &[&Path], expected: &str) {
    // Containers often have a restricted CPU set that excludes CPU zero.
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let cpus = status
        .lines()
        .find_map(|s| s.strip_prefix("Cpus_allowed_list:"))
        .unwrap();
    let first = cpus.trim().split([',', '-']).next().unwrap();
    let mut child = match Command::new("taskset")
        .args(["-c", first])
        .arg(exe)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("skipped pinned run because taskset is unavailable");
            return;
        }
        Err(e) => panic!("cannot start taskset: {e}"),
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("pinned run timed out on CPU {first}: {exe:?}");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(ok(child.wait_with_output().unwrap()), expected);
}

#[test]
fn phase2_cpu_affinity_awareness_llvm_and_native() {
    // 1. Verify LLVM IR emits runtime CPU-limit helper and classifies CPU-bound vs
    // blocking-I/O par_for workers accurately.
    let p = Project::new(
        r#"
import std.time

fn compute(i: int, scale: int, inout slot: int) {
    slot = (i + 1) * scale
}

fn wait_io(i: int, ms: int, inout slot: int) {
    time.sleep_ms(ms)
    slot = i + 10
}

fn main() {
    var xs = [0, 0, 0, 0]
    par_for(compute, 3, inout xs)
    var ys = [0, 0]
    par_for(wait_io, 1, inout ys)
    println(worker_count(), xs[0], xs[3], ys[0], ys[1])
}
"#,
    );
    ok(p.compile("ir", &["--workers", "32"]));
    let ir = fs::read_to_string(p.0.join("main.ll")).unwrap();
    assert!(ir.contains("@rt.worker_limit("), "missing @rt.worker_limit");
    assert!(ir.contains("@rt.detect_cpus("), "missing @rt.detect_cpus");
    #[cfg(target_os = "linux")]
    assert!(
        ir.contains("@sched_getaffinity("),
        "Linux runtime must query sched_getaffinity"
    );
    assert!(
        ir.lines()
            .any(|l| l.contains("@par.compute,") && l.ends_with(", i1 true)")),
        "compute par_for must be marked cpu_bound=true"
    );
    assert!(
        ir.lines()
            .any(|l| l.contains("@par.wait_io,") && l.ends_with(", i1 false)")),
        "blocking-I/O par_for must be marked cpu_bound=false"
    );

    // Verify runtime parity across LLVM (--release, --backend=llvm) and Direct Native
    // (--backend=native --strict-native) for --workers 1, 10, and 32.
    for workers in ["1", "10", "32"] {
        let want = format!("{workers} 3 12 10 11\n");
        for flags in [
            vec!["--release", "--workers", workers],
            vec!["--backend=llvm", "--workers", workers],
            vec!["--backend=native", "--strict-native", "--workers", workers],
        ] {
            let mut args = vec!["run", "main.sd"];
            args.extend(flags);
            let out = ok(Command::new(COMPILER)
                .current_dir(&p.0)
                .args(&args)
                .output()
                .unwrap());
            assert_eq!(out, want, "mismatch for {:?}", args);
        }
    }

    // 2. Verify fused parallel scan (@rt.run) and byte histogram (@rt.hist) above
    // the 8 MiB parallel threshold across both in-memory and file-backed inputs.
    let scan = Project::new(
        r#"
fn main() {
    var chunk = "alpha beta gamma\n0123456789abcdef\n"
    while len(chunk) < 9000000 {
        chunk = chunk + chunk
    }
    var lines = 0
    var words = 0
    var in_word = false
    for c in chunk {
        if c == 10 { lines += 1 }
        let sp = c == 32 or c == 10
        if not sp and not in_word { words += 1 }
        in_word = not sp
    }
    var counts = buffer(256, 0)
    for c in chunk {
        counts[c] += 1
    }
    let f = read_file(arg(0))
    var flines = 0
    for c in f {
        if c == 10 { flines += 1 }
    }
    println(lines, words, counts[10], flines)
}
"#,
    );
    let data_file = scan.0.join("big.txt");
    let line = b"alpha beta gamma\n0123456789abcdef\n";
    let mut payload = Vec::with_capacity(9_100_000);
    while payload.len() < 9_000_000 {
        payload.extend_from_slice(line);
    }
    fs::write(&data_file, &payload).unwrap();
    let expected = ok(Command::new(COMPILER)
        .current_dir(&scan.0)
        .args([
            "run",
            "main.sd",
            "--release",
            "--workers",
            "1",
            "--",
            data_file.to_str().unwrap(),
        ])
        .output()
        .unwrap());
    for workers in ["10", "32"] {
        let exe = scan.0.join(format!("scan_{workers}"));
        ok(Command::new(COMPILER)
            .current_dir(&scan.0)
            .args([
                "build",
                "main.sd",
                "--release",
                "--workers",
                workers,
                "-o",
                exe.to_str().unwrap(),
            ])
            .output()
            .unwrap());
        let got = ok(Command::new(&exe).arg(&data_file).output().unwrap());
        assert_eq!(got, expected, "scan mismatch for workers={workers}");

        #[cfg(target_os = "linux")]
        check_pinned(&exe, &[&data_file], &expected);
    }

    // 3. Channel rendezvous inside par_for requires two concurrent workers even
    // under single-CPU affinity (cpu_bound=false must prevent deadlock).
    let rendezvous = Project::new(
        r#"
import std.sync

fn handoff(i: int, ch: sync.Channel[int], inout out: int) {
    if i == 0 {
        out = as_Some(sync.recv(ch))
    } else {
        assert(sync.send(ch, 42))
        out = 1
    }
}

fn main() {
    let ch = sync.channel[int](1)
    var out = [0, 0]
    par_for(handoff, ch, inout out)
    sync.close(ch)
    println(out[0], out[1])
}
"#,
    );
    let r_exe = rendezvous.0.join("rendezvous");
    ok(Command::new(COMPILER)
        .current_dir(&rendezvous.0)
        .args([
            "build",
            "main.sd",
            "--release",
            "--workers",
            "2",
            "-o",
            r_exe.to_str().unwrap(),
        ])
        .output()
        .unwrap());
    assert_eq!(ok(Command::new(&r_exe).output().unwrap()), "42 1\n");
    #[cfg(target_os = "linux")]
    check_pinned(&r_exe, &[], "42 1\n");
}

#[cfg(unix)]
#[test]
fn phase2_darwin_dir_scan_metadata_and_usage_parity() {
    let p = Project::new(
        r#"
import std.fs

fn main() {
    let root = arg(0)
    let entries = as_Ok(fs.walk(root))
    var files = 0
    var dirs = 0
    var links = 0
    var total_bytes = 0
    for e in entries {
        let exact = as_Ok(fs.lstat(e.path))
        assert(e.meta.size == exact.size)
        assert(e.meta.mtime_ns == exact.mtime_ns)
        assert(e.meta.mode == exact.mode)
        assert(e.meta.is_file == exact.is_file)
        assert(e.meta.is_dir == exact.is_dir)
        assert(e.meta.is_symlink == exact.is_symlink)
        if e.meta.is_file { files += 1 total_bytes += e.meta.size }
        if e.meta.is_dir { dirs += 1 }
        if e.meta.is_symlink { links += 1 }
    }
    let inv = as_Ok(fs.inventory(root))
    var shard_files = 0
    var shard_bytes = 0
    for s in 0..4 {
        let u = as_Ok(fs.usage_shard(inv, s, 4))
        shard_files += u.files
        shard_bytes += u.bytes_used
    }
    assert(shard_files == files and shard_bytes == total_bytes)
    assert(is_Err(fs.walk(root + "/sub0/cycle")))
    println(files, dirs, links, total_bytes)
}
"#,
    );
    let tree = p.0.join("tree");
    fs::create_dir_all(&tree).unwrap();
    let mut expected_bytes = 0usize;
    for d in 0..8 {
        let sub = tree.join(format!("sub{d}"));
        fs::create_dir_all(sub.join("deep")).unwrap();
        for f in 0..15 {
            let file = sub.join(format!("f{f}.bin"));
            let len = (d * 17 + f * 3) as usize;
            fs::write(&file, vec![b'a'; len]).unwrap();
            expected_bytes += len;
        }
        fs::write(sub.join("deep/empty"), b"").unwrap();
        fs::write(sub.join("deep/leaf"), b"hello").unwrap();
        expected_bytes += 5;
    }
    fs::hard_link(tree.join("sub0/deep/leaf"), tree.join("sub1/hardlink")).unwrap();
    expected_bytes += 5;
    std::os::unix::fs::symlink("..", tree.join("sub0/cycle")).unwrap();
    std::os::unix::fs::symlink("sub0/deep/leaf", tree.join("link_leaf")).unwrap();
    let expected = format!("137 16 2 {expected_bytes}\n");
    for flags in [
        vec!["--release"],
        vec!["--backend=native", "--strict-native"],
    ] {
        let mut args = vec!["run", "main.sd"];
        args.extend(flags);
        args.push("--");
        args.push(tree.to_str().unwrap());
        let out = ok(Command::new(COMPILER)
            .current_dir(&p.0)
            .args(&args)
            .output()
            .unwrap());
        assert_eq!(out, expected, "mismatch for {:?}", args);
    }
}

#[test]
fn phase2_reactor_accept_distribution_and_validation() {
    let p = Project::new(
        r#"
import std.net

async fn peer(fd: int) {
    let req = await net.async_read(fd, 64, 5000)
    if is_Ok(req) {
        let _ = await net.async_write(fd, "ok", 5000)
    }
    net.close(fd)
}

async fn worker(listener: int, id: int) {
    var active = 0
    while true {
        let accepted = await net.async_accept(listener, 10000)
        if is_Err(accepted) { break }
        spawn peer(as_Ok(accepted))
        active += 1
        if active == 64 { async_join() active = 0 }
    }
    async_join()
}

async fn main() {
    // Multi-worker serve_on must reject a non-shared listener.
    let plain = as_Ok(net.listen("127.0.0.1", 0))
    assert(serve_on(worker, plain, 1, 2, 0) == -1)
    net.close(plain)

    let group = as_Ok(net.listen_shared("127.0.0.1", 0))
    println(as_Ok(net.port(group)))
    flush()
    let n = serve_on(worker, group, 48, 4, 0)
    net.close(group)
    assert(n >= 48)
}
"#,
    );
    let exe = p.0.join("srv");
    ok(Command::new(COMPILER)
        .current_dir(&p.0)
        .args(["build", "main.sd", "--release", "-o", exe.to_str().unwrap()])
        .output()
        .unwrap());
    for trace in [false, true] {
        let mut cmd = Command::new(&exe);
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        if trace {
            cmd.env("SDEEP_REACTOR_TRACE", "1");
        } else {
            cmd.env_remove("SDEEP_REACTOR_TRACE");
        }
        let mut child = cmd.spawn().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let mut line = String::new();
        {
            use std::io::{BufRead, BufReader};
            let mut reader = BufReader::new(&mut stdout);
            reader.read_line(&mut line).unwrap();
        }
        let port: u16 = line.trim().parse().unwrap();
        let mut handles = vec![];
        for _ in 0..8 {
            handles.push(std::thread::spawn(move || {
                use std::io::{Read, Write};
                for _ in 0..6 {
                    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
                    stream.write_all(b"hi").unwrap();
                    let mut buf = [0u8; 8];
                    let got = stream.read(&mut buf).unwrap();
                    assert_eq!(&buf[..got], b"ok");
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{}", stderr(&out));
        let err = stderr(&out);
        if !trace {
            assert!(err.is_empty(), "unexpected trace output: {err}");
        } else {
            let mut per_worker = vec![0i64; 4];
            let mut seen = 0usize;
            for row in err.lines().filter(|l| l.starts_with("sdeep-reactor ")) {
                let mut wid = None;
                let mut acc = None;
                for tok in row.split_whitespace().skip(1) {
                    if let Some((k, v)) = tok.split_once('=') {
                        if k == "worker" {
                            wid = v.parse::<usize>().ok();
                        } else if k == "accepted" {
                            acc = v.parse::<i64>().ok();
                        }
                    }
                }
                per_worker[wid.unwrap()] = acc.unwrap();
                seen += 1;
            }
            assert_eq!(seen, 4, "{err}");
            assert!(per_worker.iter().sum::<i64>() >= 48, "{per_worker:?}");
            let active = per_worker.iter().filter(|&&c| c > 0).count();
            assert!(
                active >= 2,
                "expected multiple workers to accept connections, got {per_worker:?}"
            );
        }
    }
}

#[test]
fn phase2_infer_threshold_and_oracle_parity() {
    let dir = Project::new("");
    let exe = dir.0.join("infer_bin");
    ok(Command::new(COMPILER)
        .args([
            "build",
            "examples/flagship/infer.sd",
            "--release",
            "-o",
            exe.to_str().unwrap(),
        ])
        .output()
        .unwrap());
    // Exercise both the serial path (n=256 < 512) and the single-worker+caller path (n=512 >= 512)
    // and confirm exact token parity and close probability parity against --gpu cpu.
    let script = r#"
import math, struct, subprocess as sp, sys
from pathlib import Path
sys.path.insert(0, str(Path("bench/step33").resolve()))
from weights import model
exe, work = Path(sys.argv[1]), Path(sys.argv[2])
for width in (256, 512):
    wf = work / f"w{width}.sdq"
    wf.write_bytes(model(width))
    cpu = sp.check_output([exe, wf]).decode().splitlines()
    ref = sp.check_output([exe, wf, "--gpu", "cpu"]).decode().splitlines()
    assert len(cpu) == 24 and len(ref) == 24
    for a, b in zip(cpu, ref):
        ta, ba = map(int, a.split())
        tb, bb = map(int, b.split())
        pa, = struct.unpack("<f", struct.pack("<I", ba))
        pb, = struct.unpack("<f", struct.pack("<I", bb))
        assert ta == tb and math.isclose(pa, pb, rel_tol=1e-5, abs_tol=1e-6), (width, a, b)
    if width == 256:
        assert [int(x.split()[0]) for x in cpu[:4]] == [167, 77, 218, 236]
print("infer parity OK")
"#;
    let out = ok(Command::new("python3")
        .args([
            "-B",
            "-c",
            script,
            exe.to_str().unwrap(),
            dir.0.to_str().unwrap(),
        ])
        .output()
        .unwrap());
    assert_eq!(out, "infer parity OK\n");
}

#[test]
fn phase2_wasm_particles_symmetric_parity() {
    let dir = Project::new("");
    let wasm = dir.0.join("sim.wasm");
    let mjs = dir.0.join("sim.mjs");
    let ll = dir.0.join("sim.ll");
    ok(Command::new(COMPILER)
        .args([
            "build",
            "examples/wasm_demo/sim.sd",
            "--target",
            "wasm32",
            "--release",
            "-o",
        ])
        .arg(&wasm)
        .output()
        .unwrap());
    ok(Command::new(COMPILER)
        .args(["bind", "examples/wasm_demo/sim.sd", "--wasm", "-o"])
        .arg(&mjs)
        .output()
        .unwrap());
    ok(Command::new(COMPILER)
        .args([
            "ir",
            "examples/wasm_demo/sim.sd",
            "--target",
            "wasm32",
            "-o",
        ])
        .arg(&ll)
        .output()
        .unwrap());
    let ir = fs::read_to_string(&ll).unwrap();
    let advance_ir = ir
        .split("define internal void @sd.advance(")
        .nth(1)
        .and_then(|s| s.split("\n}\n").next())
        .unwrap_or("");
    assert!(
        !advance_ir.is_empty()
            && !advance_ir.contains("@rt.vec.resize")
            && !advance_ir.contains("@rt.vec.grow"),
        "sim.sd should update inout columns in place without internal vector allocation"
    );

    let verified = ok(Command::new(COMPILER)
        .args(["verify", "examples/wasm_demo/sim.sd", "--json"])
        .output()
        .unwrap());
    assert!(
        verified.contains("\"ok\":true") && !verified.contains("\"discharged\":false"),
        "{verified}"
    );
    let sim_copy = dir.0.join("sim.sd");
    fs::copy("examples/wasm_demo/sim.sd", &sim_copy).unwrap();
    let wrapper = dir.0.join("explain_sim.sd");
    fs::write(&wrapper, "import \"./sim.sd\"\nfn main() {}\n").unwrap();
    let explained = ok(Command::new(COMPILER)
        .args(["explain"])
        .arg(&wrapper)
        .arg("--json")
        .output()
        .unwrap());
    assert!(
        explained.contains("\"checked\":0") && explained.contains("\"proven\":4"),
        "{explained}"
    );

    let check_js = dir.0.join("check_particles.mjs");
    fs::write(
        &check_js,
        r#"
import {readFileSync} from "node:fs";
import {pathToFileURL} from "node:url";
import assert from "node:assert/strict";

const dir = process.argv[2];
const {instantiate} = await import(pathToFileURL(dir + "/sim.mjs").href);
const sim = await instantiate(readFileSync(dir + "/sim.wasm"));

function reference(x, y, cx, cy, steps) {
    for (let tick = 0; tick < steps; tick++) {
        for (let i = 0; i < x.length; i++) {
            const dx = x[i] - cx, dy = y[i] - cy;
            const speed = 0.03125 / (1 + dx * dx + dy * dy);
            const nx = dx - speed * dy;
            x[i] = cx + nx;
            y[i] = cy + dy + speed * nx;
        }
    }
}

function fill(x, y, seed) {
    for (let i = 0; i < x.length; i++) {
        x[i] = ((i + seed) % 1024) / 512 - 1;
        y[i] = (((i + seed) * 73) % 1009) / 512 - 1;
    }
}

// Failure cases and post-trap instance recovery.
const a = new Float64Array([1, 2, 3]), b = new Float64Array([4, 5]);
assert.throws(() => sim.advance(a, b, 0, 0, 1), /unequal columns/);
assert.throws(() => sim.advance(a, a, 0, 0, 1), /overlapping/);

for (const [n, steps, cx, cy, seed] of [
    [0, 5, 0.125, -0.25, 0],
    [1, 8, 0.125, -0.25, 1],
    [2, 16, -0.5, 0.75, 2],
    [3, 7, 0.25, 0.25, 3],
    [17, 0, 0.125, -0.25, 4],
    [17, -3, 0.125, -0.25, 5],
    [1024, 4, 0.125, -0.25, 6],
    [32768, 64, 0.125, -0.25, 7],
    [100003, 1, 0.0, 0.0, 8],
]) {
    const x = new Float64Array(n), y = new Float64Array(n);
    const rx = new Float64Array(n), ry = new Float64Array(n);
    fill(x, y, seed);
    fill(rx, ry, seed);
    sim.advance(x, y, cx, cy, steps);
    reference(rx, ry, cx, cy, steps);
    assert.ok(Buffer.from(x.buffer).equals(Buffer.from(rx.buffer)), `x mismatch n=${n} steps=${steps}`);
    assert.ok(Buffer.from(y.buffer).equals(Buffer.from(ry.buffer)), `y mismatch n=${n} steps=${steps}`);
}
console.log("particles parity OK");
"#,
    )
    .unwrap();

    for host in ["node", "bun"] {
        if Command::new(host).arg("--version").output().is_err() {
            eprintln!("{host} unavailable");
            continue;
        }
        assert_eq!(
            ok(Command::new(host)
                .arg(&check_js)
                .arg(&dir.0)
                .output()
                .unwrap()),
            "particles parity OK\n"
        );
    }
}
