//! Node-API callbacks share the checked C prototypes and Bun type mapping.
use super::{header, scalar, ts_type, Function, Ty};
use std::fmt::Write;

fn array_kind(t: &Ty) -> &'static str {
    match t {
        Ty::U8 => "uint8",
        Ty::U16 => "uint16",
        Ty::U32 => "uint32",
        Ty::I32 => "int32",
        Ty::Int => "bigint64",
        Ty::U64 => "biguint64",
        Ty::Float => "float64",
        Ty::F32 => "float32",
        _ => unreachable!("validated array"),
    }
}

fn read_scalar(body: &mut String, i: usize, ty: &Ty) {
    let (_, c, name) = scalar(ty);
    match ty {
        Ty::Int | Ty::U64 => {
            let kind = if *ty == Ty::Int { "int64" } else { "uint64" };
            writeln!(
                body,
                "    {c} a{i}; bool exact{i};
    CHECK(napi_get_value_bigint_{kind}(env, argv[{i}], &a{i}, &exact{i}));
    REQUIRE(exact{i}, \"{name}\");"
            )
            .unwrap();
        }
        Ty::Bool => writeln!(
            body,
            "    bool a{i};
    CHECK(napi_get_value_bool(env, argv[{i}], &a{i}));"
        )
        .unwrap(),
        _ => {
            writeln!(
                body,
                "    double a{i};
    CHECK(napi_get_value_double(env, argv[{i}], &a{i}));"
            )
            .unwrap();
            match ty {
                Ty::Float => (),
                Ty::F32 => writeln!(
                    body,
                    "    REQUIRE(!isfinite(a{i}) || fabs(a{i}) < 0x1.ffffffp127, \"f32\");"
                )
                .unwrap(),
                _ => {
                    let (lo, hi) = match ty {
                        Ty::U8 => ("0", "UINT8_MAX"),
                        Ty::U16 => ("0", "UINT16_MAX"),
                        Ty::U32 => ("0", "UINT32_MAX"),
                        Ty::I32 => ("INT32_MIN", "INT32_MAX"),
                        _ => unreachable!("validated number"),
                    };
                    writeln!(body, "    REQUIRE(a{i} >= {lo} && a{i} <= {hi} && trunc(a{i}) == a{i}, \"{name}\");").unwrap();
                }
            }
        }
    }
}

pub fn generate(exports: &[&Function]) -> (String, String) {
    let mut body = String::new();
    let mut use_buffers = false;
    let mut entries = String::new();
    let mut types = String::new();
    for (index, f) in exports.iter().enumerate() {
        let n = f.params.len();
        let mut params = vec![];
        let mut args = vec![];
        let mut kinds = String::new();
        let buffers = f
            .params
            .iter()
            .filter(|p| matches!(p.ty, Ty::Array(_) | Ty::Str))
            .count();
        writeln!(
            body,
            "static napi_value call{index}(napi_env env, napi_callback_info info) {{
    size_t argc = {n} + 1;
    napi_value argv[{n} + 1], result;
    CHECK(napi_get_cb_info(env, info, &argc, argv, NULL, NULL));
    REQUIRE(argc == {n}, \"wrong argument count\");"
        )
        .unwrap();
        if buffers != 0 {
            use_buffers = true;
            writeln!(body, "    Span spans[{buffers}];").unwrap();
        }
        let mut j = 0;
        for (i, p) in f.params.iter().enumerate() {
            params.push(format!("a{i}_{}: {}", p.name, ts_type(&p.ty)));
            let elem = match &p.ty {
                Ty::Str => {
                    kinds.push('s');
                    &Ty::U8
                }
                Ty::Array(t) => {
                    kinds.push('b');
                    t.as_ref()
                }
                t => {
                    kinds.push('-');
                    read_scalar(&mut body, i, t);
                    args.push(format!("a{i}"));
                    continue;
                }
            };
            writeln!(body, "    if (!borrow(env, argv[{i}], napi_{}_array, sizeof({}), {}, spans, {j})) return NULL;",
                array_kind(elem), scalar(elem).1, p.exclusive).unwrap();
            args.push(format!("spans[{j}].data, (int64_t)spans[{j}].len"));
            j += 1;
        }
        let call = format!("sdeep_{}({})", f.name, args.join(", "));
        let check="const char *error = sdeep_last_error();\n    if (error) { napi_throw_error(env, NULL, error); return NULL; }";
        if f.ret == Ty::Void {
            writeln!(
                body,
                "    {call};\n    {check}\n    CHECK(napi_get_undefined(env, &result));"
            )
            .unwrap();
        } else {
            let convert = match f.ret {
                Ty::Bool => "get_boolean",
                Ty::Int => "create_bigint_int64",
                Ty::U64 => "create_bigint_uint64",
                _ => "create_double",
            };
            writeln!(body, "    {} answer = {call};\n    {check}\n    CHECK(napi_{convert}(env, answer, &result));",scalar(&f.ret).1).unwrap();
        }
        body.push_str("    return result;\n}\n\n");
        writeln!(
            entries,
            "        {{\"{}\", call{index}, \"{kinds}\"}},",
            f.name
        )
        .unwrap();
        writeln!(
            types,
            "declare function fn{index}({}): {};\nexport {{ fn{index} as {} }};",
            params.join(", "),
            ts_type(&f.ret),
            f.name
        )
        .unwrap();
    }
    let c = include_str!("../node.c.in")
        .replace(
            "// PROTOTYPES",
            &header(exports).replace("#pragma once\n", ""),
        )
        .replace("/* USE_BUFFERS */", if use_buffers { "1" } else { "0" })
        .replace("// CALLBACKS", &body)
        .replace("// ENTRIES", &entries)
        .replace(
            "/* WRAPPER */",
            &crate::report::quote(include_str!("../node.js.in")),
        );
    (c, types)
}
