pub(crate) mod derive;
pub mod format;
mod interpolate;
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Ty {
    Void,
    Simd(&'static str),
    Mask(usize),
    Pointer(bool),
    Int,
    U8,
    U16,
    U32,
    U64,
    I32,
    F32,
    Float,
    Bool,
    Str,
    Named(String),
    Vector(Box<Ty>),
    Apply(String, Vec<Ty>),
    Array(Box<Ty>),
}
impl Ty {
    pub fn named(n: &str) -> Self {
        match n {
            "Ptr" => Self::Pointer(false),
            "MutPtr" => Self::Pointer(true),
            "mask4" => Self::Mask(4),
            "mask8" => Self::Mask(8),
            "mask16" => Self::Mask(16),
            "int" | "i64" => Self::Int,
            "i32" => Self::I32,
            "u8" => Self::U8,
            "u16" => Self::U16,
            "u32" => Self::U32,
            "u64" => Self::U64,
            "float" | "f64" => Self::Float,
            "f32" => Self::F32,
            "bool" => Self::Bool,
            "str" | "bytes" => Self::Str,
            "void" => Self::Void,
            _ => crate::numeric::VECTORS
                .iter()
                .copied()
                .find(|v| *v == n)
                .map_or_else(|| Self::Named(n.into()), Self::Simd),
        }
    }
    pub fn column_row(&self) -> Option<&str> {
        match self {
            Ty::Named(n) => n.strip_prefix("$soa$"),
            _ => None,
        }
    }
    pub fn integer(&self) -> bool {
        matches!(
            self,
            Self::Int | Self::I32 | Self::U8 | Self::U16 | Self::U32 | Self::U64
        )
    }
    pub fn signed(&self) -> bool {
        matches!(self, Self::Int | Self::I32)
    }
    pub fn float(&self) -> bool {
        matches!(self, Self::Float | Self::F32)
    }
    pub fn bits(&self) -> u32 {
        match self {
            Self::Simd(_) => self.lane().bits() * self.width() as u32,
            Self::Mask(w) => *w as u32,
            Self::Bool => 1,
            Self::U8 => 8,
            Self::U16 => 16,
            Self::U32 | Self::I32 | Self::F32 => 32,
            _ => 64,
        }
    }
}
impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Ty::Pointer(true) => f.write_str("MutPtr"),
            Ty::Pointer(false) => f.write_str("Ptr"),
            Ty::Mask(n) => write!(f, "mask{n}"),
            Ty::Simd(n) => f.write_str(n),
            Ty::Vector(t) => write!(f, "Vec[{t}]"),
            Ty::Apply(n, ts) if n == "$fn" => write!(
                f,
                "fn({}) -> {}",
                ts[..ts.len() - 1]
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", "),
                ts.last().unwrap()
            ),
            Ty::Apply(n, ts) if n == "$dyn" => write!(f, "dyn {}", ts[0]),
            Ty::Apply(n, args) => write!(
                f,
                "{n}[{}]",
                args.iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Ty::Named(n) => write!(f, "{n}"),
            Ty::Array(t) => write!(f, "[{t}]"),
            _ => f.write_str(match self {
                Ty::Void => "void",
                Ty::Int => "int",
                Ty::U8 => "u8",
                Ty::U16 => "u16",
                Ty::U32 => "u32",
                Ty::U64 => "u64",
                Ty::I32 => "i32",
                Ty::F32 => "f32",
                Ty::Float => "float",
                Ty::Bool => "bool",
                Ty::Str => "str",
                _ => unreachable!(),
            }),
        }
    }
}

#[derive(Debug)]
pub struct Error(pub usize, pub String);
pub type Res<T> = Result<T, Error>;
pub fn err<T>(at: usize, msg: impl Into<String>) -> Res<T> {
    Err(Error(at, msg.into()))
}

