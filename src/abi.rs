//! One checked export list drives LLVM wrappers, C, Python, Bun and Node bindings.
//! Only the entry unit contributes symbols. Imported libraries stay private.
pub mod node;
use crate::syntax::{err, Function, Program, Res, Ty};
use std::fmt::Write;

pub fn entry_points(program: &Program, wasm: bool) -> Res<Vec<&Function>> {
    let mut functions = vec![];
    for f in program.functions.iter().filter(|f| {
        f.foreign.is_none() && f.public && f.method().is_none() && !f.name.starts_with("$from_")
    }) {
        if f.effects.asynchronous {
            return err(f.at, "async functions cannot cross the synchronous C ABI");
        }
        if wasm
            && (f.name.starts_with("sdeep_")
                || matches!(f.name.as_str(), "memory" | "then" | "__proto__"))
        {
            return err(f.at, "reserved wasm32 export");
        }
        if !wasm && f.name == "last_error" {
            return err(f.at, "C ABI reserves sdeep_last_error");
        }
        let abi = if wasm { "wasm32 ABI" } else { "C ABI" };
        let bad = |why: &str| format!("{abi} for '{}': {why}", f.name);
        // Buffer parameters expand to pointer/count pairs. Bound native
        // arity and the quadratic set of pairwise overlap checks together.
        let slots: usize = f
            .params
            .iter()
            .map(|p| {
                if matches!(p.ty, Ty::Array(_) | Ty::Str) {
                    2
                } else {
                    1
                }
            })
            .sum();
        if slots > 128 {
            return err(f.at, bad("more than 128 native argument slots"));
        }
        if !f.generics.is_empty() {
            return err(f.at, bad("export a concrete function instead of a generic"));
        }
        if f.ret != Ty::Void && !crate::ssa::scalar(&f.ret) && !(wasm && f.ret == Ty::Str) {
            return err(
                f.at,
                bad(&format!(
                    "unsupported return type {}, expected a scalar or void",
                    f.ret
                )),
            );
        }
        for p in &f.params {
            let safe = match &p.ty {
                Ty::Array(t) => t.integer() || t.float(),
                t => !p.exclusive && (*t == Ty::Str || crate::ssa::scalar(t)),
            };
            if !safe || p.consumes {
                return err(f.at,bad(&format!("unsupported parameter '{}' of type {}. Use a scalar, borrowed bytes or a numeric buffer. Only buffers accept inout",p.name,p.ty)));
            }
        }
        functions.push(f);
    }
    if functions.is_empty() {
        return err(
            0,
            "a library requires at least one pub fn in its entry file",
        );
    }
    Ok(functions)
}

// LLVM, C99, Python symbol for a scalar.
pub(crate) fn scalar(t: &Ty) -> (&'static str, &'static str, &'static str) {
    match t {
        Ty::Void => ("void", "void", "void"),
        Ty::Int => ("i64", "int64_t", "i64"),
        Ty::U8 => ("i8", "uint8_t", "u8"),
        Ty::U16 => ("i16", "uint16_t", "u16"),
        Ty::U32 => ("i32", "uint32_t", "u32"),
        Ty::U64 => ("i64", "uint64_t", "u64"),
        Ty::I32 => ("i32", "int32_t", "i32"),
        Ty::F32 => ("float", "float", "f32"),
        Ty::Float => ("double", "double", "f64"),
        Ty::Bool => ("i1", "bool", "bool"),
        _ => unreachable!("validated scalar"),
    }
}

fn narrow(t: &Ty) -> bool {
    matches!(t, Ty::Bool | Ty::U8 | Ty::U16)
}

