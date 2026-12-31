//! JSON input for the stdio server. Keep number lexemes intact for request
//! IDs and decode UTF-16 surrogate pairs before indexing editor text.
use std::collections::HashMap;

#[derive(Debug)]
pub(super) enum Value {
    Object(HashMap<String, Value>),
    Array(Vec<Value>),
    String(String),
    Number(String),
    Null,
    Bool,
}
impl Value {
    pub fn get(&self, key: &str) -> Option<&Self> {
        if let Self::Object(o) = self {
            o.get(key)
        } else {
            None
        }
    }
    pub fn text(&self, key: &str) -> Option<&str> {
        if let Self::String(s) = self.get(key)? {
            Some(s)
        } else {
            None
        }
    }
    pub fn number(&self, key: &str) -> Option<i32> {
        if let Self::Number(n) = self.get(key)? {
            n.parse().ok()
        } else {
            None
        }
    }
    pub fn id(&self) -> Option<String> {
        match self.get("id")? {
            Self::Number(n) => Some(n.clone()),
            Self::String(s) => Some(crate::report::quote(s)),
            Self::Null => Some("null".into()),
            _ => None,
        }
    }
}

struct Parser<'a>(&'a str, usize);

pub(super) fn parse(input: &str) -> Option<Value> {
    let mut parser = Parser(input, 0);
    let data = parser.value(0)?;
    parser.ws();
    parser.0.is_empty().then_some(data)
}

impl Parser<'_> {
    fn ws(&mut self) {
        self.0 = self.0.trim_start_matches([' ', '\t', '\n', '\r']);
    }
    fn take(&mut self, s: &str) -> bool {
        if let Some(rest) = self.0.strip_prefix(s) {
            self.0 = rest;
            true
        } else {
            false
        }
    }
    fn hex(&mut self) -> Option<u32> {
        let h = self.0.get(..4)?;
        if !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        self.0 = &self.0[4..];
        u32::from_str_radix(h, 16).ok()
    }
    fn string(&mut self) -> Option<String> {
        if !self.take("\"") {
            return None;
        }
        let mut out = String::new();
        loop {
            let n = self
                .0
                .bytes()
                .position(|b| b < 32 || b == b'"' || b == b'\\')?;
            out.push_str(&self.0[..n]);
            self.0 = &self.0[n..];
            if self.take("\"") {
                return Some(out);
            }
            if !self.take("\\") {
                return None;
            }
            let c = self.0.chars().next()?;
            self.0 = &self.0[c.len_utf8()..];
            out.push(match c {
                '"' | '/' | '\\' => c,
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                'b' => '\x08',
                'f' => '\x0c',
                'u' => {
                    let mut u = self.hex()?;
                    if (0xd800..=0xdbff).contains(&u) {
                        if !self.take("\\u") {
                            return None;
                        }
                        let low = self.hex()?;
                        if !(0xdc00..=0xdfff).contains(&low) {
                            return None;
                        }
                        u = 0x10000 + ((u - 0xd800) << 10) + (low - 0xdc00);
                    }
                    char::from_u32(u)?
                }
                _ => return None,
            });
        }
    }
    fn digits(&mut self) -> Option<()> {
        let n = self.0.bytes().take_while(u8::is_ascii_digit).count();
        self.0 = &self.0[n..];
        (n > 0).then_some(())
    }
    fn value(&mut self, depth: usize) -> Option<Value> {
        self.1 += 1;
        if depth > 96 || self.1 > 131072 {
            return None;
        }
        self.ws();
        if self.take("{") {
            let mut obj = HashMap::new();
            self.ws();
            if !self.take("}") {
                loop {
                    self.ws();
                    let k = self.string()?;
                    self.ws();
                    if !self.take(":") {
                        return None;
                    }
                    if obj.insert(k, self.value(depth + 1)?).is_some() {
                        return None;
                    }
                    self.ws();
                    if self.take("}") {
                        break;
                    }
                    if !self.take(",") {
                        return None;
                    }
                }
            }
            Some(Value::Object(obj))
        } else if self.take("[") {
            let mut array = vec![];
            self.ws();
            if !self.take("]") {
                loop {
                    array.push(self.value(depth + 1)?);
                    self.ws();
                    if self.take("]") {
                        break;
                    }
                    if !self.take(",") {
                        return None;
                    }
                }
            }
            Some(Value::Array(array))
        } else if self.0.starts_with('"') {
            Some(Value::String(self.string()?))
        } else if self.take("null") {
            Some(Value::Null)
        } else if self.take("true") || self.take("false") {
            Some(Value::Bool)
        } else {
            let input = self.0;
            self.take("-");
            if !self.take("0") {
                self.digits()?
            }
            if self.take(".") {
                self.digits()?
            }
            if self.take("e") || self.take("E") {
                if !self.take("+") {
                    self.take("-");
                }
                self.digits()?;
            }
            Some(Value::Number(
                input[..input.len() - self.0.len()].to_owned(),
            ))
        }
    }
}
