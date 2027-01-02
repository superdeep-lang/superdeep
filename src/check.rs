//! Names become function-local slot numbers. Each expression gets one static type.
//! A mutable buffer has exactly one owner. Only parameter passing can borrow it.
use crate::syntax::*;
use std::collections::{HashMap, HashSet};

#[derive(Clone)]
struct Signature {
    args: Vec<(Ty, bool, bool)>,
    result: Ty,
}
pub type Types<'a> = HashMap<String, &'a Record>;

const BUILTINS: &[&str] = &[
    "invariant",
    "int",
    "i64",
    "u8",
    "u16",
    "u32",
    "u64",
    "i32",
    "f32",
    "float",
    "f64",
    "str",
    "bytes",
    "bool",
    "void",
    "flush",
    "print",
    "to_str",
    "println",
    "len",
    "sqrt",
    "assert",
    "arg",
    "arg_count",
    "open_read",
    "close",
    "read_all",
    "write",
    "buffer",
    "fail",
    "move",
    "extend_bytes",
    "byte_string",
    "push",
    "reserve",
    "resize",
    "replace_at",
    "copy_match",
    "crc32_slice",
    "sorted",
    "preserved",
    "read_chunk",
    "file_size",
    "read_at",
    "par_for",
    "serve_on",
    "os_listen_shared",
    "worker_count",
    "hash",
    "compare",
    "find_from",
    "find_byte",
    "find_ranges",
    "find_pairs",
    "load_le64",
    "os_crypto",
    "os_ct_eq",
    "os_transport",
    "os_mmap",
    "os_platform",
    "qa_arg",
    "qa_next",
    "qa_record",
    "os_run_service",
    "os_run_clean",
    "os_run",
    "os_store",
    "os_store_sync",
    "os_sync",
    "os_stat",
    "os_mkdir",
    "os_remove",
    "os_rename",
    "os_entries",
    "os_getenv",
    "os_cwd",
    "os_clock",
    "os_sleep",
    "os_async_read",
    "os_async_write",
    "os_async_sleep",
    "os_async_accept",
    "os_async_wait_read",
    "os_async_wait_write",
    "os_async_connect",
    "async_join",
    "cancel_children",
    "os_exit",
    "os_socket",
    "os_port",
    "os_accept",
    "os_send",
    "os_close",
    "try_float",
    "$try",
];

pub fn reserved(n: &str) -> bool {
    crate::numeric::VECTORS.contains(&n)
        || matches!(Ty::named(n), Ty::Pointer(_) | Ty::Mask(_))
        || n.starts_with("$br")
        || BUILTINS.contains(&n)
        || n.strip_prefix("is_")
            .or_else(|| n.strip_prefix("as_"))
            .is_some_and(|case| case.starts_with(char::is_uppercase))
}
pub fn is_view(t: &Ty) -> bool {
    matches!(t,Ty::Named(n) if n.starts_with("$view$"))
}
pub fn erased(t: &Ty) -> bool {
    matches!(t,Ty::Named(n) if n.starts_with("$dyn$") || n.starts_with("$fn$"))
}
pub fn is_box(t: &Ty) -> bool {
    matches!(t,Ty::Named(n) if n.starts_with("$box$"))
}
pub fn handle(t: &Ty) -> bool {
    matches!(t,Ty::Named(n) if n.starts_with("$syssync$") || n.starts_with("$systhread$") || n=="$systty$Raw" || n.starts_with("$sysgpu$"))
}
fn transferable(types: &Types, t: &Ty, seen: &mut HashSet<String>) -> bool {
    if handle(t) {
        return !unique(types, t);
    }
    if is_view(t) || erased(t) {
        return false;
    }
    match t {
        Ty::Pointer(_) | Ty::Array(_) | Ty::Void => false,
        Ty::Vector(inner) => transferable(types, inner, seen),
        Ty::Named(n) if seen.insert(n.clone()) => types[n]
            .fields
            .iter()
            .all(|(_, f)| *f == Ty::Void || transferable(types, f, seen)),
        _ => true,
    }
}
pub fn unique(types: &Types, t: &Ty) -> bool {
    if let Ty::Named(n) = t {
        if n.starts_with("$systhread$JoinHandle$")
            || n.starts_with("$syssync$Guard$")
            || n == "$systty$Raw"
            || n.starts_with("$sysgpu$")
        {
            return true;
        }
    }
    match t {
        Ty::Vector(_) => true,
        _ if is_box(t) || erased(t) || is_view(t) => true,
        Ty::Named(n) => types[n].fields.iter().any(|(_, f)| unique(types, f)),
        _ => false,
    }
}
impl Record {
    pub fn unit_enum(&self) -> bool {
        self.is_enum && self.fields.iter().all(|(_, t)| *t == Ty::Void)
    }
    pub fn option(&self) -> bool {
        self.name.starts_with("Option$")
    }
    pub fn result(&self) -> bool {
        self.name.starts_with("Result$")
    }
    pub fn niche(&self) -> bool {
        self.option() && matches!(self.fields[1].1, Ty::Str | Ty::Vector(_))
    }
}
fn same(at: usize, want: &Ty, got: &Ty) -> Res<()> {
    if want != got {
        return err(at, format!("expected {want}, found {got}"));
    }
    Ok(())
}
fn valid(at: usize, t: &Ty, types: &Types) -> Res<()> {
    match t {
        Ty::Named(n) if !types.contains_key(n) => return err(at, format!("unknown type '{n}'")),
        Ty::Void => return err(at, "void is only valid as a function result"),
        Ty::Array(item) | Ty::Vector(item) => valid(at, item, types)?,
        _ => (),
    }
    Ok(())
}

fn visit(
    r: &Record,
    types: &Types,
    seen: &mut HashSet<String>,
    stack: &mut HashSet<String>,
) -> Res<()> {
    if seen.contains(&r.name) {
        return Ok(());
    }
    if !stack.insert(r.name.clone()) {
        return err(r.at, "recursive struct would have infinite size");
    }
    if r.fields.is_empty() {
        return err(r.at, "empty record or enum");
    }
    let mut fields = HashSet::new();
    for (field, t) in &r.fields {
        if !fields.insert(field) {
            return err(r.at, format!("duplicate field or variant '{field}'"));
        }
        if r.is_enum && *t == Ty::Void {
            continue;
        }
        if is_view(t) {
            return err(
                r.at,
                "dyn is a borrowed parameter type, use Box[dyn Trait] for storage",
            );
        }
        valid(r.at, t, types)?;
        // Only inline edges contribute to the size of this record. The
        // outer loop visits every concrete type, including indirect targets.
        if let Ty::Named(n) = t {
            if !r.name.starts_with("$box$") {
                visit(types[n], types, seen, stack)?;
            }
        }
        if matches!(t, Ty::Array(_)) {
            return err(r.at, "a buffer cannot be stored in a struct");
        }
    }
    stack.remove(&r.name);
    seen.insert(r.name.clone());
    Ok(())
}

