//! IEEE CRC-32 (the gzip polynomial). The SSE4.2 CRC instruction computes
//! Castagnoli instead, so x86 uses carry-less multiplication.
use std::fmt::Write;

pub(super) fn native() -> String {
    #[cfg(target_arch = "aarch64")]
    if cfg!(target_endian = "little") && std::arch::is_aarch64_feature_detected!("crc") {
        return include_str!("crc_arm.ll").into();
    }
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("pclmulqdq") {
        return folding();
    }
    portable()
}

// Append one zero byte to each entry to produce the next row.
fn table(rows: usize) -> String {
    let mut values = Vec::new();
    for i in 0..256 * rows {
        let mut x = if i < 256 { i as u32 } else { values[i - 256] };
        for _ in 0..8 {
            x = (x >> 1) ^ (0xedb88320 & 0u32.wrapping_sub(x & 1));
        }
        values.push(x);
    }
    let data = values
        .iter()
        .map(|n| format!("i32 {n}"))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "\n@rt.crc.table = private constant [{} x i32] [{data}], align 64\n",
        values.len()
    )
}

// A reflected 64-bit lane represents its bits in reverse polynomial
// order. Reversing a 128-bit product adds one factor of x. For a fold
// over N bits, use x^(N+64-1) and x^(N-1) modulo the IEEE polynomial.
#[cfg(any(test, target_arch = "x86_64"))]
fn folding() -> String {
    fn factor(power: usize) -> i64 {
        let mut x = 1u32;
        for _ in 0..power {
            let carry = x >> 31;
            x = (x << 1) ^ (0x04c11db7 & 0u32.wrapping_sub(carry));
        }
        u64::from(x).reverse_bits() as i64
    }
    let mut ir = include_str!("crc_x86.ll").to_string();
    for n in [128, 512] {
        ir = ir.replace(
            &format!("$K{n}"),
            &format!("<i64 {}, i64 {}>", factor(n + 63), factor(n - 1)),
        );
    }
    table(1) + &ir + TAIL
}

// In the IEEE polynomial ring, x^252 + x^236 + x^202 + x^59 + x^28 + 1
// vanishes (checked independently below). Raising to the 128th power
// multiplies every exponent by 128 in characteristic two. Thus we can
// eliminate an entire 16-byte vector just by XORing it 16, 50, 193, 224
// and 252 vectors ahead. The same relation works for reflected byte order.
// Keep a mirrored circular history so all five input streams can do
// consecutive loads across wraparound. No writes to the caller's buffer.
const TAPS: [usize; 5] = [16, 50, 193, 224, 252];

fn wasm_fold(ir: &mut String) {
    const BATCH: usize = 8;
    *ir += r#"

define internal i32 @rt.crc32(i32 %seed, ptr %data, i64 %n) {
entry:
  %init = xor i32 %seed, -1
  %size = trunc i64 %n to i32
  %large = icmp uge i32 %size, 16384
  br i1 %large, label %setup, label %finish
setup:
  %ring = alloca [8192 x i8], align 16
  %pending = alloca [4032 x i8], align 16
  call void @llvm.memset.p0.i32(ptr %ring, i8 0, i32 8192, i1 false)
  ; Only the longest delay will read this cell, exactly once.
  %seedp = getelementptr i8, ptr %ring, i32 64
  store i32 %init, ptr %seedp, align 4
  br label %loop
loop:
  %i = phi i32 [0, %setup], [%next, %loop]
  %base = and i32 %i, 4095
  %out = getelementptr i8, ptr %ring, i32 %base
  %in = getelementptr i8, ptr %data, i32 %i
"#;
    for d in TAPS {
        writeln!(
            ir,
            "  %back{d} = sub i32 %i, {}
  %offset{d} = and i32 %back{d}, 4095
  %lag{d} = getelementptr i8, ptr %ring, i32 %offset{d}",
            d * 16
        )
        .unwrap();
    }
    for j in 0..BATCH {
        let mut x = format!("%word{j}");
        writeln!(
            ir,
            "  %input{j} = getelementptr i8, ptr %in, i32 {}
  {x} = load <4 x i32>, ptr %input{j}, align 1",
            j * 16
        )
        .unwrap();
        for d in TAPS {
            writeln!(
                ir,
                "  %src{d}_{j} = getelementptr i8, ptr %lag{d}, i32 {}
  %read{d}_{j} = load <4 x i32>, ptr %src{d}_{j}, align 16
  %sum{d}_{j} = xor <4 x i32> {x}, %read{d}_{j}",
                j * 16
            )
            .unwrap();
            x = format!("%sum{d}_{j}");
        }
        for b in [0, 4096] {
            writeln!(
                ir,
                "  %dst{b}_{j} = getelementptr i8, ptr %out, i32 {}
  store <4 x i32> {x}, ptr %dst{b}_{j}, align 16",
                b + 16 * j
            )
            .unwrap();
        }
    }
    writeln!(
        ir,
        "  %next = add i32 %i, {}
  %left = sub i32 %size, %next
  %more = icmp uge i32 %left, {}
  br i1 %more, label %loop, label %flush
flush:
  %final = getelementptr i8, ptr %data, i32 %next
  call void @llvm.memcpy.p0.p0.i32(ptr %pending, ptr %final, i32 4032, i1 false)",
        BATCH * 16,
        BATCH * 16 + 4032
    )
    .unwrap();
    let mut prev = "flush".to_owned();
    for d in TAPS {
        writeln!(
            ir,
            "  %last{d} = sub i32 %next, {}
  %start{d} = and i32 %last{d}, 4095
  %from{d} = getelementptr i8, ptr %ring, i32 %start{d}
  br label %flush{d}
flush{d}:
  %j{d} = phi i32 [0, %{prev}], [%k{d}, %flush{d}]
  %a{d} = getelementptr i8, ptr %from{d}, i32 %j{d}
  %b{d} = getelementptr i8, ptr %pending, i32 %j{d}
  %u{d} = load <4 x i32>, ptr %a{d}, align 16
  %v{d} = load <4 x i32>, ptr %b{d}, align 16
  %w{d} = xor <4 x i32> %u{d}, %v{d}
  store <4 x i32> %w{d}, ptr %b{d}, align 16
  %k{d} = add i32 %j{d}, 16
  %done{d} = icmp eq i32 %k{d}, {}
  br i1 %done{d}, label %end{d}, label %flush{d}
end{d}:",
            d * 16,
            d * 16
        )
        .unwrap();
        prev = format!("end{d}");
    }
    *ir += r#"  %folded = call i32 @rt.crc.slice(i32 0, ptr %pending, i32 4032)
  %suffix = getelementptr i8, ptr %final, i32 4032
  %tailn = sub i32 %left, 4032
  br label %finish
finish:
  %p = phi ptr [%data, %entry], [%suffix, %end252]
  %r = phi i32 [%init, %entry], [%folded, %end252]
  %m = phi i32 [%size, %entry], [%tailn, %end252]
  %rest = call i32 @rt.crc.slice(i32 %r, ptr %p, i32 %m)
  %result = xor i32 %rest, -1
  ret i32 %result
}
"#;
}

