//! Private compiler-versioned representation. All reads follow verification
//! of the file key, length and payload checksum. No native memory images.
//! Positions are relative to the source, operands to the current function.
use crate::{sdir as ir, syntax as ast};

pub(super) struct Encoder {
    pub buf: Vec<u8>,
    pub offset: usize,
    pub first: usize,
    pub interface: bool,
    pub projection: Option<Vec<usize>>,
}
impl Encoder {
    pub fn new(offset: usize) -> Self {
        Self {
            buf: vec![],
            offset,
            first: 0,
            interface: false,
            projection: None,
        }
    }
    fn pos(&mut self, n: usize) {
        let p = if self.interface {
            0
        } else {
            n.wrapping_sub(self.offset)
        };
        p.put(self);
    }
    fn id(&mut self, n: usize) {
        let i = n - self.first;
        self.projection.as_ref().map_or(i, |m| m[i]).put(self)
    }
}
pub(super) struct Decoder<'a> {
    pub buf: &'a [u8],
    pub offset: usize,
    pub first: usize,
}
impl<'a> Decoder<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (v, tail) = self.buf.split_at_checked(n)?;
        self.buf = tail;
        Some(v)
    }
    fn pos(&mut self) -> Option<usize> {
        Some(usize::get(self)?.wrapping_add(self.offset))
    }
    fn id(&mut self) -> Option<usize> {
        self.first.checked_add(usize::get(self)?)
    }
}
pub(super) trait Wire: Sized {
    fn put(&self, w: &mut Encoder);
    fn get(r: &mut Decoder) -> Option<Self>;
}
impl Wire for u8 {
    fn put(&self, w: &mut Encoder) {
        w.buf.push(*self)
    }
    fn get(r: &mut Decoder) -> Option<Self> {
        Some(r.take(1)?[0])
    }
}
impl Wire for bool {
    fn put(&self, w: &mut Encoder) {
        (*self as u8).put(w)
    }
    fn get(r: &mut Decoder) -> Option<Self> {
        match u8::get(r)? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}
macro_rules! number {
    ($t:ty) => {
        impl Wire for $t {
            fn put(&self, w: &mut Encoder) {
                w.buf.extend_from_slice(&self.to_le_bytes())
            }
            fn get(r: &mut Decoder) -> Option<Self> {
                Some(Self::from_le_bytes(
                    r.take(size_of::<Self>())?.try_into().ok()?,
                ))
            }
        }
    };
}
number!(i64);
number!(f64);
impl Wire for usize {
    fn put(&self, w: &mut Encoder) {
        let mut n = *self;
        while n >= 128 {
            w.buf.push(n as u8 | 128);
            n >>= 7
        }
        w.buf.push(n as u8)
    }
    fn get(r: &mut Decoder) -> Option<Self> {
        let mut n = 0;
        for shift in (0..usize::BITS).step_by(7) {
            let x = u8::get(r)?;
            n |= usize::from(x & 127) << shift;
            if x < 128 {
                return Some(n);
            }
        }
        None
    }
}
impl Wire for String {
    fn put(&self, w: &mut Encoder) {
        self.len().put(w);
        w.buf.extend_from_slice(self.as_bytes())
    }
    fn get(r: &mut Decoder) -> Option<Self> {
        let n = usize::get(r)?;
        String::from_utf8(r.take(n)?.to_vec()).ok()
    }
}
impl Wire for &'static str {
    fn put(&self, w: &mut Encoder) {
        self.to_string().put(w)
    }
    fn get(r: &mut Decoder) -> Option<Self> {
        let s = String::get(r)?;
        crate::numeric::VECTORS
            .iter()
            .copied()
            .chain([
                "assert",
                "bounds",
                "division",
                "ensures",
                "requires",
                "invariant",
                "range",
                "overflow",
                "slice",
                "shift",
                "termination",
            ])
            .find(|&k| k == s)
    }
}
impl<T: Wire> Wire for Vec<T> {
    fn put(&self, w: &mut Encoder) {
        self.len().put(w);
        for v in self {
            v.put(w)
        }
    }
    fn get(r: &mut Decoder) -> Option<Self> {
        let n = usize::get(r)?;
        if n > r.buf.len() {
            return None;
        }
        let mut v = Vec::with_capacity(n.min(65536));
        for _ in 0..n {
            v.push(T::get(r)?)
        }
        Some(v)
    }
}
impl<T: Wire> Wire for Box<T> {
    fn put(&self, w: &mut Encoder) {
        (**self).put(w)
    }
    fn get(r: &mut Decoder) -> Option<Self> {
        Some(Box::new(T::get(r)?))
    }
}
impl<T: Wire> Wire for Option<T> {
    fn put(&self, w: &mut Encoder) {
        self.is_some().put(w);
        if let Some(x) = self {
            x.put(w)
        }
    }
    fn get(r: &mut Decoder) -> Option<Self> {
        Some(if bool::get(r)? {
            Some(T::get(r)?)
        } else {
            None
        })
    }
}
impl<A: Wire> Wire for (String, A) {
    fn put(&self, w: &mut Encoder) {
        self.0.put(w);
        self.1.put(w)
    }
    fn get(r: &mut Decoder) -> Option<Self> {
        Some((String::get(r)?, A::get(r)?))
    }
}
// Declaration positions in imports, impl blocks and implemented traits.
impl<A: Wire> Wire for (usize, A) {
    fn put(&self, w: &mut Encoder) {
        w.pos(self.0);
        self.1.put(w)
    }
    fn get(r: &mut Decoder) -> Option<Self> {
        Some((r.pos()?, A::get(r)?))
    }
}
impl Wire for (usize, ast::Ty, String, Vec<String>) {
    fn put(&self, w: &mut Encoder) {
        w.pos(self.0);
        self.1.put(w);
        self.2.put(w);
        self.3.put(w)
    }
    fn get(r: &mut Decoder) -> Option<Self> {
        Some((r.pos()?, Wire::get(r)?, Wire::get(r)?, Wire::get(r)?))
    }
}