pub fn check(p: &mut Program, testing: bool) -> Res<crate::sdir::Checked> {
    check_with(p, testing, &mut Default::default())
}
pub fn check_with(
    p: &mut Program,
    testing: bool,
    plan: &mut crate::incremental::Plan,
) -> Res<crate::sdir::Checked> {
    plan.bind(p);
    let mut types = Types::new();
    let mut sigs = HashMap::new();
    for r in &p.types {
        if BUILTINS.contains(&r.name.as_str()) || types.insert(r.name.clone(), r).is_some() {
            return err(r.at, format!("duplicate or reserved type '{}'", r.name));
        }
    }
    let mut seen = HashSet::new();
    for r in &p.types {
        visit(r, &types, &mut seen, &mut HashSet::new())?;
        if r.is_enum {
            for (case, t) in &r.fields {
                sigs.insert(
                    format!("{}.{case}", r.name),
                    Signature {
                        args: if *t == Ty::Void {
                            vec![]
                        } else {
                            vec![(t.clone(), false, true)]
                        },
                        result: Ty::Named(r.name.clone()),
                    },
                );
            }
        } else {
            sigs.insert(
                r.name.clone(),
                Signature {
                    args: r
                        .fields
                        .iter()
                        .map(|(_, t)| (t.clone(), false, true))
                        .collect(),
                    result: Ty::Named(r.name.clone()),
                },
            );
        }
    }
    p.functions.extend(
        p.types
            .iter()
            .filter(|r| !r.invariants.is_empty())
            .map(crate::contracts::constructor),
    );
    // Collect all signatures before bodies, so recursion and forward references work.
    for f in p.functions.iter().chain(&p.foreign) {
        if BUILTINS.contains(&f.name.as_str())
            || sigs.contains_key(&f.name)
            || types.contains_key(&f.name)
        {
            return err(f.at, format!("duplicate or reserved function '{}'", f.name));
        }
        if f.name == "main" && (!f.params.is_empty() || !matches!(f.ret, Ty::Void | Ty::Int)) {
            return err(f.at, "main takes no parameters and returns int or void");
        }
        if is_view(&f.ret) {
            return err(f.at, "cannot return borrowed dyn value");
        }
        if f.ret != Ty::Void {
            valid(f.at, &f.ret, &types)?
        }
        if matches!(f.ret, Ty::Array(_)) {
            return err(f.at, "a scoped buffer cannot escape its function");
        }
        for arg in &f.params {
            if is_view(&arg.ty) && (arg.exclusive || arg.consumes) {
                return err(f.at, "dyn is a read-only borrow");
            }
            if arg.consumes && matches!(arg.ty, Ty::Array(_)) {
                return err(f.at, "a scoped buffer cannot be consumed");
            }
            valid(f.at, &arg.ty, &types)?;
            if f.effects.asynchronous
                && (arg.exclusive
                    || matches!(arg.ty, Ty::Array(_))
                    || unique(&types, &arg.ty) && !arg.consumes)
            {
                return err(f.at, "async parameters cannot borrow buffers, views or inout references across suspension. Use an owned value or a move parameter");
            }
        }
        sigs.insert(
            f.name.clone(),
            Signature {
                args: f
                    .params
                    .iter()
                    .map(|a| (a.ty.clone(), a.exclusive, a.consumes))
                    .collect(),
                result: f.ret.clone(),
            },
        );
    }
    for d in &p.dispatch {
        sigs.insert(
            d.name.clone(),
            Signature {
                args: d
                    .params
                    .iter()
                    .map(|a| (a.ty.clone(), a.exclusive, a.consumes))
                    .collect(),
                result: d.ret.clone(),
            },
        );
    }
    if !testing && (!sigs.contains_key("main") || types.contains_key("main")) {
        return err(0, "program needs fn main()");
    }
    let tasks: HashSet<String> = p
        .functions
        .iter()
        .filter(|f| f.effects.asynchronous)
        .map(|f| f.name.clone())
        .collect();
    let mut instances = crate::sdir::Instances::default();
    for f in &mut p.functions {
        if let Some((values, block, names)) =
            plan.restore(f, instances.values.len(), instances.bodies.len())
        {
            instances.values.extend(values);
            instances
                .bodies
                .push((block, instances.values.len(), names));
            f.body.clear();
            continue;
        }
        crate::contracts::expand(f, unique(&types, &f.ret))?;
        instances.begin(f);
        let mut c = Checker {
            ir: &mut instances,
            types: &types,
            sigs: &sigs,
            tasks: &tasks,
            asynchronous: f.effects.asynchronous,
            ret: &f.ret,
            scope: vec![],
            locals: vec![],
            loops: 0,
            iterating: vec![],
            system: f.name.starts_with("$sys"),
            in_map: f.map_impl,
            floor: f.params.len(),
            params: &f.params,
            moved: HashSet::new(),
            try_at: None,
            yielded: None,
            post: !f.ensures.is_empty(),
            in_spec: false,
        };
        for arg in &f.params {
            c.bind(f.at, &arg.name, arg.ty.clone(), arg.exclusive)?;
        }
        let stopped = c.block(&mut f.body)?;
        if !stopped && !f.ensures.is_empty() && f.ret == Ty::Void {
            for (i, (_, _, name)) in c
                .locals
                .iter()
                .enumerate()
                .skip(f.params.len())
                .take_while(|(_, (_, _, n))| n.starts_with("$old"))
            {
                c.scope.push((name.clone(), i));
            }
            let mut guards = crate::contracts::guards("$ensures", &f.ensures);
            c.block(&mut guards)?;
            f.body.extend(guards);
        }
        if !stopped && f.ret != Ty::Void {
            return err(
                f.at,
                format!("'{}' must return {} on every path", f.name, f.ret),
            );
        }
        let names = c.locals.into_iter().map(|(_, _, n)| n).collect();
        instances.finish(f, names);
        f.body = vec![];
    }
    plan.finish_restore();
    Ok(instances.checked())
}