#[derive(Clone, Debug)]
pub struct Trait {
    pub at: usize,
    pub public: bool,
    pub name: String,
    pub generics: Vec<String>,
    pub methods: Vec<Function>,
}
#[derive(Clone, Debug)]
pub struct LambdaSpec {
    pub inputs: Vec<Option<Ty>>,
    pub output: Option<Ty>,
    pub moving: bool,
}
#[derive(Clone, Debug)]
pub struct Dispatch {
    pub declaration: Option<usize>,
    pub name: String,
    pub params: Vec<Param>,
    pub ret: Ty,
    pub op: DispatchOp,
}
#[derive(Clone, Debug)]
pub enum DispatchOp {
    // For a closure the environment fields are the trailing arguments.
    // A trait object passes its concrete value as the first argument.
    Pack { methods: Vec<String>, closure: bool },
    Invoke(usize),
}
#[derive(Clone, Debug)]
pub struct Program {
    pub foreign: Vec<Function>,
    pub impls: Vec<(usize, Ty, String, Vec<String>)>,
    pub dispatch: Vec<Dispatch>,
    pub traits: Vec<Trait>,
    pub types: Vec<Record>,
    pub functions: Vec<Function>,
}
#[derive(Clone, Debug)]
pub struct Record {
    pub invariants: Vec<Expr>,
    pub public: bool,
    pub generics: Vec<String>,
    pub at: usize,
    pub name: String,
    pub is_enum: bool,
    pub fields: Vec<(String, Ty)>,
}
#[derive(Clone, Debug)]
pub struct Param {
    pub consumes: bool,
    pub name: String,
    pub ty: Ty,
    pub exclusive: bool,
}
#[derive(Clone, Debug)]
pub struct Link {
    pub framework: bool,
    pub library: String,
    pub platform: Option<String>,
}
#[derive(Clone, Debug)]
pub struct Function {
    pub foreign: Option<Vec<Link>>,
    pub effects: Effects,
    pub bounds: Vec<(String, Ty)>,
    pub implements: Option<(usize, Ty)>,
    pub receiver_vars: usize,
    pub verified: bool,
    pub requires: Vec<Expr>,
    pub ensures: Vec<Expr>,
    pub map_impl: bool,
    pub public: bool,
    pub generics: Vec<String>,
    pub at: usize,
    pub name: String,
    pub params: Vec<Param>,
    pub ret: Ty,
    pub body: Block,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Effects {
    pub asynchronous: bool,
    pub pure: bool,
    pub no_panic: bool,
    pub total: bool,
    pub checked: bool,
}
impl Effects {
    pub fn inherit(&mut self, e: Self) {
        self.pure |= e.pure;
        self.no_panic |= e.no_panic;
        self.total |= e.total;
        self.checked |= e.checked;
    }
}
impl Function {
    pub fn method(&self) -> Option<(&str, &str)> {
        self.name.strip_prefix("$impl$")?.split_once('$')
    }
}
pub type Block = Vec<Stmt>;
#[derive(Clone, Debug)]
pub struct Stmt {
    pub at: usize,
    pub kind: Statement,
}
#[derive(Clone, Debug)]
pub enum Statement {
    Bind {
        name: String,
        mutable: bool,
        hint: Option<Ty>,
        value: Expr,
        slot: usize,
    },
    Assign(Expr, String, Expr),
    Eval(Expr),
    Yield(Expr),
    Return(Option<Expr>),
    If(Expr, Block, Block),
    While(Expr, Block),
    Arena(Block),
    Match(Expr, Vec<Arm>),
    Scope(Block),
    For {
        name: String,
        slot: usize,
        source: Expr,
        end: Option<Expr>,
        body: Block,
    },
    Break,
    Continue,
}
#[derive(Clone, Debug)]
pub struct Arm {
    pub at: usize,
    pub variant: String,
    pub binding: Option<String>,
    pub body: Block,
}
#[derive(Clone, Debug)]
pub struct Expr {
    pub mode: CallMode,
    // Relative instruction number in the SDIR template.
    pub op: usize,
    pub at: usize,
    pub kind: Kind,
    pub ty: Ty,
}
#[derive(Clone, Debug)]
pub struct Arg {
    pub consumes: bool,
    pub exclusive: bool,
    pub value: Expr,
}
#[derive(Clone, Debug)]
pub enum Kind {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(Vec<u8>),
    Name(String),
    Method(Box<Expr>, String, Vec<Arg>),
    Region(Block),
    Lambda(Vec<(String, bool)>, Block, Option<LambdaSpec>),
    Local(usize),
    Tag(usize),
    Array(Vec<Expr>),
    Apply(String, Vec<Ty>, Option<String>, Vec<Arg>),
    Call(String, Vec<Arg>),
    Unary(String, Box<Expr>),
    Binary(String, Box<Expr>, Box<Expr>),
    Index(Box<Expr>, Box<Expr>),
    Slice(Box<Expr>, Box<Expr>, Box<Expr>),
    Field(Box<Expr>, String, usize),
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CallMode {
    #[default]
    Sync,
    Await,
    Spawn,
}
impl Expr {
    pub fn new(at: usize, kind: Kind) -> Self {
        Self {
            at,
            kind,
            op: usize::MAX,
            mode: CallMode::Sync,
            ty: Ty::Void,
        }
    }
}

#[derive(Debug)]
enum Token {
    Word,
    Num,
    Text(Vec<u8>),
    Format(Vec<interpolate::Part>),
    Char(u8),
    Symbol,
    Eof,
}
struct Lexeme<'a> {
    at: usize,
    text: &'a str,
    kind: Token,
    line_break: bool,
}
const KEYWORDS: &[&str] = &[
    "fn", "let", "var", "inout", "if", "else", "for", "in", "while", "return", "break", "continue",
    "struct", "enum", "true", "false", "and", "or", "not", "import", "arena", "pub", "match",
    "impl", "trait", "dyn", "async", "await", "spawn", "verified", "requires", "ensures",
];
pub(crate) fn tokens(src: &str) -> Res<Vec<(usize, &str)>> {
    fn collect<'a>(
        src: &'a str,
        base: usize,
        depth: usize,
        out: &mut Vec<(usize, &'a str)>,
    ) -> Res<()> {
        if depth > 64 {
            return err(base, "interpolation nesting limit");
        }
        for t in lex(src)? {
            if let Token::Format(parts) = t.kind {
                for part in parts {
                    if let interpolate::Part::Hole(a, b) = part {
                        collect(&t.text[a..b], base + t.at + a, depth + 1, out)?;
                    }
                }
            } else if depth == 0 || !t.text.is_empty() {
                out.push((base + t.at, t.text));
            }
        }
        Ok(())
    }
    let mut out = vec![];
    collect(src, 0, 0, &mut out)?;
    Ok(out)
}
fn lex(src: &str) -> Res<Vec<Lexeme<'_>>> {
    lex_inner(src, false)
}
fn lex_inner(src: &str, generated: bool) -> Res<Vec<Lexeme<'_>>> {
    if src.len() > crate::SOURCE_LIMIT {
        return err(0, "source exceeds 4 MiB limit");
    }
    let mut tokens = vec![];
    let bytes = src.as_bytes();
    let mut i = 0;
    let mut newline = false;
    let mut nesting = 0usize;
    while i < bytes.len() {
        let at = i;
        let formatted = bytes[i] == b'f' && bytes.get(i + 1) == Some(&b'"');
        if formatted {
            i += 1;
        }
        let c = bytes[i];
        i += 1;
        let kind = match c {
            b'\n' | b'\r' => {
                newline = nesting == 0;
                continue;
            }
            b' ' | b'\t' => continue,
            b'/' if bytes.get(i) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            _ if c.is_ascii_alphabetic() || c == b'_' || (generated && c == b'$') => {
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                Token::Word
            }
            b'0'..=b'9' => {
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if bytes.get(i) == Some(&b'.') && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                if matches!(bytes.get(i), Some(b'e' | b'E')) {
                    i += 1;
                    if matches!(bytes.get(i), Some(b'+' | b'-')) {
                        i += 1;
                    }
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                Token::Num
            }
            b'"' | b'\'' => {
                let mut s = vec![];
                let mut parts = vec![];
                loop {
                    match bytes.get(i) {
                        None | Some(b'\n') => return err(at, "unterminated literal"),
                        Some(x) if *x == c => {
                            i += 1;
                            break;
                        }
                        Some(b'\\') => {
                            i += 1;
                            let v = match bytes.get(i) {
                                Some(b'x') => {
                                    let Some(pair) = bytes
                                        .get(i + 1..i + 3)
                                        .filter(|s| s.iter().all(u8::is_ascii_hexdigit))
                                    else {
                                        return err(i - 1, "expected two hex digits after \\x");
                                    };
                                    i += 2;
                                    u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16)
                                        .unwrap()
                                }
                                Some(b'n') => 10,
                                Some(b'r') => 13,
                                Some(b't') => 9,
                                Some(b'0') => 0,
                                Some(v @ (b'\\' | b'\'' | b'"')) => *v,
                                _ => return err(i - 1, "invalid escape"),
                            };
                            s.push(v);
                        }
                        Some(b'{' | b'}') if formatted => {
                            if bytes.get(i + 1) == Some(&bytes[i]) {
                                s.push(bytes[i]);
                                i += 1;
                            } else if bytes[i] == b'}' {
                                return err(i, "unmatched '}' in interpolation");
                            } else {
                                if !s.is_empty() {
                                    parts.push(interpolate::Part::Text(std::mem::take(&mut s)));
                                }
                                let end = interpolate::close(bytes, i + 1)?;
                                parts.push(interpolate::Part::Hole(i + 1 - at, end - at));
                                if parts.len() > 4096 {
                                    return err(at, "too many interpolations");
                                }
                                i = end;
                            }
                        }
                        Some(x) => s.push(*x),
                    }
                    i += 1;
                }
                if c == b'\'' {
                    if s.len() != 1 {
                        return err(at, "expected one byte inside single quotes");
                    }
                    Token::Char(s[0])
                } else if formatted {
                    if !s.is_empty() {
                        parts.push(interpolate::Part::Text(s));
                    }
                    Token::Format(parts)
                } else {
                    Token::Text(s)
                }
            }
            _ if b"@(){}[],:;.+-*/%=!<>&|^~?".contains(&c) => {
                if let Some(next) = bytes.get(i) {
                    if matches!(
                        (c, *next),
                        (b'-' | b'=', b'>')
                            | (b'.', b'.')
                            | (
                                b'=' | b'!'
                                    | b'<'
                                    | b'>'
                                    | b'+'
                                    | b'-'
                                    | b'*'
                                    | b'/'
                                    | b'%'
                                    | b'&'
                                    | b'|'
                                    | b'^',
                                b'='
                            )
                            | (b'&', b'&')
                            | (b'|', b'|')
                            | (b'<', b'<')
                            | (b'>', b'>')
                    ) {
                        i += 1;
                    }
                }
                Token::Symbol
            }
            _ => return err(at, "unexpected character"),
        };
        match c {
            b'(' | b'[' => nesting += 1,
            b')' | b']' => nesting = nesting.saturating_sub(1),
            _ => (),
        }
        if tokens.len() >= 262144 {
            return err(at, "source token limit exceeded");
        }
        tokens.push(Lexeme {
            line_break: std::mem::take(&mut newline),
            at,
            text: &src[at..i],
            kind,
        });
    }
    tokens.push(Lexeme {
        at: i,
        text: "",
        kind: Token::Eof,
        line_break: newline,
    });
    Ok(tokens)
}

