//! Resolve names in the defining unit, even for templates called from elsewhere.
//! Each reachable (declaration, concrete types) gets one checked SDIR body.
//! The work list admits recursive calls without recursive compiler traversal.
use crate::syntax::*;
use std::collections::{HashMap, VecDeque};

pub struct Unit {
    // Bundled extensions are instantiated through normal references.
    // A standalone verification of a module checks every concrete body.
    pub deferred_from: usize,
    pub descriptor_api: bool,
    pub system: Option<&'static str>,
    pub numeric: Option<&'static str>,
    pub program: Program,
    pub imports: HashMap<String, usize>,
    pub map: bool,
    pub set: bool,
}
#[derive(Clone, Copy)]
enum Def<'a> {
    Type(&'a Record),
    Func(&'a Function),
}
impl<'a> Def<'a> {
    fn parts(self) -> (&'a str, &'a [String], bool, usize) {
        match self {
            Self::Type(r) => (&r.name, &r.generics, r.public, r.at),
            Self::Func(f) => (&f.name, &f.generics, f.public, f.at),
        }
    }
}
struct Scope {
    unit: usize,
    vars: HashMap<String, Ty>,
    depth: usize,
}
type Key = (usize, String, Vec<Ty>);
struct Builder<'a> {
    shapes: Vec<Record>,
    dispatch: Vec<Dispatch>,
    functions: Vec<Vec<Ty>>,
    objects: Vec<(usize, Trait)>,
    exclusive: Vec<String>,
    units: &'a [Unit],
    defs: Vec<HashMap<&'a str, Def<'a>>>,
    memo: HashMap<Key, String>,
    origins: HashMap<String, Key>,
    columns: std::collections::BTreeMap<String, usize>,
    locals: Vec<(String, Ty)>,
    yielded: Option<Ty>,
    local_fns: Vec<functional::Closure>,
    expansion_depth: usize,
    expansions: usize,
    closures: Vec<Function>,
    captures: Option<(usize, Vec<usize>)>,
    result: Ty,
    pending: VecDeque<(Scope, String, Def<'a>)>,
}
pub fn instantiate(units: &[Unit]) -> Res<Program> {
    let mut b = Builder {
        shapes: vec![],
        dispatch: vec![],
        functions: vec![],
        objects: vec![],
        exclusive: vec![],
        units,
        defs: vec![],
        memo: HashMap::new(),
        origins: HashMap::new(),
        columns: Default::default(),
        locals: Vec::new(),
        yielded: None,
        closures: vec![],
        local_fns: vec![],
        expansion_depth: 0,
        expansions: 0,
        captures: None,
        result: Ty::Void,
        pending: VecDeque::new(),
    };
    for (i, u) in units.iter().enumerate() {
        let mut names = HashMap::new();
        for def in u
            .program
            .types
            .iter()
            .map(Def::Type)
            .chain(u.program.functions.iter().map(Def::Func))
        {
            let (n, params, _, at) = def.parts();
            // std.set is also checked directly as a standalone proof root.
            let set_len = n == "len"
                && matches!(def, Def::Func(_))
                && (u.set
                    || (i == 0
                        && matches!(def,Def::Func(f) if f.params.len()==1 && matches!(&f.params[0].ty,Ty::Apply(t,_) if t=="Set"))));
            if names.insert(n, def).is_some()
                // Qualified net and prop functions cannot displace
                // the unqualified file descriptor builtins or scalar types.
                || (crate::check::reserved(n) && !set_len
                    && !((i > 0 || u.descriptor_api) && i + 1 < units.len() && matches!(def, Def::Func(_))
                        && matches!(n, "write" | "close" | "bool" | "bytes")))
                || matches!(n, "Vec" | "SoA")
                || (i + 1 != units.len() && matches!(n, "Option" | "Result"))
                || (n == "Map" && !u.map)
                || (n == "main" && !params.is_empty())
            {
                return err(at, format!("duplicate or reserved declaration '{n}'"));
            }
            if params.is_empty() && at < u.deferred_from {
                b.request(i, def, vec![], at, 0)?;
            }
        }
        b.defs.push(names);
    }
    // Check the surface of generic APIs even when this executable does
    // not instantiate them. Never request concrete bodies during this pass.
    for (unit, u) in units.iter().enumerate() {
        for tr in &u.program.traits {
            for method in &tr.methods {
                let mut vars = method.generics.clone();
                vars.push("Self".into());
                for t in method
                    .params
                    .iter()
                    .skip(1)
                    .map(|p| &p.ty)
                    .chain([&method.ret])
                {
                    b.interface(unit, &vars, t, method.at, tr.public)?;
                }
            }
        }
        for f in &u.program.functions {
            if f.public && !f.generics.is_empty() {
                for t in f.params.iter().map(|p| &p.ty).chain([&f.ret]) {
                    b.interface(unit, &f.generics, t, f.at, true)?;
                }
            }
        }
        for r in &u.program.types {
            if r.public && !r.generics.is_empty() {
                for (_, t) in &r.fields {
                    b.interface(unit, &r.generics, t, r.at, true)?
                }
            }
        }
    }
    let mut out = Program {
        foreign: vec![],
        impls: vec![],
        dispatch: vec![],
        traits: vec![],
        types: vec![],
        functions: vec![],
    };
    while let Some((mut scope, name, def)) = b.pending.pop_front() {
        match def {
            Def::Type(r) => {
                let mut r = r.clone();
                r.name = name;
                for (_, t) in &mut r.fields {
                    b.ty(&scope, t, r.at, r.public)?;
                }
                out.types.push(r)
            }
            Def::Func(f) => {
                let mut f = f.clone();
                f.map_impl = units[scope.unit].map;
                if !f.generics.is_empty() {
                    b.specialize_derive(&mut scope, &mut f)?;
                }
                f.name = name;
                if f.foreign.is_some() {
                    out.foreign.push(f);
                    continue;
                }
                for p in &mut f.params {
                    b.ty(&scope, &mut p.ty, f.at, f.public)?;
                }
                b.ty(&scope, &mut f.ret, f.at, f.public)?;
                b.locals = f
                    .params
                    .iter()
                    .map(|p| (p.name.clone(), p.ty.clone()))
                    .collect();
                b.exclusive = f
                    .params
                    .iter()
                    .filter(|p| p.exclusive)
                    .map(|p| p.name.clone())
                    .collect();
                b.result = f.ret.clone();
                let start = b.closures.len();
                // Resolve inherited body names in the trait's defining
                // module. The already resolved receiver stays concrete.
                if let Some((at, bound)) = &f.implements {
                    let tr = traits::declaration(units, scope.unit, bound, *at)?;
                    if tr.methods.iter().any(|m| m.at == f.at) {
                        if let Ty::Apply(_, args) = bound {
                            for (var, mut ty) in tr.generics.iter().zip(args.clone()) {
                                b.ty(&scope, &mut ty, *at, false)?;
                                scope.vars.insert(var.clone(), ty);
                            }
                        }
                        scope.vars.insert("Self".into(), f.params[0].ty.clone());
                        scope.unit = units
                            .iter()
                            .position(|u| u.program.traits.iter().any(|r| r.at == tr.at))
                            .unwrap();
                    }
                }
                b.block(&scope, &mut f.body)?;
                for worker in &mut b.closures[start..] {
                    worker.verified = f.verified;
                    worker.effects.checked = f.effects.checked;
                }
                out.functions.push(f)
            }
        }
    }
    out.functions.extend(b.closures);
    out.types.extend(b.shapes);
    out.dispatch = b.dispatch;
    // Materialize one vector per field after resolving the record graph.
    // Scalar columns need neither per-element drop glue nor aliasing views.
    for (row, at) in b.columns {
        let r = out.types.iter().find(|r| r.name == row).unwrap();
        if r.is_enum
            || !r.invariants.is_empty()
            || !r.fields.iter().all(|(_, t)| crate::ssa::scalar(t))
        {
            return err(at, "SoA requires a struct of numeric or bool fields");
        }
        out.types.push(Record {
            invariants: vec![],
            name: format!("$soa${row}"),
            at,
            public: false,
            generics: vec![],
            is_enum: false,
            fields: r
                .fields
                .iter()
                .map(|(n, t)| (n.clone(), Ty::Vector(Box::new(t.clone()))))
                .collect(),
        });
    }
    Ok(out)
}
impl<'a> Builder<'a> {
    fn interface(&self, unit: usize, vars: &[String], t: &Ty, at: usize, public: bool) -> Res<()> {
        let (name, arity) = match t {
            Ty::Named(n) if vars.contains(n) => return Ok(()),
            Ty::Named(n) => (n, 0),
            Ty::Array(t) => return self.interface(unit, vars, t, at, public),
            Ty::Apply(n, args) if n == "$dyn" => {
                let tr = traits::declaration(self.units, unit, &args[0], at)?;
                if public && !tr.public {
                    return err(at, "private trait in public signature");
                }
                return Ok(());
            }
            Ty::Apply(n, args) if n == "$fn" => {
                for t in args {
                    self.interface(unit, vars, t, at, public)?
                }
                return Ok(());
            }
            Ty::Apply(n, args) => {
                for t in args {
                    self.interface(unit, vars, t, at, public)?
                }
                (n, args.len())
            }
            _ => return Ok(()),
        };
        let count = if matches!(name.as_str(), "Vec" | "SoA") {
            1
        } else {
            let Some((_, Def::Type(r))) = self.lookup(unit, name, at, public)? else {
                return err(at, format!("unknown type '{name}'"));
            };
            r.generics.len()
        };
        if arity != count {
            return err(at, format!("'{name}' expects {count} type arguments"));
        }
        Ok(())
    }
    fn request(
        &mut self,
        unit: usize,
        def: Def<'a>,
        args: Vec<Ty>,
        at: usize,
        depth: usize,
    ) -> Res<String> {
        let (n, params, _, _) = def.parts();
        if args.len() != params.len() {
            return err(at, format!("'{n}' expects {} type arguments", params.len()));
        }
        if self.units[unit].map && n == "Map" && !args[0].integer() && args[0] != Ty::Str {
            return err(at, "Map keys must be integers or strings");
        }
        if let Def::Func(f) = def {
            self.enforce(unit, f, &args, at, depth)?;
        }
        let key = (unit, n.to_string(), args);
        if let Some(name) = self.memo.get(&key) {
            return Ok(name.clone());
        }
        if depth > 48 || self.memo.len() >= 16384 {
            return err(at, "specialization limit exceeded");
        }
        let mut name = if unit == 0 || unit + 1 == self.units.len() {
            n.to_string()
        } else if self.units[unit].map {
            format!("map${n}")
        } else if self.units[unit].set {
            format!("set${n}")
        } else {
            format!("m{unit}${n}")
        };
        if self.units[unit].descriptor_api {
            name = format!("m{unit}${n}")
        }
        if let Some(sys) = self.units[unit].system {
            name = format!("${sys}${n}")
        }
        if matches!(def,Def::Func(f) if f.foreign.is_some()) {
            name = format!("$extern${n}")
        }
        if unit + 1 == self.units.len() && n == "Box" {
            name = "$box".into();
        }
        if !params.is_empty() {
            name += &format!("${}", self.memo.len())
        }
        let vars = params.iter().cloned().zip(key.2.iter().cloned()).collect();
        if matches!(def, Def::Type(_)) {
            self.origins.insert(name.clone(), key.clone());
        }
        self.memo.insert(key, name.clone());
        self.pending
            .push_back((Scope { unit, vars, depth }, name.clone(), def));
        Ok(name)
    }
    fn lookup(
        &self,
        current: usize,
        path: &str,
        at: usize,
        interface: bool,
    ) -> Res<Option<(usize, Def<'a>)>> {
        let core = self.units.len() - 1;
        let (unit, n) = if let Some((alias, n)) = path.split_once('.') {
            let Some(&unit) = self.units[current].imports.get(alias) else {
                return err(at, format!("unknown module '{alias}'"));
            };
            (unit, n)
        } else if path == "Set"
            && !self.defs[current].contains_key(path)
            && self.units[current]
                .imports
                .get("set")
                .is_some_and(|u| self.units[*u].set)
        {
            (self.units[current].imports["set"], path)
        } else if path == "Map" && !self.units[current].map {
            let Some(&unit) = self.units[current]
                .imports
                .get("map")
                .filter(|&&u| self.units[u].map)
            else {
                return err(at, "Map requires import std.map");
            };
            (unit, path)
        } else if self.defs[current].contains_key(path) {
            (current, path)
        } else {
            (core, path)
        };
        let Some(&def) = self.defs[unit].get(n) else {
            if path.contains('.') {
                return err(at, format!("unknown export '{path}'"));
            }
            return Ok(None);
        };
        if !def.parts().2 && (unit != current || interface) {
            return err(at, format!("private declaration '{path}'"));
        }
        Ok(Some((unit, def)))
    }
    fn ty(&mut self, s: &Scope, t: &mut Ty, at: usize, interface: bool) -> Res<()> {
        let (n, args) = match t {
            Ty::Named(n) if s.vars.contains_key(n) => {
                *t = s.vars[n].clone();
                return Ok(());
            }
            Ty::Named(n) => (n, vec![]),
            Ty::Array(inner) => {
                self.ty(s, inner, at, interface)?;
                if crate::check::is_view(inner) {
                    return err(at, "dyn is a borrowed parameter type");
                }
                if matches!(**inner, Ty::Array(_)) {
                    return err(at, "nested scoped buffers are unsupported");
                }
                return Ok(());
            }
            Ty::Apply(n, ts) if n == "$fn" => {
                for arg in ts.iter_mut() {
                    self.ty(s, arg, at, interface)?;
                }
                *t = self.function_type(ts.clone(), at)?;
                return Ok(());
            }
            Ty::Apply(n, ts) if n == "$dyn" => {
                *t = self.object_type(s, &ts[0], at, false, interface)?;
                return Ok(());
            }
            Ty::Apply(n, ts)
                if n == "Box" && matches!(ts.as_slice(),[Ty::Apply(d,_)] if d=="$dyn") =>
            {
                let Ty::Apply(_, a) = &ts[0] else {
                    unreachable!()
                };
                *t = self.object_type(s, &a[0], at, true, interface)?;
                return Ok(());
            }
            Ty::Apply(n, ts) => {
                self.arguments(s, ts, at, interface)?;
                (n, std::mem::take(ts))
            }
            _ => return Ok(()),
        };
        if n == "SoA" {
            *t = self.soa(&args, at)?;
            return Ok(());
        }
        if n == "Vec" {
            if args.len() != 1 {
                return err(at, "Vec expects one type argument");
            }
            *t = Ty::Vector(Box::new(args.into_iter().next().unwrap()));
            return Ok(());
        }
        let Some((unit, def @ Def::Type(_))) = self.lookup(s.unit, n, at, interface)? else {
            return err(at, format!("unknown type '{n}'"));
        };
        *t = Ty::Named(self.request(unit, def, args, at, s.depth + 1)?);
        Ok(())
    }
    fn soa(&mut self, ts: &[Ty], at: usize) -> Res<Ty> {
        if let [Ty::Named(row)] = ts {
            if self.origins.contains_key(row) {
                self.columns.entry(row.clone()).or_insert(at);
                return Ok(Ty::Named(format!("$soa${row}")));
            }
        }
        err(at, "SoA expects one struct type argument")
    }

    fn arguments(&mut self, s: &Scope, ts: &mut [Ty], at: usize, interface: bool) -> Res<()> {
        for t in ts {
            self.ty(s, t, at, interface)?;
            if matches!(t, Ty::Void | Ty::Array(_)) || crate::check::is_view(t) {
                return err(at, "expected a storable type argument");
            }
        }
        Ok(())
    }
}

mod derive;
mod dispatch;
mod functional;
mod infer;
mod patterns;
mod scoped;

mod traits;
pub use traits::validate;