struct Checker<'a> {
    ir: &'a mut crate::sdir::Instances,
    types: &'a Types<'a>,
    sigs: &'a HashMap<String, Signature>,
    tasks: &'a HashSet<String>,
    asynchronous: bool,
    ret: &'a Ty,
    scope: Vec<(String, usize)>,
    locals: Vec<(Ty, bool, String)>,
    loops: usize,
    iterating: Vec<usize>,
    system: bool,
    in_map: bool,
    floor: usize,
    params: &'a [Param],
    moved: HashSet<usize>,
    try_at: Option<usize>,
    yielded: Option<Ty>,
    post: bool,
    in_spec: bool,
}
impl Checker<'_> {
    fn bind(&mut self, at: usize, name: &str, t: Ty, mutable: bool) -> Res<usize> {
        if self.scope.iter().any(|(n, _)| n == name) || self.types.contains_key(name) {
            return err(at, format!("name '{name}' already in scope"));
        }
        let id = self.locals.len();
        self.scope.push((name.into(), id));
        self.locals.push((
            t,
            mutable,
            if name.starts_with("$old") {
                name.into()
            } else {
                name.trim_start_matches('$').into()
            },
        ));
        Ok(id)
    }
    fn consume(&self, e: &Expr) -> Res<()> {
        if unique(self.types, &e.ty) && !matches!(e.kind, Kind::Call(..) | Kind::Region(_)) {
            return err(e.at, "cannot copy a unique value, use move(local)");
        }
        Ok(())
    }
    fn writable(&self, e: &Expr) -> Res<()> {
        match &e.kind {
            Kind::Local(id) if self.iterating.contains(id) => {
                err(e.at, "cannot mutate a vector during iteration")
            }
            Kind::Local(id) if self.locals[*id].1 => Ok(()),
            Kind::Local(_) => err(e.at, "cannot mutate an immutable binding"),
            Kind::Index(base, _) if matches!(base.ty, Ty::Array(_) | Ty::Vector(_)) => {
                self.writable(base)
            }
            Kind::Field(base, _, _) => {
                if matches!(&base.ty,Ty::Named(n) if !self.types[n].invariants.is_empty()) {
                    return err(e.at, "replace the entire struct to preserve its invariant");
                }
                self.writable(base)
            }
            _ => err(e.at, "expected writable variable, field or buffer element"),
        }
    }
    fn expect(&mut self, e: &mut Expr, t: &Ty) -> Res<()> {
        self.expr(e)?;
        same(e.at, t, &e.ty)
    }
    fn expr(&mut self, e: &mut Expr) -> Res<()> {
        self.infer(e)?;
        self.ir.bind(e);
        Ok(())
    }
    fn infer(&mut self, e: &mut Expr) -> Res<()> {
        use Kind::*;
        let at = e.at;
        if self.in_spec {
            crate::contracts::normalize_order(e, |name| {
                self.scope.iter().find(|(n, _)| n == name).is_some_and(|(_, i)|
                    matches!(&self.locals[*i].0, Ty::Array(t) | Ty::Vector(t) if t.integer()))
            })?;
        }
        if let Unary(op, x) = &mut e.kind {
            if matches!(op.as_str(), "await" | "spawn") {
                if !self.asynchronous || self.in_spec {
                    return err(at, "await and spawn require an async fn outside a contract");
                }
                if !matches!(x.kind, Call(..)) {
                    return err(at, "expected a direct async call");
                }
                e.mode = if op == "spawn" {
                    CallMode::Spawn
                } else {
                    CallMode::Await
                };
                e.ty = x.ty.clone();
                e.kind = std::mem::replace(&mut x.kind, Int(0));
            }
        }
        let t = match &mut e.kind {
            Int(_) => Ty::Int,
            Float(_) => Ty::Float,
            Bool(_) => Ty::Bool,
            Str(_) => Ty::Str,
            Name(n) => {
                let Some((_, id)) = self.scope.iter().find(|(v, _)| v == n) else {
                    return err(at, format!("unknown variable '{n}'"));
                };
                if self.moved.contains(id) {
                    return err(at, format!("use of moved value '{n}'"));
                }
                e.kind = Local(*id);
                self.locals[*id].0.clone()
            }
            Region(body) => {
                let prev = self.yielded.replace(e.ty.clone());
                self.block(body)?;
                self.yielded = prev;
                return Ok(());
            }
            Method(..) | Lambda(..) => unreachable!("unresolved call"),
            Unary(op, x) => {
                self.expr(x)?;
                match (op.as_str(), &x.ty) {
                    ("-", t) if t.vector() && (t.lane().signed() || t.lane().float()) => t.clone(),
                    ("~", t) if t.vector() && t.lane().integer() => t.clone(),
                    ("-", t) if t.signed() || t.float() => t.clone(),
                    ("~", t) if t.integer() => t.clone(),
                    ("!" | "not", Ty::Bool) => x.ty.clone(),
                    _ => return err(at, format!("operator '{op}' does not accept {}", x.ty)),
                }
            }
            Binary(op, a, b) => {
                self.expr(a)?;
                self.expr(b)?;
                if a.ty.vector() {
                    e.ty = crate::numeric::binary(at, op, &a.ty, &b.ty)?;
                    return Ok(());
                }
                same(b.at, &a.ty, &b.ty)?;
                let tag = matches!(&a.ty,Ty::Named(n) if self.types[n].unit_enum());
                match (op.as_str(), &a.ty) {
                    ("and" | "or" | "&&" | "||", Ty::Bool) => Ty::Bool,
                    ("==" | "!=", t)
                        if tag || t.integer() || t.float() || matches!(t, Ty::Bool | Ty::Str) =>
                    {
                        Ty::Bool
                    }
                    ("<" | "<=" | ">" | ">=", t) if t.integer() || t.float() => Ty::Bool,
                    ("+" | "-" | "*" | "/", t) if t.integer() || t.float() => t.clone(),
                    ("%" | "&" | "|" | "^" | "<<" | ">>", t) if t.integer() => t.clone(),
                    ("+", Ty::Str) => Ty::Str,
                    _ => return err(at, format!("operator '{op}' does not accept {}", a.ty)),
                }
            }
            Field(base, field, index) => {
                self.expr(base)?;
                let Ty::Named(n) = &base.ty else {
                    return err(at, "field access requires a struct");
                };
                let r = self.types[n];
                if !self.system && field == "raw" && handle(&base.ty) {
                    return err(at, "native handle storage is private");
                }
                if !self.in_map && n.starts_with("map$Map$") {
                    return err(at, "Map storage is private");
                }
                if r.is_enum {
                    return err(at, "an enum value has no fields");
                }
                let Some(i) = r.fields.iter().position(|(f, _)| f == field) else {
                    return err(at, format!("no field '{field}' in {n}"));
                };
                if unique(self.types, &r.fields[i].1)
                    && matches!(base.kind, Call(..) | Region(_))
                    && !matches!(&base.kind,Call(n,_) if n.starts_with("$br"))
                {
                    return err(at, "bind the unique parent before borrowing its field");
                }
                *index = i;
                r.fields[i].1.clone()
            }
            Index(base, i) => {
                self.expr(base)?;
                self.expect(i, &Ty::Int)?;
                match &base.ty {
                    Ty::Str => Ty::Int,
                    ty if ty.column_row().is_some() => {
                        if matches!(base.kind, Call(..) | Region(_)) || mutates(i, place_root(base))
                        {
                            return err(at, "expected a stable SoA owner during indexing");
                        }
                        Ty::Named(ty.column_row().unwrap().into())
                    }
                    Ty::Vector(item) => {
                        if matches!(base.kind, Call(..) | Region(_))
                            && !matches!(&base.kind,Call(n,_) if n.starts_with("$br"))
                        {
                            return err(at, "bind the vector before indexing");
                        }
                        if mutates(i, place_root(base)) {
                            return err(at, "index expression overlaps its vector");
                        }
                        (**item).clone()
                    }
                    Ty::Array(item) => (**item).clone(),
                    _ => return err(at, "indexing requires a string or buffer"),
                }
            }
            Slice(s, a, b) => {
                self.expect(s, &Ty::Str)?;
                self.expect(a, &Ty::Int)?;
                self.expect(b, &Ty::Int)?;
                Ty::Str
            }
            Call(n, _) if matches!(n.as_str(), "$vec" | "$columns") => e.ty.clone(),
            Call(n, _) if n == "invariant" => return err(at, "invariant must start a loop body"),
            Call(n, args) if n != "buffer" => {
                if matches!(n.as_str(), "async_join" | "cancel_children") {
                    if !self.asynchronous || self.in_spec || e.mode != CallMode::Sync {
                        return err(at, "task scope operations require an async fn");
                    }
                    e.mode = CallMode::Await;
                }
                let intrinsic = matches!(
                    n.as_str(),
                    "os_async_sleep"
                        | "os_async_accept"
                        | "os_async_wait_read"
                        | "os_async_wait_write"
                        | "os_async_connect"
                        | "os_async_read"
                        | "os_async_write"
                        | "async_join"
                        | "cancel_children"
                );
                let task = self.tasks.contains(n);
                if (task || intrinsic) && e.mode == CallMode::Sync {
                    return err(at, "async call requires await or spawn in an async fn");
                }
                if e.mode != CallMode::Sync && !task && !intrinsic {
                    return err(at, "await or spawn expects an async fn");
                }
                if e.mode == CallMode::Spawn && (!task || self.sigs[n].result != Ty::Void) {
                    return err(at, "spawn requires an async fn returning void");
                }
                if let Some(raw) = n.strip_prefix("$construct$") {
                    *n = raw.into();
                } else if self.types.get(n).is_some_and(|r| !r.invariants.is_empty()) {
                    *n = format!("$make${n}");
                }
                let t = self.call(at, n, args)?;
                if n == "$vec_pop" || n == "$pull" {
                    return Ok(());
                }
                if matches!(
                    n.as_str(),
                    "os_mmap"
                        | "os_entries"
                        | "os_getenv"
                        | "os_cwd"
                        | "read_chunk"
                        | "os_async_read"
                        | "read_at"
                        | "try_float"
                ) {
                    return Ok(());
                }
                if let Ty::Named(record) = &t {
                    let r = self.types[record];
                    if r.unit_enum() && n.contains('.') {
                        let case = n.split_once('.').unwrap().1;
                        e.kind = Tag(r.fields.iter().position(|(v, _)| v == case).unwrap());
                    }
                }
                t
            }
            Call(..) | Array(_) => return err(at, "bind a new buffer directly with let or var"),
            Apply(..) | Local(_) | Tag(_) => unreachable!(),
        };
        e.ty = t;
        Ok(())
    }

    fn call(&mut self, at: usize, name: &str, args: &mut [Arg]) -> Res<Ty> {
        use Ty::*;
        let parallel = name.starts_with("$par$");
        let outer = self.in_spec;
        if matches!(
            name,
            "$requires" | "$ensures" | "$invariant" | "$each" | "$spec_assert"
        ) {
            self.in_spec = true;
        } else if !outer && matches!(name, "$forall" | "$exists" | "$bound") {
            return err(at, "quantifiers are restricted to specifications");
        }
        for (position, arg) in args.iter_mut().enumerate() {
            self.expr(&mut arg.value)?;
            if arg.exclusive {
                if !whole_place(&arg.value) {
                    return err(arg.value.at, "inout requires a whole variable");
                }
                if !(parallel && position == 1) {
                    reject_column_rebind(&arg.value)?;
                }
                self.writable(&arg.value)?;
            }
        }
        self.in_spec = outer;
        if name == "$bound" {
            return Ok(Int);
        }
        if matches!(name, "$forall" | "$exists" | "$sorted" | "$preserved") {
            if name == "$sorted" || name == "$preserved" {
                if !matches!(&args[0].value.ty, Array(t)|Vector(t) if t.integer())
                    || !matches!(args[0].value.kind, Kind::Local(_))
                {
                    return err(at, "expected a named integer collection");
                }
            } else {
                same(at, &Int, &args[0].value.ty)?;
            }
            same(at, &Int, &args[1].value.ty)?;
            if name != "$preserved" {
                same(at, &Bool, &args[2].value.ty)?;
            }
            return Ok(Bool);
        }
        if matches!(
            name,
            "$requires" | "$ensures" | "$invariant" | "$each" | "$spec_assert"
        ) {
            same(at, &Bool, &args[0].value.ty)?;
            crate::contracts::pure(&args[0].value)?;
            return Ok(Void);
        }
        let ts: Vec<_> = args.iter().map(|a| a.value.ty.clone()).collect();
        for (i, arg) in args.iter().enumerate() {
            let borrowed = is_view(&arg.value.ty)
                || (unique(self.types, &arg.value.ty)
                    && !matches!(arg.value.kind, Kind::Call(..) | Kind::Region(_)));
            if arg.exclusive || borrowed {
                let id = place_root(&arg.value);
                if args.iter().enumerate().any(|(j, a)| {
                    i != j
                        && !(parallel && sibling_columns(&arg.value, &a.value))
                        && (if arg.exclusive {
                            uses(&a.value, id)
                        } else {
                            (a.exclusive && uses(&a.value, id)) || mutates(&a.value, id)
                        })
                }) {
                    return err(arg.value.at, "inout argument overlaps another argument");
                }
            }
        }
        if name.starts_with("$systhread$spawn$") {
            let Kind::Call(op, env) = &args[0].value.kind else {
                return err(at, "expected a move closure");
            };
            if !op.starts_with("$indirect$")
                || env
                    .iter()
                    .any(|a| !transferable(self.types, &a.value.ty, &mut HashSet::new()))
            {
                return err(at, "thread capture is not transferable");
            }
        }
        if name == "$pull" {
            return Ok(Void);
        }
        if name == "$cell" || name == "$start" {
            if name == "$cell" && !transferable(self.types, &ts[0], &mut HashSet::new()) {
                return err(at, "value is not transferable");
            }
            self.consume(&args[0].value)?;
            args[0].consumes = true;
            return Ok(Pointer(true));
        }
        if crate::numeric::builtin(name) {
            for (i, a) in args.iter().enumerate() {
                if a.exclusive != (i == 0 && name == "$simd$store") {
                    return err(at, "only SIMD store requires inout on the destination");
                }
            }
            return crate::numeric::resolve(name, &ts, at);
        }
        if let Some(worker) = name.strip_prefix("$serve$") {
            let sig = &self.sigs[worker];
            if self.asynchronous
                && !outer
                && self.tasks.contains(worker)
                && sig.result == Void
                && sig.args == [(Int, false, false), (Int, false, false)]
                && ts == [Int, Int, Int, Int]
                && args.iter().all(|a| !a.exclusive)
            {
                return Ok(Int);
            }
            return err(at, "serve_on needs an async caller, async fn worker(listener:int, context:int), listener, count, workers and context");
        }
        if let Some(worker) = name.strip_prefix("$par$") {
            let sig = &self.sigs[worker];
            if let [shared, Array(item) | Vector(item), extra @ ..] = ts.as_slice() {
                if !args[0].exclusive
                    && args[1].exclusive
                    && sig.result == Void
                    && sig.args.len() == ts.len() + 1
                    && sig.args[3..]
                        .iter()
                        .zip(extra)
                        .all(|((t, x, m), a)| !x && !m && t == a)
                    && sig.args[..3]
                        == [
                            (Int, false, false),
                            (shared.clone(), false, false),
                            ((**item).clone(), true, false),
                        ]
                {
                    return Ok(Void);
                }
            }
            return err(at,"expected par_for(worker, shared, inout items) with fn worker(index:int, shared:S, inout item:T)");
        }
        if name == "crc32_slice" {
            if let [Int, buf, Int, Int] = ts.as_slice() {
                if args.iter().all(|a| !a.exclusive)
                    && (*buf == Str || matches!(buf, Array(t)|Vector(t) if **t == U8))
                {
                    return Ok(Int);
                }
            }
            return err(
                at,
                "expected crc32_slice(seed, bytes_or_byte_buffer, first, end)",
            );
        }
        if name == "extend_bytes"
            && matches!(ts.as_slice(),[Vector(t),Str] if **t==U8)
            && args[0].exclusive
            && !args[1].exclusive
        {
            return Ok(Void);
        }
        if name == "copy_match" {
            if matches!(ts.as_slice(), [Array(item) | Vector(item), Int, Int, Int] if **item == U8)
                && args[0].exclusive
                && args[1..].iter().all(|a| !a.exclusive)
            {
                return Ok(Void);
            }
            return err(
                at,
                "expected copy_match(inout bytes_buffer, first, end, distance)",
            );
        }
        if name == "$unbox" {
            if let [Named(n)] = ts.as_slice() {
                if n.starts_with("$box$") && !args[0].exclusive {
                    self.consume(&args[0].value)?;
                    return Ok(self.types[n].fields[0].1.clone());
                }
            }
            return err(at, "expected unbox(move(box))");
        }
        if let Some(op) = name.strip_prefix("$vec_") {
            if let [Vector(item), tail @ ..] = ts.as_slice() {
                if args[0].exclusive && !args[1..].iter().any(|a| a.exclusive) {
                    match (op, tail) {
                        ("clear", []) | ("truncate", [Int]) => return Ok(Void),
                        ("remove", [Int]) => return Ok((**item).clone()),
                        ("pop", []) => return Ok(Void), // specialized Option in infer
                        ("insert", [Int, t]) => {
                            same(at, item, t)?;
                            self.consume(&args[2].value)?;
                            return Ok(Void);
                        }
                        _ => (),
                    }
                }
            }
            return err(at, format!("invalid {op} arguments, expected inout vector"));
        }
        if name == "replace_at" {
            if let [Vector(item), Int, value] = ts.as_slice() {
                same(at, item, value)?;
                if args[0].exclusive && !args[1].exclusive && !args[2].exclusive {
                    self.consume(&args[2].value)?;
                    return Ok(value.clone());
                }
            }
            return err(at, "expected replace_at(inout vector, index, value)");
        }
        if name == "resize" {
            if let [dest, Int] = ts.as_slice() {
                if args[0].exclusive
                    && !args[1].exclusive
                    && (matches!(dest, Vector(t) if crate::ssa::scalar(t))
                        || dest.column_row().is_some())
                {
                    return Ok(Void);
                }
            }
            return err(at, "expected resize(inout scalar_vector_or_table, length)");
        }
        if name == "reserve" {
            if let [dest, Int] = ts.as_slice() {
                if args[0].exclusive
                    && !args[1].exclusive
                    && (matches!(dest, Vector(_)) || dest.column_row().is_some())
                {
                    return Ok(Void);
                }
            }
            return err(at, "expected reserve(inout vector_or_table, capacity)");
        }
        if name == "push" {
            if let [table, Named(row)] = ts.as_slice() {
                if table.column_row() == Some(row.as_str())
                    && args[0].exclusive
                    && !args[1].exclusive
                {
                    return Ok(Void);
                }
            }
            if let [Vector(item), value] = ts.as_slice() {
                same(at, item, value)?;
                if args[0].exclusive && !args[1].exclusive {
                    self.consume(&args[1].value)?;
                    return Ok(Void);
                }
            }
            return err(at, "expected push(inout vector, value)");
        }
        if let Some(sig) = self.sigs.get(name) {
            if sig.args.len() != args.len() {
                return err(
                    at,
                    format!(
                        "'{name}' expects {} arguments, got {}",
                        sig.args.len(),
                        args.len()
                    ),
                );
            }
            for (i, ((ty, exclusive, consumes), arg)) in
                sig.args.iter().zip(args.iter_mut()).enumerate()
            {
                // A vector may lend a fixed-size view for this call only.
                // Check argument exclusion on the original owner above, before
                // lowering to a non-escaping array descriptor.
                if name.starts_with("$extern$")
                    && matches!((ty,&arg.value.ty),(Array(a)|Vector(a),Array(b)|Vector(b)) if a==b)
                {
                    // C sees bytes, never a Superdeep descriptor.
                } else if *exclusive
                    && arg.exclusive
                    && matches!((ty,&arg.value.ty),(Array(a),Vector(b)) if a==b && **a==U8)
                    && matches!(arg.value.kind, Kind::Local(_))
                {
                    let mut view =
                        Expr::new(arg.value.at, Kind::Call("$view".into(), vec![arg.clone()]));
                    view.ty = ty.clone();
                    self.ir.bind(&mut view);
                    arg.value = view;
                } else if !matches!((ty,&arg.value.ty),(Named(v),Named(o)) if v.starts_with("$view$") && o.strip_prefix("$dyn$")==v.strip_prefix("$view$"))
                {
                    same(arg.value.at, ty, &arg.value.ty)?;
                }
                if *exclusive != arg.exclusive {
                    return err(
                        arg.value.at,
                        format!("wrong inout mode for argument {} to '{name}'", i + 1),
                    );
                }
                if *consumes {
                    self.consume(&arg.value)?;
                    arg.consumes = unique(self.types, &arg.value.ty);
                }
            }
            return Ok(sig.result.clone());
        }
        if args.iter().any(|a| a.exclusive) {
            return err(at, "unexpected inout");
        }
        if name == "move" && args.len() == 1 {
            let arg = &mut args[0];
            let Kind::Local(id) = arg.value.kind else {
                return err(at, "move requires a whole local");
            };
            let taken_param = self.loops == 0 && self.params.get(id).is_some_and(|p| p.consumes);
            if !taken_param && (matches!(arg.value.ty, Ty::Array(_)) || id < self.floor) {
                return err(at, "can only move a value owned by this loop or function");
            }
            self.moved.insert(id);
            arg.exclusive = unique(self.types, &arg.value.ty);
            return Ok(arg.value.ty.clone());
        }
        if let [Named(n)] = ts.as_slice() {
            let r = self.types[n];
            if name == "$try" {
                if self.post {
                    return err(at, "use explicit returns with ensures");
                }
                if self.try_at != Some(at) || self.yielded.is_some() {
                    return err(at, "? requires a direct let or var initializer");
                }
                let Named(target) = self.ret else {
                    return err(at, "? requires an Option or Result return type");
                };
                let dest = self.types[target];
                self.consume(&args[0].value)?;
                if r.option() && dest.option() {
                    return Ok(r.fields[1].1.clone());
                }
                if r.result() && dest.result() && r.fields[1].1 == dest.fields[1].1 {
                    return Ok(r.fields[0].1.clone());
                }
                return err(at, "incompatible error propagation with ?");
            }
            if r.is_enum && (reserved(name) || name.starts_with("$is") || name.starts_with("$as")) {
                if let Some(case) = name
                    .strip_prefix("is_")
                    .or_else(|| name.strip_prefix("as_"))
                    .or_else(|| name.strip_prefix("$is"))
                    .or_else(|| name.strip_prefix("$as"))
                    .or_else(|| name.strip_prefix("$br"))
                {
                    if let Some((_, payload)) = r.fields.iter().find(|(v, _)| v == case) {
                        if name.starts_with("is_") || name.starts_with("$is") {
                            return Ok(Bool);
                        }
                        if *payload == Void {
                            return err(at, "unit variant has no payload");
                        }
                        if !name.starts_with("$br") && unique(self.types, payload) {
                            self.consume(&args[0].value)?
                        }
                        return Ok(payload.clone());
                    }
                    return err(at, format!("unknown variant '{case}'"));
                }
            }
        }
        let t = match (name, ts.as_slice()) {
            ("print" | "println", _)
                if ts
                    .iter()
                    .all(|t| t.integer() || t.float() || matches!(t, Str | Bool)) =>
            {
                Void
            }
            ("to_str", [t]) if crate::ssa::scalar(t) => Str,
            ("byte_string", [Vector(t)]) if **t == U8 => Str,
            ("arg_count", []) => Int,
            ("os_crypto", [Int, Str, Str, Int])
            | ("os_transport" | "os_platform", [Int, Int, Str, Str, Str, Int, Int]) => Str,
            ("os_ct_eq", [Str, Str]) => Bool,
            ("qa_next", []) => Int,
            ("qa_arg", [Int]) => Str,
            ("os_run_service", [Str, Vector(t), Int, Str, Vector(u)])
                if **t == Str && **u == Str =>
            {
                Str
            }
            ("os_run_clean", [Str, Vector(t), Int, Str]) if **t == Str => Str,
            ("qa_record", [Str]) => Void,
            ("os_run", [Str, Vector(t), Int]) if **t == Str => Str,
            ("arg", [Int]) => Str,
            ("os_mmap" | "os_entries" | "os_getenv", [Str]) | ("os_cwd", []) => Str,
            ("os_store" | "os_store_sync", [Str, Str, Bool])
            | ("os_sync", [Int])
            | ("os_mkdir" | "os_remove" | "os_stat", [Str])
            | ("os_rename", [Str, Str])
            | ("os_listen_shared", [Str, Int])
            | ("os_socket", [Str, Int, Bool])
            | ("os_port" | "os_accept" | "os_close", [Int])
            | ("os_send", [Int, Str])
            | ("os_clock", [Bool]) => Int,
            ("os_async_sleep", [Int])
            | ("os_async_accept" | "os_async_wait_read" | "os_async_wait_write", [Int, Int])
            | ("os_async_connect", [Str, Int, Int])
            | ("os_async_write", [Int, Str, Int]) => Int,
            ("os_async_read", [Int, Int, Int]) => Str,
            ("async_join" | "cancel_children", []) => Void,
            ("os_sleep" | "os_exit", [Int]) => Void,
            ("open_read", [Str]) => Int,
            ("read_all", [Int]) => Str,
            ("close", [Int]) => Void,
            ("write", [Int, Str]) => Void,
            ("fail", [Str]) => Void,
            (_, [from])
                if Ty::named(name).integer()
                    && (from.integer() || from.float() || *from == Bool) =>
            {
                Ty::named(name)
            }
            (_, [from]) if Ty::named(name).float() && (from.integer() || from.float()) => {
                Ty::named(name)
            }
            ("len", [Array(_) | Str | Vector(_)]) => Int,
            ("len", [Named(n)]) if n.starts_with("map$Map$") || n.starts_with("$soa$") => Int,
            ("hash", [t]) if t.integer() || *t == Str => Int,
            ("compare", [Str, Str])
            | ("find_from", [Str, Str, Int])
            | ("find_byte", [Str, Int, Int])
            | ("load_le64", [Str, Int])
            | ("find_pairs" | "find_ranges", [Str, Int, Int, Int, Int, Int]) => Int,
            ("read_chunk", [Int, Int]) | ("read_at", [Int, Int, Int]) => Str,
            ("try_float", [Str]) => Float,
            ("file_size", [Int]) | ("worker_count", []) => Int,
            ("flush", []) | ("assert", [Bool]) => Void,
            ("sqrt", [t]) if t.float() => t.clone(),
            _ if BUILTINS.contains(&name) => {
                return err(at, format!("invalid arguments to '{name}'"))
            }
            _ => return err(at, format!("unknown function '{name}'")),
        };
        Ok(t)
    }

    fn init(&mut self, e: &mut Expr) -> Res<()> {
        let ty = match &mut e.kind {
            Kind::Array(items) => {
                if items.is_empty() {
                    return err(e.at, "use buffer(0, value) for an empty buffer");
                }
                self.expr(&mut items[0])?;
                let t = items[0].ty.clone();
                for item in &mut items[1..] {
                    self.expect(item, &t)?
                }
                t
            }
            Kind::Call(n, args) if n == "buffer" => {
                if args.len() != 2 || args.iter().any(|a| a.exclusive) {
                    return err(e.at, "expected buffer(length, initial_value)");
                }
                self.expect(&mut args[0].value, &Ty::Int)?;
                self.expr(&mut args[1].value)?;
                args[1].value.ty.clone()
            }
            _ => {
                if matches!(&e.kind,Kind::Call(n,_) if n=="$try") {
                    self.try_at = Some(e.at)
                }
                self.expr(e)?;
                self.try_at = None;
                self.consume(e)?;
                return match e.ty {
                    Ty::Void => err(e.at, "cannot bind a void expression"),
                    Ty::Array(_) => err(
                        e.at,
                        "buffers cannot be copied, pass one to a function instead",
                    ),
                    _ => Ok(()),
                };
            }
        };
        if unique(self.types, &ty) || matches!(ty, Ty::Void | Ty::Array(_)) {
            return err(e.at, "invalid buffer element type");
        }
        e.ty = Ty::Array(Box::new(ty));
        self.ir.bind(e);
        Ok(())
    }

    fn block(&mut self, body: &mut Block) -> Res<bool> {
        use Statement::*;
        let scope = self.scope.len();
        let mut stopped = false;
        for stmt in body {
            let at = stmt.at;
            if stopped {
                return err(at, "unreachable statement");
            }
            // A nonlocal exit here could skip temporaries in an enclosing
            // expression. Keep value blocks local to the expression.
            if self.yielded.is_some() && matches!(stmt.kind, Return(_) | Break | Continue) {
                return err(at, "control cannot leave a value block");
            }
            match &mut stmt.kind {
                Bind {
                    name,
                    mutable,
                    hint,
                    value,
                    slot,
                } => {
                    self.init(value)?;
                    if name.starts_with("$old") {
                        crate::contracts::pure(value)?;
                        if !matches!(value.ty, Ty::Int | Ty::Bool) {
                            return err(at, "old requires int or bool, use old(len(collection))");
                        }
                    }
                    if let Some(t) = hint {
                        valid(at, t, self.types)?;
                        same(value.at, t, &value.ty)?;
                    }
                    *slot = self.bind(at, name, value.ty.clone(), *mutable)?;
                }
                Yield(e) => {
                    self.expect(e, &self.yielded.clone().unwrap())?;
                    self.consume(e)?;
                }
                Eval(e) => {
                    self.expr(e)?;
                    if !matches!(e.kind, Kind::Call(..)) {
                        return err(at, "expected assignment or function call");
                    }
                    if matches!(&e.kind,Kind::Call(n,_) if n=="fail") {
                        stopped = true;
                    }
                }
                Assign(lhs, op, rhs) => {
                    self.expr(lhs)?;
                    reject_column_rebind(lhs)?;
                    self.writable(lhs)?;
                    if matches!(lhs.ty, Ty::Array(_)) {
                        return err(at, "assign a buffer element instead of replacing its owner");
                    }
                    self.expect(rhs, &lhs.ty)?;
                    self.consume(rhs)?;
                    let root = place_root(lhs);
                    if mutates(rhs, root) || mutates(lhs, root) {
                        return err(at, "inout argument overlaps assignment target");
                    }
                    match (op.as_str(), &lhs.ty) {
                        ("=", _) | ("+=", Ty::Str) => (),
                        ("+=" | "-=" | "*=" | "/=", t)
                            if t.integer() || t.float() || t.vector() =>
                        {
                            ()
                        }
                        ("&=" | "|=" | "^=", t) if t.vector() && t.lane().integer() => (),
                        ("%=" | "&=" | "|=" | "^=", t) if t.integer() => (),
                        _ => return err(at, "invalid compound assignment"),
                    }
                }
                Return(value) => {
                    if let Some(e) = value {
                        if self.ret == &Ty::Void {
                            return err(at, "void function cannot return a value");
                        }
                        self.expect(e, self.ret)?;
                        self.consume(e)?;
                    } else {
                        same(at, self.ret, &Ty::Void)?;
                    }
                    stopped = true;
                }
                If(cond, a, b) => {
                    self.expect(cond, &Ty::Bool)?;
                    let before = self.moved.clone();
                    let l = self.block(a)?;
                    let left = std::mem::replace(&mut self.moved, before);
                    let r = self.block(b)?;
                    if r {
                        self.moved.clear()
                    }
                    if !l {
                        self.moved.extend(left)
                    }
                    stopped = l && r;
                }
                Match(..) => unreachable!("unlowered match"),
                Scope(body) | Arena(body) => stopped = self.block(body)?,
                While(cond, body) => {
                    let old = std::mem::replace(&mut self.floor, self.locals.len());
                    self.loops += 1;
                    self.expect(cond, &Ty::Bool)?;
                    self.block(body)?;
                    self.loops -= 1;
                    self.floor = old;
                }
                For {
                    name,
                    slot,
                    source,
                    end,
                    body,
                } => {
                    self.expr(source)?;
                    let item = if let Some(end) = end {
                        same(source.at, &Ty::Int, &source.ty)?;
                        self.expect(end, &Ty::Int)?;
                        Ty::Int
                    } else {
                        match &source.ty {
                            Ty::Str => Ty::Int,
                            Ty::Array(t) | Ty::Vector(t) => (**t).clone(),
                            _ => {
                                return err(
                                    source.at,
                                    "expected start..end, string, vector or buffer",
                                )
                            }
                        }
                    };
                    let keep = self.iterating.len();
                    if matches!(source.ty, Ty::Vector(_))
                        && !matches!(source.kind, Kind::Call(..) | Kind::Region(_))
                    {
                        self.iterating.push(place_root(source))
                    }
                    *slot = self.bind(at, name, item, false)?;
                    let old = std::mem::replace(&mut self.floor, self.locals.len());
                    self.loops += 1;
                    self.block(body)?;
                    self.loops -= 1;
                    self.floor = old;
                    self.iterating.truncate(keep);
                    self.scope.pop();
                }
                Break | Continue => {
                    if self.loops == 0 {
                        return err(at, "loop control outside a loop");
                    }
                    stopped = true;
                }
            }
        }
        self.scope.truncate(scope);
        Ok(stopped)
    }
}

