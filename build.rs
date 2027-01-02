//! Probe host headers and embed the optional reactor object.
use std::{
    env, fs,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
};

#[path = "src/digest.rs"]
mod digest;

// The bundled QA program has no user imports. Identify all compiler,
// runtime and standard-library inputs before caching its native image.
fn compiler_id(out: &std::path::Path) {
    fn collect(dir: &std::path::Path, paths: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            if kind.is_symlink() {
                continue;
            }
            let path = entry.path();
            if kind.is_dir() {
                collect(&path, paths);
            } else if matches!(
                path.extension().and_then(|s| s.to_str()),
                Some("rs" | "c" | "ll" | "in" | "sd" | "h" | "inc" | "metal" | "comp" | "py")
            ) {
                paths.push(path);
            }
        }
    }
    let mut paths = vec![PathBuf::from("build.rs")];
    for dir in ["src", "std", "apps/ssqlite", "apps/sdeepdb", "apps/qa"] {
        println!("cargo:rerun-if-changed={dir}");
        collect(std::path::Path::new(dir), &mut paths);
    }
    paths.sort();
    let mut recipe = format!(
        "{} {} {:?}",
        env!("CARGO_PKG_VERSION"),
        env::var("TARGET").unwrap(),
        env::var("PROFILE").unwrap()
    );
    for path in paths {
        recipe.push_str(&format!(
            "{path:?}={}",
            digest::sha256(&fs::read(&path).unwrap())
        ));
    }
    for name in [
        "runtime.ll",
        "target.ll",
        "process.o",
        "crypto.o",
        "tls.o",
        "platform.o",
        "reactor.o",
        "dev.o",
        "devhost.o",
        "devcapture.o",
        "devdigest.o",
        "devresources.o",
        "devtasks.o",
        "devtls.o",
        "devplatform.o",
    ] {
        recipe.push_str(&digest::sha256(&fs::read(out.join(name)).unwrap()));
    }
    println!(
        "cargo:rustc-env=SDEEP_COMPILER_ID={}",
        digest::sha256(recipe.as_bytes())
    );
}

