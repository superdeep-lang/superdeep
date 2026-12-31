//! A full-sync language server. Documents are editor overlays, never
//! temporary files. Only analysis runs here, with no native compilation.
mod editor;
mod index;
mod json;

use crate::{bounds, report::quote, syntax};
use index::Snapshot;
use json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::{self, BufRead, Read, Write},
    path::{Path, PathBuf},
};

pub(crate) fn normalize(path: &Path) -> PathBuf {
    if let Ok(path) = path.canonicalize() {
        return path;
    }
    if let (Some(parent), Some(file)) = (path.parent(), path.file_name()) {
        if let Ok(base) = parent.canonicalize() {
            return base.join(file);
        }
    }
    path.to_owned()
}

fn path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    if !rest.starts_with('/') {
        return None;
    }
    let mut bytes = Vec::new();
    let mut chars = rest.bytes();
    while let Some(b) = chars.next() {
        let octet = if b == b'%' {
            let hex = |x: u8| (x as char).to_digit(16);
            (hex(chars.next()?)? * 16 + hex(chars.next()?)?) as u8
        } else {
            b
        };
        if octet == 0 {
            return None;
        }
        bytes.push(octet);
    }
    Some(normalize(Path::new(&String::from_utf8(bytes).ok()?)))
}
fn encoded_path(path: &Path) -> String {
    use std::fmt::Write;
    let mut text = String::new();
    for b in path.to_string_lossy().bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            text.push(b as char)
        } else {
            write!(text, "%{b:02X}").unwrap()
        }
    }
    text
}

