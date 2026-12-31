//! Lower exhaustive matches into existing structured control flow so all
//! exits and moved-value joins use the same checks as handwritten branches.
use super::*;
use std::collections::HashSet;

fn bind(at: usize, name: String, value: Expr) -> Stmt {
    Stmt {
        at,
        kind: Statement::Bind {
            name,
            mutable: false,
            hint: None,
            value,
            slot: 0,
        },
    }
}

fn call(at: usize, name: String, x: Expr) -> Expr {
    Expr::new(
        at,
        Kind::Call(
            name,
            vec![Arg {
                value: x,
                exclusive: false,
                consumes: false,
            }],
        ),
    )
}

impl Builder<'_> {
    pub(super) fn patterns(
        &mut self,
        s: &Scope,
        at: usize,
        value: &mut Expr,
        r: &Record,
        arms: Vec<Arm>,
    ) -> Res<Block> {
        let temp = format!("$match{at}");
        let mut seen = HashSet::new();
        let mut branches = vec![];
        for Arm {
            at,
            variant,
            binding,
            mut body,
        } in arms
        {
            let Some((_, ty)) = r.fields.iter().find(|(case, _)| *case == variant) else {
                return err(at, format!("unknown variant '{variant}' in {}", r.name));
            };
            if !seen.insert(variant.clone()) {
                return err(at, format!("duplicate match arm '{variant}'"));
            }
            if binding.is_some() == (*ty == Ty::Void) {
                return err(
                    at,
                    if binding.is_some() {
                        "unit variant has no payload"
                    } else {
                        "expected payload binding, use (_) to discard it"
                    },
                );
            }
            let load = || Expr::new(at, Kind::Name(temp.clone()));
            if let Some(name) = binding.filter(|n| n != "_") {
                self.locals.push((name.clone(), ty.clone()));
                self.block(s, &mut body)?;
                self.locals.pop();
                let owned = call(at, "move".into(), load());
                body.insert(0, bind(at, name, call(at, format!("$as{variant}"), owned)));
            } else {
                self.block(s, &mut body)?;
            }
            branches.push((at, variant, body));
        }
        let missing: Vec<_> = r
            .fields
            .iter()
            .filter(|(v, _)| !seen.contains(v))
            .map(|(v, _)| v.as_str())
            .collect();
        if !missing.is_empty() || branches.is_empty() {
            return err(
                at,
                format!("non-exhaustive match, missing {}", missing.join(", ")),
            );
        }
        let mut tail = branches.pop().unwrap().2;
        while let Some((at, variant, body)) = branches.pop() {
            let test = call(
                at,
                format!("$is{variant}"),
                Expr::new(at, Kind::Name(temp.clone())),
            );
            tail = vec![Stmt {
                at,
                kind: Statement::If(test, body, tail),
            }];
        }
        tail.insert(
            0,
            bind(
                at,
                temp,
                std::mem::replace(value, Expr::new(at, Kind::Int(0))),
            ),
        );
        Ok(tail)
    }
}
