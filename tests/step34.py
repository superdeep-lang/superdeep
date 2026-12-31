"""Run direct and reference executables, including warm edits and failures."""
import json
import os
from pathlib import Path
import subprocess as sp
import sys

SD = Path(sys.argv[1]).resolve()
WORK = Path(sys.argv[3]).resolve()
MAIN = WORK / "main.sd"
ENV = dict(os.environ, TMPDIR=str(WORK))
NATIVE = ["--backend=native", "--strict-native"]
LLVM = ["--backend=llvm"]


def run(*flags, action="run", status=0, trace=False):
    env = ENV.copy()
    env.pop("SDEEP_INCREMENTAL_TRACE", None)
    if trace:
        env["SDEEP_INCREMENTAL_TRACE"] = "1"
    p = sp.run([SD, action, MAIN, *flags], cwd=WORK, env=env, capture_output=True, timeout=120)
    assert p.returncode == status, (flags, p, MAIN.read_text()[:500])
    return p.stdout, p.stderr


def compare(source, expected, status=0, error=b""):
    MAIN.write_text(source)
    direct = run(*NATIVE, status=status)
    assert direct == run(*LLVM, status=status) == (expected, error), direct


def arguments():
    MAIN.write_text("""
fn get(s:str)->Result[str,str] {
    if s=="err" {return Result.Err("absent")}
    return Result.Ok("[" + s + "]")
}
fn checked(s:str)->Result[int,str] {
    let text=get(s)?
    return Result.Ok(len(text))
}
fn maybe(x:Option[str])->Option[int] {
    let s=x?
    return Option.Some(len(s))
}
fn main(){
    println(arg_count(),arg(1),arg(2),arg(1))
    let a=read_file(arg(0))
    var n=0
    for b in a { if b==0 {continue} for c in "xy" {if c==120 {n+=1}} }
    var v=Vec[int]()
    reserve(inout v,10)
    push(inout v,find_byte(a,0,0))
    println(v[0],n,to_str(-9223372036854775807 - 1))
    println(as_Ok(checked(arg(2))),as_Err(checked("err")))
    println(as_Some(maybe(Option.Some("xx"))),is_None(maybe(Option[str].None)))
    flush()
}
""")
    data=WORK/"input"
    data.write_bytes(b"a\0b"*10000)
    flags=["--",data,"","α"]
    direct=run(*NATIVE,*flags)
    assert direct==run(*LLVM,*flags)==("3  α \n1 20000 -9223372036854775808\n4 absent\n2 true\n".encode(),b""),direct
    compare("fn main(){println(arg(-1))}",b"",1,b"argument index out of bounds\n")
    compare("fn main(){println(arg(0))}",b"",1,b"argument index out of bounds\n")


def expanded():
    for n in (7, 8, 9, 17, 32):
        params = ",".join(f"a{i}:int" for i in range(1,n))
        args = ",".join(str(i) for i in range(1,n))
        expr = "+".join(f"{i}*a{i}" for i in range(1,n))
        compare(f"""
fn wide({params},inout z:int){{z+={expr}}}
fn main(){{var z=3 wide({args},inout z) println(z)}}
""", f"{3+sum(i*i for i in range(1,n))}\n".encode())
    (WORK / "sample").write_bytes(b"abcd")
    compare("""
import std.io
enum Direction { Left, Right }
fn main(){
    let fd=open_read("sample")
    let data=as_Ok(io.read(fd,32))
    println(data,as_Ok(io.read(fd,1))=="")
    close(fd)
    println(is_Err(io.read(fd,1)))
    var v=Vec[u8]()
    extend_bytes(inout v,data[1..3])
    push(inout v,u8(100))
    write(1,byte_string(v))
    let a=buffer(4,5)
    var total=0
    for item in a {total+=item}
    for ch in v {total+=int(ch)}
    println(total,find_from(data,"bc",1),find_from(data,"",4),compare("a","b")<0)
    var small=u8(255)
    small+=u8(3)
    let big=u64(-1)
    println(small,u16(-1),u32(-1),to_str(big),big>u64(0),big/u64(3),big%u64(2))
    println(to_str(Direction.Left!=Direction.Right),Direction.Left==Direction.Left)
}
""", b"abcd true\ntrue\nbcd317 1 4 true\n2 65535 4294967295 18446744073709551615 true 6148914691236517205 1\ntrue true\n")
    compare('fn main(){println("ab"[1..3])}', b"", 1, b"slice out of bounds\n")


    # Cross several collection intervals. Keep nested allocations live via
    # a grown backing array, a descriptor, a string and the argument table.
    MAIN.write_text("""
struct Pair { s:str, n:int }
fn main(){
    var v=Vec[Pair]()
    for i in 0..33 {push(inout v,Pair(arg(0)+to_str(i),i))}
    var last=""
    var i=0
    while i<512 {
        let temp=buffer(16384,i)
        assert(temp[1]==i)
        if i%2==0 {last=v[32].s+to_str(i)}
        i+=1
        if i%3==0 {continue}
        assert(v[12].n==12)
    }
    println(v[13].s,last,arg(0))
}
""")
    for backend in (NATIVE, LLVM):
        assert run(*backend, "--", "X") == (b"X13 X32510 X\n", b"")


