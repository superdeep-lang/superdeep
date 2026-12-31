//! Resolve concrete instances before ownership checking. Expected types flow
//! into calls, argument types flow back out. Never use a spelling alone to
//! identify an imported record. The checker still verifies every argument.
use super::*;

impl<'a> Builder<'a> {
    pub(super) fn fields(&mut self, ty: &Ty, depth: usize) -> Res<Option<Record>> {
        if let Some(row) = ty.column_row() {
            let mut r = self.fields(&Ty::Named(row.into()), depth)?;
            if let Some(r) = &mut r {
                for (_, t) in &mut r.fields {
                    *t = Ty::Vector(Box::new(t.clone()));
                }
                r.is_enum = false;
            }
            return Ok(r);
        }
        let Ty::Named(n) = ty else { return Ok(None) };
        let Some((unit, name, args)) = self.origins.get(n) else {
            return Ok(None);
        };
        let Def::Type(r) = self.defs[*unit][name.as_str()] else {
            unreachable!()
        };
        let scope = Scope {
            unit: *unit,
            depth,
            vars: r
                .generics
                .iter()
                .cloned()
                .zip(args.iter().cloned())
                .collect(),
        };
        let mut r = r.clone();
        for (_, t) in &mut r.fields {
            self.ty(&scope, t, r.at, r.public)?;
        }
        Ok(Some(r))
    }

    pub(super) fn constrain(
        &self,
        scope: &mut Scope,
        params: &[String],
        pattern: &Ty,
        actual: &Ty,
        at: usize,
    ) -> Res<()> {
        match (pattern, actual) {
            (Ty::Named(n), ty) if params.contains(n) => {
                if let Some(prev) = scope.vars.get(n) {
                    if prev != ty {
                        return err(
                            at,
                            format!(
                                "conflicting type arguments for {n}: expected {prev}, found {ty}"
                            ),
                        );
                    }
                } else {
                    if matches!(ty, Ty::Array(_) | Ty::Void) || crate::check::is_view(ty) {
                        return err(at, "expected a storable type argument");
                    }
                    scope.vars.insert(n.clone(), ty.clone());
                }
            }
            (Ty::Array(p), Ty::Array(t)) => self.constrain(scope, params, p, t, at)?,
            (Ty::Apply(n, ps), t) if n == "$fn" => {
                if let Some(i) = dispatch::index(t, "$fn$") {
                    for (p, actual) in ps.iter().zip(&self.functions[i]) {
                        self.constrain(scope, params, p, actual, at)?;
                    }
                }
            }
            (Ty::Apply(n, ps), Ty::Vector(t)) if n == "Vec" && ps.len() == 1 => {
                self.constrain(scope, params, &ps[0], t, at)?;
            }
            (Ty::Apply(n, ps), t) if n == "SoA" && ps.len() == 1 => {
                if let Some(row) = t.column_row() {
                    self.constrain(scope, params, &ps[0], &Ty::Named(row.into()), at)?;
                }
            }
            (Ty::Apply(n, ps), Ty::Named(actual)) => {
                if let (Some((unit, Def::Type(r))), Some((u, name, ts))) = (
                    self.lookup(scope.unit, n, at, false)?,
                    self.origins.get(actual),
                ) {
                    if unit == *u && r.name == *name {
                        for (p, t) in ps.iter().zip(ts) {
                            self.constrain(scope, params, p, t, at)?;
                        }
                    }
                }
            }
            _ => (),
        }
        Ok(())
    }

    pub(super) fn known(scope: &Scope, params: &[String], t: &Ty) -> bool {
        match t {
            Ty::Named(n) => !params.contains(n) || scope.vars.contains_key(n),
            Ty::Array(t) => Self::known(scope, params, t),
            Ty::Apply(_, args) => args.iter().all(|t| Self::known(scope, params, t)),
            _ => true,
        }
    }

