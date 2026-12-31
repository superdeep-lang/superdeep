//! Closed set of primitive value types and intrinsic signatures. Both name
//! resolution and type checking use this table (including inferred generics).
use crate::syntax::{err, Res, Ty};
pub const VECTORS: &[&str] = &[
    "u8x16", "i32x4", "i32x8", "u32x4", "u32x8", "u64x4", "f32x4", "f32x8", "f64x4",
];
impl Ty {
    pub fn vector(&self) -> bool {
        matches!(self, Ty::Simd(_))
    }
    pub fn lane(&self) -> Ty {
        match self {
            Ty::Simd(n) => Ty::named(n.split_once('x').unwrap().0),
            _ => self.clone(),
        }
    }
    pub fn width(&self) -> usize {
        match self {
            Ty::Simd(n) => n.split_once('x').unwrap().1.parse().unwrap(),
            Ty::Mask(w) => *w,
            _ => 1,
        }
    }
}
pub fn constant(n: &str) -> Option<f64> {
    use std::f64::consts::*;
    Some(match n.strip_suffix("32").unwrap_or(n) {
        "PI" => PI,
        "TAU" => TAU,
        "E" => E,
        "INF" => f64::INFINITY,
        "NAN" => f64::NAN,
        _ => return None,
    })
}
pub fn builtin(n: &str) -> bool {
    n.starts_with("$math$") || n.starts_with("$simd$") || n.starts_with("$ptr$")
}
pub fn lookup(module: Option<&str>, n: &str) -> Option<String> {
    if matches!(n, "null_ptr" | "null_mut_ptr" | "is_null") {
        return Some(format!("$ptr${n}"));
    }
    let (prefix, op) = n.split_once('.').unwrap_or((n, "new"));
    if VECTORS.contains(&prefix) {
        return Some(format!("$simd${op}${prefix}"));
    }
    let m = module?;
    if matches!(
        (m, op),
        ("math", "radians" | "degrees") | ("simd", "blocks8")
    ) {
        return None;
    }
    Some(format!("${m}${op}"))
}
pub fn binary(at: usize, op: &str, x: &Ty, y: &Ty) -> Res<Ty> {
    if x == y {
        if matches!(op, "==" | "!=" | "<" | ">" | "<=" | ">=") {
            return Ok(Ty::Mask(x.width()));
        }
        if matches!(op, "+" | "-" | "*" | "/")
            || x.lane().integer() && matches!(op, "&" | "|" | "^" | "<<" | ">>")
        {
            return Ok(x.clone());
        }
    }
    if x.lane().integer() && *y == Ty::Int && matches!(op, "<<" | ">>") {
        return Ok(x.clone());
    }
    err(at, format!("invalid SIMD operands {x} {op} {y}"))
}
pub fn resolve(name: &str, ts: &[Ty], at: usize) -> Res<Ty> {
    use Ty::*;
    let (family, op) = name[1..].split_once('$').unwrap();
    let bad = || crate::syntax::Error(at, format!("invalid {family}.{op} arguments {ts:?}"));
    if family == "ptr" {
        return Ok(match (op, ts) {
            ("null_ptr", []) => Pointer(false),
            ("null_mut_ptr", []) => Pointer(true),
            ("is_null", [Pointer(_)]) => Bool,
            _ => return Err(bad()),
        });
    }
    if let Some((kind, n)) = op.split_once('$') {
        let t = Ty::named(n);
        let lane = t.lane();
        let ok = match (kind, ts) {
            ("splat", [x]) => *x == lane,
            ("new", xs) if xs.len() == t.width() => xs.iter().all(|x| *x == lane),
            ("new", [Simd(src)]) => matches!(
                (*src, n),
                ("i32x8", "f32x8") | ("f32x8", "i32x8") | ("u8x16", "u32x4")
            ),
            ("load", [Array(x) | Vector(x), Int]) => **x == lane,
            ("load", [Str, Int]) => lane == U8,
            _ => false,
        };
        return if ok { Ok(t) } else { Err(bad()) };
    }
    if family == "math" && ts.is_empty() && constant(op).is_some() {
        return Ok(if op.ends_with("32") { F32 } else { Float });
    }
    let x = ts.first().ok_or_else(bad)?;
    let same = ts.iter().all(|a| a == x);
    let lane = x.lane();
    if family == "math" {
        match (op, ts) {
            ("f32_from_bits", [U32]) => return Ok(F32),
            ("f32_to_bits", [F32]) => return Ok(U32),
            ("f64_from_bits", [U64]) => return Ok(Float),
            ("f64_to_bits", [Float]) => return Ok(U64),
            ("is_nan" | "is_inf" | "is_finite", [_]) if x.float() => return Ok(Bool),
            ("rotl32" | "rotr32", [U32 | Simd("u32x8" | "u32x4"), Int])
            | ("rotl64" | "rotr64", [U64 | Simd("u64x4"), Int])
            | ("clz32" | "ctz32" | "popcnt32" | "bswap32", [U32])
            | ("clz64" | "ctz64" | "popcnt64" | "bswap64", [U64]) => return Ok(x.clone()),
            _ if !x.float() => return Err(bad()),
            _ => (),
        }
    } else {
        match (op, ts) {
            ("store", [Array(item) | Vector(item), Int, v]) if v.vector() && v.lane() == **item => {
                return Ok(Void)
            }
            ("any" | "all", [Mask(_)]) => return Ok(Bool),
            ("movemask", [Mask(_)]) => return Ok(Int),
            ("select", [Mask(w), a, b]) if a.vector() && a == b && a.width() == *w => {
                return Ok(a.clone())
            }
            _ if !x.vector() => return Err(bad()),
            ("lane" | "extract", [_, Int]) | ("hsum" | "hmin" | "hmax", [_]) => return Ok(lane),
            ("replace", [_, Int, y]) if lane == *y => return Ok(x.clone()),
            ("rotl" | "rotr", [_, Int]) if lane.integer() => return Ok(x.clone()),
            _ => (),
        }
    }
    if same
        && match (op, ts.len()) {
            ("min" | "max", 2) | ("abs", 1) | ("clamp", 3) => true,
            (
                "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "exp" | "exp2" | "log" | "log2"
                | "log10" | "sqrt" | "cbrt" | "floor" | "ceil" | "round" | "trunc",
                1,
            )
            | ("atan2" | "pow" | "hypot", 2)
            | ("fma", 3) => lane.float(),
            _ => false,
        }
    {
        Ok(x.clone())
    } else {
        Err(bad())
    }
}
