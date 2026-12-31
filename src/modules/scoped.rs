//! Resolve receivers and scoped workers into ordinary concrete calls before
//! ownership checking. Erased receivers use the explicit dispatch path.
use super::*;

fn arg(value: Expr, exclusive: bool) -> Arg {
    Arg {
        value,
        exclusive,
        consumes: false,
    }
}

impl Builder<'_> {
    pub(super) fn method(&mut self, caller: &Scope, e: &mut Expr) -> Res<Ty> {
        let at = e.at;
        let Kind::Method(base, method, mut args) = std::mem::replace(&mut e.kind, Kind::Int(0))
        else {
            unreachable!()
        };
        let mut receiver = *base;
        let ty = self.expr(caller, &mut receiver, None)?;
        if crate::check::erased(&ty) || crate::check::is_view(&ty) {
            return self.indirect(caller, e, receiver, ty, &method, args);
        }
        if method == "$invoke" {
            return err(at, "value is not callable");
        }
        if let Some(rec) = self.fields(&ty, caller.depth)? {
            if let Some((_, field)) = rec
                .fields
                .into_iter()
                .find(|(n, t)| *n == method && dispatch::index(t, "$fn$").is_some())
            {
                let base = Expr::new(at, Kind::Field(Box::new(receiver), method, 0));
                return self.indirect(caller, e, base, field, "$invoke", args);
            }
        }
        let mut method = method;
        if args.is_empty()
            && matches!(method.as_str(), "debug" | "to_json")
            && (ty == Ty::Str || crate::ssa::scalar(&ty))
        {
            if ty == Ty::Str && method == "debug" {
                *e = receiver;
                return Ok(ty);
            }
            let target = if ty == Ty::Str {
                let Some(&u) = self.units[caller.unit].imports.get("json") else {
                    return err(at, "to_json requires std.json");
                };
                let Some(&Def::Func(f)) = self.defs[u].get("quote") else {
                    return err(at, "expected json.quote");
                };
                self.request(u, Def::Func(f), vec![], at, caller.depth + 1)?
            } else {
                "to_str".into()
            };
            e.kind = Kind::Call(target, vec![arg(receiver, false)]);
            return Ok(Ty::Str);
        }
        if method == "$show" {
            if ty == Ty::Str {
                *e = receiver;
                return Ok(ty);
            }
            if crate::ssa::scalar(&ty) {
                e.kind = Kind::Call("to_str".into(), vec![arg(receiver, false)]);
                return Ok(Ty::Str);
            }
            method = "debug".into();
        }
        let Ty::Named(concrete) = ty else {
            return err(at, "method requires a struct or enum");
        };
        let Some((unit, owner, params)) = self.origins.get(&concrete).cloned() else {
            return err(at, "invalid method receiver");
        };
        let key = format!("$impl${owner}${method}");
        let Some(&Def::Func(f)) = self.defs[unit].get(key.as_str()) else {
            return err(at, format!("no method '{method}' on {owner}"));
        };
        if caller.unit != unit && !f.public {
            return err(at, format!("private method '{method}'"));
        }
        let mut scope = Scope {
            unit,
            depth: caller.depth + 1,
            vars: f
                .generics
                .iter()
                .cloned()
                .zip(params.iter().cloned())
                .collect(),
        };
        if args.len() + 1 != f.params.len() {
            return err(at, format!("wrong argument count for method '{method}'"));
        }
        for (a, p) in args.iter_mut().zip(&f.params[1..]) {
            let hint = if Self::known(&scope, &f.generics, &p.ty) {
                let mut t = p.ty.clone();
                self.ty(&scope, &mut t, at, false)?;
                Some(t)
            } else {
                None
            };
            let actual = self.argument(caller, &mut a.value, hint.as_ref())?;
            self.constrain(&mut scope, &f.generics, &p.ty, &actual, at)?;
        }
        let types = f
            .generics
            .iter()
            .map(|n| {
                scope
                    .vars
                    .get(n)
                    .cloned()
                    .ok_or_else(|| Error(at, format!("cannot infer method parameter '{n}'")))
            })
            .collect::<Res<Vec<_>>>()?;
        let name = self.request(unit, Def::Func(f), types, at, scope.depth)?;
        if f.params[0].consumes && matches!(receiver.kind, Kind::Name(_)) {
            receiver = Expr::new(at, Kind::Call("move".into(), vec![arg(receiver, false)]));
        }
        args.insert(0, arg(receiver, f.params[0].exclusive));
        e.kind = Kind::Call(name, args);
        let mut t = f.ret.clone();
        self.ty(&scope, &mut t, at, false)?;
        Ok(t)
    }

    pub(super) fn lambda(&mut self, caller: &Scope, e: &mut Expr, mut args: Vec<Arg>) -> Res<Ty> {
        let at = e.at;
        if args.len() != 2 || args[0].exclusive || !args[1].exclusive || self.captures.is_some() {
            return err(
                at,
                "expected a non-nested par_for(|index| value, inout items)",
            );
        }
        let mut dest = args.pop().unwrap();
        let ty = self.expr(caller, &mut dest.value, None)?;
        let (Ty::Array(item) | Ty::Vector(item)) = ty else {
            return err(at, "expected a buffer or vector destination");
        };
        let Kind::Lambda(names, mut body, None) = args.pop().unwrap().value.kind else {
            unreachable!()
        };
        let (index, output) = match names.as_slice() {
            [(i, false)] => {
                let Some(last) = body.last_mut() else {
                    return err(at, "empty worker expression");
                };
                let Statement::Eval(value) = &mut last.kind else {
                    return err(at, "worker must yield an item");
                };
                last.kind = Statement::Assign(
                    Expr::new(at, Kind::Name("$item".into())),
                    "=".into(),
                    std::mem::replace(value, Expr::new(at, Kind::Int(0))),
                );
                (i.clone(), "$item".to_string())
            }
            [(i, false), (out, true)] => (i.clone(), out.clone()),
            _ => {
                return err(
                    at,
                    "expected |index| expression or |index, inout item| { ... }",
                )
            }
        };
        let param = |name, ty, exclusive| Param {
            name,
            ty,
            exclusive,
            consumes: false,
        };
        let mut params = vec![
            param(index, Ty::Int, false),
            param("$shared".into(), Ty::Int, false),
            param(output, *item, true),
        ];
        let mark = self.locals.len();
        self.locals
            .extend(params.iter().map(|p| (p.name.clone(), p.ty.clone())));
        self.captures = Some((mark, vec![]));
        let old = std::mem::replace(&mut self.result, Ty::Void);
        self.block(caller, &mut body)?;
        self.result = old;
        self.locals.truncate(mark);
        let (_, captures) = self.captures.take().unwrap();
        // Keep the established (index, shared, inout item) calling convention.
        // Additional read-only borrows follow the item, in first-use order.
        let mut arguments = vec![arg(Expr::new(at, Kind::Int(0)), false), dest];
        for (pos, i) in captures.into_iter().enumerate() {
            let (n, t) = self.locals[i].clone();
            let p = param(n.clone(), t, false);
            let a = arg(Expr::new(at, Kind::Name(n)), false);
            if pos == 0 {
                params[1] = p;
                arguments[0] = a;
            } else {
                params.push(p);
                arguments.push(a);
            }
        }
        let name = format!("$lambda${}", self.closures.len());
        e.kind = Kind::Call(format!("$par${name}"), arguments);
        self.closures.push(Function {
            verified: false,
            effects: Effects::default(),
            implements: None,
            bounds: vec![],
            receiver_vars: 0,
            requires: vec![],
            ensures: vec![],
            name,
            params,
            at,
            body,
            ret: Ty::Void,
            generics: vec![],
            foreign: None,
            map_impl: false,
            public: false,
        });
        Ok(Ty::Void)
    }
}