pub fn header(exports: &[&Function]) -> String {
    let mut out=String::from("/* Superdeep C99. Counts are elements, or bytes for strings.\n   Buffers are borrowed until return. Writable ranges must be disjoint. */\n#pragma once\n#include <stdbool.h>\n#include <stdint.h>\n\n/* NULL on success. Valid until the next call on this thread. */\nconst char *sdeep_last_error(void);\n\n");
    for f in exports {
        let mut args = vec![];
        for (i, p) in f.params.iter().enumerate() {
            let label = format!("a{i}_{}", p.name);
            match &p.ty {
                Ty::Str | Ty::Array(_) => {
                    let ty = if let Ty::Array(t) = &p.ty {
                        scalar(t).1
                    } else {
                        "uint8_t"
                    };
                    let qualifier = if p.exclusive { "" } else { "const " };
                    args.push(format!("{qualifier}{ty} *{label}"));
                    args.push(format!("int64_t {label}_len"));
                }
                t => args.push(format!("{} {label}", scalar(t).1)),
            }
        }
        if args.is_empty() {
            args.push("void".into())
        }
        writeln!(
            out,
            "{} sdeep_{}({});",
            scalar(&f.ret).1,
            f.name,
            args.join(", ")
        )
        .unwrap();
    }
    out
}

