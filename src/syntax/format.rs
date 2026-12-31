//! Keep source line boundaries because newlines can end expressions.
//! Only the gaps between lexer tokens are reformatted.
use super::{lex, parse, Error, Lexeme, Res, Token};
use std::{fs, io::Write, path::Path};

fn separate(left: &Lexeme, right: &Lexeme, unary: bool) -> bool {
    let (a, b) = (left.text, right.text);
    if unary
        || matches!(b, "," | ";" | ")" | "]" | ":" | "?" | "." | "..")
        || matches!(a, "@" | "(" | "[" | "." | "..")
        || (a == "{" && b == "}")
    {
        return false;
    }
    if b == "[" && a == "impl" {
        return false;
    }
    if matches!(b, "(" | "[") && (matches!(left.kind, Token::Word) || matches!(a, ")" | "]")) {
        return matches!(
            a,
            "if" | "else"
                | "while"
                | "return"
                | "in"
                | "match"
                | "and"
                | "or"
                | "not"
                | "await"
                | "spawn"
        );
    }
    true
}

pub(crate) fn render(src: &str) -> Res<String> {
    parse(src, 0)?;
    let tokens = lex(src)?;
    let mut out = String::with_capacity(src.len());
    let (mut pos, mut index, mut depth) = (0, 0, 0usize);
    let mut lambda = false;
    for raw in src.split_terminator('\n') {
        let end = pos + raw.len();
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let start = index;
        let mut cursor = pos;
        let mut unary = false;
        while tokens[index].at < end {
            let t = &tokens[index];
            if matches!(t.text, "}" | ")" | "]") {
                depth = depth.saturating_sub(1);
            }
            if index == start {
                out.push_str(&"    ".repeat(depth));
            } else if !(lambda && (t.text == "|" || tokens[index - 1].text == "|"))
                && !(index >= 2
                    && tokens[index - 1].text == "spawn"
                    && matches!(tokens[index - 2].text, "." | "fn")
                    && matches!(t.text, "(" | "["))
                && separate(&tokens[index - 1], t, unary)
            {
                out.push(' ');
            }
            if t.text == "|" {
                lambda = !lambda
                    && index > 0
                    && matches!(tokens[index - 1].text, "(" | "=" | "," | "move" | "return");
            }
            unary = matches!(t.text, "-" | "!" | "~")
                && (index == start
                    || matches!(
                        tokens[index - 1].text,
                        "(" | "["
                            | "{"
                            | "="
                            | ","
                            | ":"
                            | "return"
                            | "in"
                            | "and"
                            | "or"
                            | "+"
                            | "-"
                            | "*"
                            | "/"
                            | "%"
                            | "=="
                            | "!="
                            | "<"
                            | ">"
                            | "<="
                            | ">="
                            | "+="
                            | "-="
                            | "*="
                            | "/="
                            | "%="
                            | "&="
                            | "|="
                            | "^="
                            | "&"
                            | "|"
                            | "^"
                            | "<<"
                            | ">>"
                            | "&&"
                            | "||"
                            | "=>"
                            | ";"
                            | "!"
                            | "~"
                            | "not"
                            | ".."
                    ));
            out.push_str(t.text);
            if matches!(t.text, "{" | "(" | "[") {
                depth += 1;
            }
            cursor = t.at + t.text.len();
            index += 1;
        }
        let comment = line[cursor - pos..].trim_start();
        if !comment.is_empty() {
            if index == start {
                out.push_str(&"    ".repeat(depth));
            } else {
                out.push(' ');
            }
            out.push_str(comment);
        }
        out.push('\n');
        pos = end + 1;
    }
    let after = lex(&out)?;
    if tokens.len() != after.len()
        || tokens
            .iter()
            .zip(&after)
            .any(|(a, b)| a.text != b.text || (!a.text.is_empty() && a.line_break != b.line_break))
    {
        return Err(Error(
            0,
            "formatting would change tokens or line breaks".into(),
        ));
    }
    Ok(out)
}

fn load(path: &Path) -> Result<(fs::Metadata, String, String), String> {
    let error = |e: std::io::Error| format!("{}: {e}", path.display());
    let meta = path.symlink_metadata().map_err(error)?;
    if !meta.is_file() {
        return Err("fmt expects a regular source file".into());
    }
    let src = crate::read_text(path, crate::SOURCE_LIMIT)?;
    let text = render(&src).map_err(|Error(at, why)| {
        let line = 1 + src.as_bytes()[..at.min(src.len())]
            .iter()
            .filter(|&&c| c == b'\n')
            .count();
        format!("{}:{line}: {why}", path.display())
    })?;
    Ok((meta, src, text))
}

pub fn formatted(path: &Path) -> Result<String, String> {
    Ok(load(path)?.2)
}

pub fn file(path: &Path, check: bool) -> Result<(), String> {
    let error = |e: std::io::Error| format!("{}: {e}", path.display());
    let (meta, src, text) = load(path)?;
    if text == src {
        return Ok(());
    }
    if check {
        return Err(format!("{} needs formatting", path.display()));
    }
    let tmp = path.with_file_name(format!(".sdeep-fmt-{}", std::process::id()));
    let mut f = fs::File::create_new(&tmp).map_err(error)?;
    let result = (|| {
        f.write_all(text.as_bytes())?;
        f.set_permissions(meta.permissions())?;
        drop(f);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.map_err(error)
}

#[cfg(test)]
#[test]
fn stable_across_standard_modules_apps_and_examples() {
    fn walk(dir: &Path, n: &mut usize) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, n);
            } else if path.extension().is_some_and(|e| e == "sd") {
                let src = fs::read_to_string(&path).unwrap();
                let formatted = render(&src)
                    .unwrap_or_else(|Error(at, msg)| panic!("{}:{at}: {msg}", path.display()));
                assert_eq!(
                    render(&formatted).ok().as_deref(),
                    Some(formatted.as_str()),
                    "{}",
                    path.display()
                );
                *n += 1;
            }
        }
    }
    for dir in ["std", "apps", "examples"] {
        let mut n = 0;
        walk(Path::new(dir), &mut n);
        assert!(n > 0);
    }
}

#[cfg(test)]
#[test]
fn unary_spacing() {
    let src = "fn main() { var x = 1; x += -1; x = x & ~1; assert(!!true && !false) }\n";
    assert_eq!(render(src).unwrap(), src);
}