pub struct Unit {
    pub program: Program,
    pub imports: Vec<(usize, String)>,
}
pub fn parse(src: &str, offset: usize) -> Res<Unit> {
    let mut tokens = lex(src).map_err(|Error(at, s)| Error(at + offset, s))?;
    for t in &mut tokens {
        t.at += offset;
    }
    Parser {
        tokens,
        i: 0,
        depth: 0,
    }
    .unit()
}

struct Parser<'a> {
    tokens: Vec<Lexeme<'a>>,
    i: usize,
    depth: usize,
}
impl Parser<'_> {
    fn at(&self) -> usize {
        self.tokens[self.i].at
    }
    fn peek(&self) -> &str {
        self.tokens[self.i].text
    }
    fn newline(&self) -> bool {
        self.tokens[self.i].line_break
    }
    fn take(&mut self, s: &str) -> bool {
        if self.peek() != s {
            return false;
        }
        self.i += 1;
        true
    }
    fn expect(&mut self, s: &str) -> Res<()> {
        if self.take(s) {
            Ok(())
        } else {
            err(
                self.at(),
                format!("expected '{s}', found '{}'", self.peek()),
            )
        }
    }
    fn name(&mut self) -> Res<String> {
        if !matches!(self.tokens[self.i].kind, Token::Word)
            || KEYWORDS.contains(&self.peek())
                && !(self.peek() == "spawn"
                    && self.i > 0
                    && matches!(self.tokens[self.i - 1].text, "." | "fn"))
        {
            return err(self.at(), "expected identifier");
        }
        let s = self.peek().to_owned();
        self.i += 1;
        Ok(s)
    }
    fn params(&mut self) -> Res<Vec<String>> {
        self.parameters(None)
    }
    fn parameters(&mut self, mut bounds: Option<&mut Vec<(String, Ty)>>) -> Res<Vec<String>> {
        let mut names = vec![];
        if self.take("[") {
            loop {
                let at = self.at();
                let name = self.name()?;
                if !matches!(Ty::named(&name), Ty::Named(_)) || names.contains(&name) {
                    return err(at, "duplicate or reserved type parameter");
                }
                if self.take(":") {
                    let Some(b) = bounds.as_mut() else {
                        return err(at, "bounds belong on function parameters");
                    };
                    b.push((name.clone(), self.ty()?));
                }
                names.push(name);
                if !self.take(",") {
                    break;
                }
            }
            self.expect("]")?;
        }
        Ok(names)
    }
    fn types(&mut self) -> Res<Vec<Ty>> {
        let mut types = vec![];
        self.expect("[")?;
        loop {
            types.push(self.ty()?);
            if !self.take(",") {
                break;
            }
        }
        self.expect("]")?;
        Ok(types)
    }
    fn ty(&mut self) -> Res<Ty> {
        self.deeper()?;
        let t = if self.take("fn") {
            self.expect("(")?;
            let mut args = vec![];
            while self.peek() != ")" {
                args.push(self.ty()?);
                if !self.take(",") {
                    break;
                }
            }
            self.expect(")")?;
            args.push(if self.take("->") {
                self.ty()?
            } else {
                Ty::Void
            });
            Ty::Apply("$fn".into(), args)
        } else if self.take("dyn") {
            Ty::Apply("$dyn".into(), vec![self.ty()?])
        } else if self.take("[") {
            let t = self.ty()?;
            self.expect("]")?;
            Ty::Array(Box::new(t))
        } else {
            let mut name = self.name()?;
            if self.take(".") {
                name.push('.');
                name += &self.name()?;
            }
            if self.peek() == "[" {
                Ty::Apply(name, self.types()?)
            } else {
                Ty::named(&name)
            }
        };
        self.depth -= 1;
        Ok(t)
    }
    fn args(&mut self) -> Res<Vec<Arg>> {
        self.expect("(")?;
        let mut args = vec![];
        while self.peek() != ")" {
            let exclusive = self.take("inout");
            args.push(Arg {
                consumes: false,
                exclusive,
                value: self.expr(0)?,
            });
            if !self.take(",") {
                break;
            }
        }
        self.expect(")")?;
        Ok(args)
    }
    fn identifier(&mut self) -> Res<Kind> {
        let mut n = self.name()?;
        let start = self.i;
        // Speculate only across identifier paths and type arguments. Restore
        // the cursor for ordinary field projections and indexed expressions.
        while !self.newline() && self.take(".") {
            n.push('.');
            n += &self.name()?;
        }
        if !self.newline() && self.peek() == "(" {
            return Ok(Kind::Call(n, self.args()?));
        }
        if !self.newline() && self.peek() == "[" {
            let depth = self.depth;
            if let Ok(types) = self.types() {
                if !self.newline() && self.peek() == "(" {
                    return Ok(Kind::Apply(n, types, None, self.args()?));
                }
                if !self.newline() && self.take(".") {
                    let case = self.name()?;
                    if !self.newline() && self.peek() == "(" {
                        return Ok(Kind::Apply(n, types, Some(case), self.args()?));
                    }
                    if case.starts_with(char::is_uppercase)
                        && n.split('.')
                            .next_back()
                            .unwrap()
                            .starts_with(char::is_uppercase)
                    {
                        return Ok(Kind::Apply(n, types, Some(case), vec![]));
                    }
                }
            }
            self.depth = depth;
        }
        self.i = start;
        Ok(Kind::Name(n.split('.').next().unwrap().to_string()))
    }
    fn modifiers(&mut self) -> Res<(bool, Effects)> {
        let mut verified = false;
        let mut effects = Effects::default();
        loop {
            let flag = match self.peek() {
                "verified" => &mut verified,
                "async" => &mut effects.asynchronous,
                "no_panic" => &mut effects.no_panic,
                "pure" => &mut effects.pure,
                "total" => &mut effects.total,
                "checked" => &mut effects.checked,
                _ => break,
            };
            if *flag {
                return err(self.at(), "duplicate function modifier");
            }
            *flag = true;
            self.i += 1;
        }
        effects.no_panic |= effects.total;
        Ok((verified || effects.no_panic || effects.checked, effects))
    }
    fn function(
        &mut self,
        at: usize,
        public: bool,
        (verified, effects): (bool, Effects),
        receiver: Option<(&str, &[String])>,
        foreign: Option<Vec<Link>>,
    ) -> Res<Function> {
        if effects.asynchronous && (effects.pure || effects.no_panic || effects.total) {
            return err(
                at,
                "async and await are incompatible with pure, no_panic or total",
            );
        }
        if effects.asynchronous && receiver.is_some() {
            return err(at, "async requires a free function");
        }
        let mut name = self.name()?;
        let mut bounds = vec![];
        let mut generics = self.parameters(Some(&mut bounds))?;
        let receiver_vars = receiver.map_or(0, |(_, vars)| vars.len());
        if let Some((owner, vars)) = receiver {
            if generics.iter().any(|n| vars.contains(n)) {
                return err(at, "duplicate method type parameter");
            }
            generics.splice(..0, vars.iter().cloned());
            name = format!("$impl${owner}${name}");
        }
        self.expect("(")?;
        let mut params = vec![];
        while self.peek() != ")" {
            let exclusive = self.take("inout");
            let consumes = !exclusive
                && self.peek() == "move"
                && self.tokens[self.i + 1].text != ":"
                && self.take("move");
            let name = self.name()?;
            let ty = if let Some((owner, vars)) = receiver.filter(|_| params.is_empty()) {
                if name != "self" {
                    return err(at, "method requires self, inout self or move self");
                }
                if vars.is_empty() {
                    Ty::Named(owner.into())
                } else {
                    Ty::Apply(owner.into(), vars.iter().cloned().map(Ty::Named).collect())
                }
            } else {
                self.expect(":")?;
                self.ty()?
            };
            params.push(Param {
                consumes,
                name,
                ty,
                exclusive,
            });
            if !self.take(",") {
                break;
            }
        }
        self.expect(")")?;
        let ret = if self.take("->") {
            self.ty()?
        } else {
            Ty::Void
        };
        let (mut requires, mut ensures) = (vec![], vec![]);
        while matches!(self.peek(), "requires" | "ensures") {
            let at = self.at();
            let pre = self.take("requires");
            if !pre {
                self.expect("ensures")?;
            }
            self.expect("(")?;
            let mut expr = self.expr(0)?;
            self.expect(")")?;
            crate::contracts::validate(&mut expr, Some(&params), !pre)?;
            if ret == Ty::Void && crate::contracts::uses(&expr, "$result") {
                return err(at, "void functions have no result");
            }
            if pre {
                requires.push(expr)
            } else {
                ensures.push(expr)
            }
            if params.iter().any(|p| p.name == "result") {
                return err(at, "result is reserved in contracts");
            }
        }
        let body = if foreign.is_some() {
            if !generics.is_empty()
                || !requires.is_empty()
                || !ensures.is_empty()
                || verified
                || effects != Effects::default()
            {
                return err(at, "extern C requires a plain, concrete signature");
            }
            let scalar =
                |t: &Ty| t.integer() || t.float() || matches!(t, Ty::Bool | Ty::Pointer(_));
            if !scalar(&ret) && ret != Ty::Void {
                return err(at, "invalid extern C return type");
            }
            for p in &mut params {
                // Imports have no body to specialize. Concretize just this
                // supported generic view before validating the C signature.
                let gpu = matches!(
                    name.as_str(),
                    "sd31_gpu_put_f32"
                        | "sd31_gpu_get_f32"
                        | "sd31_gpu_put_u32"
                        | "sd31_gpu_get_u32"
                );
                let lane = |t: &Ty| *t == Ty::U8 || gpu && matches!(t, Ty::F32 | Ty::U32);
                if let Ty::Apply(n, ts) = &p.ty {
                    if n == "Vec" && ts.len() == 1 && lane(&ts[0]) {
                        p.ty = Ty::Vector(Box::new(ts[0].clone()));
                    }
                }
                let bytes = matches!(&p.ty,Ty::Vector(t)|Ty::Array(t) if lane(t));
                if p.consumes
                    || p.exclusive && !bytes
                    || !scalar(&p.ty) && p.ty != Ty::Str && !bytes
                {
                    return err(at,"extern C accepts scalars, pointers and byte views; only byte buffers may use inout");
                }
            }
            if name == "main"
                || name.starts_with("sdeep_")
                || !name.is_ascii()
                || include_str!("runtime.ll").contains(&format!("@{name}("))
            {
                return err(at, "reserved C runtime symbol");
            }
            self.expect(";")?;
            vec![]
        } else if matches!(receiver, Some(("#trait", _))) && self.peek() != "{" {
            self.take(";");
            vec![]
        } else {
            let mut body = self.block()?;
            // An explicitly empty default is still a definition.
            if body.is_empty() && matches!(receiver, Some(("#trait", _))) {
                body.push(Stmt {
                    at,
                    kind: Statement::Return(None),
                });
            }
            body
        };
        if receiver.is_some() && params.is_empty() {
            return err(at, "missing self receiver");
        }
        Ok(Function {
            effects,
            receiver_vars,
            bounds,
            implements: None,
            verified,
            requires,
            ensures,
            foreign,
            map_impl: false,
            public,
            generics,
            at,
            name,
            params,
            ret,
            body,
        })
    }
    fn link_name(&mut self) -> Res<String> {
        let raw = self.tokens[self.i].text;
        if !raw.starts_with('"') || !raw.ends_with('"') || raw.len() < 3 {
            return err(self.at(), "expected a literal link name");
        }
        let s = &raw[1..raw.len() - 1];
        if !s.as_bytes()[0].is_ascii_alphanumeric()
            || !s
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_+-.".contains(&b))
        {
            return err(self.at(), "invalid link name");
        }
        self.i += 1;
        Ok(s.to_owned())
    }
    fn unit(&mut self) -> Res<Unit> {
        let mut program = Program {
            foreign: vec![],
            impls: vec![],
            dispatch: vec![],
            traits: vec![],
            types: vec![],
            functions: vec![],
        };
        let mut imports = vec![];
        let mut attributes = vec![];
        while !self.peek().is_empty() {
            let at = self.at();
            let mut public = self.take("pub");
            let mut links = vec![];
            while self.peek() == "@"
                && self
                    .tokens
                    .get(self.i + 1)
                    .is_some_and(|t| matches!(t.text, "link" | "link_framework"))
            {
                self.i += 1;
                let framework = self.take("link_framework");
                if !framework {
                    self.expect("link")?
                }
                self.expect("(")?;
                let library = self.link_name()?;
                let platform = if self.take(",") {
                    let p = self.link_name()?;
                    if !matches!(p.as_str(), "linux" | "macos") || framework && p != "macos" {
                        return err(at, "invalid link platform");
                    }
                    Some(p)
                } else {
                    None
                };
                self.expect(")")?;
                links.push(Link {
                    framework,
                    library,
                    platform,
                })
            }
            if !links.is_empty() && !public {
                public = self.take("pub")
            }
            if !links.is_empty() || self.peek() == "extern" {
                self.expect("extern")?;
                self.expect("\"C\"")?;
                self.expect("fn")?;
                program.functions.push(self.function(
                    at,
                    public,
                    (false, Effects::default()),
                    None,
                    Some(links),
                )?);
                continue;
            }
            let mut derives = Vec::new();
            if self.take("@") {
                self.expect("derive")?;
                self.expect("(")?;
                loop {
                    let pos = self.at();
                    let item = self.name()?;
                    if !matches!(item.as_str(), "Eq" | "Debug" | "Json") {
                        return err(pos, "expected Eq, Debug or Json");
                    }
                    if derives.contains(&item) {
                        return err(pos, "duplicate derive");
                    }
                    derives.push(item);
                    if !self.take(",") {
                        break;
                    }
                }
                self.expect(")")?;
                if !public {
                    public = self.take("pub");
                }
                if !matches!(self.peek(), "struct" | "enum") {
                    return err(at, "derive requires a struct or enum");
                }
            }
            if !public && self.take("import") {
                let name = if let Token::Text(s) = &self.tokens[self.i].kind {
                    self.i += 1;
                    String::from_utf8(s.clone()).map_err(|_| Error(at, "invalid path".into()))?
                } else {
                    let mut n = self.name()?;
                    while self.take(".") {
                        n.push('.');
                        n += &self.name()?;
                    }
                    if n.starts_with("std.") {
                        n
                    } else {
                        n.replace(".", "/") + ".sd"
                    }
                };
                imports.push((at, name));
                self.take(";");
            } else if self.take("trait") {
                let name = self.name()?;
                let generics = self.params()?;
                let mut methods: Vec<Function> = vec![];
                self.expect("{")?;
                while !self.take("}") {
                    let pos = self.at();
                    let verified = self.modifiers()?;
                    self.expect("fn")?;
                    let f =
                        self.function(pos, public, verified, Some(("#trait", &generics)), None)?;
                    if methods.iter().any(|m| m.name == f.name) {
                        return err(pos, "duplicate trait method");
                    }
                    methods.push(f);
                }
                if methods.is_empty() {
                    return err(at, "expected a trait method");
                }
                program.traits.push(Trait {
                    at,
                    name,
                    public,
                    generics,
                    methods,
                });
            } else if matches!(
                self.peek(),
                "async" | "verified" | "no_panic" | "total" | "pure" | "checked" | "fn"
            ) {
                let verified = self.modifiers()?;
                self.expect("fn")?;
                program
                    .functions
                    .push(self.function(at, public, verified, None, None)?);
            } else if !public && self.take("impl") {
                let vars = self.params()?;
                let first = self.ty()?;
                let (implements, target) = if self.take("for") {
                    (Some((at, first)), self.ty()?)
                } else {
                    (None, first)
                };
                let (owner, args) = match target {
                    Ty::Named(n) => (n, vec![]),
                    Ty::Apply(n, ts) => (n, ts),
                    _ => return err(at, "expected a local impl receiver"),
                };
                if args != vars.iter().cloned().map(Ty::Named).collect::<Vec<_>>() {
                    return err(
                        at,
                        "impl must repeat its type parameters on the receiver type",
                    );
                }
                self.expect("{")?;
                if let Some((pos, t)) = &implements {
                    program
                        .impls
                        .push((*pos, t.clone(), owner.clone(), vars.clone()));
                } else if self.peek() == "}" {
                    return err(at, "empty impl");
                }
                while !self.take("}") {
                    let pos = self.at();
                    let public = self.take("pub");
                    let verified = self.modifiers()?;
                    self.expect("fn")?;
                    let mut method =
                        self.function(pos, public, verified, Some((&owner, &vars)), None)?;
                    method.implements = implements.clone();
                    program.functions.push(method);
                }
            } else if matches!(self.peek(), "struct" | "enum") {
                let is_enum = self.peek() == "enum";
                self.i += 1;
                let name = self.name()?;
                let generics = self.params()?;
                self.expect("{")?;
                let mut fields = vec![];
                while self.peek() != "}"
                    && !(self.peek() == "invariant"
                        && self.tokens.get(self.i + 1).is_some_and(|x| x.text == "("))
                {
                    let n = self.name()?;
                    let t = if is_enum {
                        if self.take("(") {
                            let t = self.ty()?;
                            if t == Ty::Void {
                                return err(at, "omit parentheses for a unit variant");
                            }
                            self.expect(")")?;
                            t
                        } else {
                            Ty::Void
                        }
                    } else {
                        self.expect(":")?;
                        self.ty()?
                    };
                    fields.push((n, t));
                    if !self.take(",") {
                        break;
                    }
                }
                let mut r = Record {
                    public,
                    generics,
                    at,
                    name,
                    is_enum,
                    fields,
                    invariants: vec![],
                };
                while self.take("invariant") {
                    if is_enum
                        || !r.generics.is_empty()
                        || !r
                            .fields
                            .iter()
                            .all(|(_, t)| matches!(t, Ty::Int | Ty::Bool))
                    {
                        return err(at, "struct invariants require concrete int or bool fields");
                    }
                    self.expect("(")?;
                    let mut e = self.expr(0)?;
                    self.expect(")")?;
                    crate::contracts::validate(&mut e, Some(&crate::contracts::fields(&r)), false)?;
                    r.invariants.push(e);
                    self.take(",");
                }
                self.expect("}")?;
                if !derives.is_empty() {
                    attributes.push((program.types.len(), derives));
                }
                program.types.push(r);
            } else {
                return err(at, "expected fn, struct, enum or import");
            }
        }
        for (index, items) in attributes {
            let r = &program.types[index];
            derive::expand(r, &items, &mut program.functions, &mut imports)?;
        }
        for f in &program.functions {
            if let Some((owner, _)) = f.method() {
                if !program
                    .types
                    .iter()
                    .any(|r| r.name == owner && r.generics.len() == f.receiver_vars)
                {
                    return err(
                        f.at,
                        "impl requires a local struct or enum with matching type arity",
                    );
                }
            }
        }
        Ok(Unit { program, imports })
    }
    fn deeper(&mut self) -> Res<()> {
        self.depth += 1;
        if self.depth > 128 {
            return err(self.at(), "nesting limit exceeded");
        }
        Ok(())
    }
    fn block(&mut self) -> Res<Block> {
        self.deeper()?;
        self.expect("{")?;
        let mut b = vec![];
        while !self.take("}") {
            if self.peek().is_empty() {
                return err(self.at(), "missing '}' at end of block");
            }
            b.push(self.stmt()?);
            self.take(";");
        }
        self.depth -= 1;
        Ok(b)
    }
    fn stmt(&mut self) -> Res<Stmt> {
        use Statement::*;
        let at = self.at();
        if self.peek() == "@" {
            return err(at, "unexpected character @ inside function body");
        }
        let kind = if matches!(self.peek(), "let" | "var") {
            let mutable = self.peek() == "var";
            self.i += 1;
            let name = self.name()?;
            let hint = if self.take(":") {
                Some(self.ty()?)
            } else {
                None
            };
            self.expect("=")?;
            Bind {
                name,
                mutable,
                hint,
                value: self.expr(0)?,
                slot: 0,
            }
        } else if self.take("match") {
            let value = self.expr(0)?;
            self.expect("{")?;
            let mut arms = vec![];
            while !self.take("}") {
                let at = self.at();
                if arms.len() >= 128 {
                    return err(at, "match arm limit exceeded");
                }
                let variant = self.name()?;
                let binding = if self.take("(") {
                    let name = self.name()?;
                    self.expect(")")?;
                    Some(name)
                } else {
                    None
                };
                self.expect("=>")?;
                arms.push(Arm {
                    at,
                    variant,
                    binding,
                    body: if self.peek() == "{" {
                        self.block()?
                    } else {
                        vec![Stmt {
                            at: self.at(),
                            kind: Eval(self.expr(0)?),
                        }]
                    },
                });
                self.take(",");
            }
            Match(value, arms)
        } else if self.take("arena") {
            Arena(self.block()?)
        } else if self.take("if") {
            let cond = self.expr(0)?;
            let yes = self.block()?;
            let no = if self.take("else") {
                if self.peek() == "if" {
                    self.deeper()?;
                    let tail = self.stmt()?;
                    self.depth -= 1;
                    vec![tail]
                } else {
                    self.block()?
                }
            } else {
                vec![]
            };
            If(cond, yes, no)
        } else if self.take("for") {
            let name = self.name()?;
            self.expect("in")?;
            let source = self.expr(0)?;
            let end = if self.take("..") {
                Some(self.expr(0)?)
            } else {
                None
            };
            For {
                name,
                slot: 0,
                source,
                end,
                body: self.block()?,
            }
        } else if self.take("while") {
            While(self.expr(0)?, self.block()?)
        } else if self.take("return") {
            Return(if self.newline() || matches!(self.peek(), ";" | "}") {
                None
            } else {
                Some(self.expr(0)?)
            })
        } else if self.take("break") {
            Break
        } else if self.take("continue") {
            Continue
        } else {
            let lhs = self.expr(0)?;
            if !self.newline()
                && matches!(
                    self.peek(),
                    "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "&=" | "|=" | "^="
                )
            {
                let op = self.peek().to_owned();
                self.i += 1;
                Assign(lhs, op, self.expr(0)?)
            } else {
                Eval(lhs)
            }
        };
        Ok(Stmt { at, kind })
    }
    // Preserve the ordinary branch scopes. A value block has a final
    // expression on every edge and never evaluates an unselected arm.
    fn yields(block: &mut Block, at: usize) -> Res<()> {
        use Statement::*;
        let Some(last) = block.last_mut() else {
            return err(at, "expected a value on every branch");
        };
        match &mut last.kind {
            Eval(e) => last.kind = Yield(std::mem::replace(e, Expr::new(at, Kind::Int(0)))),
            If(_, left, right) => {
                Self::yields(left, at)?;
                Self::yields(right, at)?;
            }
            Match(_, arms) => {
                for a in arms {
                    Self::yields(&mut a.body, a.at)?;
                }
            }
            _ => return err(last.at, "expected an expression at the end of this branch"),
        }
        Ok(())
    }
    fn expr(&mut self, min: u8) -> Res<Expr> {
        self.deeper()?;
        let at = self.at();
        let token = &self.tokens[self.i];
        let kind = match &token.kind {
            Token::Num => {
                let s = token.text;
                self.i += 1;
                if s.contains(['.', 'e', 'E']) {
                    let v = s
                        .parse::<f64>()
                        .map_err(|_| Error(at, "invalid float".into()))?;
                    if !v.is_finite() {
                        return err(at, "float out of range");
                    }
                    Kind::Float(v)
                } else {
                    Kind::Int(
                        s.parse()
                            .map_err(|_| Error(at, "integer out of range".into()))?,
                    )
                }
            }
            Token::Char(c) => {
                self.i += 1;
                Kind::Int(*c as i64)
            }
            Token::Format(parts) => {
                self.i += 1;
                interpolate::lower(at, token.text, parts, self.depth)?
            }
            Token::Text(s) => {
                self.i += 1;
                Kind::Str(s.clone())
            }
            _ => match self.peek() {
                "(" => {
                    self.i += 1;
                    let e = self.expr(0)?;
                    self.expect(")")?;
                    e.kind
                }
                "[" => {
                    self.i += 1;
                    let mut es = vec![];
                    while self.peek() != "]" {
                        es.push(self.expr(0)?);
                        if !self.take(",") {
                            break;
                        }
                    }
                    self.expect("]")?;
                    Kind::Array(es)
                }
                "await" | "spawn" => {
                    let op = self.peek().to_owned();
                    self.i += 1;
                    Kind::Unary(op, Box::new(self.expr(12)?))
                }
                "-" | "!" | "not" | "~" => {
                    let op = self.peek().to_owned();
                    self.i += 1;
                    if op == "-" && self.take("9223372036854775808") {
                        Kind::Int(i64::MIN)
                    } else {
                        Kind::Unary(op, Box::new(self.expr(11)?))
                    }
                }
                "forall" | "exists"
                    if self.tokens.get(self.i + 2).is_some_and(|t| t.text == "in") =>
                {
                    let all = self.peek() == "forall";
                    self.i += 1;
                    let name = self.name()?;
                    self.expect("in")?;
                    let lo = self.expr(0)?;
                    self.expect("..")?;
                    let hi = self.expr(0)?;
                    self.expect("=>")?;
                    let body = self.expr(0)?;
                    crate::contracts::quantifier(all, &name, lo, hi, body)?
                }
                "if" | "match" => {
                    let mut body = vec![self.stmt()?];
                    Self::yields(&mut body, at)?;
                    Kind::Region(body)
                }
                "move"
                    if matches!(self.tokens[self.i + 1].kind, Token::Word)
                        && !self.tokens[self.i + 1].line_break
                        && !KEYWORDS.contains(&self.tokens[self.i + 1].text) =>
                {
                    self.i += 1;
                    let pos = self.at();
                    let name = self.name()?;
                    Kind::Call(
                        "move".into(),
                        vec![Arg {
                            value: Expr::new(pos, Kind::Name(name)),
                            exclusive: false,
                            consumes: false,
                        }],
                    )
                }
                "|" | "||" | "move"
                    if self.peek() != "move"
                        || matches!(self.tokens[self.i + 1].text, "|" | "||") =>
                {
                    let moving = self.take("move");
                    let mut params = vec![];
                    let mut inputs = vec![];
                    if !self.take("||") {
                        self.expect("|")?;
                        while self.peek() != "|" {
                            let exclusive = self.take("inout");
                            params.push((self.name()?, exclusive));
                            inputs.push(if self.take(":") {
                                Some(self.ty()?)
                            } else {
                                None
                            });
                            if !self.take(",") {
                                break;
                            }
                        }
                        self.expect("|")?;
                    }
                    let output = if self.take("->") {
                        Some(self.ty()?)
                    } else {
                        None
                    };
                    let spec = (moving
                        || params.is_empty()
                        || inputs.iter().any(Option::is_some)
                        || output.is_some())
                    .then_some(LambdaSpec {
                        inputs,
                        output,
                        moving,
                    });
                    let body = if self.peek() == "{" {
                        let mut body = self.block()?;
                        if spec.is_none()
                            && params.len() == 1
                            && body.last().is_some_and(|s| {
                                matches!(s.kind, Statement::If(..) | Statement::Match(..))
                            })
                        {
                            let tail = body.pop().unwrap();
                            let pos = tail.at;
                            let mut region = vec![tail];
                            Self::yields(&mut region, pos)?;
                            body.push(Stmt {
                                at: pos,
                                kind: Statement::Eval(Expr::new(pos, Kind::Region(region))),
                            });
                        }
                        body
                    } else {
                        vec![Stmt {
                            at: self.at(),
                            kind: Statement::Eval(self.expr(0)?),
                        }]
                    };
                    Kind::Lambda(params, body, spec)
                }
                "true" | "false" => {
                    let b = self.peek() == "true";
                    self.i += 1;
                    Kind::Bool(b)
                }
                _ => self.identifier()?,
            },
        };
        let mut lhs = Expr::new(at, kind);
        let mut chain = 0;
        loop {
            // Postfix ? unwraps the completed result, not the future.
            if self.newline() || min == 12 && self.peek() == "?" {
                break;
            }
            chain += 1;
            if chain > 256 {
                return err(at, "expression too long, use a local binding");
            }
            if self.take("?") {
                lhs = Expr::new(
                    at,
                    Kind::Call(
                        "$try".into(),
                        vec![Arg {
                            consumes: false,
                            exclusive: false,
                            value: lhs,
                        }],
                    ),
                );
            } else if self.peek() == "(" {
                lhs = Expr::new(
                    at,
                    Kind::Method(Box::new(lhs), "$invoke".into(), self.args()?),
                );
            } else if self.take("[") {
                let idx = Box::new(self.expr(0)?);
                lhs = Expr::new(
                    at,
                    if self.take("..") {
                        Kind::Slice(Box::new(lhs), idx, Box::new(self.expr(0)?))
                    } else {
                        Kind::Index(Box::new(lhs), idx)
                    },
                );
                self.expect("]")?;
            } else if self.take(".") {
                let name = self.name()?;
                lhs = Expr::new(
                    at,
                    if !self.newline() && self.peek() == "(" {
                        Kind::Method(Box::new(lhs), name, self.args()?)
                    } else {
                        Kind::Field(Box::new(lhs), name, 0)
                    },
                );
            } else {
                let p = match self.peek() {
                    "or" | "||" => 1,
                    "and" | "&&" => 2,
                    "==" | "!=" => 3,
                    "<" | ">" | "<=" | ">=" => 4,
                    "|" => 5,
                    "^" => 6,
                    "&" => 7,
                    "<<" | ">>" => 8,
                    "+" | "-" => 9,
                    "*" | "/" | "%" => 10,
                    _ => break,
                };
                if p < min {
                    break;
                }
                let op = self.peek().to_owned();
                self.i += 1;
                let rhs = self.expr(p + 1)?;
                lhs = Expr::new(at, Kind::Binary(op, Box::new(lhs), Box::new(rhs)));
            }
        }
        self.depth -= 1;
        Ok(lhs)
    }
}
