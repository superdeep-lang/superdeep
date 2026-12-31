//! Closed-world effect checks run before scheduling or eliminating guards.
//! A total call graph is acyclic. Backedges are checked in bounds analysis.
use super::*;
use ast::{err, Res};
use std::collections::HashMap;

fn assertion(v: &[Value], id: Id) -> bool {
    match &v[id].kind {
        Kind::Load(_) | Kind::Bool(_) | Kind::Int(_) => true,
        Kind::Field(a, _) | Kind::Unary(_, a) => assertion(v, *a),
        Kind::Binary(_, a, b) => assertion(v, *a) && assertion(v, *b),
        Kind::Call(n, a) if n == "len" => assertion(v, a[0].value),
        _ => false,
    }
}

// Stores and arenas have no call node. Walk both function bodies and
// expression regions before any optimization can change their shape.
fn check_statements(values: &[Value], body: &Block, at: usize) -> Res<()> {
    use Statement::*;
    for stmt in body {
        match stmt {
            Arena(_) => return err(at, "no_panic forbids arena allocation"),
            Store(dst, op, _)
                if op == "/=" && values[*dst].ty.vector() && values[*dst].ty.lane().integer() =>
            {
                return err(values[*dst].at, "no_panic forbids integer vector division")
            }
            Store(dst, op, _) if op == "+=" && values[*dst].ty == Ty::Str => {
                return err(values[*dst].at, "no_panic forbids string concatenation")
            }
            If(_, yes, no, _) => {
                check_statements(values, yes, at)?;
                check_statements(values, no, at)?;
            }
            For { body, .. } | While(_, body, _) | Scope(body) => {
                check_statements(values, body, at)?
            }
            _ => (),
        }
    }
    Ok(())
}

pub fn validate(m: &Module) -> Res<()> {
    if m.functions
        .iter()
        .all(|f| f.effects == ast::Effects::default())
    {
        return Ok(());
    }
    let functions: HashMap<_, _> = m
        .functions
        .iter()
        .enumerate()
        .map(|(i, f)| (f.name, i))
        .collect();
    let mut graph = vec![vec![]; m.functions.len()];
    for (i, f) in m.functions.iter().enumerate() {
        let e = f.effects;
        if e == ast::Effects::default() {
            continue;
        }
        if e.pure && f.params.iter().any(|p| p.exclusive) {
            return err(f.at, "pure functions cannot take inout parameters");
        }
        if e.no_panic {
            check_statements(&m.values, &f.body, f.at)?;
        }
        for v in &m.values[f.first..f.end] {
            if e.no_panic {
                match &v.kind {
                    Kind::Binary(op, _, _)
                        if op == "/" && v.ty.vector() && v.ty.lane().integer() =>
                    {
                        return err(v.at, "no_panic forbids integer vector division")
                    }
                    Kind::Binary(op, _, _) if op == "+" && v.ty == Ty::Str => {
                        return err(v.at, "no_panic forbids string concatenation")
                    }
                    // Even a small literal can exhaust the function's cumulative
                    // stack budget and fall back to a heap allocation.
                    Kind::Array(_) => return err(v.at, "no_panic forbids array literals"),
                    Kind::Region(body) => check_statements(&m.values, body, v.at)?,
                    _ => (),
                }
            }
            let Kind::Call(n, args) = &v.kind else {
                continue;
            };
            if n.starts_with("$extern$") && (e.pure || e.no_panic || e.total) {
                return err(v.at,"extern C imports are uncontrolled host effects in pure, no_panic or total functions");
            }
            if let Some(&j) = functions.get(n.as_str()) {
                let target = m.functions[j].effects;
                if e.pure && !target.pure {
                    return err(v.at, format!("pure function calls non-pure '{n}'"));
                }
                if e.total && !target.total {
                    return err(v.at, format!("total function needs a total callee '{n}'"));
                }
                if e.no_panic && !target.no_panic {
                    return err(v.at, format!("no_panic needs a no_panic callee '{n}'"));
                }
                if e.total {
                    graph[i].push(j);
                }
                continue;
            }
            if !e.no_panic && !e.pure {
                continue;
            }
            let ctor = m.types.iter().any(|r| {
                n == &r.name || r.is_enum && n.split_once('.').is_some_and(|(t, _)| t == r.name)
            });
            let conversion = Ty::named(n);
            if crate::numeric::builtin(n) {
                continue;
            }
            let safe = (ctor && !n.starts_with("$box$"))
                || matches!(
                    n.as_str(),
                    "$vec_pop" | "$vec_clear" | "$vec_remove" | "$vec_truncate" | "$unbox"
                )
                || matches!(
                    n.as_str(),
                    "$requires"
                        | "$ensures"
                        // Only the checked postfix operator can create $try.
                        // Its single tag branch dominates both payload reads.
                        | "$try"
                        | "$each"
                        | "$bound" | "$spec_assert" | "$forall" | "$exists" | "$preserved" | "$sorted"
                        | "$invariant"
                        | "len"
                        | "move"
                        | "sqrt"
                        | "hash"
                        | "compare"
                        | "replace_at"
                        | "copy_match"
                        | "crc32_slice"
                        | "$view"
                )
                || n.starts_with("$is")
                || n.starts_with("is_")
                || conversion.float()
                || (conversion.integer() && !m.values[args[0].value].ty.float())
                || n == "assert" && assertion(&m.values, args[0].value);
            if !safe && e.no_panic {
                return err(v.at, format!("no_panic cannot establish safety of '{n}'"));
            }
            if !safe
                && e.pure
                && !matches!(
                    n.as_str(),
                    "$vec"
                        | "$columns"
                        | "load_le64"
                        | "byte_string"
                        | "extend_bytes"
                        | "push"
                        | "resize"
                        | "reserve"
                        | "buffer"
                        | "to_str"
                        | "assert"
                )
            {
                return err(v.at, format!("pure function cannot call '{n}'"));
            }
        }
    }
    // Remove leaves until only recursive cycles and their callers remain.
    let mut callers = vec![vec![]; graph.len()];
    let mut counts = vec![];
    let mut leaves = vec![];
    for (i, edges) in graph.iter().enumerate() {
        for &j in edges {
            callers[j].push(i);
        }
        counts.push(edges.len());
        if edges.is_empty() {
            leaves.push(i);
        }
    }
    while let Some(j) = leaves.pop() {
        for &i in &callers[j] {
            counts[i] -= 1;
            if counts[i] == 0 {
                leaves.push(i);
            }
        }
    }
    if let Some(i) = counts.iter().position(|&n| n != 0) {
        return err(
            m.functions[i].at,
            "total function reaches a recursive cycle",
        );
    }
    Ok(())
}