def storage():
    compare(r"""
import std.fs
import std.time
fn main(){
    as_Ok(fs.mkdir("db"))
    let file="db/file"
    assert(as_Ok(fs.create_sync(file,"abc"))==3)
    assert(is_Err(fs.create_sync(file,"overwritten")))
    assert(is_Err(fs.write_file(file+"\0","overwritten")))
    assert(as_Ok(fs.append_sync(file,"de"))==2)
    let fd=open_read(file)
    assert(file_size(fd)==5)
    assert(as_Some(read_at(fd,2,32))=="cde")
    assert(as_Some(read_at(fd,7,32))=="")
    assert(as_Some(read_chunk(fd,2))=="ab")
    close(fd)
    assert(is_None(read_at(fd,0,1)))
    as_Ok(fs.rename(file,"db/old"))
    as_Ok(fs.sync_dir("db"))
    assert(as_Ok(fs.stat("db/old")).size==5)
    assert(as_Ok(fs.write_file(file,"x"))==1)
    assert(as_Ok(fs.append_file(file,"y"))==1)
    assert(read_file(file)=="xy")
    as_Ok(fs.remove(file))
    as_Ok(fs.remove("db/old"))
    as_Ok(fs.remove("db"))
    let t=time.monotonic_ns()
    assert(time.unix_ms()>0 and time.monotonic_ns()>=t)
    var v=Vec[u8]()
    extend_bytes(inout v,"123456789")
    println(crc32_slice(crc32_slice(0,"123",0,3),v,3,9))
    resize(inout v,1)
    resize(inout v,3)
    println(v[0],v[1],v[2])
}
""",b"3421780262\n49 0 0\n")
    compare('fn main(){println(crc32_slice(0,"ab",0,3))}', b"", 1, b"invalid CRC32 range\n")
    compare('fn main(){var x=0 while x<1 {invariant(x==0) x+=1}}',
            b"", 1, b"invariant failed\n")


def numbers():
    compare(r"""
fn main() {
    let n=as_Some(try_float("-0.25"))
    println(n+1.0,n*2.0,-n,1.0/n,0.0-n,n<0.0,n>0.0,n<=n,n>=n,n!=n,n==n)
    println(to_str(-0.0),to_str(0.1),int(-1.75),float(-2),float(u64(13)))
    println(is_None(try_float("nan")),is_None(try_float("1e500")),is_None(try_float("2\0")))
    println(as_Some(try_float("1.234567890123456789")),as_Some(try_float("1e-300")))
    let x=0.0/0.0
    println(x!=x,x==x,x<0.0)
}
""", b"0.75 -0.5 0.25 -4 0.25 true false true true false true\n"
     b"-0 0.10000000000000001 -1 -2 13\ntrue true true\n1.2345678901234567 1e-300\ntrue false false\n")
    compare("fn main(){println(int(1e30))}",b"",1,b"float outside integer range\n")


def adapters():
    compare(r"""
import std.process
import std.env
import std.crypto
fn copy(inout data:[u8]) {
    copy_match(inout data,2,8,2)
}
fn main() {
    var v=Vec[u8]()
    extend_bytes(inout v,"ab......")
    copy(inout v)
    let s=byte_string(v)
    println(s,find_pairs(s,1,97,98,120,121),find_ranges(s,0,98,99,66,67))
    println(find_pairs(s,-1,97,98,97,98),find_ranges(s,0,100,0,97,98))
    assert(crypto.ct_eq(s,s) and not crypto.ct_eq(s,"ab"))
    println(crypto.sha256_hex("abc"))
    assert(is_Some(env.get("PATH")))
    assert(is_None(env.get("missing\0000")))
    let dir=as_Ok(env.cwd())
    let args=Vec[str]()
    assert(as_Ok(process.run_clean("/usr/bin/env",args,3000,dir)).stdout=="")
    assert(as_Ok(process.run_clean("/bin/pwd",args,3000,dir)).stdout==dir+"\n")
    assert(is_Err(process.run_clean("relative",args,3000,dir)))
    var cmd=Vec[str]()
    push(inout cmd,"%s")
    push(inout cmd,"a b")
    assert(as_Ok(process.run("printf",cmd)).stdout=="a b")
}
""", b"abababab 2 1\n-1 -1\nba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n")
    compare('fn main(){var x=buffer(5,u8(1)) copy_match(inout x,2,4,0)}',
            b"",1,b"invalid match range\n")