fn parameter_kinds(f: &Function) -> String {
    f.params
        .iter()
        .map(|p| match &p.ty {
            Ty::Str => "'bytes'".to_string(),
            Ty::Array(t) => format!(
                "'{}:{}'",
                if p.exclusive { "rw" } else { "ro" },
                scalar(t).2
            ),
            t => format!("'{}'", scalar(t).2),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn python(exports: &[&Function], library: &str) -> String {
    let mut entries = String::new();
    for f in exports {
        let params = parameter_kinds(f);
        writeln!(
            entries,
            "        '{}': ('{}', [{params}]),",
            f.name,
            scalar(&f.ret).2
        )
        .unwrap();
    }
    include_str!("ctypes.py.in")
        .replace("# SIGNATURES", &entries)
        .replace("# LIBRARY", &crate::report::quote(library))
}

fn ts_type(t: &Ty) -> &'static str {
    match t {
        Ty::Str => "string | Uint8Array",
        Ty::Bool => "boolean",
        Ty::Void => "void",
        Ty::Int | Ty::U64 => "bigint",
        Ty::Array(item) => match **item {
            Ty::Int => "BigInt64Array",
            Ty::U64 => "BigUint64Array",
            Ty::I32 => "Int32Array",
            Ty::U32 => "Uint32Array",
            Ty::U16 => "Uint16Array",
            Ty::U8 => "Uint8Array",
            Ty::Float => "Float64Array",
            Ty::F32 => "Float32Array",
            _ => unreachable!("validated numeric buffer"),
        },
        _ => "number",
    }
}

pub fn typescript(exports: &[&Function], library: &str) -> String {
    let mut symbols = String::new();
    let mut bindings = String::new();
    for (i, f) in exports.iter().enumerate() {
        let mut args = vec![];
        let mut params = vec![];
        for p in &f.params {
            params.push(ts_type(&p.ty));
            match &p.ty {
                Ty::Str | Ty::Array(_) => args.push("'ptr', 'i64'".into()),
                t => args.push(format!("'{}'", scalar(t).2)),
            }
        }
        writeln!(
            symbols,
            "  sdeep_{}: {{ args: [{}], returns: '{}' }},",
            f.name,
            args.join(", "),
            scalar(&f.ret).2
        )
        .unwrap();
        // Alias exports so identifiers such as 'class' cannot shadow helpers.
        writeln!(bindings, "const fn{i} = (...args: [{}]): {} => invoke(native.symbols.sdeep_{}, [{}], args);\nexport {{ fn{i} as {} }};",
            params.join(", "), ts_type(&f.ret), f.name, parameter_kinds(f), f.name).unwrap();
    }
    include_str!("bun.ts.in")
        .replace("// SYMBOLS", &symbols)
        .replace("// EXPORTS", &bindings)
        .replace("/* LIBRARY */", &crate::report::quote(library))
}

pub fn wrappers(exports: &[&Function], invalid: &str) -> String {
    let mut out = String::from(
        r#"
define ptr @sdeep_last_error() {
  %message = call ptr @rt.last_error()
  ret ptr %message
}
"#,
    );
    for f in exports {
        let mut args = vec![];
        let mut internal = vec![];
        let mut body = String::new();
        for (i, p) in f.params.iter().enumerate() {
            let (Ty::Str | Ty::Array(_)) = &p.ty else {
                let ty = scalar(&p.ty).0;
                let attr = if narrow(&p.ty) { " zeroext" } else { "" };
                args.push(format!("{ty}{attr} %a{i}"));
                internal.push(format!("{ty} %a{i}"));
                continue;
            };
            args.push(format!("ptr %a{i}, i64 %n{i}"));
            let stride = if let Ty::Array(t) = &p.ty {
                t.bits() / 8
            } else {
                1
            };
            let max = i64::MAX / i64::from(stride);
            let mask = stride - 1;
            // A zero length C buffer may use NULL. Even an empty Superdeep
            // string needs a non-null payload to distinguish Some from None.
            writeln!(
                body,
                r#"  %empty{i} = icmp eq i64 %n{i}, 0
  %fits{i} = icmp ule i64 %n{i}, {max}
  %addr{i} = ptrtoint ptr %a{i} to i64
  %bits{i} = and i64 %addr{i}, {mask}
  %aligned{i} = icmp eq i64 %bits{i}, 0
  %nonnull{i} = icmp ne ptr %a{i}, null
  %valid{i} = and i1 %nonnull{i}, %aligned{i}
  %usable{i} = or i1 %empty{i}, %valid{i}
  %ok{i} = and i1 %fits{i}, %usable{i}
  call void @rt.require(i1 %ok{i}, %slice {invalid})
  %bytes{i} = mul i64 %n{i}, {stride}
  %end{i} = add i64 %addr{i}, %bytes{i}
  %nowrap{i} = icmp uge i64 %end{i}, %addr{i}
  call void @rt.require(i1 %nowrap{i}, %slice {invalid})
  %data{i} = select i1 %empty{i}, ptr @rt.empty, ptr %a{i}"#
            )
            .unwrap();
            // Reject overlapping spans before entering a function with
            // LLVM noalias parameters, including from a direct C caller.
            for (j, q) in f.params[..i].iter().enumerate() {
                if !(p.exclusive || q.exclusive) || !matches!(q.ty, Ty::Str | Ty::Array(_)) {
                    continue;
                }
                writeln!(
                    body,
                    r#"  %before{i}_{j} = icmp ule i64 %end{i}, %addr{j}
  %after{i}_{j} = icmp ule i64 %end{j}, %addr{i}
  %apart{i}_{j} = or i1 %before{i}_{j}, %after{i}_{j}
  %zero{i}_{j} = or i1 %empty{i}, %empty{j}
  %safe{i}_{j} = or i1 %apart{i}_{j}, %zero{i}_{j}
  call void @rt.require(i1 %safe{i}_{j}, %slice {invalid})"#
                )
                .unwrap();
            }
            if p.ty == Ty::Str {
                writeln!(body,"  %b{i} = insertvalue %slice zeroinitializer, ptr %data{i}, 0\n  %s{i} = insertvalue %slice %b{i}, i64 %n{i}, 1").unwrap();
                internal.push(format!("%slice %s{i}"));
            } else {
                internal.push(format!("ptr %data{i}, i64 %n{i}"));
            }
        }
        let ret = scalar(&f.ret).0;
        let ext = if narrow(&f.ret) { "zeroext " } else { "" };
        let (store, value) = if f.ret == Ty::Void {
            ("", "")
        } else {
            ("%answer = ", " %answer")
        };
        let sentinel = if f.ret == Ty::Void {
            ""
        } else {
            " zeroinitializer"
        };
        writeln!(
            out,
            r#"
define {ext}{ret} @sdeep_{}({}) {{
entry:
  %frame = alloca %frame, align 16
  %root = alloca %ledger, align 16
  store %ledger zeroinitializer, ptr %root
  %saved = call ptr @rt.enter(ptr %frame, ptr %root)
  %trapped = call i32 @_setjmp(ptr %frame) returns_twice
  %initial = icmp eq i32 %trapped, 0
  br i1 %initial, label %invoke, label %catch
invoke:
{body}  {store}call {ret} @sd.{}({})
  call void @rt.flush()
  call void @rt.leave(ptr %saved, i1 false)
  ret {ret}{value}
catch:
  call void @rt.leave(ptr %saved, i1 true)
  ret {ret}{sentinel}
}}"#,
            f.name,
            args.join(", "),
            f.name,
            internal.join(", ")
        )
        .unwrap();
    }
    out
}