fn uses(e: &Expr, id: usize) -> bool {
    use Kind::*;
    match &e.kind {
        Local(i) => *i == id,
        Region(b) => access(b, id, false),
        Binary(_, a, b) | Index(a, b) => uses(a, id) || uses(b, id),
        Slice(a, b, c) => uses(a, id) || uses(b, id) || uses(c, id),
        Unary(_, e) | Field(e, _, _) => uses(e, id),
        Call(_, args) => args.iter().any(|a| uses(&a.value, id)),
        Array(items) => items.iter().any(|a| uses(a, id)),
        _ => false,
    }
}

// A scoped worker receives the element, never a mutable vector descriptor.
// Distinct fields of one direct SoA owner are disjoint allocations.
fn sibling_columns(a: &Expr, b: &Expr) -> bool {
    match (&a.kind, &b.kind) {
        (Kind::Field(left, _, i), Kind::Field(right, _, j))
            if i != j && left.ty.column_row().is_some() =>
        {
            matches!((&left.kind,&right.kind),(Kind::Local(x),Kind::Local(y)) if x==y)
        }
        _ => false,
    }
}

fn reject_column_rebind(e: &Expr) -> Res<()> {
    if matches!(&e.kind,Kind::Field(base,..) if base.ty.column_row().is_some()) {
        return err(e.at, "cannot resize or replace an individual SoA column");
    }
    Ok(())
}