def matrix():
    compare("""
struct Item { n:int }
trait Read { fn value(self) -> int }
impl Read for Item { fn value(self) -> int { return self.n } }
fn through(view:dyn Read) -> int { return view.value() }
fn main() {
    let owned=Box[dyn Read].new(Item(7))
    let local=Item(13)
    println(through(owned),through(local),through(Item(19)))
}
""", b"7 13 19\n")
    compare(Path(__file__).with_suffix(".sd").read_text(), b"step34 OK\n")
    compare("""
import std.map
extern "C" fn labs(n: int) -> int;
enum Count { Zero, More(int) }
struct X { n: int }
trait T { fn get(self) -> int }
impl T for X { fn get(self) -> int {return self.n} }
fn call(t: dyn T) -> int {return t.get()}
fn plus(k:int) -> fn(int)->int {return |x| x+k}
fn double(n:int)->int requires(n>=0) ensures(result>=0) {return 2*n}
fn main(){
    var a=Vec[int]()
    push(inout a, 3)
    let b=Box.new(4)
    let t=Box[dyn T].new(X(7))
    let c=plus(3)
    let ex=Count.More(9)
    var m=map.new[int,int]()
    for i in 0..128 {map.put(inout m,i,i)}
    map.put(inout m,1,22)
    println(a[0], b.value, call(t),c(2), as_Some(map.get(m,1)),labs(-7), double(3))
    println(match ex {Zero=>0, More(n)=>n}, as_Some(map.get(m,123)))
}
""", b"3 4 7 5 22 7 6\n9 123\n")
    compare("""
struct Q { n:int }
fn six(a:int,b:int,c:int,d:int,e:int,f:int)->int {return a+b+c+d+e+f}
fn main() -> int {
    let x=Q(4)
    var y=x
    y.n+=3
    var n=0
    var sum=0
    while n<12 {n+=1 if n==4 {continue} if n==7 {break} sum+=n}
    let a=[1,2,3]
    println(x.n,y.n,sum,a[1],six(1,2,3,4,5,6))
    println(-13/3,-13%3,9<<2, -8>>1, "a"!="b", true or 1/0>0)
    return 7
}
""", b"4 7 17 2 21\n-4 -1 36 -4 true true\n", 7)


def failures():
    for src, message in [
        ('fn main(){fail("bad")}', b"bad"),
        ('fn main(){assert(false)}', b"assertion failed"),
        ('fn main(){println("ok"[3])}', b"index out of bounds"),
        ('fn main(){println(1/0)}', b"division by zero or integer overflow"),
        ('fn need(n:int) requires(n>0){} fn main(){need(0)}', b"requires failed"),
        ('fn bad(n:int)->int ensures(result>0){return n} fn main(){println(bad(0))}', b"ensures failed"),
    ]:
        compare(src, b"", 1, message + b"\n")
    MAIN.write_text('fn test_bad(){println("captured") fail("bad")}')
    for backend in (NATIVE, LLVM):
        result = json.loads(run(*backend, "--json", action="test", status=1)[0])
        assert result["failed"] == 1 and result["tests"][0]["error"] == "bad"
    MAIN.write_text("fn main(){println(f32(1.5))}")
    for flag in ("--strict-native", "--no-llvm-fallback"):
        assert b"strict native" in run(flag, status=1)[1]
    out, log = run("--fast", trace=True)
    assert out == b"1.5\n" and b"fallback to LLVM" in log
    assert b"requires LLVM" in run("--release", "--strict-native", status=1)[1]