macro_rules! put {
    ($w:ident,$x:expr,ids) => {{
        ($x).len().put($w);
        for n in $x {
            $w.id(*n)
        }
    }};
    ($w:ident,$x:expr,at) => {
        $w.pos(*$x)
    };
    ($w:ident,$x:expr,id) => {
        $w.id(*$x)
    };
    ($w:ident,$x:expr,id2) => {
        $w.id(*$x)
    };
    ($w:ident,$x:expr,id3) => {
        $w.id(*$x)
    };
    ($w:ident,$x:expr,$k:ident) => {
        ($x).put($w)
    };
}
macro_rules! get {
    ($r:ident,ids) => {{
        let n = usize::get($r)?;
        if n > $r.buf.len() {
            return None;
        }
        (0..n).map(|_| $r.id()).collect::<Option<Vec<_>>>()?
    }};
    ($r:ident,at) => {
        $r.pos()?
    };
    ($r:ident,id) => {
        $r.id()?
    };
    ($r:ident,id2) => {
        $r.id()?
    };
    ($r:ident,id3) => {
        $r.id()?
    };
    ($r:ident,$k:ident) => {
        Wire::get($r)?
    };
}
macro_rules! record {
    ($t:ty,$($key:ident),+)=>{impl Wire for $t{
        fn put(&self,w:&mut Encoder){$(put!(w,&self.$key,$key);)+}
        fn get(r:&mut Decoder)->Option<Self>{Some(Self{$($key:get!(r,$key)),+})}
    }}
}
macro_rules! variants{
    ($t:ty,$($tag:literal:$name:ident $(($($x:ident),+))? $({$($y:ident),+})?),+)=>{impl Wire for $t{
        fn put(&self,w:&mut Encoder){
            match self{
                $(Self::$name $(($($x),+))? $({$($y),+})?=>{
                    w.buf.push($tag);
                    $($(put!(w,$x,$x);)+)?
                    $($(put!(w,$y,$y);)+)?
                })+
            }
        }
        fn get(r:&mut Decoder)->Option<Self>{
            Some(match u8::get(r)?{
                $($tag=>Self::$name $(($(get!(r,$x)),+))? $({$($y:get!(r,$y)),+})?,)+
                _=>return None,
            })
        }
    }}
}