fn whole_place(e: &Expr) -> bool {
    match &e.kind {
        Kind::Local(_) => true,
        Kind::Field(base, ..) => whole_place(base),
        _ => false,
    }
}
fn place_root(e: &Expr) -> usize {
    match &e.kind {
        Kind::Local(id) => *id,
        Kind::Field(base, ..) | Kind::Index(base, _) => place_root(base),
        Kind::Call(n, args) if n.starts_with("$br") || is_view(&e.ty) => place_root(&args[0].value),
        _ => unreachable!("checked writable place"),
    }
}

// Account for aliases inside value branches as well as direct arguments.
fn access(b: &Block, id: usize, write: bool) -> bool {
    use Statement::*;
    let test = |e: &Expr| if write { mutates(e, id) } else { uses(e, id) };
    b.iter().any(|s| match &s.kind {
        Bind { value, .. } | Eval(value) | Yield(value) => test(value),
        Assign(lhs, _, rhs) => uses(lhs, id) || test(rhs),
        If(c, a, b) => test(c) || access(a, id, write) || access(b, id, write),
        While(c, b) => test(c) || access(b, id, write),
        Scope(b) | Arena(b) => access(b, id, write),
        For {
            source, end, body, ..
        } => test(source) || end.as_ref().is_some_and(test) || access(body, id, write),
        _ => false,
    })
}

fn mutates(e: &Expr, id: usize) -> bool {
    use Kind::*;
    match &e.kind {
        Binary(_, a, b) | Index(a, b) => mutates(a, id) || mutates(b, id),
        Slice(a, b, c) => mutates(a, id) || mutates(b, id) || mutates(c, id),
        Unary(_, x) | Field(x, ..) => mutates(x, id),
        Region(b) => access(b, id, true),
        Array(items) => items.iter().any(|e| mutates(e, id)),
        Call(_, args) => args
            .iter()
            .any(|a| (a.exclusive && uses(&a.value, id)) || mutates(&a.value, id)),
        _ => false,
    }
}
