//! CPU features for the machine where the resulting binary runs. The host
//! compiler and Clang must agree on the instruction set, including at -O0.
use crate::pipeline::{Method, Reduction, Shared};
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Target {
    Portable,
    Neon,
    Ssse3,
    Avx2,
    Avx512Bw,
}

impl Target {
    pub(super) fn native() -> Self {
        #[cfg(target_arch = "x86_64")]
        let (ssse3, avx2, avx512) = (
            std::is_x86_feature_detected!("ssse3"),
            std::is_x86_feature_detected!("avx2"),
            std::is_x86_feature_detected!("avx512bw") && std::is_x86_feature_detected!("avx512f"),
        );
        #[cfg(not(target_arch = "x86_64"))]
        let (ssse3, avx2, avx512) = (false, false, false);
        if avx512 {
            Self::Avx512Bw
        } else if avx2 {
            Self::Avx2
        } else if ssse3 {
            Self::Ssse3
        } else if cfg!(target_arch = "aarch64") {
            Self::Neon
        } else {
            Self::Portable
        }
    }
    pub(super) fn lanes(self) -> usize {
        match self {
            Self::Avx512Bw => 64,
            Self::Avx2 => 32,
            _ => 16,
        }
    }
    pub(super) fn shuffle(self) -> Option<&'static str> {
        match self {
            Self::Neon => Some("llvm.aarch64.neon.tbl1.v16i8"),
            Self::Ssse3 => Some("llvm.x86.ssse3.pshuf.b.128"),
            Self::Avx2 => Some("llvm.x86.avx2.pshuf.b"),
            Self::Avx512Bw => Some("llvm.x86.avx512.pshuf.b.512"),
            Self::Portable => None,
        }
    }
    pub(super) fn unroll(self, plan: &[Reduction], shared: Option<&Shared>) -> usize {
        // Reserve ABI-preserved NEON registers and leave room for load,
        // index, class mask and temporary values. Constants also consume
        // vector registers. The allocator has final say on spills.
        let available: usize = match self {
            Self::Neon => 24,
            Self::Avx512Bw => 32,
            _ => 16,
        };
        let mut fixed = 4 + 2 * usize::from(plan.iter().any(|r| r.carry.is_some()));
        if shared.is_some() {
            fixed += 3;
        }
        for (j, r) in plan.iter().enumerate() {
            fixed += if shared.is_some_and(|s| s.select[j] != 0) {
                1
            } else {
                match &r.class.method {
                    Method::Ranges(ranges) => ranges.len().max(1),
                    Method::UniqueLow(_) => 2,
                    Method::Nibble { .. } => 3,
                }
            };
        }
        let chains = available.saturating_sub(fixed) / plan.len();
        // All strides are powers of two. Limit the total to 256 lanes so a
        // full 255-iteration batch is representable even in a u16 reduction.
        let cap = (256 / self.lanes()).min(8);
        [8, 4, 2, 1]
            .into_iter()
            .find(|&k| k <= cap && k <= chains)
            .unwrap_or(1)
    }
}

// Compile the real reductions without linking or running a foreign runtime.
// Use the native backend on Linux and both Apple targets on macOS.
#[cfg(test)]
#[test]
fn inspect_vector_kernels() {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    for src in [
        include_str!("../../examples/classes.sd"),
        include_str!("../../examples/words.sd"),
    ] {
        let text = format!("{src}\n{}", include_str!("../../std/core.sd"));
        let unit = crate::modules::Unit {
            deferred_from: usize::MAX,
            descriptor_api: false,
            system: None,
            numeric: None,
            program: crate::syntax::parse(&text, 0).unwrap().program,
            imports: Default::default(),
            map: false,
            set: false,
        };
        let mut p = crate::modules::instantiate(&[unit]).unwrap();
        let checked = crate::check::check(&mut p, false).unwrap();
        let m = crate::sdir::lower(&p, checked, true, false, None).unwrap();
        let (portable, events) =
            super::generate_for(&m, "", &[], None, 1, Target::Portable, None, None, &mut []);
        assert!(!portable.contains("pshuf") && !portable.contains("neon.tbl"));
        assert!(events
            .iter()
            .any(|(_, s)| s.contains("compare") && s.contains("Portable")));
        let linux = cfg!(target_os = "linux");
        let arm = if linux {
            "aarch64-linux-gnu"
        } else {
            "arm64-apple-macosx"
        };
        let x86 = if linux {
            "x86_64-linux-gnu"
        } else {
            "x86_64-apple-macosx"
        };
        for (cpu, arch, features, reg) in [
            (
                Target::Neon,
                arm,
                "-march=armv8-a",
                if linux { "tbl" } else { "tbl.16b" },
            ),
            (Target::Ssse3, x86, "-mssse3", "%xmm"),
            (Target::Avx2, x86, "-mavx2", "%ymm"),
            (Target::Avx512Bw, x86, "-mavx512bw", "%zmm"),
        ] {
            if linux && (cpu == Target::Neon) != cfg!(target_arch = "aarch64") {
                continue;
            }
            let (ir, _) = super::generate_for(&m, "", &[], None, 1, cpu, None, None, &mut []);
            let end = ir.find("; Runtime primitives").unwrap();
            let ir = ir[..end].replace("define internal %totals", "define %totals")
                + &super::vector::declarations(cpu);
            let mut clang = Command::new("clang")
                .args([
                    "-target",
                    arch,
                    features,
                    "-O3",
                    "-x",
                    "ir",
                    "-",
                    "-S",
                    "-o",
                    "-",
                    "-Wno-override-module",
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            clang
                .stdin
                .take()
                .unwrap()
                .write_all(ir.as_bytes())
                .unwrap();
            let output = clang.wait_with_output().unwrap();
            assert!(output.status.success());
            let asm = String::from_utf8(output.stdout).unwrap();
            let loop_body = asm
                .split("Inner Loop Header: Depth=2")
                .nth(1)
                .expect("vector loop")
                .split("\n; %bb")
                .next()
                .unwrap()
                .split("\n.LBB")
                .next()
                .unwrap()
                .split("\nLBB")
                .next()
                .unwrap()
                .split("\n## %bb")
                .next()
                .unwrap();
            let tables = loop_body
                .matches(if cpu == Target::Neon { reg } else { "pshufb" })
                .count();
            eprintln!("{cpu:?} {reg}, {tables} table instructions in loop");
            assert!(loop_body.contains(reg) && tables > 0, "{cpu:?} {loop_body}");
            assert!(
                !loop_body.contains("Spill") && !loop_body.contains("Reload"),
                "{cpu:?} {loop_body}"
            );
            if cpu == Target::Neon {
                assert!(asm.contains(if linux { "uaddlv" } else { "uaddlv.16b" }));
            }
        }
    }
}
