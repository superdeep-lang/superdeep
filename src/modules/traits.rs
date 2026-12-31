//! Static interfaces. Validation runs before the specialization queue. There
//! is one concrete method namespace per owner, without witness parameters.
use super::*;
use std::collections::HashSet;

fn parts(t: &Ty, at: usize) -> Res<(&str, &[Ty])> {
    match t {
        Ty::Named(n) => Ok((n, &[])),
        Ty::Apply(n, ts) => Ok((n, ts)),
        _ => err(at, "expected a trait name"),
    }
}
pub(super) fn declaration<'a>(units: &'a [Unit], unit: usize, t: &Ty, at: usize) -> Res<&'a Trait> {
    let (name, args) = parts(t, at)?;
    let (u, n) = if let Some((alias, n)) = name.split_once('.') {
        (
            *units[unit]
                .imports
                .get(alias)
                .ok_or_else(|| Error(at, format!("unknown module '{alias}'")))?,
            n,
        )
    } else {
        (unit, name)
    };
    let interface = units[u]
        .program
        .traits
        .iter()
        .find(|tr| tr.name == n)
        .ok_or_else(|| Error(at, format!("unknown trait '{name}'")))?;
    if u != unit && !interface.public {
        return err(at, "private trait");
    }
    if args.len() != interface.generics.len() {
        return err(at, format!("wrong type argument count for trait {name}"));
    }
    Ok(interface)
}
pub(super) fn substitute(t: &Ty, env: &HashMap<String, Ty>) -> Ty {
    match t {
        Ty::Named(n) => env.get(n).cloned().unwrap_or_else(|| t.clone()),
        Ty::Array(item) => Ty::Array(Box::new(substitute(item, env))),
        Ty::Apply(n, ts) => Ty::Apply(n.clone(), ts.iter().map(|t| substitute(t, env)).collect()),
        _ => t.clone(),
    }
}
fn rename(e: &mut Expr, params: &[Param], actual: &[Param]) {
    match &mut e.kind {
        Kind::Name(n) => {
            if let Some(i) = params.iter().position(|p| p.name == *n) {
                *n = actual[i].name.clone()
            }
        }
        Kind::Field(x, ..) | Kind::Unary(_, x) => rename(x, params, actual),
        Kind::Binary(_, x, y) | Kind::Index(x, y) => {
            rename(x, params, actual);
            rename(y, params, actual);
        }
        Kind::Call(_, a) => {
            for arg in a {
                rename(&mut arg.value, params, actual)
            }
        }
        _ => (),
    }
}
fn conform(f: &mut Function, required: &Function, tr: &Trait, args: &[Ty]) -> Res<()> {
    let name = required.method().unwrap().1;
    let specific = &f.generics[f.receiver_vars..];
    let generic = &required.generics[required.receiver_vars..];
    let mut env: HashMap<_, _> = tr
        .generics
        .iter()
        .cloned()
        .zip(args.iter().cloned())
        .collect();
    env.extend(
        generic
            .iter()
            .cloned()
            .zip(specific.iter().cloned().map(Ty::Named)),
    );
    env.insert("Self".into(), f.params[0].ty.clone());
    let bounds = required
        .bounds
        .iter()
        .map(|(n, t)| {
            let key = match env.get(n) {
                Some(Ty::Named(x)) => x.clone(),
                _ => n.clone(),
            };
            (key, substitute(t, &env))
        })
        .collect::<Vec<_>>();
    if specific.len() != generic.len()
        || f.bounds != bounds
        || f.params.len() != required.params.len()
        || f.ret != substitute(&required.ret, &env)
        || f.params
            .iter()
            .zip(&required.params)
            .enumerate()
            .any(|(i, (a, b))| {
                a.consumes != b.consumes
                    || a.exclusive != b.exclusive
                    || (i > 0 && a.ty != substitute(&b.ty, &env))
            })
    {
        return err(f.at, format!("signature mismatch for {}.{name}", tr.name));
    }
    for (given, expected) in [
        (&mut f.requires, &required.requires),
        (&mut f.ensures, &required.ensures),
    ] {
        let mut inherited = expected.clone();
        for e in &mut inherited {
            rename(e, &required.params, &f.params)
        }
        if !given.is_empty()
            && !given
                .iter()
                .map(crate::contracts::text)
                .eq(inherited.iter().map(crate::contracts::text))
        {
            return err(
                f.at,
                format!("trait contract mismatch for {}.{name}", tr.name),
            );
        }
        *given = inherited;
    }
    f.verified |= required.verified;
    f.effects.inherit(required.effects);
    Ok(())
}
pub fn validate(units: &mut [Unit]) -> Res<()> {
    for i in 0..units.len() {
        // Materialize defaults before validating conformance. Both inherited
        // and overridden bodies then use the ordinary specialization queue.
        for (at, t, owner, vars) in units[i].program.impls.clone() {
            let tr = declaration(units, i, &t, at)?.clone();
            let receiver = if vars.is_empty() {
                Ty::Named(owner.clone())
            } else {
                Ty::Apply(owner.clone(), vars.iter().cloned().map(Ty::Named).collect())
            };
            let mut env: HashMap<_, _> = tr
                .generics
                .iter()
                .cloned()
                .zip(parts(&t, at)?.1.iter().cloned())
                .collect();
            env.insert("Self".into(), receiver.clone());
            for m in tr.methods {
                let name = m.method().unwrap().1;
                if units[i].program.functions.iter().any(|f| {
                    f.implements.as_ref().is_some_and(|(a, _)| *a == at)
                        && f.method() == Some((&owner, name))
                }) {
                    continue;
                }
                if m.body.is_empty() {
                    return err(at, format!("missing method '{name}' for {}", tr.name));
                }
                let mut f = m.clone();
                f.public &= units[i]
                    .program
                    .types
                    .iter()
                    .any(|r| r.name == owner && r.public);
                f.name = format!("$impl${owner}${name}");
                f.implements = Some((at, t.clone()));
                f.generics.splice(..f.receiver_vars, vars.iter().cloned());
                f.receiver_vars = vars.len();
                f.params[0].ty = receiver.clone();
                for p in f.params.iter_mut().skip(1) {
                    p.ty = substitute(&p.ty, &env)
                }
                f.ret = substitute(&f.ret, &env);
                units[i].program.functions.push(f);
            }
        }
        let p = &units[i].program;
        let mut seen = HashSet::new();
        for tr in &p.traits {
            if !seen.insert(&tr.name)
                || p.types.iter().any(|r| r.name == tr.name)
                || p.functions.iter().any(|f| f.name == tr.name)
                || crate::check::reserved(&tr.name)
            {
                return err(tr.at, "duplicate or reserved trait name");
            }
            for m in &tr.methods {
                let mut ps = HashSet::new();
                if m.params.iter().any(|p| !ps.insert(&p.name)) {
                    return err(m.at, "duplicate trait parameter");
                }
                for (_, t) in &m.bounds {
                    declaration(units, i, t, m.at)?;
                }
            }
        }
        let mut changes = vec![];
        for (index, f) in p.functions.iter().enumerate() {
            for (var, bound) in &f.bounds {
                let interface = declaration(units, i, bound, f.at)?;
                for param in &f.params {
                    if param.ty == Ty::Named(var.clone()) {
                        check_calls(&f.body, &param.name, interface)?;
                    }
                }
            }
            let Some((at, t)) = &f.implements else {
                continue;
            };
            let tr = declaration(units, i, t, *at)?;
            let (owner, name) = f.method().unwrap();
            for m in &tr.methods {
                let n = m.method().unwrap().1;
                if !p.functions.iter().any(|g| {
                    g.implements.as_ref().is_some_and(|(id, _)| id == at)
                        && g.method() == Some((owner, n))
                }) {
                    return err(*at, format!("missing method '{n}' for {}", tr.name));
                }
            }
            let req = tr
                .methods
                .iter()
                .find(|m| m.method().unwrap().1 == name)
                .ok_or_else(|| Error(f.at, format!("unknown method '{name}' for {}", tr.name)))?;
            let mut actual = f.clone();
            conform(&mut actual, req, tr, parts(t, *at)?.1)?;
            changes.push((index, actual));
        }
        for (idx, actual) in changes {
            units[i].program.functions[idx] = actual;
        }
    }
    Ok(())
}

