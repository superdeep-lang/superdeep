//! A type parameter may itself be structural. Expand only the structural
//! layers. Preserve the nominal identity of each leaf, even across modules.
use super::*;

impl Builder<'_> {
    fn structural(&self, ty: &Ty, scope: &mut Scope) -> Ty {
        match ty {
            Ty::Vector(item) => Ty::Apply("Vec".into(), vec![self.structural(item, scope)]),
            Ty::Named(n) => {
                if let Some((u, name, args)) = self.origins.get(n) {
                    if *u + 1 == self.units.len()
                        && matches!(name.as_str(), "Box" | "Option" | "Result")
                    {
                        return Ty::Apply(
                            name.clone(),
                            args.iter().map(|t| self.structural(t, scope)).collect(),
                        );
                    }
                }
                let leaf = format!("$leaf{}", scope.vars.len());
                scope.vars.insert(leaf.clone(), ty.clone());
                Ty::Named(leaf)
            }
            _ => ty.clone(),
        }
    }

    pub(super) fn specialize_derive(&self, scope: &mut Scope, f: &mut Function) -> Res<()> {
        use crate::syntax::derive;
        if f.name.starts_with("$read") {
            if let Ty::Apply(_, args) = &f.ret {
                if let Some(Ty::Named(n)) = args.first() {
                    if let Some(t) = scope.vars.get(n).cloned() {
                        let tree = self.structural(&t, scope);
                        if !matches!(tree, Ty::Named(_)) {
                            f.body = derive::specialized_reader(&tree, f, n)?;
                        }
                    }
                }
            }
            return Ok(());
        }
        let attr = match f.method() {
            Some((_, "debug")) => "Debug",
            Some((_, "to_json")) => "Json",
            _ if f.name.starts_with("$eq_") => "Eq",
            _ => return Ok(()),
        };
        let Some(r) = self.units[scope.unit]
            .program
            .types
            .iter()
            .find(|r| r.at == f.at)
        else {
            return Ok(());
        };
        let mut r = r.clone();
        let mut types = HashMap::new();
        for n in &r.generics {
            let ty = scope.vars[n].clone();
            let shape = self.structural(&ty, scope);
            if matches!(shape, Ty::Apply(..)) {
                types.insert(n.clone(), shape);
            }
        }
        if types.is_empty() {
            return Ok(());
        }
        for (_, field) in &mut r.fields {
            *field = traits::substitute(field, &types);
        }
        let mut functions = vec![];
        derive::expand(&r, &[attr.into()], &mut functions, &mut vec![])?;
        f.body = functions
            .into_iter()
            .find(|m| m.name == f.name)
            .unwrap()
            .body;
        Ok(())
    }
}