// Source offsets count UTF-8 bytes. LSP defaults to UTF-16 code units.
fn position(text: &str, at: usize) -> String {
    let prefix = text.get(..at).unwrap_or(text);
    let line = prefix.bytes().filter(|&b| b == b'\n').count();
    let col = prefix.rsplit('\n').next().unwrap().encode_utf16().count();
    format!(r#"{{"line":{line},"character":{col}}}"#)
}
fn range(text: &str, a: usize, b: usize) -> String {
    format!(
        r#"{{"start":{},"end":{}}}"#,
        position(text, a),
        position(text, b)
    )
}
fn offset(text: &str, position: &Value) -> Option<usize> {
    let line = usize::try_from(position.number("line")?).ok()?;
    let mut col = usize::try_from(position.number("character")?).ok()?;
    let start = if line == 0 {
        0
    } else {
        text.match_indices('\n').nth(line - 1)?.0 + 1
    };
    let row = text[start..].split(['\n', '\r']).next()?;
    for (i, ch) in row.char_indices() {
        if col == 0 {
            return Some(start + i);
        }
        col = col.checked_sub(ch.len_utf16())?;
    }
    (col == 0).then_some(start + row.len())
}

#[derive(Default)]
struct Document {
    text: String,
    uri: String,
    version: Option<i32>,
    session: bounds::Session,
    snapshot: Snapshot,
}

#[derive(Default)]
struct Server {
    open: BTreeMap<PathBuf, Document>,
    // Clears must use the URI previously published, even after didClose.
    published: BTreeMap<String, PathBuf>,
    initialized: bool,
    shutdown: bool,
}

type Reply = Result<String, (i32, &'static str)>;
const INVALID: (i32, &str) = (-32602, "Invalid params");
const CAPABILITIES: &str = r#"{"capabilities":{"positionEncoding":"utf-16","textDocumentSync":{"openClose":true,"change":1,"save":{"includeText":true}},"workspaceSymbolProvider":true,"completionProvider":{"triggerCharacters":["."]},"codeActionProvider":{"codeActionKinds":["quickfix"]},"hoverProvider":true,"definitionProvider":true,"documentSymbolProvider":true,"documentFormattingProvider":true}}"#;

impl Server {
    fn source_uri(&self, root: &Document, file: &Path) -> String {
        if let Some(doc) = self.open.get(file) {
            return doc.uri.clone();
        }
        // Reuse the deepest client directory containing this import. Compare
        // canonical components, but keep the original authority and escaping.
        for (i, _) in root.uri.rmatch_indices('/') {
            let prefix = &root.uri[..=i];
            let Some(dir) = path(prefix) else { break };
            if let Ok(relative) = file.strip_prefix(dir) {
                return format!("{prefix}{}", encoded_path(relative));
            }
        }
        format!("file://{}", encoded_path(file))
    }

    fn refresh(
        &mut self,
        changed: PathBuf,
        changed_uri: String,
        all: bool,
        messages: &mut Vec<String>,
    ) {
        let overlays: HashMap<_, _> = self
            .open
            .iter()
            .map(|(path, d)| (path.clone(), d.text.clone()))
            .collect();
        for (root, d) in &mut self.open {
            if all || root == &changed || d.snapshot.depends_on(&changed) {
                d.snapshot = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    Snapshot::analyze(root, overlays.clone(), &mut d.session, &d.snapshot)
                })).unwrap_or_else(|_| {
                    d.session = bounds::Session::default();
                    let mut failed = Snapshot::default();
                    failed.diagnostics.insert(root.clone(), vec![format!(
                        r#"{{"range":{},"severity":1,"code":"compiler","source":"deep","message":"Analysis failed"}}"#,
                        range(&d.text, 0, 0)
                    )]);
                    failed
                });
            }
        }
        // An import can be shared across multiple roots. Merge duplicates
        // and clear diagnostics for every source that no longer contributes.
        let mut publish = std::mem::take(&mut self.published);
        let mut current = BTreeMap::<String, BTreeSet<&str>>::new();
        for d in self.open.values() {
            for (file, diags) in &d.snapshot.diagnostics {
                let uri = self.source_uri(d, file);
                self.published.insert(uri.clone(), file.clone());
                current
                    .entry(uri)
                    .or_default()
                    .extend(diags.iter().map(String::as_str));
            }
        }
        publish.extend(self.published.clone());
        publish.remove(&changed_uri);
        for (uri, p) in std::iter::once((changed_uri, changed)).chain(publish) {
            let doc = self.open.get(&p).filter(|d| d.uri == uri);
            let version = doc
                .and_then(|d| d.version)
                .map_or(String::new(), |i| format!(r#","version":{i}"#));
            let reused = doc.map_or(0, |d| d.snapshot.reused);
            let errors = current
                .remove(&uri)
                .unwrap_or_default()
                .into_iter()
                .collect::<Vec<_>>()
                .join(",");
            messages.push(format!(r#"{{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{{"uri":{}{version},"diagnostics":[{errors}],"sdeepReusedFunctions":{reused}}}}}"#,quote(&uri)));
        }
    }

    fn handle(&mut self, method: &str, params: &Value, out: &mut Vec<String>) -> Reply {
        if self.shutdown {
            return Err((-32600, "Server has shut down"));
        }
        if method == "initialize" && !self.initialized {
            self.initialized = true;
            return Ok(CAPABILITIES.into());
        }
        if !self.initialized {
            return Err((-32002, "Server not initialized"));
        }
        match method {
            "initialized" | "$/cancelRequest" | "$/setTrace" => return Ok("null".into()),
            "shutdown" => {
                self.shutdown = true;
                return Ok("null".into());
            }
            "workspace/symbol" => {
                let q = params.text("query").ok_or(INVALID)?.to_lowercase();
                let mut hits = BTreeSet::new();
                for d in self.open.values() {
                    d.snapshot
                        .workspace(&q, &mut hits, |file| self.source_uri(d, file));
                }
                return Ok(format!(
                    "[{}]",
                    hits.into_iter().collect::<Vec<_>>().join(",")
                ));
            }
            "textDocument/completion"
            | "textDocument/codeAction"
            | "textDocument/didOpen"
            | "textDocument/didClose"
            | "textDocument/didChange"
            | "textDocument/didSave"
            | "textDocument/hover"
            | "textDocument/definition"
            | "textDocument/documentSymbol"
            | "textDocument/formatting" => (),
            _ => return Err((-32601, "Method not found")),
        }
        let spec = params.get("textDocument").ok_or(INVALID)?;
        let uri = spec.text("uri").ok_or(INVALID)?;
        let path = path(uri).ok_or(INVALID)?;
        let mut closed_uri = None;
        let version = spec.number("version");
        match method {
            "textDocument/didOpen" => {
                let text = spec.text("text").ok_or(INVALID)?.to_owned();
                self.open.insert(
                    path.clone(),
                    Document {
                        text,
                        version,
                        uri: uri.into(),
                        ..Default::default()
                    },
                );
            }
            "textDocument/didClose" => {
                closed_uri = self.open.remove(&path).map(|d| d.uri);
            }
            "textDocument/didChange" => {
                let d = self.open.get_mut(&path).ok_or(INVALID)?;
                let Some(Value::Array(changes)) = params.get("contentChanges") else {
                    return Err(INVALID);
                };
                if changes
                    .iter()
                    .any(|c| c.get("range").is_some() || c.text("text").is_none())
                {
                    return Err(INVALID);
                }
                let text = changes.last().and_then(|c| c.text("text")).ok_or(INVALID)?;
                if version.zip(d.version).is_some_and(|(v, old)| v <= old) {
                    return Ok("null".into());
                }
                d.text = text.into();
                d.version = version;
            }
            "textDocument/didSave" => {
                let d = self.open.get_mut(&path).ok_or(INVALID)?;
                if let Some(text) = params.text("text") {
                    d.text = text.into()
                }
            }
            _ => {
                let d = self.open.get(&path).ok_or(INVALID)?;
                if method == "textDocument/codeAction" {
                    return editor::actions(d, params);
                }
                if method == "textDocument/completion" {
                    let at =
                        offset(&d.text, params.get("position").ok_or(INVALID)?).ok_or(INVALID)?;
                    return Ok(self.completion(&path, d, at));
                }
                if method == "textDocument/documentSymbol" {
                    return Ok(d.snapshot.symbols());
                }
                if method == "textDocument/formatting" {
                    let Ok(formatted) = syntax::format::render(&d.text) else {
                        return Ok("[]".into());
                    };
                    if formatted == d.text {
                        return Ok("[]".into());
                    }
                    return Ok(format!(
                        r#"[{{"range":{},"newText":{}}}]"#,
                        range(&d.text, 0, d.text.len()),
                        quote(&formatted)
                    ));
                }
                let at = offset(&d.text, params.get("position").ok_or(INVALID)?).ok_or(INVALID)?;
                return Ok(d
                    .snapshot
                    .lookup(at, method == "textDocument/hover", |file| {
                        self.source_uri(d, file)
                    })
                    .unwrap_or_else(|| "null".into()));
            }
        }
        let changed_uri = closed_uri
            .or_else(|| self.open.get(&path).map(|d| d.uri.clone()))
            .unwrap_or_else(|| uri.to_owned());
        if self.open.len() > 64
            || self.open.values().map(|d| d.text.len()).sum::<usize>() > 16 << 20
        {
            // Drop the overlay and any stale proof state instead of reporting
            // old results against the new version.
            self.open.remove(&path);
            out.push(r#"{"jsonrpc":"2.0","method":"window/showMessage","params":{"type":1,"message":"Editor buffer limit exceeded. Close files and reopen this document."}}"#.into());
        }
        self.refresh(path, changed_uri, method != "textDocument/didChange", out);
        Ok("null".into())
    }
}

fn send(out: &mut impl Write, data: &str) -> io::Result<()> {
    write!(out, "Content-Length: {}\r\n\r\n{data}", data.len())?;
    out.flush()
}
fn error(id: &str, code: i32, message: &str) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":{code},"message":{}}}}}"#,
        quote(message)
    )
}

fn receive(input: &mut impl BufRead) -> io::Result<Option<Vec<u8>>> {
    // An ambiguous frame boundary cannot be recovered by scanning for
    // another header inside the body. Stop before allocating or draining it.
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "invalid LSP frame");
    let mut length = None;
    let mut header = Vec::new();
    let mut remaining = 8192u64;
    loop {
        header.clear();
        let n = input
            .by_ref()
            .take(remaining)
            .read_until(b'\n', &mut header)?;
        if n == 0 && remaining == 8192 {
            return Ok(None);
        }
        if header.last() != Some(&b'\n') || !header.is_ascii() {
            return Err(bad());
        }
        remaining -= n as u64;
        let line = std::str::from_utf8(&header)
            .map_err(|_| bad())?
            .trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':').ok_or_else(bad)?;
        if name.trim().eq_ignore_ascii_case("Content-Length") {
            let value = value.trim();
            if length.is_some() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err(bad());
            }
            let n = value.parse::<usize>().map_err(|_| bad())?;
            if n > 16 * 1024 * 1024 {
                return Err(bad());
            }
            length = Some(n);
        }
    }
    let length = length.ok_or_else(bad)?;
    let mut data = vec![0; length];
    input.read_exact(&mut data)?;
    Ok(Some(data))
}

