// Keep the outer spelling as one formatter token. Holes are real expressions
// with offsets in the original source, including for editor diagnostics.
use super::*;

#[derive(Debug)]
pub(super) enum Part {
    Text(Vec<u8>),
    Hole(usize, usize),
}

pub(super) fn close(bytes: &[u8], start: usize) -> Res<usize> {
    let mut depth = 0;
    let mut i = start;
    let mut quote = None;
    while let Some(&c) = bytes.get(i) {
        if c == b'\n' {
            break;
        }
        if let Some(q) = quote {
            if c == b'\\' {
                i += 1;
            } else if c == q {
                quote = None;
            }
        } else {
            match c {
                b'\'' | b'"' => quote = Some(c),
                b'{' => depth += 1,
                b'}' if depth == 0 => return Ok(i),
                b'}' => depth -= 1,
                _ => (),
            }
        }
        i += 1;
    }
    err(start - 1, "unterminated interpolation")
}

// Expand to the same Vec[u8] operations as bytes.Buf. A scoped temporary
// cannot shadow user names or escape. Evaluate each expression exactly once.
pub(super) fn lower(at: usize, text: &str, parts: &[Part], depth: usize) -> Res<Kind> {
    let name = format!("$fmt{at}");
    let arg = |value, exclusive| Arg {
        value,
        exclusive,
        consumes: false,
    };
    let local = || Expr::new(at, Kind::Name(name.clone()));
    let mut body = vec![Stmt {
        at,
        kind: Statement::Bind {
            name: name.clone(),
            mutable: true,
            hint: None,
            value: Expr::new(at, Kind::Apply("Vec".into(), vec![Ty::U8], None, vec![])),
            slot: 0,
        },
    }];
    for part in parts {
        let value = match part {
            Part::Text(bytes) => Expr::new(at, Kind::Str(bytes.clone())),
            Part::Hole(lo, hi) => {
                let offset = at + lo;
                let mut tokens =
                    lex(&text[*lo..*hi]).map_err(|Error(i, s)| Error(i + offset, s))?;
                for t in &mut tokens {
                    t.at += offset;
                }
                let mut p = Parser {
                    tokens,
                    i: 0,
                    depth,
                };
                if p.peek().is_empty() {
                    return err(offset, "empty interpolation");
                }
                let value = p.expr(0)?;
                if !p.peek().is_empty() {
                    return err(p.at(), "expected end of interpolation");
                }
                Expr::new(
                    value.at,
                    Kind::Method(Box::new(value), "$show".into(), vec![]),
                )
            }
        };
        let append = Kind::Call(
            "extend_bytes".into(),
            vec![arg(local(), true), arg(value, false)],
        );
        body.push(Stmt {
            at,
            kind: Statement::Eval(Expr::new(at, append)),
        });
    }
    let result = Kind::Call("byte_string".into(), vec![arg(local(), false)]);
    body.push(Stmt {
        at,
        kind: Statement::Yield(Expr::new(at, result)),
    });
    Ok(Kind::Region(body))
}