impl Builder<'_> {
    pub(super) fn enforce(
        &mut self,
        unit: usize,
        f: &Function,
        args: &[Ty],
        at: usize,
        depth: usize,
    ) -> Res<()> {
        if f.bounds.is_empty() {
            return Ok(());
        }
        let scope = Scope {
            unit,
            depth,
            vars: f
                .generics
                .iter()
                .cloned()
                .zip(args.iter().cloned())
                .collect(),
        };
        for (n, bound) in &f.bounds {
            let required = declaration(self.units, unit, bound, at)?;
            let missing = || Error(at, format!("{} does not implement {bound}", scope.vars[n]));
            let Ty::Named(ty) = &scope.vars[n] else {
                return Err(missing());
            };
            let (u, owner, types) = self.origins.get(ty).cloned().ok_or_else(missing)?;
            let method = required.methods[0].method().unwrap().1;
            let key = format!("$impl${owner}${method}");
            let Some(Def::Func(implementation)) = self.defs[u].get(key.as_str()) else {
                return Err(missing());
            };
            let Some((_, t)) = &implementation.implements else {
                return Err(missing());
            };
            if declaration(self.units, u, t, at)?.at != required.at {
                return Err(missing());
            }
            let concrete = Scope {
                unit: u,
                depth,
                vars: implementation.generics.iter().cloned().zip(types).collect(),
            };
            for (want, got) in parts(bound, at)?.1.iter().zip(parts(t, at)?.1) {
                let (mut want, mut got) = (want.clone(), got.clone());
                self.ty(&scope, &mut want, at, false)?;
                self.ty(&concrete, &mut got, at, false)?;
                if want != got {
                    return Err(missing());
                }
            }
        }
        Ok(())
    }
}