    fn resolve_call(&mut self, caller: &Scope, e: &mut Expr, expected: Option<&Ty>) -> Res<Ty> {
        use Kind::*;
        let at = e.at;
        let (mut name, mut ts, mut variant, mut args) = match std::mem::replace(&mut e.kind, Int(0))
        {
            Call(n, args) => (n, vec![], None, args),
            Apply(n, ts, v, args) => (n, ts, v, args),
            _ => unreachable!(),
        };
        if name == "join"
            && !self.defs[caller.unit].contains_key("join")
            && self.units[caller.unit]
                .imports
                .get("thread")
                .is_some_and(|u| self.units[*u].system == Some("systhread"))
        {
            name = "thread.join".into();
        }
        if matches!(
            self.units[caller.unit].system,
            Some("syssync" | "systhread")
        ) && matches!(name.as_str(), "os_cell" | "os_start" | "os_pull")
        {
            self.arguments(caller, &mut ts, at, false)?;
            self.expr(caller, &mut args[0].value, None)?;
            let t = if name == "os_pull" {
                ts.remove(0)
            } else {
                Ty::Pointer(true)
            };
            e.kind = Call(format!("${}", &name[3..]), args);
            e.ty = t.clone();
            return Ok(t);
        }
        if ts.is_empty() && variant.is_none() && !self.defs[caller.unit].contains_key(name.as_str())
        {
            let module = name
                .split_once('.')
                .and_then(|(m, _)| self.units[caller.unit].imports.get(m))
                .and_then(|i| self.units[*i].numeric);
            if let Some(op) = crate::numeric::lookup(module, &name) {
                let types = args
                    .iter_mut()
                    .map(|a| self.expr(caller, &mut a.value, None))
                    .collect::<Res<Vec<_>>>()?;
                let t = crate::numeric::resolve(&op, &types, at)?;
                e.kind = Call(op, args);
                return Ok(t);
            }
        }
        if (name == "Box.new" || name == "Box" && variant.as_deref() == Some("new"))
            && ts.is_empty()
        {
            if let Some(want) = expected.filter(|t| dispatch::index(t, "$dyn$").is_some()) {
                return self.pack_object(caller, e, want.clone(), args);
            }
        }
        if name == "Box"
            && variant.as_deref() == Some("new")
            && matches!(ts.as_slice(),[Ty::Apply(n,_)] if n=="$dyn")
        {
            let mut ty = Ty::Apply(name, ts);
            self.ty(caller, &mut ty, at, false)?;
            return self.pack_object(caller, e, ty, args);
        }
        if variant.is_none()
            && self
                .locals
                .iter()
                .rev()
                .find(|(n, _)| n == &name)
                .is_some_and(|(_, ty)| {
                    if ts.is_empty() {
                        dispatch::index(ty, "$fn$").is_some()
                    } else {
                        dispatch::index(&element(ty), "$fn$").is_some()
                    }
                })
        {
            let mut base = Expr::new(at, Name(name.clone()));
            if let [Ty::Named(index)] = ts.as_slice() {
                base = Expr::new(
                    at,
                    Index(Box::new(base), Box::new(Expr::new(at, Name(index.clone())))),
                );
            } else if !ts.is_empty() {
                return err(at, "expected one function index");
            }
            let ty = self.expr(caller, &mut base, None)?;
            if dispatch::index(&ty, "$fn$").is_some() {
                return self.indirect(caller, e, base, ty, "$invoke", args);
            }
        }
        // Identifier indices and type arguments share the same syntax.
        // For a local, xs[i].method() always indexes the collection.
        if let Some(method) = &variant {
            if self
                .locals
                .iter()
                .any(|(n, _)| n == name.split('.').next().unwrap())
            {
                fn path(at: usize, name: &str) -> Expr {
                    let mut parts = name.split('.');
                    let mut x = Expr::new(at, Name(parts.next().unwrap().into()));
                    for f in parts {
                        x = Expr::new(at, Field(Box::new(x), f.into(), 0));
                    }
                    x
                }
                // Undo the parser's speculative type application at each
                // level, retaining field and index nodes for normal checks.
                fn indexed(at: usize, name: &str, indices: &[Ty]) -> Res<Expr> {
                    let idx = match indices {
                        [Ty::Named(n)] => path(at, n),
                        [Ty::Apply(n, inner)] => indexed(at, n, inner)?,
                        _ => return err(at, "expected a single index expression"),
                    };
                    Ok(Expr::new(
                        at,
                        Index(Box::new(path(at, name)), Box::new(idx)),
                    ))
                }
                let value = indexed(at, &name, &ts)?;
                e.kind = Method(Box::new(value), method.clone(), args);
                return self.method(caller, e);
            }
        }
        // Dotted paths that begin with a local are receivers. Other paths
        // retain the module and enum constructor resolution rules.
        if let Some((first, rest)) = name.split_once('.') {
            let prefix = usize::from(self.units[caller.unit].imports.contains_key(first));
            if self.locals.iter().any(|(n, _)| n == first) || name.split('.').count() > 2 + prefix {
                if !ts.is_empty() {
                    return err(at, "method arguments are inferred from the receiver");
                }
                let mut base = Expr::new(at, Name(first.into()));
                let mut fields = rest.split('.');
                let method = fields.next_back().unwrap();
                for f in fields {
                    base = Expr::new(at, Field(Box::new(base), f.into(), 0));
                }
                e.kind = Method(Box::new(base), method.into(), args);
                return self.method(caller, e);
            }
        }
        if variant.as_deref() == Some("from_json") {
            name.push_str(".from_json");
            variant = None;
        }
        if let Some(var) = name.strip_suffix(".from_json") {
            if let Some(Ty::Named(actual)) = caller.vars.get(var) {
                if let Some((u, owner, params)) = self.origins.get(actual).cloned() {
                    let helper = format!("$from_{owner}");
                    let Some(&Def::Func(f)) = self.defs[u].get(helper.as_str()) else {
                        return err(at, "type does not derive Json");
                    };
                    if u != caller.unit && !f.public {
                        return err(at, "private decoder");
                    }
                    if args.len() != 1 || !ts.is_empty() {
                        return err(at, "expected one JSON string");
                    }
                    self.expr(caller, &mut args[0].value, Some(&Ty::Str))?;
                    let name = self.request(u, Def::Func(f), params, at, caller.depth + 1)?;
                    e.kind = Call(name, args);
                    let def = self.defs[self.units.len() - 1]["Result"];
                    return Ok(Ty::Named(self.request(
                        self.units.len() - 1,
                        def,
                        vec![Ty::Named(actual.clone()), Ty::Str],
                        at,
                        caller.depth + 1,
                    )?));
                }
            }
        }
        if let Some(path) = name.strip_suffix(".from_json") {
            let (prefix, owner) = path
                .rsplit_once('.')
                .map_or((String::new(), path), |(m, t)| (format!("{m}."), t));
            let unit = if prefix.is_empty() {
                Some(caller.unit)
            } else {
                self.units[caller.unit]
                    .imports
                    .get(prefix.trim_end_matches('.'))
                    .copied()
            };
            let helper = format!("$from_{owner}");
            if unit.is_some_and(|u| self.defs[u].contains_key(helper.as_str())) {
                name = prefix + &helper;
            }
        }
        self.arguments(caller, &mut ts, at, false)?;
        if variant.is_none() {
            if let Some((prefix, case)) = name.rsplit_once('.') {
                if prefix.contains('.') || !self.units[caller.unit].imports.contains_key(prefix) {
                    variant = Some(case.to_string());
                    name = prefix.to_string();
                }
            }
        }
        if name == "Box" && variant.as_deref() == Some("new") {
            variant = None;
        }
        if name == "Vec" && variant.as_deref().is_some_and(vector_op) && ts.is_empty() {
            name = format!("$vec_{}", variant.take().unwrap());
        }
        let result = if matches!(name.as_str(), "par_for" | "serve_on")
            && ts.is_empty()
            && variant.is_none()
        {
            let server = name == "serve_on";
            if !server && matches!(args.first().map(|a| &a.value.kind), Some(Lambda(..))) {
                return self.lambda(caller, e, args);
            }
            if server && (args.len() != 5 || args[0].exclusive) {
                return err(
                    at,
                    "expected serve_on(worker, listener, count, workers, context)",
                );
            }
            if !server && (args.len() != 3 || args[0].exclusive) {
                return err(at, "expected par_for(worker, shared, inout items)");
            }
            let worker = args.remove(0).value;
            let path = match worker.kind {
                Name(n) => n,
                Field(base, n, _) if matches!(base.kind, Name(_)) => {
                    let Name(alias) = base.kind else {
                        unreachable!()
                    };
                    format!("{alias}.{n}")
                }
                _ => return err(worker.at, "expected a named parallel worker"),
            };
            let qualifier = path.split('.').next().unwrap();
            if self.locals.iter().any(|(n, _)| n == qualifier) {
                return err(
                    worker.at,
                    format!("local '{qualifier}' shadows the parallel worker or module"),
                );
            }
            let Some((u, d @ Def::Func(_))) = self.lookup(caller.unit, &path, worker.at, false)?
            else {
                return err(worker.at, format!("unknown parallel worker '{path}'"));
            };
            name = format!(
                "{}{}",
                if server { "$serve$" } else { "$par$" },
                self.request(u, d, vec![], worker.at, caller.depth + 1)?
            );
            for a in &mut args {
                self.expr(caller, &mut a.value, None)?;
            }
            if server {
                Ty::Int
            } else {
                Ty::Void
            }
        } else if name == "SoA" {
            if variant.is_some() || !args.is_empty() {
                return err(at, "expected SoA[T]()");
            }
            if ts.is_empty() {
                if let Some(row) = expected.and_then(Ty::column_row) {
                    ts.push(Ty::Named(row.into()));
                }
            }
            name = "$columns".into();
            self.soa(&ts, at)?
        } else if name == "Vec" {
            if variant.is_some() || !args.is_empty() {
                return err(at, "expected Vec[T]()");
            }
            if ts.is_empty() {
                if let Some(Ty::Vector(t)) = expected {
                    ts.push((**t).clone());
                }
            }
            if ts.len() != 1 {
                return err(at, "cannot infer Vec type arguments, use Vec[T]()");
            }
            name = "$vec".into();
            Ty::Vector(Box::new(ts.remove(0)))
        } else if let Some((unit, mut def)) = self.lookup(caller.unit, &name, at, false)? {
            if self.units[unit].system.is_some()
                && def.parts().0 != "Size"
                && unit != caller.unit
                && matches!(def, Def::Type(_))
            {
                return err(at, "native handle storage is private");
            }
            if self.units[unit].system == Some("systhread")
                && def.parts().0 == "spawn"
                && !matches!(args.first().map(|a|&a.value.kind),Some(Lambda(_,_,Some(spec))) if spec.moving)
            {
                return err(at, "thread.spawn requires a move closure");
            }

            if self.units[unit].map && def.parts().0 == "Map" && !self.units[caller.unit].map {
                if !args.is_empty() || variant.is_some() {
                    return err(at, "Map has opaque storage");
                }
                def = self.defs[unit]["new"];
            }
            let (decl, params, _, _) = def.parts();
            let mut scope = Scope {
                unit,
                depth: caller.depth + 1,
                vars: HashMap::new(),
            };
            let infer = ts.is_empty() && !params.is_empty();
            if !infer && ts.len() != params.len() {
                return err(
                    at,
                    format!("'{decl}' expects {} type arguments", params.len()),
                );
            }
            if infer {
                if let Some(want) = expected {
                    match def {
                        Def::Func(f) => self.constrain(&mut scope, params, &f.ret, want, at)?,
                        Def::Type(r) => {
                            if let Ty::Named(n) = want {
                                if let Some((u, name, types)) = self.origins.get(n) {
                                    if unit == *u && r.name == *name {
                                        scope.vars.extend(
                                            params.iter().cloned().zip(types.iter().cloned()),
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            } else {
                scope
                    .vars
                    .extend(params.iter().cloned().zip(ts.iter().cloned()));
            }
            for (i, a) in args.iter_mut().enumerate() {
                let formal = match def {
                    Def::Func(f) => f.params.get(i).map(|p| &p.ty),
                    Def::Type(r) if r.is_enum => r
                        .fields
                        .iter()
                        .find(|(n, _)| variant.as_ref() == Some(n))
                        .map(|(_, t)| t),
                    Def::Type(r) => r.fields.get(i).map(|(_, t)| t),
                };
                let mut hint = formal.filter(|t| Self::known(&scope, params, t)).cloned();
                if let Some(t) = &mut hint {
                    self.ty(&scope, t, at, false)?;
                }
                let actual = self.argument(caller, &mut a.value, hint.as_ref())?;
                if infer {
                    if let Some(formal) = formal {
                        self.constrain(&mut scope, params, formal, &actual, a.value.at)?;
                    }
                }
            }
            if infer {
                for n in params {
                    let Some(ty) = scope.vars.get(n) else {
                        return err(
                            at,
                            format!(
                                "cannot infer type arguments for '{decl}', specify {n} explicitly"
                            ),
                        );
                    };
                    ts.push(ty.clone());
                }
            }
            name = self.request(unit, def, ts, at, scope.depth)?;
            let ty = match def {
                Def::Func(f) => {
                    let mut t = f.ret.clone();
                    self.ty(&scope, &mut t, at, false)?;
                    t
                }
                Def::Type(_) => Ty::Named(name.clone()),
            };
            if let Some(v) = variant {
                name += &format!(".{v}");
            }
            ty
        } else {
            if vector_op(&name) {
                name = format!("$vec_{name}")
            }
            if name == "unbox" {
                name = "$unbox".into()
            }
            if !ts.is_empty()
                || variant.is_some()
                || !(crate::check::reserved(&name) || name.starts_with("$vec_") || name == "$unbox")
            {
                return err(at, format!("unknown function '{name}'"));
            }
            let mut types = vec![];
            for (i, a) in args.iter_mut().enumerate() {
                let row;
                let hint = match (name.as_str(), i, types.first(), expected) {
                    ("push", 1, Some(Ty::Vector(t)), _)
                    | ("replace_at" | "$vec_insert", 2, Some(Ty::Vector(t)), _) => Some(t.as_ref()),
                    ("push", 1, Some(table), _) => {
                        row = table.column_row().map(|r| Ty::Named(r.into()));
                        row.as_ref()
                    }
                    ("buffer", 1, _, Some(Ty::Array(t))) => Some(t.as_ref()),
                    _ => None,
                };
                types.push(self.expr(caller, &mut a.value, hint)?);
            }
            let first = types.first().cloned().unwrap_or(Ty::Void);
            if name == "len" {
                if let Ty::Named(n) = &first {
                    if let Some((u, _, params)) = self.origins.get(n) {
                        if self.units[*u].set && n.starts_with("set$Set$") {
                            name = self.request(
                                *u,
                                self.defs[*u]["len"],
                                params.clone(),
                                at,
                                caller.depth + 1,
                            )?;
                            e.kind = Call(name, args);
                            return Ok(Ty::Int);
                        }
                    }
                }
            }
            match name.as_str() {
                "os_mmap" | "os_entries" | "os_cwd" | "os_getenv" | "read_chunk"
                | "os_async_read" | "read_at" | "try_float" => {
                    let item = if name == "try_float" {
                        Ty::Float
                    } else {
                        Ty::Str
                    };
                    let mut t = Ty::Apply("Option".into(), vec![item]);
                    self.ty(caller, &mut t, at, false)?;
                    t
                }
                "move" | "sqrt" => first,
                "buffer" => Ty::Array(Box::new(types.get(1).cloned().unwrap_or(Ty::Void))),
                "$unbox" if crate::check::is_box(&first) => {
                    self.fields(&first, caller.depth)?.unwrap().fields[0]
                        .1
                        .clone()
                }
                "$vec_pop" => {
                    let Ty::Vector(item) = first else {
                        return err(at, "pop expects a Vec");
                    };
                    // 'item' is already a fully specialized type, not source syntax.
                    let core = self.units.len() - 1;
                    let def = self.defs[core]["Option"];
                    let name = self.request(core, def, vec![*item], at, caller.depth + 1)?;
                    e.ty = Ty::Named(name);
                    e.ty.clone()
                }
                "$vec_remove" => element(&first),
                "replace_at" => element(&first),
                "os_ct_eq" => Ty::Bool,
                "qa_arg" | "os_run_clean" | "os_run_service" | "os_crypto" | "os_transport"
                | "os_platform" | "byte_string" | "os_run" | "to_str" | "arg" | "read_all" => {
                    Ty::Str
                }
                "qa_next"
                | "os_store"
                | "os_sync"
                | "os_store_sync"
                | "os_mkdir"
                | "os_remove"
                | "os_stat"
                | "os_rename"
                | "os_listen_shared"
                | "os_socket"
                | "os_async_accept"
                | "os_async_wait_read"
                | "os_async_wait_write"
                | "os_async_connect"
                | "os_async_write"
                | "os_async_sleep"
                | "os_port"
                | "os_accept"
                | "os_close"
                | "os_send"
                | "os_clock"
                | "file_size"
                | "worker_count"
                | "len"
                | "arg_count"
                | "hash"
                | "open_read"
                | "find_from"
                | "find_byte"
                | "load_le64"
                | "find_pairs"
                | "find_ranges"
                | "compare"
                | "crc32_slice" => Ty::Int,
                n if n.starts_with("is_") => Ty::Bool,
                n if n.starts_with("as_") || n.starts_with("$br") || n == "$try" => self
                    .fields(&first, caller.depth)?
                    .and_then(|r| {
                        r.fields.into_iter().find(|(case, _)| {
                            if n == "$try" {
                                matches!(case.as_str(), "Some" | "Ok")
                            } else {
                                case == &n[3..]
                            }
                        })
                    })
                    .map_or(Ty::Void, |(_, t)| t),
                n => match Ty::named(n) {
                    Ty::Named(_) => Ty::Void,
                    t => t,
                },
            }
        };
        if matches!(name.as_str(), "$vec" | "$columns")
            || matches!(
                name.as_str(),
                "os_mmap"
                    | "os_entries"
                    | "os_cwd"
                    | "os_getenv"
                    | "read_chunk"
                    | "os_async_read"
                    | "read_at"
                    | "try_float"
            )
        {
            e.ty = result.clone();
        }
        e.kind = Call(name, args);
        Ok(result)
    }

    pub(super) fn expr(&mut self, s: &Scope, e: &mut Expr, expected: Option<&Ty>) -> Res<Ty> {
        use Kind::*;
        let at = e.at;
        self.pipeline(e)?;
        if matches!(e.kind, Lambda(..)) {
            return self.lift(s, e, expected);
        }
        if let Name(n) = &e.kind {
            if let Some(c) = self.local_fns.iter_mut().rev().find(|c| c.name == *n) {
                c.used = true;
                e.kind = c.literal();
                return self.lift(s, e, expected);
            }
            if !self.locals.iter().any(|(name, _)| name == n) {
                let path = n.clone();
                return self.named_function(s, e, &path);
            }
        }
        if let Field(base, n, _) = &e.kind {
            if let Name(alias) = &base.kind {
                if let Some(&u) = self.units[s.unit].imports.get(alias) {
                    if self.units[u].numeric == Some("math")
                        && crate::numeric::constant(n).is_some()
                    {
                        let op = format!("$math${n}");
                        let t = crate::numeric::resolve(&op, &[], e.at)?;
                        e.kind = Call(op, vec![]);
                        return Ok(t);
                    }
                    if matches!(self.defs[u].get(n.as_str()), Some(Def::Func(_))) {
                        return self.named_function(s, e, &format!("{alias}.{n}"));
                    }
                }
            }
        }

        if !self.local_fns.is_empty() && self.apply_local(e)? {
            self.expansion_depth += 1;
            let result = self.expr(s, e, expected);
            self.expansion_depth -= 1;
            return result;
        }
        Ok(match &mut e.kind {
            Int(_) => Ty::Int,
            Float(_) => Ty::Float,
            Bool(_) => Ty::Bool,
            Str(_) => Ty::Str,
            Name(n) => {
                let i = self
                    .locals
                    .iter()
                    .rposition(|(v, _)| v == n)
                    .ok_or_else(|| Error(at, format!("unknown variable '{n}'")))?;
                if let Some((floor, used)) = &mut self.captures {
                    if i < *floor && !used.contains(&i) {
                        used.push(i);
                    }
                }
                self.locals[i].1.clone()
            }
            Region(body) => {
                let prev = std::mem::replace(&mut self.yielded, expected.cloned());
                self.block(s, body)?;
                let ty = std::mem::replace(&mut self.yielded, prev)
                    .ok_or_else(|| Error(at, "expected value branches".into()))?;
                if matches!(ty, Ty::Void | Ty::Array(_)) {
                    return err(at, "branches must yield a storable value");
                }
                e.ty = ty.clone();
                ty
            }
            Lambda(..) => {
                return err(
                    at,
                    "bind a scoped lambda with let or use it in par_for, map or filter",
                )
            }
            Method(..) => return self.method(s, e),
            Unary(_, x) => self.expr(s, x, expected)?,
            Binary(op, x, y) => {
                let t = self.expr(s, x, None)?;
                self.expr(s, y, Some(&t))?;
                if matches!(op.as_str(), "==" | "!=") {
                    if let Ty::Named(concrete) = &t {
                        if let Some((unit, owner, params)) = self.origins.get(concrete).cloned() {
                            if let Some(&def) = self.defs[unit].get(format!("$eq_{owner}").as_str())
                            {
                                let name = self.request(unit, def, params, at, s.depth + 1)?;
                                let args = [x, y]
                                    .into_iter()
                                    .map(|a| Arg {
                                        value: std::mem::replace(a.as_mut(), Expr::new(at, Int(0))),
                                        exclusive: false,
                                        consumes: false,
                                    })
                                    .collect();
                                let call = Call(name, args);
                                e.kind = if op == "!=" {
                                    Unary("not".into(), Box::new(Expr::new(at, call)))
                                } else {
                                    call
                                };
                                return Ok(Ty::Bool);
                            }
                        }
                    }
                }
                if matches!(op.as_str(), "==" | "!=" | "<" | ">" | "<=" | ">=") {
                    if t.vector() {
                        Ty::Mask(t.width())
                    } else {
                        Ty::Bool
                    }
                } else {
                    t
                }
            }
            Index(base, idx) => {
                let t = self.expr(s, base, None)?;
                self.expr(s, idx, None)?;
                element(&t)
            }
            Slice(x, y, z) => {
                for v in [x, y, z] {
                    self.expr(s, v, None)?;
                }
                Ty::Str
            }
            Array(es) => {
                let mut item = match expected {
                    Some(Ty::Array(t)) => Some((**t).clone()),
                    _ => None,
                };
                for x in es {
                    let actual = self.expr(s, x, item.as_ref())?;
                    item.get_or_insert(actual);
                }
                Ty::Array(Box::new(item.unwrap_or(Ty::Void)))
            }
            Field(base, field, _) => {
                let path = match &base.kind {
                    Name(n) => Some(n.clone()),
                    Field(m, n, _) => match &m.kind {
                        Name(a) if self.units[s.unit].imports.contains_key(a) => {
                            Some(format!("{a}.{n}"))
                        }
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(path) = path {
                    if let Some((_, Def::Type(r))) = self.lookup(s.unit, &path, at, false)? {
                        if r.is_enum {
                            e.kind = Apply(path, vec![], Some(field.clone()), vec![]);
                            return self.resolve_call(s, e, expected);
                        }
                    }
                }
                let t = self.expr(s, base, None)?;
                self.fields(&t, s.depth)?
                    .and_then(|r| r.fields.into_iter().find(|(n, _)| n == field))
                    .map_or(Ty::Void, |(_, t)| t)
            }
            Call(..) | Apply(..) => return self.resolve_call(s, e, expected),
            Local(..) | Tag(..) => unreachable!(),
        })
    }

    pub(super) fn block(&mut self, s: &Scope, body: &mut Block) -> Res<()> {
        use Statement::*;
        let mark = self.locals.len();
        let start = self.local_fns.len();
        for mut stmt in std::mem::take(body) {
            if matches!(
                stmt.kind,
                Bind {
                    hint: None,
                    value: Expr {
                        kind: Kind::Lambda(_, _, None),
                        ..
                    },
                    ..
                }
            ) {
                self.closure(s, stmt, body)?;
                continue;
            }
            if matches!(&stmt.kind,Bind{name,..} if self.local_fns.iter().any(|f|&f.name==name)) {
                return err(stmt.at, "closure name is already in scope");
            }
            match &mut stmt.kind {
                Bind {
                    name, hint, value, ..
                } => {
                    if let Some(t) = hint {
                        self.ty(s, t, stmt.at, false)?;
                    }
                    let ty = self.expr(s, value, hint.as_ref())?;
                    self.locals.push((name.clone(), ty));
                }
                Assign(a, _, b) => {
                    let t = self.expr(s, a, None)?;
                    self.expr(s, b, Some(&t))?;
                }
                Yield(e) => {
                    let ty = self.expr(s, e, self.yielded.clone().as_ref())?;
                    self.yielded.get_or_insert(ty);
                }
                Eval(e) => {
                    if !matches!(&e.kind, Kind::Call(n,_) if n=="invariant" || n=="assert" && crate::contracts::collection(e))
                    {
                        self.expr(s, e, None)?;
                    }
                }
                Return(Some(e)) => {
                    self.expr(s, e, Some(&self.result.clone()))?;
                    // Expose a terminal reduction to the ordinary scan and
                    // streaming planners. Its hygienic locals cannot escape.
                    if let Kind::Region(steps) = &mut e.kind {
                        if matches!(steps.first(),Some(Stmt{kind:Bind{name,..},..}) if name.starts_with("$sum"))
                        {
                            let Some(Stmt {
                                kind: Yield(result),
                                ..
                            }) = steps.pop()
                            else {
                                unreachable!()
                            };
                            body.append(steps);
                            *e = result;
                        }
                    }
                }
                If(e, a, b) => {
                    self.expr(s, e, None)?;
                    self.block(s, a)?;
                    self.block(s, b)?;
                }
                Match(value, arms) => {
                    let ty = self.expr(s, value, None)?;
                    let r = self
                        .fields(&ty, s.depth)?
                        .filter(|r| r.is_enum)
                        .ok_or_else(|| Error(stmt.at, "match requires an enum value".into()))?;
                    stmt.kind =
                        Scope(self.patterns(s, stmt.at, value, &r, std::mem::take(arms))?);
                }
                While(e, b) => {
                    self.expr(s, e, None)?;
                    self.block(s, b)?;
                }
                For {
                    name,
                    source,
                    end,
                    body,
                    ..
                } => {
                    let t = self.expr(s, source, None)?;
                    let item = if let Some(e) = end {
                        self.expr(s, e, None)?;
                        Ty::Int
                    } else {
                        element(&t)
                    };
                    self.locals.push((name.clone(), item));
                    self.block(s, body)?;
                    self.locals.pop();
                }
                Arena(b) => self.block(s, b)?,
                _ => (),
            }
            body.push(stmt);
        }
        if let Some(c) = self.local_fns[start..].iter().find(|c| !c.used) {
            return err(c.at, "a scoped lambda must be called in its defining scope");
        }
        self.local_fns.truncate(start);
        self.locals.truncate(mark);
        Ok(())
    }
}

fn element(t: &Ty) -> Ty {
    if let Some(row) = t.column_row() {
        return Ty::Named(row.into());
    }
    match t {
        Ty::Vector(t) | Ty::Array(t) => (**t).clone(),
        Ty::Str => Ty::Int,
        _ => Ty::Void,
    }
}

fn vector_op(n: &str) -> bool {
    matches!(n, "pop" | "clear" | "insert" | "truncate" | "remove")
}
