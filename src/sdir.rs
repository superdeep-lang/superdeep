//! Structured Superdeep IR. A value is defined once, by index in the module's
//! typed instruction pool. Regions schedule the roots of these dataflow graphs.
//! Load/store slots model addressable locals. A short circuit's right operand
//! is scheduled only on its taken edge, never speculated.
use crate::syntax::{self as ast, Param, Record};
pub use ast::Ty;
use std::{collections::HashSet, fmt::Write};

pub type Id = usize;
pub type Block = Vec<Statement>;
pub struct Module<'a> {
    pub foreign: &'a [ast::Function],
    pub dispatch: &'a [ast::Dispatch],
    pub types: &'a [Record],
    pub functions: Vec<Function<'a>>,
    pub values: Vec<Value>,
    pub proofs: Vec<crate::bounds::Proof>,
    pub reused: usize,
    pub omitted: HashSet<(&'static str, Id)>,
    pub proven: HashSet<Id>,
}
#[derive(Debug)]
pub struct Function<'a> {
    pub name: &'a str,
    pub public: bool,
    pub verified: bool,
    pub effects: ast::Effects,
    pub names: Vec<String>,
    pub at: usize,
    pub template: Option<usize>,
    pub params: &'a [Param],
    pub ret: Ty,
    pub body: Block,
    pub first: Id,
    pub end: Id,
}
#[derive(Debug)]
pub struct Value {
    pub mode: ast::CallMode,
    pub at: usize,
    pub ty: Ty,
    pub kind: Kind,
}
#[derive(Debug)]
pub struct Arg {
    pub consumes: bool,
    pub exclusive: bool,
    pub value: Id,
}
#[derive(Debug)]
pub enum Kind {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(Vec<u8>),
    Tag(usize),
    Region(Block),
    Load(usize),
    Ssa(usize),
    Argument(usize),
    Array(Vec<Id>),
    Call(String, Vec<Arg>),
    Unary(String, Id),
    Binary(String, Id, Id),
    Index(Id, Id),
    Slice(Id, Id, Id),
    Field(Id, usize),
}
#[derive(Debug)]
pub struct Phi {
    pub dest: usize,
    pub ty: Ty,
    pub left: usize,
    pub right: usize,
}
#[derive(Debug)]
pub enum Statement {
    Define(usize, Id),
    Update {
        dest: usize,
        old: usize,
        op: String,
        rhs: Id,
    },
    Histogram {
        source: Id,
        bins: Id,
    },
    Scan {
        source: Id,
        plan: Vec<crate::pipeline::Reduction>,
    },
    Bind {
        borrowed: bool,
        slot: usize,
        value: Id,
    },
    Store(Id, String, Id),
    Eval(Id),
    Return(Option<Id>),
    If(Id, Block, Block, Vec<Phi>),
    While(Id, Block, Vec<Phi>),
    Arena(Block),
    Scope(Block),
    For {
        slot: usize,
        source: Id,
        end: Option<Id>,
        body: Block,
        phis: Vec<Phi>,
    },
    Break,
    Continue,
}
mod effects;
mod template;
pub use template::Instances;
pub struct Checked {
    bodies: Vec<(Block, Id, Vec<String>)>,
    values: Vec<Value>,
}
struct Region<'a>(usize, &'a [Param]);
impl Region<'_> {
    fn value(&self, e: &ast::Expr) -> Id {
        self.0 + e.op
    }
    fn block(&mut self, b: &ast::Block) -> Block {
        use ast::Statement::*;
        b.iter()
            .map(|s| match &s.kind {
                Bind { slot, value, mutable, .. } => Statement::Bind {
                    // An immutable parameter outlives every lexical binding.
                    // Escaping uses of the view still acquire their own ref.
                    borrowed: !*mutable && matches!(&value.kind,ast::Kind::Slice(s,_,_)
                        if matches!(s.kind,ast::Kind::Local(i) if self.1.get(i).is_some_and(|p| !p.exclusive))),
                    slot: *slot,
                    value: self.value(value),
                },
                Assign(l, o, r) => Statement::Store(self.value(l), o.clone(), self.value(r)),
                Eval(e) | Yield(e) => Statement::Eval(self.value(e)),
                Return(e) => Statement::Return(e.as_ref().map(|x| self.value(x))),
                If(c, a, b) => Statement::If(self.value(c), self.block(a), self.block(b), vec![]),
                Match(..) => unreachable!("unlowered match"),
                Scope(b) => Statement::Scope(self.block(b)),
                Arena(b) => Statement::Arena(self.block(b)),
                While(c, b) => Statement::While(self.value(c), self.block(b), vec![]),
                For {
                    slot,
                    source,
                    end,
                    body,
                    ..
                } => Statement::For {
                    slot: *slot,
                    source: self.value(source),
                    end: end.as_ref().map(|x| self.value(x)),
                    body: self.block(body),
                    phis: vec![],
                },
                Break => Statement::Break,
                Continue => Statement::Continue,
            })
            .collect()
    }
}
pub fn lower<'a>(
    p: &'a ast::Program,
    checked: Checked,
    pipeline: bool,
    diagnostics: bool,
    session: Option<&mut crate::bounds::Session>,
) -> ast::Res<Module<'a>> {
    lower_with(
        p,
        checked,
        pipeline,
        diagnostics,
        session,
        &Default::default(),
    )
}
pub fn lower_with<'a>(
    p: &'a ast::Program,
    checked: Checked,
    pipeline: bool,
    diagnostics: bool,
    session: Option<&mut crate::bounds::Session>,
    plan: &crate::incremental::Plan,
) -> ast::Res<Module<'a>> {
    lower_for(p, checked, pipeline, diagnostics, session, plan, true)
}
pub fn lower_for<'a>(
    p: &'a ast::Program,
    checked: Checked,
    pipeline: bool,
    diagnostics: bool,
    session: Option<&mut crate::bounds::Session>,
    plan: &crate::incremental::Plan,
    promote: bool,
) -> ast::Res<Module<'a>> {
    let mut offset = 0;
    let functions = p
        .functions
        .iter()
        .zip(checked.bodies)
        .map(|(f, (body, end, names))| {
            let first = std::mem::replace(&mut offset, end);
            Function {
                name: &f.name,
                public: f.public,
                verified: f.verified,
                effects: f.effects,
                names,
                at: f.at,
                template: (!f.generics.is_empty()).then_some(f.at),
                params: &f.params,
                ret: f.ret.clone(),
                body,
                first,
                end,
            }
        })
        .collect();
    let mut m = Module {
        foreign: &p.foreign,
        dispatch: &p.dispatch,
        types: &p.types,
        functions,
        values: checked.values,
        proofs: vec![],
        reused: 0,
        omitted: HashSet::new(),
        proven: HashSet::new(),
    };
    effects::validate(&m)?;
    crate::bounds::analyze(&mut m, diagnostics, session, &plan.proofs);
    plan.save(&m);
    if pipeline {
        crate::pipeline::optimize(&mut m);
    }
    if promote {
        crate::ssa::promote(&mut m);
    }
    Ok(m)
}
impl Module<'_> {
    /// True when a `par_for` worker cannot block waiting on network, IPC,
    /// channels, subprocesses, timers, indirect callbacks or foreign calls.
    /// Such workers can safely cap concurrency to the process's available CPUs.
    pub fn cpu_bound_parallel(&self, worker: &str) -> bool {
        let index: std::collections::HashMap<&str, usize> = self
            .functions
            .iter()
            .enumerate()
            .map(|(i, f)| (f.name, i))
            .collect();
        let Some(&start) = index.get(worker) else {
            return false;
        };
        let mut seen = HashSet::new();
        let mut stack = vec![start];
        while let Some(i) = stack.pop() {
            if !seen.insert(i) {
                continue;
            }
            let f = &self.functions[i];
            if f.effects.asynchronous {
                return false;
            }
            for v in &self.values[f.first..f.end] {
                if let Kind::Call(name, _) = &v.kind {
                    if name.starts_with("$extern$")
                        || name.starts_with("$indirect$")
                        || name.starts_with("$serve$")
                        || matches!(
                            name.as_str(),
                            "$start"
                                | "os_socket"
                                | "os_listen_shared"
                                | "os_accept"
                                | "os_send"
                                | "os_transport"
                                | "os_run"
                                | "os_run_clean"
                                | "os_run_service"
                                | "os_sleep"
                                | "os_platform"
                                | "os_async_read"
                                | "os_async_write"
                                | "os_async_sleep"
                                | "os_async_accept"
                                | "os_async_connect"
                        )
                    {
                        return false;
                    }
                    let target = name.strip_prefix("$par$").unwrap_or(name.as_str());
                    if let Some(&j) = index.get(target) {
                        stack.push(j);
                    }
                }
            }
        }
        true
    }
    pub fn dump(&self) -> String {
        let mut out = String::new();
        for f in &self.functions {
            if f.effects.asynchronous {
                out.push_str("async ");
            }
            writeln!(out, "fn {} -> {}", f.name, f.ret).unwrap();
            if let Some(id) = f.template {
                writeln!(out, "  instance of template @{id}").unwrap();
            }
            for i in f.first..f.end {
                let v = &self.values[i];
                let proof = if matches!(v.kind,Kind::Index(_,idx) if self.proven.contains(&idx)) {
                    " [in bounds]"
                } else {
                    ""
                };
                let mode = match v.mode {
                    ast::CallMode::Sync => "",
                    ast::CallMode::Spawn => "spawn ",
                    ast::CallMode::Await => "await ",
                };
                writeln!(out, "  %{i}: {} = {mode}{:?}{proof}", v.ty, v.kind).unwrap();
            }
            writeln!(out, "  region {:?}", f.body).unwrap();
        }
        out
    }
}
