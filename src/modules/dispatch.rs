//! Erase only at an explicit function-value or trait-object boundary.
//! Each table has an owning drop slot followed by the concrete call thunks.
//! Captured locals become borrowed trailing parameters of the lifted body.
use super::*;
use crate::check::is_view;

fn param(ty: Ty, consumes: bool) -> Param {
    Param {
        name: String::new(),
        ty,
        consumes,
        exclusive: false,
    }
}
fn arg(value: Expr) -> Arg {
    Arg {
        value,
        exclusive: false,
        consumes: false,
    }
}
pub(super) fn index(t: &Ty, prefix: &str) -> Option<usize> {
    let Ty::Named(n) = t else { return None };
    n.strip_prefix(prefix)?.parse().ok()
}
fn shape(at: usize, name: String, fields: Vec<(String, Ty)>) -> Record {
    Record {
        at,
        name,
        fields,
        public: false,
        is_enum: false,
        generics: vec![],
        invariants: vec![],
    }
}
impl Builder<'_> {
    fn opaque(&mut self, at: usize, name: String) -> Ty {
        let ty = Ty::Named(name.clone());
        self.shapes.push(shape(
            at,
            name,
            vec![("$data".into(), Ty::U64), ("$table".into(), Ty::U64)],
        ));
        ty
    }
    pub(super) fn function_type(&mut self, ts: Vec<Ty>, at: usize) -> Res<Ty> {
        if ts.iter().enumerate().any(|(i, t)| {
            matches!(t, Ty::Array(_)) || is_view(t) || (*t == Ty::Void && i + 1 != ts.len())
        }) {
            return err(
                at,
                "function values require storable parameters and results",
            );
        }
        if let Some(i) = self.functions.iter().position(|v| *v == ts) {
            return Ok(Ty::Named(format!("$fn${i}")));
        }
        let i = self.functions.len();
        self.functions.push(ts);
        Ok(self.opaque(at, format!("$fn${i}")))
    }
    pub(super) fn object_type(
        &mut self,
        s: &Scope,
        t: &Ty,
        at: usize,
        own: bool,
        public: bool,
    ) -> Res<Ty> {
        let tr = traits::declaration(self.units, s.unit, t, at)?;
        if public && !tr.public {
            return err(at, "private trait in public signature");
        }
        fn unsupported(t: &Ty) -> bool {
            match t {
                Ty::Named(n) => n == "Self",
                Ty::Apply(_, args) => args.iter().any(unsupported),
                Ty::Array(_) => true,
                _ => false,
            }
        }
        if !tr.generics.is_empty()
            || tr.methods.iter().any(|m| {
                m.effects.asynchronous
                    || unsupported(&m.ret)
                    || m.params.iter().skip(1).any(|p| unsupported(&p.ty))
                    || !m.generics.is_empty()
                    || m.params[0].exclusive
                    || m.params[0].consumes
                    || m.params.iter().skip(1).any(|p| p.consumes)
            })
        {
            return err(
                at,
                "dyn requires a non-generic trait with borrowed self and non-consuming parameters",
            );
        }
        let i = if let Some(i) = self.objects.iter().position(|(_, r)| tr.at == r.at) {
            i
        } else {
            let i = self.objects.len();
            let unit = self
                .units
                .iter()
                .position(|u| u.program.traits.iter().any(|r| r.at == tr.at))
                .unwrap();
            self.objects.push((unit, tr.clone()));
            self.opaque(at, format!("$view${i}"));
            self.opaque(at, format!("$dyn${i}"));
            i
        };
        Ok(Ty::Named(format!(
            "{}${i}",
            if own { "$dyn" } else { "$view" }
        )))
    }
    fn dispatch_call(
        &mut self,
        e: &mut Expr,
        args: Vec<Arg>,
        params: Vec<Param>,
        ret: Ty,
        op: DispatchOp,
    ) -> Ty {
        let name = format!("$indirect${}", self.dispatch.len());
        self.dispatch.push(Dispatch {
            declaration: None,
            name: name.clone(),
            params,
            ret: ret.clone(),
            op,
        });
        e.kind = Kind::Call(name, args);
        ret
    }
    pub(super) fn pack_object(
        &mut self,
        s: &Scope,
        e: &mut Expr,
        ty: Ty,
        mut args: Vec<Arg>,
    ) -> Res<Ty> {
        let at = e.at;
        if args.len() != 1 || args[0].exclusive {
            return err(at, "Box.new expects one owned value");
        }
        let actual = self.expr(s, &mut args[0].value, None)?;
        self.object(s, e, ty, args, actual)
    }
    // A concrete local can lend its stable address for exactly one call.
    // A temporary must instead remain owned through the call's cleanup.
    pub(super) fn argument(&mut self, s: &Scope, e: &mut Expr, hint: Option<&Ty>) -> Res<Ty> {
        let actual = self.expr(s, e, hint)?;
        let Some(id) = hint.and_then(|t| index(t, "$view$")) else {
            return Ok(actual);
        };
        if crate::check::erased(&actual) || is_view(&actual) {
            return Ok(actual);
        }
        let result = match &e.kind {
            Kind::Name(_) => Ty::Named(format!("$view${id}")),
            Kind::Call(..) | Kind::Region(_) => Ty::Named(format!("$dyn${id}")),
            _ => return err(e.at, "bind a concrete local before borrowing it as dyn"),
        };
        let x = std::mem::replace(e, Expr::new(e.at, Kind::Int(0)));
        self.object(s, e, result, vec![arg(x)], actual)
    }
    fn object(&mut self, s: &Scope, e: &mut Expr, ty: Ty, args: Vec<Arg>, actual: Ty) -> Res<Ty> {
        let at = e.at;
        let idx = index(&ty, "$dyn$")
            .or_else(|| index(&ty, "$view$"))
            .unwrap();
        let Ty::Named(concrete) = &actual else {
            return err(at, "expected a concrete trait implementation");
        };
        let (unit, owner, params) = self
            .origins
            .get(concrete)
            .cloned()
            .ok_or_else(|| Error(at, "invalid dyn implementor".into()))?;
        let tr = self.objects[idx].1.clone();
        let mut targets = vec![];
        for m in &tr.methods {
            let key = format!("$impl${owner}${}", m.method().unwrap().1);
            let missing = || Error(at, format!("{owner} does not implement {}", tr.name));
            let Some(&Def::Func(f)) = self.defs[unit].get(key.as_str()) else {
                return Err(missing());
            };
            let (_, bound) = f.implements.as_ref().ok_or_else(missing)?;
            if traits::declaration(self.units, unit, bound, at)?.at != tr.at {
                return Err(missing());
            }
            // Identically spelled types in different modules may have
            // different layouts. Validate the concrete thunk ABI as well.
            if f.effects.asynchronous {
                return err(at, "dyn requires synchronous methods");
            }
            let implementation = Scope {
                unit,
                vars: f
                    .generics
                    .iter()
                    .cloned()
                    .zip(params.iter().cloned())
                    .collect(),
                depth: s.depth + 1,
            };
            let interface = Scope {
                unit: self.objects[idx].0,
                vars: HashMap::new(),
                depth: s.depth + 1,
            };
            for (mut a, mut b) in f
                .params
                .iter()
                .zip(&m.params)
                .skip(1)
                .map(|(a, b)| (a.ty.clone(), b.ty.clone()))
                .chain([(f.ret.clone(), m.ret.clone())])
            {
                self.ty(&implementation, &mut a, at, false)?;
                self.ty(&interface, &mut b, at, false)?;
                if a != b {
                    return err(at, "dyn signature mismatch across modules");
                }
            }
            targets.push(self.request(unit, Def::Func(f), params.clone(), at, s.depth + 1)?);
        }
        Ok(self.dispatch_call(
            e,
            args,
            vec![param(actual, !is_view(&ty))],
            ty,
            DispatchOp::Pack {
                methods: targets,
                closure: false,
            },
        ))
    }
    pub(super) fn indirect(
        &mut self,
        s: &Scope,
        e: &mut Expr,
        base: Expr,
        ty: Ty,
        method: &str,
        mut args: Vec<Arg>,
    ) -> Res<Ty> {
        let at = e.at;
        let (slot, inputs, ret, declaration) = if let Some(i) = index(&ty, "$fn$") {
            if method != "$invoke" {
                return err(at, "function values are called directly");
            }
            let mut ts = self.functions[i].clone();
            let ret = ts.pop().unwrap();
            (
                0,
                ts.into_iter().map(|t| param(t, false)).collect::<Vec<_>>(),
                ret,
                None,
            )
        } else {
            let i = index(&ty, "$dyn$")
                .or_else(|| index(&ty, "$view$"))
                .unwrap();
            let (u, tr) = &self.objects[i];
            let Some(slot) = tr
                .methods
                .iter()
                .position(|m| m.method().unwrap().1 == method)
            else {
                return err(at, format!("no method '{method}' in trait {}", tr.name));
            };
            let mut m = tr.methods[slot].clone();
            let scope = Scope {
                unit: *u,
                vars: HashMap::new(),
                depth: s.depth + 1,
            };
            let mut ts = vec![];
            for p in m.params.iter_mut().skip(1) {
                self.ty(&scope, &mut p.ty, at, false)?;
                if matches!(p.ty, Ty::Array(_)) {
                    return err(at, "dyn parameters must be storable");
                }
                ts.push(p.clone());
            }
            self.ty(&scope, &mut m.ret, at, false)?;
            (slot, ts, m.ret, Some(m.at))
        };
        if args.len() != inputs.len() {
            return err(at, "wrong argument count for indirect call");
        }
        let mut params = vec![param(ty, false)];
        for (a, p) in args.iter_mut().zip(inputs) {
            self.argument(s, &mut a.value, Some(&p.ty))?;
            params.push(p);
        }
        args.insert(0, arg(base));
        let result = self.dispatch_call(e, args, params, ret, DispatchOp::Invoke(slot));
        self.dispatch.last_mut().unwrap().declaration = declaration;
        Ok(result)
    }
    pub(super) fn named_function(&mut self, s: &Scope, e: &mut Expr, path: &str) -> Res<Ty> {
        let at = e.at;
        let Some((unit, Def::Func(f))) = self.lookup(s.unit, path, at, false)? else {
            return err(at, format!("unknown variable '{path}'"));
        };
        if f.foreign.is_some() {
            return err(at, "extern C imports require a direct call");
        }
        if !f.generics.is_empty()
            || f.effects.asynchronous
            || f.params.iter().any(|p| p.exclusive || p.consumes)
        {
            return err(
                at,
                "function value requires a concrete synchronous function with ordinary parameters",
            );
        }
        let scope = Scope {
            unit,
            depth: s.depth + 1,
            vars: HashMap::new(),
        };
        let mut ts = f.params.iter().map(|p| p.ty.clone()).collect::<Vec<_>>();
        ts.push(f.ret.clone());
        for t in &mut ts {
            self.ty(&scope, t, at, false)?
        }
        let ty = self.function_type(ts, at)?;
        let name = self.request(unit, Def::Func(f), vec![], at, s.depth + 1)?;
        Ok(self.dispatch_call(
            e,
            vec![],
            vec![],
            ty,
            DispatchOp::Pack {
                methods: vec![name],
                closure: true,
            },
        ))
    }
    pub(super) fn lift(&mut self, s: &Scope, e: &mut Expr, expected: Option<&Ty>) -> Res<Ty> {
        let at = e.at;
        let Kind::Lambda(names, mut body, spec) = std::mem::replace(&mut e.kind, Kind::Int(0))
        else {
            unreachable!()
        };
        let hint = expected
            .and_then(|t| index(t, "$fn$"))
            .map(|i| self.functions[i].clone());
        if hint.is_none() && spec.is_none() {
            return err(at, "expected a function type for escaping scoped lambda");
        }
        if hint.as_ref().is_some_and(|v| v.len() != names.len() + 1) {
            return err(at, "wrong closure arguments");
        }
        let spec = spec.unwrap_or(LambdaSpec {
            inputs: vec![None; names.len()],
            output: None,
            moving: false,
        });
        let mut params = vec![];
        let mut sig = vec![];
        for (i, ((name, ex), ann)) in names.into_iter().zip(spec.inputs).enumerate() {
            if ex || params.iter().any(|p: &Param| p.name == name) {
                return err(at, "expected distinct immutable closure parameters");
            }
            let t = if let Some(mut t) = ann {
                self.ty(s, &mut t, at, false)?;
                t
            } else {
                hint.as_ref()
                    .ok_or_else(|| Error(at, "cannot infer closure parameters".into()))?[i]
                    .clone()
            };
            sig.push(t.clone());
            params.push(Param {
                name,
                ..param(t, false)
            });
        }
        let mut output = if let Some(mut t) = spec.output {
            self.ty(s, &mut t, at, false)?;
            Some(t)
        } else {
            hint.as_ref().and_then(|h| h.last().cloned())
        };
        let infer = output.is_none();
        if let Some(last) = body.last_mut() {
            if matches!(last.kind, Statement::Eval(_)) && output != Some(Ty::Void) {
                let Statement::Eval(x) = std::mem::replace(&mut last.kind, Statement::Return(None))
                else {
                    unreachable!()
                };
                last.kind = Statement::Return(Some(x))
            }
            if infer {
                if let Statement::Return(Some(x)) = &last.kind {
                    last.kind = Statement::Yield(x.clone())
                } else {
                    output = Some(Ty::Void)
                }
            }
        }
        let floor = self.locals.len();
        self.locals
            .extend(params.iter().map(|p| (p.name.clone(), p.ty.clone())));
        let old_capture = self.captures.replace((floor, vec![]));
        let old_ret = std::mem::replace(&mut self.result, output.clone().unwrap_or(Ty::Void));
        let old_yield = self.yielded.take();
        self.block(s, &mut body)?;
        let ret = output.or_else(|| self.yielded.take()).unwrap_or(Ty::Void);
        if let Some(Stmt {
            kind: k @ Statement::Yield(_),
            ..
        }) = body.last_mut()
        {
            let Statement::Yield(x) = std::mem::replace(k, Statement::Return(None)) else {
                unreachable!()
            };
            *k = Statement::Return(Some(x))
        }
        self.result = old_ret;
        self.yielded = old_yield;
        self.locals.truncate(floor);
        let (_, used) = std::mem::replace(&mut self.captures, old_capture).unwrap();
        sig.push(ret.clone());
        let ty = self.function_type(sig, at)?;
        let mut fields = vec![];
        let mut values = vec![];
        for i in used {
            let (name, t) = self.locals[i].clone();
            if matches!(t, Ty::Array(_)) || is_view(&t) || self.exclusive.contains(&name) {
                return err(
                    at,
                    "escaping closure captures a buffer, dyn borrow or inout parameter",
                );
            }
            if let Some((outer, ids)) = &mut self.captures {
                if i < *outer && !ids.contains(&i) {
                    ids.push(i);
                }
            }
            let mut value = Expr::new(at, Kind::Name(name.clone()));
            if spec.moving {
                value = Expr::new(at, Kind::Call("move".into(), vec![arg(value)]))
            }
            fields.push((name.clone(), t.clone()));
            params.push(Param {
                name,
                ..param(t, false)
            });
            values.push(arg(value));
        }
        let name = format!("$lift${}", self.closures.len());
        let mut actual = vec![];
        let mut formal = vec![];
        if !values.is_empty() {
            let env = format!("$env${}", self.closures.len());
            self.shapes.push(shape(at, env.clone(), fields));
            formal.push(param(Ty::Named(env.clone()), true));
            actual.push(arg(Expr::new(at, Kind::Call(env, values))));
        }
        self.closures.push(Function {
            verified: false,
            effects: Effects::default(),
            implements: None,
            bounds: vec![],
            receiver_vars: 0,
            requires: vec![],
            ensures: vec![],
            name: name.clone(),
            params,
            at,
            body,
            ret,
            generics: vec![],
            foreign: None,
            map_impl: false,
            public: false,
        });
        Ok(self.dispatch_call(
            e,
            actual,
            formal,
            ty,
            DispatchOp::Pack {
                methods: vec![name],
                closure: true,
            },
        ))
    }
}
