//! Recompute verification from source before issuing or comparing a receipt.
//! Do not deserialize an external claim into proof state.
use crate::{digest::sha256, report::quote, sdir::Module, Loader};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub enum Request {
    Issue,
    Check(PathBuf),
}

impl Request {
    pub fn finish(self, loader: &Loader, module: &Module) -> Result<i32, String> {
        // Traversal order is source import order. Bind the graph by index,
        // independent of the absolute checkout path or symlink spelling.
        let mut sources = Vec::new();
        for (src, unit) in loader.sources.iter().zip(&loader.modules) {
            let mut edges: Vec<_> = unit.imports.iter().collect();
            edges.sort_unstable();
            let imports = edges
                .into_iter()
                .map(|(name, id)| format!("{}:{id}", quote(name)))
                .collect::<Vec<_>>()
                .join(",");
            sources.push(format!(
                r#"{{"embedded":{},"imports":{{{imports}}},"sha256":"{}"}}"#,
                !src.path.is_absolute(),
                sha256(src.text.as_bytes())
            ));
        }
        let mut kinds = BTreeMap::<&str, usize>::new();
        let mut sites = Vec::new();
        let user = |at| loader.sources.partition_point(|s| s.offset <= at) - 1;
        for proof in &module.proofs {
            let f = &module.functions[proof.owner];
            let id = user(f.at);
            let src = &loader.sources[id];
            if !src.path.is_absolute() {
                continue;
            }
            if !proof.discharged {
                return Err("cannot certify an unproved obligation".into());
            }
            *kinds.entry(proof.kind).or_default() += 1;
            let at = module.values[proof.id].at;
            let pos = user(at);
            sites.push(format!(
                "{id}/{} {pos}/{} {}\n",
                f.at - src.offset,
                at - loader.sources[pos].offset,
                proof.kind
            ));
        }
        sites.sort_unstable();
        let proofs = sha256(sites.concat().as_bytes());
        let counts = kinds
            .into_iter()
            .map(|(name, n)| format!("{}:{n}", quote(name)))
            .collect::<Vec<_>>()
            .join(",");
        let functions = module
            .functions
            .iter()
            .filter(|f| loader.sources[user(f.at)].path.is_absolute())
            .count();
        let lock = loader
            .lock_hash
            .as_deref()
            .map_or_else(|| "null".into(), quote);
        let payload = format!(
            r#"{{"compiler":"{}","functions":{functions},"lock_sha256":{lock},"obligations":{{{counts}}},"proof_sites_sha256":"{proofs}","schema":"sdeep.verify/1","scope":"user-and-package","sources":[{}]}}"#,
            env!("CARGO_PKG_VERSION"),
            sources.join(",")
        );
        let digest = sha256(payload.as_bytes());
        let record = format!("{{\"payload\":{payload},\"sha256\":\"{digest}\"}}\n");
        match self {
            Self::Issue => print!("{record}"),
            Self::Check(file) => {
                if crate::read_text(&file, record.len())? != record {
                    return Err("verification certificate mismatch".into());
                }
                println!("verified certificate {digest}");
            }
        }
        Ok(0)
    }
}
