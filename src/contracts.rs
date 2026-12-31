//! Contracts enter checking as ordinary typed expressions. The internal
//! guard names cannot be spelled in source. Each return evaluates its
//! operand once, then checks the postconditions before ownership transfer.
use crate::syntax::*;

fn args(values: impl IntoIterator<Item = Expr>) -> Vec<Arg> {
    values
        .into_iter()
        .map(|value| Arg {
            value,
            consumes: false,
            exclusive: false,
        })
        .collect()
}

// Use a compiler-only binder, never a mutable local or a captured name.
pub fn quantifier(all: bool, name: &str, lo: Expr, hi: Expr, mut body: Expr) -> Res<Kind> {
    fn bind(e: &mut Expr, name: &str) -> Res<()> {
        use Kind::*;
        match &mut e.kind {
            Name(n) if n == name => e.kind = Call("$bound".into(), vec![]),
            Binary(_, a, b) | Index(a, b) => {
                bind(a, name)?;
                bind(b, name)?;
            }
            Unary(_, a) | Field(a, ..) => bind(a, name)?,
            Call(n, _)
                if matches!(
                    n.as_str(),
                    "$forall" | "$exists" | "sorted" | "preserved" | "old"
                ) =>
            {
                return err(e.at, "nested snapshots and quantifiers are unsupported")
            }
            Call(_, a) => {
                for x in a {
                    bind(&mut x.value, name)?;
                }
            }
            _ => (),
        }
        Ok(())
    }
    bind(&mut body, name)?;
    Ok(Kind::Call(
        if all { "$forall" } else { "$exists" }.into(),
        args([lo, hi, body]),
    ))
}
// Normalize only after resolving the collection type in its lexical scope.
// Floating-point comparisons do not satisfy the integer ordering rules.
pub fn normalize_order(e: &mut Expr, integer_buffer: impl Fn(&str) -> bool) -> Res<()> {
    if let Kind::Call(n, a) = &e.kind {
        if n == "$forall" && matches!(a[0].value.kind, Kind::Int(0)) {
            if let Some(xs) = adjacent(&a[1].value, &a[2].value) {
                if matches!(&xs.kind, Kind::Name(name) if integer_buffer(name)) {
                    e.kind = Kind::Call("sorted".into(), args([xs.clone()]));
                    validate(e, None, false)?;
                }
            }
        }
    }
    Ok(())
}

fn adjacent<'a>(hi: &Expr, body: &'a Expr) -> Option<&'a Expr> {
    use Kind::*;
    let (Binary(sub, len, one), Binary(le, left, right)) = (&hi.kind, &body.kind) else {
        return None;
    };
    let (Call(n, a), Index(xs, i), Index(ys, next)) = (&len.kind, &left.kind, &right.kind) else {
        return None;
    };
    let Binary(add, j, step) = &next.kind else {
        return None;
    };
    let bound = |e: &Expr| matches!(&e.kind, Call(n, _) if n == "$bound");
    (sub == "-"
        && matches!(one.kind, Int(1))
        && n == "len"
        && a.len() == 1
        && !a[0].exclusive
        && le == "<="
        && add == "+"
        && matches!(step.kind, Int(1))
        && bound(i)
        && bound(j)
        && matches!((&xs.kind, &ys.kind, &a[0].value.kind),
                    (Name(x), Name(y), Name(z)) if x == y && x == z))
    .then_some(xs)
}