pub(crate) fn serve() -> io::Result<i32> {
    let mut server = Server::default();
    let (mut input, mut output) = (io::stdin().lock(), io::stdout().lock());
    while let Some(frame) = receive(&mut input)? {
        let Some(request) = std::str::from_utf8(&frame).ok().and_then(json::parse) else {
            send(&mut output, &error("null", -32700, "Parse error"))?;
            continue;
        };
        let id = request.id();
        if request.get("id").is_some() && id.is_none() {
            send(&mut output, &error("null", -32600, "Invalid request id"))?;
            continue;
        }
        let Some(method) = request
            .text("method")
            .filter(|_| request.text("jsonrpc") == Some("2.0"))
        else {
            send(
                &mut output,
                &error(id.as_deref().unwrap_or("null"), -32600, "Invalid Request"),
            )?;
            continue;
        };
        let notification = matches!(
            method,
            "exit"
                | "initialized"
                | "textDocument/didOpen"
                | "textDocument/didChange"
                | "textDocument/didSave"
                | "textDocument/didClose"
        );
        if notification && id.is_some() {
            send(
                &mut output,
                &error(
                    id.as_deref().unwrap_or("null"),
                    -32600,
                    "Expected a notification",
                ),
            )?;
            continue;
        }
        if matches!(method, "initialize" | "shutdown") && id.is_none() {
            continue;
        }
        if method == "exit" {
            return Ok(i32::from(!server.shutdown));
        }
        let mut notifications = vec![];
        let params = request.get("params").unwrap_or(&Value::Null);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            server.handle(method, params, &mut notifications)
        }))
        .unwrap_or(Err((-32603, "Analysis failed")));
        for message in notifications {
            send(&mut output, &message)?
        }
        if let Some(id) = id {
            let reply = match result {
                Ok(value) => format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{value}}}"#),
                Err((code, msg)) => error(&id, code, msg),
            };
            send(&mut output, &reply)?;
        }
    }
    Ok(0)
}