// Wasm is little endian. Process two eight-byte slices together to
// overlap the independent lookups with the four that depend on crc.
// The arena and the public ABI limit each allocation to i32::MAX.
pub(super) fn wasm() -> String {
    let mut ir = table(16);
    wasm_fold(&mut ir);
    ir += r#"
define internal i32 @rt.crc.slice(i32 %init, ptr %data, i32 %size) {
entry:
  br label %test
test:
  %p = phi ptr [%data, %entry], [%next, %chunk]
  %remaining = phi i32 [%size, %entry], [%rest, %chunk]
  %crc = phi i32 [%init, %entry], [%sum0, %chunk]
  %full = icmp uge i32 %remaining, 16
  br i1 %full, label %chunk, label %tail
chunk:
  %head = load i32, ptr %p, align 1
  %mixed = xor i32 %head, %crc
"#;
    for j in (0..16).rev() {
        if j < 4 {
            writeln!(
                ir,
                "  %shift{j} = lshr i32 %mixed, {}
  %idx{j} = and i32 %shift{j}, 255",
                j * 8
            )
            .unwrap();
        } else {
            writeln!(
                ir,
                "  %ptr{j} = getelementptr i8, ptr %p, i32 {j}
  %byte{j} = load i8, ptr %ptr{j}, align 1
  %idx{j} = zext i8 %byte{j} to i32"
            )
            .unwrap();
        }
        let prev = if j == 15 {
            "0".into()
        } else {
            format!("%sum{}", j + 1)
        };
        writeln!(
            ir,
            "  %row{j} = add i32 %idx{j}, {}
  %cell{j} = getelementptr i32, ptr @rt.crc.table, i32 %row{j}
  %v{j} = load i32, ptr %cell{j}, align 4
  %sum{j} = xor i32 {prev}, %v{j}",
            256 * (15 - j)
        )
        .unwrap();
    }
    ir += r#"  %next = getelementptr i8, ptr %p, i32 16
  %rest = sub i32 %remaining, 16
  br label %test
tail:
  %len = zext i32 %remaining to i64
  %value = call i32 @rt.crc.tail(i32 %crc, ptr %p, i64 %len)
  ret i32 %value
}
"#;
    ir + TAIL
}