variants!(ast::Ty,0:Void,1:Simd(n),2:Mask(n),3:Pointer(m),4:Int,5:U8,6:U16,7:U32,8:U64,9:I32,10:F32,11:Float,12:Bool,13:Str,14:Named(n),15:Vector(t),16:Apply(n,args),17:Array(t));
variants!(ast::CallMode,0:Sync,1:Await,2:Spawn);
variants!(ast::Statement,0:Bind{name,mutable,hint,value,slot},1:Assign(a,op,b),2:Eval(e),3:Yield(e),4:Return(e),5:If(c,a,b),6:While(c,b),7:Arena(b),8:Match(e,arms),9:Scope(b),10:For{name,slot,source,end,body},11:Break,12:Continue);
variants!(ast::Kind,0:Int(n),1:Float(n),2:Bool(n),3:Str(s),4:Name(n),5:Method(x,n,args),6:Region(b),7:Lambda(p,b,s),8:Local(n),9:Tag(n),10:Array(v),11:Apply(n,t,v,args),12:Call(n,args),13:Unary(op,a),14:Binary(op,a,b),15:Index(x,i),16:Slice(x,a,b),17:Field(x,n,i));
record!(ast::Unit, program, imports);
record!(
    ast::Program,
    foreign,
    impls,
    dispatch,
    traits,
    types,
    functions
);
record!(ast::Dispatch, declaration, name, params, ret, op);
variants!(ast::DispatchOp,0:Pack{methods,closure},1:Invoke(i));
record!(ast::Trait, at, public, name, generics, methods);
record!(
    ast::Record,
    invariants,
    public,
    generics,
    at,
    name,
    is_enum,
    fields
);
record!(
    ast::Function,
    foreign,
    effects,
    bounds,
    implements,
    receiver_vars,
    verified,
    requires,
    ensures,
    map_impl,
    public,
    generics,
    at,
    name,
    params,
    ret,
    body
);
record!(ast::Effects, asynchronous, pure, no_panic, total, checked);
record!(ast::Param, consumes, name, ty, exclusive);
record!(ast::Link, framework, library, platform);
record!(ast::Stmt, at, kind);
record!(ast::Arm, at, variant, binding, body);
record!(ast::LambdaSpec, inputs, output, moving);
record!(ast::Expr, mode, op, at, kind, ty);
record!(ast::Arg, consumes, exclusive, value);

// SDIR is saved before SSA, histogram formation and scan fusion. Only the
// operand indexes are relative. Local slots and field indexes stay intact.
record!(ir::Value, mode, at, ty, kind);
impl Wire for ir::Arg {
    fn put(&self, w: &mut Encoder) {
        self.consumes.put(w);
        self.exclusive.put(w);
        w.id(self.value)
    }
    fn get(r: &mut Decoder) -> Option<Self> {
        Some(Self {
            consumes: Wire::get(r)?,
            exclusive: Wire::get(r)?,
            value: r.id()?,
        })
    }
}
variants!(ir::Kind,0:Int(n),1:Float(n),2:Bool(n),3:Str(s),4:Tag(n),5:Region(b),6:Load(n),7:Ssa(n),8:Argument(n),9:Array(ids),10:Call(n,args),11:Unary(op,id),12:Binary(op,id,id2),13:Index(id,id2),14:Slice(id,id2,id3),15:Field(id,i));
impl Wire for ir::Statement {
    fn put(&self, w: &mut Encoder) {
        use ir::Statement::*;
        match self {
            Bind {
                borrowed,
                slot,
                value,
            } => {
                w.buf.push(0);
                borrowed.put(w);
                slot.put(w);
                w.id(*value)
            }
            Store(a, op, b) => {
                w.buf.push(1);
                w.id(*a);
                op.put(w);
                w.id(*b)
            }
            Eval(a) => {
                w.buf.push(2);
                w.id(*a)
            }
            Return(v) => {
                w.buf.push(3);
                v.map(|n| n - w.first).put(w)
            }
            If(c, a, b, _) => {
                w.buf.push(4);
                w.id(*c);
                a.put(w);
                b.put(w)
            }
            While(c, b, _) => {
                w.buf.push(5);
                w.id(*c);
                b.put(w)
            }
            Arena(b) => {
                w.buf.push(6);
                b.put(w)
            }
            Scope(b) => {
                w.buf.push(7);
                b.put(w)
            }
            For {
                slot,
                source,
                end,
                body,
                ..
            } => {
                w.buf.push(8);
                slot.put(w);
                w.id(*source);
                end.map(|n| n - w.first).put(w);
                body.put(w)
            }
            Break => w.buf.push(9),
            Continue => w.buf.push(10),
            _ => unreachable!("pre-optimization SDIR"),
        }
    }
    fn get(r: &mut Decoder) -> Option<Self> {
        use ir::Statement::*;
        Some(match u8::get(r)? {
            0 => Bind {
                borrowed: Wire::get(r)?,
                slot: Wire::get(r)?,
                value: r.id()?,
            },
            1 => Store(r.id()?, Wire::get(r)?, r.id()?),
            2 => Eval(r.id()?),
            3 => Return(Option::<usize>::get(r)?.map(|n| n + r.first)),
            4 => If(r.id()?, Wire::get(r)?, Wire::get(r)?, vec![]),
            5 => While(r.id()?, Wire::get(r)?, vec![]),
            6 => Arena(Wire::get(r)?),
            7 => Scope(Wire::get(r)?),
            8 => For {
                slot: Wire::get(r)?,
                source: r.id()?,
                end: Option::<usize>::get(r)?.map(|n| n + r.first),
                body: Wire::get(r)?,
                phis: vec![],
            },
            9 => Break,
            10 => Continue,
            _ => return None,
        })
    }
}