fn main() {
    // The source fingerprint remains authoritative in archives and dirty trees.
    let mut revision = String::from("unknown");
    if std::path::Path::new(".git").exists() {
        let git = |args: &[&str]| {
            let output = Command::new("git").args(args).output().ok()?;
            output
                .status
                .success()
                .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        };
        for name in ["HEAD", "packed-refs"]
            .into_iter()
            .map(String::from)
            .chain(git(&["symbolic-ref", "-q", "HEAD"]))
        {
            if let Some(path) = git(&["rev-parse", "--git-path", &name]) {
                if std::path::Path::new(&path).exists() {
                    println!("cargo:rerun-if-changed={path}");
                }
            }
        }
        if let Some(head) = git(&["rev-parse", "--verify", "HEAD"])
            .filter(|s| s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            revision = head;
        }
    }
    println!("cargo:rustc-env=SDEEP_REVISION={revision}");
    println!("cargo:rerun-if-changed=src/runtime.ll");
    println!("cargo:rerun-if-changed=src/portable.ll");
    println!("cargo:rerun-if-changed=src/recovery.ll");
    println!("cargo:rerun-if-changed=build.rs");
    for key in ["SDKROOT", "MACOSX_DEPLOYMENT_TARGET", "PATH"] {
        println!("cargo:rerun-if-env-changed={key}");
    }
    assert_eq!(
        env::var("HOST"),
        env::var("TARGET"),
        "Superdeep currently builds for its host only"
    );
    for path in ["src/crypto_host.rs", "src/sha256.rs"] {
        println!("cargo:rerun-if-changed={path}");
    }
    for (src, name) in [
        ("src/crypto_host.rs", "crypto.o"),
        ("src/native/runtime.rs", "dev.o"),
    ] {
        println!("cargo:rerun-if-changed={src}");
        let object = std::path::Path::new(&env::var_os("OUT_DIR").unwrap()).join(name);
        assert!(
            Command::new(env::var_os("RUSTC").unwrap())
                .args([
                    "--edition=2021",
                    "--crate-type=lib",
                    "--emit=obj",
                    "-Cpanic=abort",
                    "-Crelocation-model=pic",
                    "-O",
                    src,
                    "-o"
                ])
                .arg(object)
                .status()
                .unwrap()
                .success(),
            "cannot build {src}"
        );
    }
    println!("cargo:rerun-if-changed=src/tls_api.h");
    for (name, input) in [
        ("reactor", "reactor"),
        ("process", "process"),
        ("tls", "tls"),
        ("platform", "platform"),
        ("devhost", "native/host"),
        ("devcapture", "native/capture"),
        ("devdigest", "native/digest"),
        ("devresources", "native/resources"),
        ("devtasks", "native/tasks"),
        ("devtls", "native/bridge"),
        ("devplatform", "native/bridge"),
    ] {
        println!("cargo:rerun-if-changed=src/{input}.c");
        let object =
            std::path::Path::new(&env::var_os("OUT_DIR").unwrap()).join(format!("{name}.o"));
        assert!(
            Command::new("clang")
                .args([
                    "-std=c11",
                    "-O2",
                    "-fPIC",
                    "-Wall",
                    "-Wextra",
                    "-Werror",
                    "-c",
                    if name == "devtls" {
                        "-DSD_TLS"
                    } else {
                        "-USD_TLS"
                    },
                    &format!("src/{input}.c"),
                    "-o"
                ])
                .arg(object)
                .status()
                .unwrap()
                .success(),
            "cannot build {name}"
        );
    }
    let mut child = Command::new("clang")
        .args(["-S", "-emit-llvm", "-x", "c", "-", "-o", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("Clang is required");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(
            br#"
#ifdef __linux__
#define _GNU_SOURCE
#endif
#include <stddef.h>
#include <pthread.h>
#include <fcntl.h>
#include <dirent.h>
#include <time.h>
#include <sys/socket.h>
#include <netdb.h>
#include <netinet/in.h>
#include <sys/stat.h>
#include <sys/mman.h>
#include <errno.h>
#include <locale.h>
#ifdef __APPLE__
#include <xlocale.h>
#endif
const long NUMERIC_MASK=LC_NUMERIC_MASK;
#include <unistd.h>
_Static_assert(sizeof(long) == 8 && sizeof(off_t) == 8 && sizeof(pthread_t) == 8, "64-bit POSIX required");
#define FIELD(x) offsetof(struct stat, x)
const long STAT_BYTES=sizeof(struct stat), SIZE_AT=FIELD(st_size), MODE_AT=FIELD(st_mode);
const long MODE_BITS=sizeof(mode_t)*8, REG=S_IFREG, MASK=S_IFMT, INTR=EINTR;
_Static_assert(sizeof(socklen_t) == 4 && sizeof(struct timespec) == 16 &&
    offsetof(struct timespec, tv_nsec) == 8 &&
    offsetof(struct sockaddr_in, sin_port) == offsetof(struct sockaddr_in6, sin6_port),
    "unsupported POSIX layout");
const long ANON_FLAGS=MAP_ANONYMOUS | MAP_PRIVATE;
const long RW_PROT=PROT_READ | PROT_WRITE;
const long DIRECTORY=S_IFDIR;
const long TRUNC_FLAGS=O_WRONLY | O_CREAT | O_TRUNC;
const long NEW_FLAGS=O_WRONLY | O_CREAT | O_EXCL;
const long APPEND_FLAGS=O_WRONLY | O_CREAT | O_APPEND;
const long NAME_OFFSET=offsetof(struct dirent, d_name);
const long MONO_ID=CLOCK_MONOTONIC;
const long REAL_ID=CLOCK_REALTIME;
const long AI_BYTES=sizeof(struct addrinfo);
const long AI_TYPE=offsetof(struct addrinfo, ai_socktype);
const long AI_FAMILY=offsetof(struct addrinfo, ai_family);
const long AI_LENGTH=offsetof(struct addrinfo, ai_addrlen);
const long AI_ADDRESS=offsetof(struct addrinfo, ai_addr);
const long AI_NEXT=offsetof(struct addrinfo, ai_next);
const long STREAM_TYPE=SOCK_STREAM;
const long SOCKET_LEVEL=SOL_SOCKET;
const long REUSE_ADDR=SO_REUSEADDR;
const long REUSE_PORT=SO_REUSEPORT;
#ifdef MSG_NOSIGNAL
const long SEND_FLAGS=MSG_NOSIGNAL, PIPE_OPTION=0;
#elif defined(SO_NOSIGPIPE)
const long SEND_FLAGS=0, PIPE_OPTION=SO_NOSIGPIPE;
#else
#error "TCP requires MSG_NOSIGNAL or SO_NOSIGPIPE"
#endif
#include <setjmp.h>
const long JUMP_BYTES=sizeof(jmp_buf);
_Static_assert(_Alignof(jmp_buf)<=16, "unsupported jmp_buf alignment");
const long ADDR_BYTES=sizeof(struct sockaddr_storage);
const long PORT_OFFSET=offsetof(struct sockaddr_in, sin_port);
const long GAI_SYSTEM=EAI_SYSTEM;
const long PRIVATE_MAP=MAP_PRIVATE, READ_PROT=PROT_READ;
const long SC_NPROCESSORS_ONLN=_SC_NPROCESSORS_ONLN;
#ifdef __linux__
#include <sched.h>
_Static_assert(sizeof(cpu_set_t) == 128, "unexpected Linux cpu_set_t size");
#endif
"#,
        )
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "cannot probe POSIX headers");
    let ir = String::from_utf8(out.stdout).unwrap();
    let target = ir
        .lines()
        .filter(|s| s.starts_with("target "))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(target.contains("target triple") && target.contains("target datalayout"));
    let mut rt = fs::read_to_string("src/runtime.ll").unwrap();
    rt.push_str(&fs::read_to_string("src/portable.ll").unwrap());
    rt.push_str(&fs::read_to_string("src/recovery.ll").unwrap());
    for key in [
        "STAT_BYTES",
        "NUMERIC_MASK",
        "SIZE_AT",
        "MODE_AT",
        "MODE_BITS",
        "REG",
        "MASK",
        "INTR",
        "ANON_FLAGS",
        "RW_PROT",
        "DIRECTORY",
        "TRUNC_FLAGS",
        "APPEND_FLAGS",
        "NEW_FLAGS",
        "NAME_OFFSET",
        "MONO_ID",
        "REAL_ID",
        "AI_BYTES",
        "AI_TYPE",
        "AI_FAMILY",
        "AI_LENGTH",
        "AI_ADDRESS",
        "AI_NEXT",
        "STREAM_TYPE",
        "SOCKET_LEVEL",
        "REUSE_ADDR",
        "REUSE_PORT",
        "SEND_FLAGS",
        "PIPE_OPTION",
        "JUMP_BYTES",
        "ADDR_BYTES",
        "PORT_OFFSET",
        "GAI_SYSTEM",
        "PRIVATE_MAP",
        "READ_PROT",
        "SC_NPROCESSORS_ONLN",
    ] {
        let line = ir
            .lines()
            .find(|s| s.starts_with(&format!("@{key} =")))
            .unwrap();
        let value = line
            .split_once("constant i64 ")
            .unwrap()
            .1
            .split(',')
            .next()
            .unwrap();
        rt = rt.replace(&format!("${}", key), value);
    }
    rt = rt.replace(
        "$ERRNO_FN",
        if cfg!(target_os = "macos") {
            "__error"
        } else {
            "__errno_location"
        },
    );
    rt = rt.replace(
        "$FSTAT_FN",
        if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
            "fstat$INODE64"
        } else {
            "fstat"
        },
    );
    // Darwin x86-64 selects the 64-bit inode ABI through symbol suffixes.
    let darwin64 = cfg!(all(target_os = "macos", target_arch = "x86_64"));
    for (key, symbol) in [
        ("$STAT_FN", "stat"),
        ("$OPENDIR_FN", "opendir"),
        ("$READDIR_FN", "readdir"),
    ] {
        let name = if darwin64 {
            format!("\"{symbol}$INODE64\"")
        } else {
            symbol.into()
        };
        rt = rt.replace(key, &name);
    }
    let cpu_probe = if cfg!(target_os = "linux") {
        r#"declare i32 @sched_getaffinity(i32, i64, ptr)
define internal i64 @rt.detect_cpus() {
entry:
  %mask = alloca [16 x i64], align 8
  call void @llvm.memset.p0.i64(ptr %mask, i8 0, i64 128, i1 false)
  %rc = call i32 @sched_getaffinity(i32 0, i64 128, ptr %mask)
  %ok = icmp eq i32 %rc, 0
  br i1 %ok, label %count, label %fallback
count:
  %i = phi i64 [0, %entry], [%next, %count]
  %sum = phi i64 [0, %entry], [%acc, %count]
  %slot = getelementptr [16 x i64], ptr %mask, i64 0, i64 %i
  %word = load i64, ptr %slot
  %bits = call i64 @llvm.ctpop.i64(i64 %word)
  %acc = add i64 %sum, %bits
  %next = add i64 %i, 1
  %more = icmp ult i64 %next, 16
  br i1 %more, label %count, label %check
check:
  %any = icmp sgt i64 %acc, 0
  br i1 %any, label %done, label %fallback
done:
  ret i64 %acc
fallback:
  %online = call i64 @sysconf(i32 $SC_NPROCESSORS_ONLN)
  %valid = icmp sgt i64 %online, 0
  %res = select i1 %valid, i64 %online, i64 1
  ret i64 %res
}"#
    } else {
        r#"define internal i64 @rt.detect_cpus() {
entry:
  %online = call i64 @sysconf(i32 $SC_NPROCESSORS_ONLN)
  %valid = icmp sgt i64 %online, 0
  %res = select i1 %valid, i64 %online, i64 1
  ret i64 %res
}"#
    };
    let sc_line = ir
        .lines()
        .find(|s| s.starts_with("@SC_NPROCESSORS_ONLN ="))
        .unwrap();
    let sc_value = sc_line
        .split_once("constant i64 ")
        .unwrap()
        .1
        .split(',')
        .next()
        .unwrap();
    rt = rt.replace(
        "$CPU_PROBE",
        &cpu_probe.replace("$SC_NPROCESSORS_ONLN", sc_value),
    );
    let dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(dir.join("runtime.ll"), rt).unwrap();
    fs::write(dir.join("target.ll"), target).unwrap();
    compiler_id(&dir);
}