pub fn collection(e: &Expr) -> bool {
    match &e.kind {
        Kind::Call(n, a) => {
            matches!(
                n.as_str(),
                "$forall" | "$exists" | "sorted" | "preserved" | "$sorted" | "$preserved"
            ) || a.iter().any(|x| collection(&x.value))
        }
        Kind::Unary(_, x) | Kind::Field(x, ..) => collection(x),
        Kind::Binary(_, a, b) | Kind::Index(a, b) => collection(a) || collection(b),
        _ => false,
    }
}
pub fn validate(e: &mut Expr, params: Option<&[Param]>, post: bool) -> Res<()> {
    use Kind::*;
    match &mut e.kind {
        Int(_) | Bool(_) | Float(_) => (),
        Name(n) if post && n == "result" => *n = "$result".into(),
        Name(n) if params.is_none_or(|ps| ps.iter().any(|p| p.name == *n)) => (),
        Name(n) => return err(e.at, format!("unknown contract parameter '{n}'")),
        Unary(_, x) | Field(x, _, _) => validate(x, params, post)?,
        Binary(_, x, y) | Index(x, y) => {
            validate(x, params, post)?;
            validate(y, params, post)?;
        }
        Call(n, _) if n == "$bound" => (),
        Call(n, a) if matches!(n.as_str(), "$forall" | "$exists") => {
            for x in a {
                validate(&mut x.value, params, post)?;
            }
        }
        Call(n, a)
            if n == "sorted" && matches!(a.len(), 1 | 2) && a.iter().all(|x| !x.exclusive) =>
        {
            let at = e.at;
            let xs = a[0].value.clone();
            if !matches!(xs.kind, Name(_)) {
                return err(at, "sorted needs a named collection");
            }
            let end = if a.len() == 2 {
                a[1].value.clone()
            } else {
                call(at, "len", xs.clone())
            };
            let idx = |i: Expr| Box::new(Expr::new(at, Index(Box::new(xs.clone()), Box::new(i))));
            let i = Expr::new(at, Call("$bound".into(), vec![]));
            let prev = Expr::new(
                at,
                Binary(
                    "-".into(),
                    Box::new(i.clone()),
                    Box::new(Expr::new(at, Int(1))),
                ),
            );
            let test = Expr::new(at, Binary("<=".into(), idx(prev), idx(i)));
            *a = args([xs, end, test]);
            *n = "$sorted".into();
            for x in a {
                validate(&mut x.value, params, post)?;
            }
        }
        Call(n, a)
            if n == "preserved"
                && (post || params.is_none())
                && a.len() == 3
                && a.iter().all(|x| !x.exclusive) =>
        {
            let Call(old, w) = &a[0].value.kind else {
                return err(e.at, "expected preserved(old(xs), xs, n)");
            };
            if old != "old"
                || w.len() != 1
                || w[0].exclusive
                || !matches!((&w[0].value.kind,&a[1].value.kind),(Name(x),Name(y)) if x==y)
            {
                return err(
                    e.at,
                    "preserved needs the same entry and current collection",
                );
            }
            a.remove(0);
            *n = "$preserved".into();
            for x in a {
                validate(&mut x.value, params, post)?;
            }
        }
        Call(n, args) if n == "old" && post && args.len() == 1 && !args[0].exclusive => {
            validate(&mut args[0].value, params, false)?
        }
        Call(n, _) if n == "old" => {
            return err(e.at, "old(expr) requires an entry expression in ensures")
        }
        Call(n, args) if n == "len" && args.len() == 1 && !args[0].exclusive => {
            validate(&mut args[0].value, params, post)?
        }
        _ => {
            return err(
                e.at,
                "contracts require pure expressions over names, constants and len",
            )
        }
    }
    Ok(())
}
pub fn pure(e: &Expr) -> Res<()> {
    match &e.kind {
        Kind::Binary(_, a, b) => {
            if a.ty == Ty::Str {
                return err(
                    e.at,
                    "use len in contracts, string operations are not allowed",
                );
            }
            pure(a)?;
            pure(b)?
        }
        Kind::Call(_, a) => {
            for x in a {
                pure(&x.value)?;
            }
        }
        Kind::Index(x, i) => {
            pure(x)?;
            pure(i)?;
        }
        Kind::Unary(_, a) | Kind::Field(a, ..) => pure(a)?,
        _ => (),
    }
    Ok(())
}
fn call(at: usize, name: &str, x: Expr) -> Expr {
    Expr::new(
        at,
        Kind::Call(
            name.into(),
            vec![Arg {
                value: x,
                exclusive: false,
                consumes: false,
            }],
        ),
    )
}
pub fn guards(name: &str, es: &[Expr]) -> Block {
    es.iter()
        .map(|e| Stmt {
            at: e.at,
            kind: Statement::Eval(call(e.at, name, e.clone())),
        })
        .collect()
}
pub fn uses(e: &Expr, n: &str) -> bool {
    match &e.kind {
        Kind::Name(s) => s == n,
        Kind::Unary(_, x) | Kind::Field(x, ..) => uses(x, n),
        Kind::Binary(_, x, y) | Kind::Index(x, y) => uses(x, n) || uses(y, n),
        Kind::Call(_, a) => a.iter().any(|a| uses(&a.value, n)),
        _ => false,
    }
}
fn expand_block(
    body: &mut Block,
    post: &[Expr],
    unique: bool,
    iterator: Option<&str>,
    in_loop: bool,
) -> Res<()> {
    use Statement::*;
    let mut prefix = in_loop;
    for stmt in body {
        let at = stmt.at;
        match &mut stmt.kind {
            Eval(e) if matches!(&e.kind,Kind::Call(n,_) if n=="assert") && collection(e) => {
                let Kind::Call(n, a) = &mut e.kind else {
                    unreachable!()
                };
                if a.len() != 1 || a[0].exclusive {
                    return err(at, "expected assert(predicate)");
                }
                validate(&mut a[0].value, None, false)?;
                *n = "$spec_assert".into();
            }
            Eval(Expr {
                kind: Kind::Call(n, args),
                ..
            }) if n == "invariant" => {
                if !prefix || args.len() != 1 || args[0].exclusive {
                    return err(at, "invariant(expr) must start a loop body");
                }
                let x = &mut args[0].value;
                validate(x, None, false)?;
                *n = if iterator.is_some_and(|i| uses(x, i)) {
                    "$each"
                } else {
                    "$invariant"
                }
                .into();
                continue;
            }
            If(_, a, b) => {
                expand_block(a, post, unique, None, false)?;
                expand_block(b, post, unique, None, false)?;
            }
            While(_, b) => expand_block(b, post, unique, None, true)?,
            For { name, body, .. } => expand_block(body, post, unique, Some(name), true)?,
            Scope(b) | Arena(b) => expand_block(b, post, unique, None, false)?,
            Return(x) if !post.is_empty() => {
                let mut block = vec![];
                let result = x.take().map(|value| {
                    block.push(Stmt {
                        at,
                        kind: Bind {
                            name: "$result".into(),
                            mutable: false,
                            hint: None,
                            value,
                            slot: 0,
                        },
                    });
                    let read = Expr::new(at, Kind::Name("$result".into()));
                    if unique {
                        call(at, "move", read)
                    } else {
                        read
                    }
                });
                block.extend(guards("$ensures", post));
                block.push(Stmt {
                    at,
                    kind: Return(result),
                });
                stmt.kind = Scope(block);
            }
            _ => (),
        }
        prefix = false;
    }
    Ok(())
}
// Snapshot values before executing the body, even on early returns. These
// slots immediately follow the parameters, also in caller substitution.
fn snapshot(e: &mut Expr, prefix: &mut Block, count: &mut usize) {
    use Kind::*;
    match &mut e.kind {
        Call(n, args) if n == "old" => {
            let name = format!("$old{}", *count);
            *count += 1;
            prefix.push(Stmt {
                at: e.at,
                kind: Statement::Bind {
                    name: name.clone(),
                    mutable: false,
                    hint: None,
                    value: args.remove(0).value,
                    slot: 0,
                },
            });
            e.kind = Name(name);
        }
        Call(_, args) => {
            for arg in args {
                snapshot(&mut arg.value, prefix, count)
            }
        }
        Binary(_, a, b) | Index(a, b) => {
            snapshot(a, prefix, count);
            snapshot(b, prefix, count);
        }
        Unary(_, a) | Field(a, ..) => snapshot(a, prefix, count),
        _ => (),
    }
}
pub fn constructor(r: &Record) -> Function {
    let at = r.at;
    let params = fields(r);
    let args = params
        .iter()
        .map(|p| Arg {
            value: Expr::new(at, Kind::Name(p.name.clone())),
            exclusive: false,
            consumes: false,
        })
        .collect();
    let raw = Expr::new(at, Kind::Call(format!("$construct${}", r.name), args));
    Function {
        effects: Effects {
            asynchronous: false,
            pure: true,
            total: true,
            no_panic: true,
            checked: false,
        },
        at,
        name: format!("$make${}", r.name),
        params,
        requires: r.invariants.clone(),
        ret: Ty::Named(r.name.clone()),
        body: vec![Stmt {
            at,
            kind: Statement::Return(Some(raw)),
        }],
        public: false,
        verified: true,
        foreign: None,
        map_impl: false,
        receiver_vars: 0,
        bounds: vec![],
        implements: None,
        generics: vec![],
        ensures: vec![],
    }
}
pub fn fields(r: &Record) -> Vec<Param> {
    r.fields
        .iter()
        .map(|(n, t)| Param {
            name: n.clone(),
            ty: t.clone(),
            exclusive: false,
            consumes: false,
        })
        .collect()
}
pub fn expand(f: &mut Function, unique: bool) -> Res<()> {
    let mut prefix = guards("$requires", &f.requires);
    let mut count = 0;
    for e in &mut f.ensures {
        snapshot(e, &mut prefix, &mut count);
    }
    expand_block(&mut f.body, &f.ensures, unique, None, false)?;
    f.body.splice(..0, prefix);
    Ok(())
}
pub fn text(e: &Expr) -> String {
    use Kind::*;
    match &e.kind {
        Int(n) => n.to_string(),
        Float(n) => n.to_string(),
        Bool(n) => n.to_string(),
        Name(n) => n.trim_start_matches('$').into(),
        Field(x, n, _) => format!("{}.{n}", text(x)),
        Unary(o, x) => format!("{o} {}", text(x)),
        Binary(o, x, y) => format!("({} {o} {})", text(x), text(y)),
        Index(x, i) => format!("{}[{}]", text(x), text(i)),
        Call(n, _) if n == "$bound" => "i".into(),
        Call(n, a) if n == "$sorted" => {
            format!("sorted({}, {})", text(&a[0].value), text(&a[1].value))
        }
        Call(n, a) if n == "$preserved" => format!(
            "preserved(old({0}), {0}, {1})",
            text(&a[0].value),
            text(&a[1].value)
        ),
        Call(n, a) if n == "$forall" || n == "$exists" => format!(
            "{} i in {}..{} => {}",
            &n[1..],
            text(&a[0].value),
            text(&a[1].value),
            text(&a[2].value)
        ),
        Call(n, a) => format!(
            "{n}({})",
            a.iter()
                .map(|x| text(&x.value))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        _ => "?".into(),
    }
}
