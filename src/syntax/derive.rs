//! Expand derives before module specialization. Templates contain only parsed
//! identifiers and types. Compiler-only names use '$' for hygiene. Reusing
//! ordinary AST lowering keeps ownership, error propagation and cleanup shared.
use super::*;
use std::fmt::Write;

pub(crate) fn expand(
    r: &Record,
    items: &[String],
    functions: &mut Vec<Function>,
    imports: &mut Vec<(usize, String)>,
) -> Res<()> {
    let name = &r.name;
    let params = if r.generics.is_empty() {
        String::new()
    } else {
        format!("[{}]", r.generics.join(","))
    };
    let owner = format!("{name}{params}");
    let vis = if r.public { "pub " } else { "" };
    let mut src = format!("struct {owner} {{}}\n");
    let mut import = |m: &str| {
        if !imports.iter().any(|(_, s)| s == m) {
            imports.push((r.at, m.into()));
        }
    };
    for attr in items {
        if attr == "Eq" {
            writeln!(src, "fn $eq_{owner}(a:{owner},b:{owner})->bool {{").unwrap();
            if r.is_enum {
                eq_cases(&mut src, &r.fields, "a", "b", 0);
            } else {
                for (key, ty) in &r.fields {
                    eq(&mut src, ty, &format!("a.{key}"), &format!("b.{key}"), 0);
                }
            }
            src += "return true }\n";
            continue;
        }
        import("std.bytes");
        let json = attr == "Json";
        let method = if json { "to_json" } else { "debug" };
        writeln!(
            src,
            "impl{params} {owner} {{ {vis}fn {method}(self)->str {{ var out=bytes.new(64)"
        )
        .unwrap();
        if r.is_enum {
            show_cases(&mut src, &r.fields, "self", name, json, 0);
        } else {
            literal(
                &mut src,
                &if json { "{".into() } else { format!("{name}(") },
            );
            for (i, (field, ty)) in r.fields.iter().enumerate() {
                if i > 0 {
                    literal(&mut src, if json { "," } else { ", " });
                }
                literal(
                    &mut src,
                    &if json {
                        format!("\"{field}\":")
                    } else {
                        format!("{field}=")
                    },
                );
                show(&mut src, ty, &format!("self.{field}"), json, 0);
            }
            literal(&mut src, if json { "}" } else { ")" });
        }
        src += "return out.finish() } }\n";
        if json {
            import("std.json");
            writeln!(src,"{vis}fn $from_{owner}(text:str)->Result[{owner},str] {{ let doc=json.parse(text)? let id=0").unwrap();
            let mut helpers = String::new();
            if r.is_enum {
                read_cases(&mut src, &owner, &r.fields, |t| {
                    reader(&mut helpers, t, &owner)
                });
            } else {
                src+="if as_Some(json.kind(doc,id)) != json.Kind.Object {return Result.Err(\"expected object\")}\n";
                let mut values = vec![];
                for (i, (field, ty)) in r.fields.iter().enumerate() {
                    let decoder = reader(&mut helpers, ty, &owner);
                    writeln!(
                        src,
                        "let key{i}=json.get(doc,id,\"{field}\")
                        if is_None(key{i}) {{return Result.Err(\"missing field {field}\")}}
                        let value{i}={decoder}(doc,as_Some(key{i}))?"
                    )
                    .unwrap();
                    values.push(format!("move(value{i})"));
                }
                writeln!(src, "return Result.Ok({owner}({}))", values.join(",")).unwrap();
            }
            src += "}\n";
            src += &helpers;
        }
    }
    let mut tokens = lex_inner(&src, true).map_err(|Error(_, m)| Error(r.at, m))?;
    for t in &mut tokens {
        t.at = r.at;
    }
    let unit = Parser {
        tokens,
        i: 0,
        depth: 0,
    }
    .unit()?;
    functions.extend(unit.program.functions);
    Ok(())
}

fn cases(t: &Ty) -> Option<Vec<(String, Ty)>> {
    match t {
        Ty::Apply(n, ts) if n == "Option" && ts.len() == 1 => Some(vec![
            ("None".into(), Ty::Void),
            ("Some".into(), ts[0].clone()),
        ]),
        Ty::Apply(n, ts) if n == "Result" && ts.len() == 2 => Some(vec![
            ("Ok".into(), ts[0].clone()),
            ("Err".into(), ts[1].clone()),
        ]),
        _ => None,
    }
}
fn boxed(t: &Ty) -> Option<&Ty> {
    match t {
        Ty::Apply(n, ts) if n == "Box" && ts.len() == 1 => Some(&ts[0]),
        _ => None,
    }
}
fn element(t: &Ty) -> Option<&Ty> {
    match t {
        Ty::Apply(n, ts) if n == "Vec" && ts.len() == 1 => Some(&ts[0]),
        _ => None,
    }
}
fn eq_cases(s: &mut String, variants: &[(String, Ty)], x: &str, y: &str, d: usize) {
    for (v, t) in variants {
        writeln!(s, "if is_{v}({x}) != is_{v}({y}) {{return false}}").unwrap();
        if *t != Ty::Void {
            writeln!(s, "if is_{v}({x}) {{").unwrap();
            eq(
                s,
                t,
                &format!("$br{v}({x})"),
                &format!("$br{v}({y})"),
                d + 1,
            );
            *s += "}\n";
        }
    }
}
fn eq(s: &mut String, t: &Ty, x: &str, y: &str, d: usize) {
    if let Some(inner) = boxed(t) {
        eq(
            s,
            inner,
            &format!("({x}).value"),
            &format!("({y}).value"),
            d + 1,
        );
    } else if let Some(inner) = element(t) {
        writeln!(
            s,
            "if len({x}) != len({y}) {{return false}} for i{d} in 0..len({x}) {{"
        )
        .unwrap();
        eq(
            s,
            inner,
            &format!("{x}[i{d}]"),
            &format!("{y}[i{d}]"),
            d + 1,
        );
        *s += "}\n";
    } else if let Some(variants) = cases(t) {
        eq_cases(s, &variants, x, y, d);
    } else {
        writeln!(s, "if {x} != {y} {{return false}}").unwrap();
    }
}

fn literal(s: &mut String, text: &str) {
    writeln!(s, "out.push_str({text:?})").unwrap();
}
fn show_cases(
    s: &mut String,
    variants: &[(String, Ty)],
    x: &str,
    name: &str,
    json: bool,
    d: usize,
) {
    for (v, t) in variants {
        writeln!(s, "if is_{v}({x}) {{").unwrap();
        if json {
            literal(s, &format!("{{\"{v}\":"));
        } else {
            literal(s, &format!("{name}.{v}"));
        }
        if *t != Ty::Void {
            if !json {
                literal(s, "(");
            }
            show(s, t, &format!("$br{v}({x})"), json, d + 1);
            if !json {
                literal(s, ")");
            }
        } else if json {
            literal(s, "null");
        }
        if json {
            literal(s, "}");
        }
        *s += "}\n";
    }
}
fn show(s: &mut String, t: &Ty, x: &str, json: bool, d: usize) {
    if let Some(inner) = boxed(t) {
        return show(s, inner, &format!("({x}).value"), json, d + 1);
    }
    if let Some(inner) = element(t) {
        literal(s, "[");
        writeln!(s, "for i{d} in 0..len({x}) {{ if i{d} > 0 {{").unwrap();
        literal(s, if json { "," } else { ", " });
        *s += "}\n";
        show(s, inner, &format!("{x}[i{d}]"), json, d + 1);
        *s += "}\n";
        literal(s, "]");
    } else if let Some(variants) = cases(t) {
        show_cases(
            s,
            &variants,
            x,
            if variants[0].0 == "None" {
                "Option"
            } else {
                "Result"
            },
            json,
            d,
        );
    } else {
        let value = match t {
            Ty::Str if json => format!("json.quote({x})"),
            Ty::Str => x.into(),
            Ty::Named(_) | Ty::Apply(..) => {
                format!("({x}).{}()", if json { "to_json" } else { "debug" })
            }
            _ => format!("to_str({x})"),
        };
        writeln!(s, "out.push_str({value})").unwrap();
    }
}

fn read_cases(
    s: &mut String,
    ty: &str,
    variants: &[(String, Ty)],
    mut child: impl FnMut(&Ty) -> String,
) {
    *s+="if as_Some(json.kind(doc,id)) != json.Kind.Object or as_Some(json.size(doc,id)) != 1 {return Result.Err(\"expected one variant\")}\n";
    for (v, t) in variants {
        writeln!(
            s,
            "if is_Some(json.get(doc,id,\"{v}\")) {{let key=as_Some(json.get(doc,id,\"{v}\"))"
        )
        .unwrap();
        if *t == Ty::Void {
            writeln!(s,"if not json.is_null(doc,key) {{return Result.Err(\"expected null\")}} return Result.Ok({ty}.{v})").unwrap();
        } else {
            let f = child(t);
            writeln!(
                s,
                "let val={f}(doc,key)? return Result.Ok({ty}.{v}(move(val)))"
            )
            .unwrap();
        }
        *s += "}\n";
    }
    *s += "return Result.Err(\"unknown variant\")\n";
}
fn reader_body(t: &Ty, mut child: impl FnMut(&Ty) -> String) -> String {
    let mut body = String::new();
    if let Some(inner) = boxed(t) {
        let f = child(inner);
        writeln!(
            body,
            "let item={f}(doc,id)? return Result.Ok(Box.new(move(item)))"
        )
        .unwrap();
    } else if let Some(inner) = element(t) {
        let f = child(inner);
        writeln!(body,"if as_Some(json.kind(doc,id)) != json.Kind.Array {{return Result.Err(\"expected array\")}}
            var items=Vec[{inner}]()
            var next=id+1
            for i in 0..as_Some(json.size(doc,id)) {{
                if next < 0 or next >= len(doc.tape) {{return Result.Err(\"invalid array token\")}}
                let item={f}(doc,next)?
                push(inout items,move(item))
                next=doc.tape[next].next
            }}
            return Result.Ok(move(items))").unwrap();
    } else if let Some(variants) = cases(t) {
        read_cases(&mut body, &t.to_string(), &variants, child);
    } else if matches!(t, Ty::Named(_) | Ty::Apply(..)) {
        writeln!(body, "return {t}.from_json(as_Some(json.raw(doc,id)))").unwrap();
    } else {
        let method = match t {
            Ty::Str => "string",
            Ty::Bool => "boolean",
            Ty::Float | Ty::F32 => "number",
            Ty::U64 => "unsigned",
            _ => "integer",
        };
        writeln!(body,"let opt=json.{method}(doc,id) if is_None(opt) {{return Result.Err(\"expected {t}\")}} let v=as_Some(opt)").unwrap();
        let bounds = match t {
            Ty::U8 => Some("v<0 or v>255"),
            Ty::U16 => Some("v<0 or v>65535"),
            Ty::U32 => Some("v<0 or v>4294967295"),
            Ty::I32 => Some("v< -2147483648 or v>2147483647"),
            Ty::F32 => Some("v< -3.4028234663852886e38 or v>3.4028234663852886e38"),
            _ => None,
        };
        if let Some(test) = bounds {
            writeln!(body,"if {test} {{return Result.Err(\"out of range for {t}\")}} return Result.Ok({t}(v))").unwrap();
        } else {
            body += "return Result.Ok(v)\n";
        }
    }
    body
}
fn reader(helpers: &mut String, t: &Ty, owner: &str) -> String {
    let body = reader_body(t, |inner| reader(helpers, inner, owner));
    let name = format!("$read{}_{owner}", helpers.len());
    writeln!(
        helpers,
        "fn {name}(doc:json.Doc,id:int)->Result[{t},str] {{ {body} }}"
    )
    .unwrap();
    name
}

// Reuse the same range checks and error paths for a generic field. At
// specialization a collection's child is another instance of this reader.
pub(crate) fn specialized_reader(t: &Ty, f: &Function, parameter: &str) -> Res<Block> {
    let body = reader_body(t, |inner| {
        let args = f
            .generics
            .iter()
            .map(|n| {
                if n == parameter {
                    inner.to_string()
                } else {
                    n.clone()
                }
            })
            .collect::<Vec<_>>();
        format!("{}[{}]", f.name, args.join(","))
    });
    let src = format!("fn read() {{ {body} }}");
    let mut tokens = lex_inner(&src, true)?;
    for t in &mut tokens {
        t.at = f.at
    }
    let mut unit = Parser {
        tokens,
        i: 0,
        depth: 0,
    }
    .unit()?;
    Ok(unit.program.functions.pop().unwrap().body)
}
