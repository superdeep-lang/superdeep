//! Scope-bound expression closures. Lower to ordinary value regions before
//! type/ownership checking. Pipeline stages share one loop and no collection.
use super::*;
use Statement::{Assign, Bind, Eval, For, If, Yield};

pub(super) struct Closure {
    pub name: String,
    pub at: usize,
    pub used: bool,
    params: Vec<String>,
    expr: Expr,
}

impl Closure {
    pub(super) fn literal(&self) -> Kind {
        Kind::Lambda(
            self.params.iter().map(|n| (n.clone(), false)).collect(),
            vec![Stmt {
                at: self.at,
                kind: Eval(self.expr.clone()),
            }],
            None,
        )
    }
}

fn read(at: usize, n: &str) -> Expr {
    Expr::new(at, Kind::Name(n.into()))
}
fn bind(name: String, value: Expr, mutable: bool) -> Stmt {
    Stmt {
        at: value.at,
        kind: Bind {
            name,
            value,
            mutable,
            hint: None,
            slot: 0,
        },
    }
}
fn simple(at: usize, kind: Kind) -> Res<(Vec<String>, Expr)> {
    let Kind::Lambda(params, mut body, None) = kind else {
        return err(at, "expected an expression closure");
    };
    let mut names = vec![];
    for (n, exclusive) in params {
        if exclusive || names.contains(&n) {
            return err(at, "expected distinct immutable closure parameters");
        }
        names.push(n);
    }
    if body.len() == 1 {
        if let Eval(e) = body.pop().unwrap().kind {
            return Ok((names, e));
        }
    }
    err(at, "expected a single closure expression")
}

// Rewrite lexical names, including the receiver of a dotted call. Nested
// binders need another environment and are deliberately excluded.
fn rewrite(e: &mut Expr, f: &mut impl FnMut(&mut String) -> Res<()>) -> Res<()> {
    use Kind::*;
    match &mut e.kind {
        Name(n) => f(n)?,
        Binary(_, a, b) | Index(a, b) => {
            rewrite(a, f)?;
            rewrite(b, f)?;
        }
        Slice(a, b, c) => {
            rewrite(a, f)?;
            rewrite(b, f)?;
            rewrite(c, f)?;
        }
        Unary(_, a) | Field(a, ..) => rewrite(a, f)?,
        Call(_, _) | Method(..) | Apply(..) => {
            let args = match &mut e.kind {
                Call(n, args) | Apply(n, _, _, args) => {
                    if let Some((first, tail)) = n.split_once('.') {
                        let mut root = first.to_owned();
                        f(&mut root)?;
                        *n = format!("{root}.{tail}");
                    }
                    args
                }
                Method(base, _, args) => {
                    rewrite(base, f)?;
                    args
                }
                _ => unreachable!(),
            };
            for a in args {
                if a.exclusive {
                    return err(e.at, "closure arguments must be immutable");
                }
                rewrite(&mut a.value, f)?;
            }
        }
        Int(_) | Float(_) | Bool(_) | Str(_) => (),
        _ => return err(e.at, "expected a simple closure expression"),
    }
    Ok(())
}