def edits():
    MAIN.write_text('import mid\nfn main(){println(mid.n(),worker_count())}\n'
                    'fn test_probe(){assert(mid.n()>0)}')
    mid, leaf = WORK / "mid.sd", WORK / "leaf.sd"
    mid.write_text("import leaf\npub fn n()->int{return leaf.inc(2)}")
    leaf.write_text("pub fn inc(n:int)->int requires(n>0){return n+1}")
    assert run(*NATIVE)[0] == b"3 10\n"
    leaf.write_text("pub fn inc(n:int)->int requires(n>0){return n+4}")
    out, log = run("--fast", trace=True)
    assert out == run(*LLVM)[0] == b"6 10\n" and log.count(b"native hit") == 2, log
    assert run(*NATIVE, "--filter", "probe", action="test", trace=True)[1].count(b"native hit") == 3
    out, log = run(*NATIVE, "--workers", "2", trace=True)
    assert out == b"6 2\n" and log.count(b"native miss") == 3, log
    cache = next(WORK.glob("sdeep-artifacts-*"))
    for kind in ["native", "surface"]:
        files = list(cache.glob(kind + "-*"))
        assert files
        for file in files:
            file.write_bytes(b"damaged")
        out, log = run(*NATIVE, trace=True)
        assert out == b"6 10\n" and log.count(b"native miss") == 3, log
    leaf.write_text("pub fn inc(n:int)->int requires(n>3){return n+4}")
    out, log = run(*NATIVE, status=1, trace=True)
    assert log.count(b"native miss") == 3 and b"requires failed" in log, log
    leaf.write_text("pub fn inc()->int{return 2}")
    assert b"expects 0 arguments" in run(*NATIVE, status=1)[1]
    mid.write_text("import leaf pub fn n()->int{return as_Some(leaf.value())}")
    leaf.write_text("pub fn value()->Option[int]{return Option.Some(17)}")
    assert run(*NATIVE)[0] == b"17 10\n"
    MAIN.write_text("struct Earlier { x:int }\n" + MAIN.read_text())
    assert run(*NATIVE)[0] == b"17 10\n"
    leaf.write_text("pub struct Row { x:int, y:int } pub fn row()->Row{return Row(2,3)}")
    mid.write_text("import leaf pub fn n()->int{return leaf.row().x}")
    assert run(*NATIVE)[0] == b"2 10\n"
    leaf.write_text(leaf.read_text().replace("x:int, y:int", "y:int, x:int"))
    assert run(*NATIVE)[0] == b"3 10\n"
    mid.write_text("import leaf pub fn n()->int{return leaf.id(5)}")
    leaf.write_text("pub fn id[T](x:T)->T{return x}")
    assert run(*NATIVE)[0] == b"5 10\n"
    leaf.write_text('pub fn id[T](x:T)->T{return "bad"}')
    assert b"int" in run(*NATIVE,status=1)[1]
    mid.write_text("import leaf struct X{n:int} impl leaf.Count for X{} pub fn n()->int{return X(1).total()}")
    for n in (8, 12):
        leaf.write_text("pub trait Count {fn total(self)->int{return " + str(n) + "}}")
        assert run(*NATIVE)[0] == f"{n} 10\n".encode()
    leaf.unlink()
    assert b"leaf" in run(*NATIVE, status=1)[1]


def overlays():
    from lsp import Client
    os.environ["TMPDIR"] = str(WORK)
    src = "import leaf\nfn main(){println(leaf.answer())}"
    lib = "pub fn answer()->int{return 1}"
    leaf = WORK / "leaf.sd"
    leaf.write_text(lib)
    MAIN.write_text(src)
    c = Client(SD)
    c.initialize()
    try:
        root, dep = MAIN.as_uri(), leaf.as_uri()
        assert not c.open(root, src)
        assert not c.open(dep, lib)
        # Caller stays compact. The declaration moves in the edited dependency.
        assert not c.change(dep, 2, "\n\n" + lib)["diagnostics"]
        target = c.request("textDocument/definition", textDocument=dict(uri=root),
                           position=dict(line=1, character=src.splitlines()[1].index("answer")))
        assert target["uri"] == dep and target["range"]["start"]["line"] == 2, target
        assert not c.change(dep, 3, lib.replace("answer()", "answer(x:int)"))["diagnostics"]
        assert "expects 1 arguments" in c.diagnostics(root)["diagnostics"][0]["message"]
        assert not c.change(dep, 4, lib)["diagnostics"]
        assert not c.diagnostics(root)["diagnostics"]
    finally:
        c.stop()


def chain():
    sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "bench"))
    from step32 import module
    for i in range(50):
        (WORK / ("main.sd" if not i else f"m{i}.sd")).write_text(module(i, False))
    for edit in (0, 17):
        (WORK / "m49.sd").write_text(module(49, False, edit))
        out, log = run(*NATIVE, status=edit, trace=True)
        assert out == run(*LLVM, status=edit)[0] == b""
        assert log.count(b"native hit") == (49 if edit else 0), log[-800:]
    for flags in (NATIVE, LLVM):
        assert b"1 passed" in run(*flags, "--filter", "agent_loop", action="test")[0]


{"adapters": adapters, "numbers": numbers, "storage": storage, "expanded": expanded, "arguments": arguments, "overlays": overlays, "matrix": matrix, "failures": failures, "edits": edits, "chain": chain}[sys.argv[2]]()