// Validate direct uses of bounded parameters even for unused templates.
fn check_calls(body: &Block, root: &str, tr: &Trait) -> Res<()> {
    fn expr(e: &Expr, root: &str, tr: &Trait) -> Res<()> {
        use Kind::*;
        let visit = |x: &Expr| expr(x, root, tr);
        let method = |name: &str, count: usize| {
            let Some(m) = tr.methods.iter().find(|m| m.method().unwrap().1 == name) else {
                return err(e.at, format!("no method '{name}' in trait {}", tr.name));
            };
            if m.params.len() != count + 1 {
                return err(e.at, "wrong argument count for trait method");
            }
            Ok(())
        };
        match &e.kind {
            Call(n, a) | Apply(n, _, _, a) => {
                if let Some((r, name)) = n.split_once('.') {
                    if r == root {
                        method(name, a.len())?;
                    }
                }
                for arg in a {
                    visit(&arg.value)?;
                }
            }
            Method(x, name, a) => {
                if matches!(&x.kind,Name(n) if n==root) {
                    method(name, a.len())?
                }
                visit(x)?;
                for arg in a {
                    visit(&arg.value)?;
                }
            }
            Unary(_, x) | Field(x, ..) => visit(x)?,
            Binary(_, x, y) | Index(x, y) => {
                visit(x)?;
                visit(y)?;
            }
            Slice(x, l, h) => {
                visit(x)?;
                visit(l)?;
                visit(h)?;
            }
            Array(items) => {
                for x in items {
                    visit(x)?
                }
            }
            Region(b) | Lambda(_, b, _) => check_calls(b, root, tr)?,
            _ => (),
        }
        Ok(())
    }
    let visit = |x: &Expr| expr(x, root, tr);
    for stmt in body {
        use Statement::*;
        match &stmt.kind {
            Eval(x) | Return(Some(x)) | Bind { value: x, .. } | Yield(x) => visit(x)?,
            Assign(l, _, r) => {
                visit(l)?;
                visit(r)?;
            }
            Scope(b) | Arena(b) => check_calls(b, root, tr)?,
            If(c, a, b) => {
                visit(c)?;
                check_calls(a, root, tr)?;
                check_calls(b, root, tr)?;
            }
            While(c, b) => {
                visit(c)?;
                check_calls(b, root, tr)?;
            }
            For {
                source, end, body, ..
            } => {
                visit(source)?;
                if let Some(e) = end {
                    visit(e)?
                }
                check_calls(body, root, tr)?;
            }
            Match(x, arms) => {
                visit(x)?;
                for a in arms {
                    check_calls(&a.body, root, tr)?;
                }
            }
            _ => (),
        }
    }
    Ok(())
}