impl Builder<'_> {
    pub(super) fn closure(&mut self, scope: &Scope, stmt: Stmt, out: &mut Block) -> Res<()> {
        let at = stmt.at;
        let Bind {
            name,
            mutable: false,
            hint: None,
            value,
            ..
        } = stmt.kind
        else {
            return err(at, "bind a scoped lambda with let");
        };
        if self.local_fns.iter().any(|c| c.name == name)
            || self.locals.iter().any(|(n, _)| n == &name)
            || self.defs[scope.unit].contains_key(name.as_str())
            || crate::check::reserved(&name)
        {
            return err(at, "closure name is already in scope");
        }
        let (params, mut expr) = simple(at, value.kind)?;
        let mut captures = HashMap::new();
        rewrite(&mut expr, &mut |n| {
            if params.contains(n) || self.units[scope.unit].imports.contains_key(n) {
                return Ok(());
            }
            if !captures.contains_key(n) {
                let Some((_, ty)) = self.locals.iter().rev().find(|(v, _)| v == n) else {
                    return err(at, format!("unknown closure capture '{n}'"));
                };
                if self.exclusive.contains(n) || (!crate::ssa::scalar(ty) && *ty != Ty::Str) {
                    return err(at, "closure captures require scalars or strings");
                }
                let hidden = format!("$capture{at}_{n}");
                self.locals.push((hidden.clone(), ty.clone()));
                out.push(bind(hidden.clone(), read(at, n), false));
                captures.insert(n.clone(), hidden);
            }
            *n = captures[n].clone();
            Ok(())
        })?;
        self.local_fns.push(Closure {
            name,
            at,
            params,
            expr,
            used: false,
        });
        Ok(())
    }

    pub(super) fn apply_local(&mut self, e: &mut Expr) -> Res<bool> {
        let Kind::Call(n, args) = &mut e.kind else {
            return Ok(false);
        };
        let Some(c) = self.local_fns.iter_mut().rev().find(|c| &c.name == n) else {
            return Ok(false);
        };
        if args.len() != c.params.len() || args.iter().any(|a| a.exclusive) {
            return err(e.at, "wrong closure arguments");
        }
        if self.expansion_depth >= 32 || self.expansions >= 4096 {
            return err(e.at, "recursive or excessive closure expansion");
        }
        self.expansions += 1;
        c.used = true;
        let mut body = vec![];
        let mut expr = c.expr.clone();
        let mut names = HashMap::new();
        for (param, arg) in c.params.iter().zip(std::mem::take(args)) {
            let name = format!("$arg{}_{param}", self.expansions);
            names.insert(param, name.clone());
            body.push(bind(name, arg.value, false));
        }
        rewrite(&mut expr, &mut |n| {
            if let Some(v) = names.get(n) {
                *n = v.clone();
            }
            Ok(())
        })?;
        body.push(Stmt {
            at: e.at,
            kind: Yield(expr),
        });
        e.kind = Kind::Region(body);
        Ok(true)
    }

    pub(super) fn pipeline(&self, e: &mut Expr) -> Res<()> {
        let at = e.at;
        let (mut source, terminal) =
            match &e.kind {
                Kind::Method(base, n, args)
                    if matches!(n.as_str(), "sum" | "count") && args.is_empty() =>
                {
                    ((**base).clone(), n.clone())
                }
                Kind::Call(n, args) if args.is_empty() => {
                    let Some((base, op @ ("sum" | "count"))) = n.split_once('.') else {
                        return Ok(());
                    };
                    if !self.locals.iter().any(|(v, t)| {
                        v == base && matches!(t, Ty::Str | Ty::Array(_) | Ty::Vector(_))
                    }) {
                        return Ok(());
                    }
                    (read(at, base), op.into())
                }
                _ => return Ok(()),
            };
        let mut stages = vec![];
        loop {
            let (base, op, args) =
                match &mut source.kind {
                    Kind::Method(x, n, args) if matches!(n.as_str(), "map" | "filter") => {
                        ((**x).clone(), n.clone(), args)
                    }
                    Kind::Call(n, args) => {
                        let Some((x, op @ ("map" | "filter"))) = n.split_once('.') else {
                            break;
                        };
                        if !self.locals.iter().any(|(v, t)| {
                            v == x && matches!(t, Ty::Str | Ty::Array(_) | Ty::Vector(_))
                        }) {
                            break;
                        }
                        (read(source.at, x), op.into(), args)
                    }
                    _ => break,
                };
            if args.len() != 1 || args[0].exclusive {
                return Ok(());
            }
            let arg = args.pop().unwrap().value;
            if !matches!(arg.kind, Kind::Lambda(..))
                && !matches!(&arg.kind,Kind::Name(n) if self.local_fns.iter().any(|f|&f.name==n))
            {
                return Ok(());
            }
            stages.push((op, arg));
            source = base;
        }
        if stages.is_empty() && matches!(e.kind, Kind::Method(..)) {
            return Ok(());
        }
        let total = format!("$sum{at}");
        let item = format!("$item{at}");
        let mut current = item.clone();
        let mut steps = vec![];
        for (i, (op, arg)) in stages.into_iter().rev().enumerate() {
            let value = if let Kind::Name(n) = arg.kind {
                Expr::new(
                    arg.at,
                    Kind::Call(
                        n,
                        vec![Arg {
                            value: read(at, &current),
                            exclusive: false,
                            consumes: false,
                        }],
                    ),
                )
            } else {
                let (params, mut expr) = simple(arg.at, arg.kind)?;
                if params.len() != 1 {
                    return err(arg.at, "expected a single pipeline parameter");
                }
                rewrite(&mut expr, &mut |n| {
                    if *n == params[0] {
                        *n = current.clone();
                    }
                    Ok(())
                })?;
                expr
            };
            if op == "filter" {
                steps.push((None, value));
            } else {
                current = format!("$map{at}_{i}");
                steps.push((Some(current.clone()), value));
            }
        }
        let delta = if terminal == "sum" {
            read(at, &current)
        } else {
            Expr::new(at, Kind::Int(1))
        };
        let mut body = vec![Stmt {
            at,
            kind: Assign(read(at, &total), "+=".into(), delta),
        }];
        for (name, value) in steps.into_iter().rev() {
            if let Some(n) = name {
                body.insert(0, bind(n, value, false));
            } else {
                body = vec![Stmt {
                    at,
                    kind: If(value, body, vec![]),
                }];
            }
        }
        e.kind = Kind::Region(vec![
            bind(total.clone(), Expr::new(at, Kind::Int(0)), true),
            Stmt {
                at,
                kind: For {
                    name: item,
                    slot: 0,
                    source,
                    end: None,
                    body,
                },
            },
            Stmt {
                at,
                kind: Yield(read(at, &total)),
            },
        ]);
        Ok(())
    }
}