// Portable slicing by eight. All byte loads are inside the checked
// range. Generating the rows here keeps the table out of program startup.
pub(super) fn portable() -> String {
    let mut ir = table(8);
    ir += r#"
define internal i32 @rt.crc32(i32 %seed, ptr %data, i64 %n) {
entry:
  %init = xor i32 %seed, -1
  br label %test
test:
  %p = phi ptr [%data, %entry], [%next, %chunk]
  %remaining = phi i64 [%n, %entry], [%rest, %chunk]
  %crc = phi i32 [%init, %entry], [%sum7, %chunk]
  %full = icmp uge i64 %remaining, 8
  br i1 %full, label %chunk, label %tail
chunk:
"#;
    for j in 0..8 {
        writeln!(
            ir,
            "  %ptr{j} = getelementptr i8, ptr %p, i64 {j}
  %byte{j} = load i8, ptr %ptr{j}, align 1
  %bits{j} = zext i8 %byte{j} to i32"
        )
        .unwrap();
        if j < 4 {
            writeln!(
                ir,
                "  %shift{j} = lshr i32 %crc, {}
  %xor{j} = xor i32 %bits{j}, %shift{j}
  %idx{j} = and i32 %xor{j}, 255",
                8 * j
            )
            .unwrap();
        }
        let index = if j < 4 { "idx" } else { "bits" };
        writeln!(
            ir,
            "  %row{j} = add i32 %{index}{j}, {}
  %cell{j} = getelementptr i32, ptr @rt.crc.table, i32 %row{j}
  %v{j} = load i32, ptr %cell{j}, align 4",
            256 * (7 - j)
        )
        .unwrap();
        let prev = if j == 0 {
            "0".into()
        } else {
            format!("%sum{}", j - 1)
        };
        writeln!(ir, "  %sum{j} = xor i32 {prev}, %v{j}").unwrap();
    }
    ir += r#"  %next = getelementptr i8, ptr %p, i64 8
  %rest = sub i64 %remaining, 8
  br label %test
tail:
  %value = call i32 @rt.crc.tail(i32 %crc, ptr %p, i64 %remaining)
  %result = xor i32 %value, -1
  ret i32 %result
}
"#;
    ir + TAIL
}

const TAIL: &str = r#"
define internal i32 @rt.crc.tail(i32 %init, ptr %p, i64 %n) {
entry:
  br label %loop
loop:
  %i = phi i64 [0, %entry], [%next, %body]
  %state = phi i32 [%init, %entry], [%new, %body]
  %done = icmp eq i64 %i, %n
  br i1 %done, label %exit, label %body
body:
  %at = getelementptr i8, ptr %p, i64 %i
  %b = load i8, ptr %at, align 1
  %byte = zext i8 %b to i32
  %bits = xor i32 %state, %byte
  %idx = and i32 %bits, 255
  %lookup = getelementptr i32, ptr @rt.crc.table, i32 %idx
  %term = load i32, ptr %lookup, align 4
  %shifted = lshr i32 %state, 8
  %new = xor i32 %shifted, %term
  %next = add i64 %i, 1
  br label %loop
exit:
  ret i32 %state
}
"#;
#[cfg(test)]
#[test]
fn portable_ranges_and_native_lowering() {
    use std::{fs, process::Command};
    let dir = std::env::temp_dir().join(format!("sdeep-crc-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let file = dir.join("crc.ll");
    let lib = dir.join(if cfg!(target_os = "macos") {
        "crc.dylib"
    } else {
        "crc.so"
    });
    fs::write(
        &file,
        portable().replace("define internal i32 @rt.crc32(", "define i32 @crc("),
    )
    .unwrap();
    let shared = if cfg!(target_os = "macos") {
        "-dynamiclib"
    } else {
        "-shared"
    };
    assert!(Command::new("clang")
        .args(["-O2", "-fPIC", shared])
        .arg(&file)
        .arg("-o")
        .arg(&lib)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("python3")
        .args(["-B", "tests/ffi/crc32.py"])
        .arg(&lib)
        .arg("--portable")
        .status()
        .unwrap()
        .success());
    // Inspect both accelerated code paths without executing a foreign object.
    for (triple, ir, op) in [
        (
            "arm64-apple-macos11",
            include_str!("crc_arm.ll").to_owned(),
            "crc32x",
        ),
        ("x86_64-apple-macos11", folding(), "pclmul"),
    ] {
        fs::write(
            &file,
            ir.replace("define internal i32 @rt.crc32(", "define i32 @crc("),
        )
        .unwrap();
        let asm = Command::new("clang")
            .args(["-target", triple, "-O3", "-S", "-o", "-"])
            .arg(&file)
            .output()
            .unwrap();
        assert!(
            asm.status.success(),
            "{}",
            String::from_utf8_lossy(&asm.stderr)
        );
        assert!(String::from_utf8(asm.stdout).unwrap().contains(op));
    }
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(test)]
#[test]
fn wasm_folding_identity() {
    // Divide the sparse polynomial by the full (unreflected) generator.
    let mut rem = 1u64;
    for i in 1..=252 {
        rem = (rem << 1) ^ u64::from(TAPS.contains(&i));
        if rem >> 32 != 0 {
            rem ^= 0x104c11db7;
        }
    }
    assert_eq!(rem, 0);
}
