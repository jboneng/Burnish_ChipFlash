//! A small JSON reader and writer, enough for the messages the agent
//! interface exchanges.

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Value>),
    /// Members in the order they were written.
    Obj(Vec<(String, Value)>),
}

impl Value {
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Obj(members) => members.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Arr(a) => Some(a),
            _ => None,
        }
    }

    /// A whole number that is not negative. Text is accepted too: decimal, or
    /// hex with a leading `0x`, so addresses can be given the way they are shown.
    pub fn as_usize(&self) -> Option<usize> {
        match self {
            Value::Num(n) if *n >= 0.0 && n.fract() == 0.0 && *n < 9.0e15 => Some(*n as usize),
            Value::Str(s) => {
                let s = s.trim();
                match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                    Some(hex) => usize::from_str_radix(hex, 16).ok(),
                    None => s.parse().ok(),
                }
            }
            _ => None,
        }
    }
}

/// An object from key and value pairs.
pub fn object(members: Vec<(&str, Value)>) -> Value {
    Value::Obj(members.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

pub fn text(s: impl Into<String>) -> Value {
    Value::Str(s.into())
}

fn write_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write_value(out: &mut String, v: &Value) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Num(n) if n.is_finite() && n.fract() == 0.0 && n.abs() < 9.0e15 => out.push_str(&format!("{}", *n as i64)),
        Value::Num(n) if n.is_finite() => out.push_str(&format!("{n}")),
        Value::Num(_) => out.push_str("null"),
        Value::Str(s) => write_string(out, s),
        Value::Arr(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_value(out, item);
            }
            out.push(']');
        }
        Value::Obj(members) => {
            out.push('{');
            for (i, (k, item)) in members.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_string(out, k);
                out.push(':');
                write_value(out, item);
            }
            out.push('}');
        }
    }
}

/// The value as one line of JSON.
pub fn to_string(v: &Value) -> String {
    let mut out = String::new();
    write_value(&mut out, v);
    out
}

struct Parser<'a> {
    bytes: &'a [u8],
    at: usize,
    depth: usize,
}

impl Parser<'_> {
    fn skip_space(&mut self) {
        while self.at < self.bytes.len() && matches!(self.bytes[self.at], b' ' | b'\t' | b'\n' | b'\r') {
            self.at += 1;
        }
    }

    fn fail<T>(&self, what: &str) -> Result<T, String> {
        Err(format!("{what} at character {}", self.at))
    }

    fn literal(&mut self, word: &str, value: Value) -> Result<Value, String> {
        if self.bytes[self.at..].starts_with(word.as_bytes()) {
            self.at += word.len();
            Ok(value)
        } else {
            self.fail("unexpected text")
        }
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let digits = self.bytes.get(self.at..self.at + 4).and_then(|d| std::str::from_utf8(d).ok()).and_then(|d| u32::from_str_radix(d, 16).ok());
        match digits {
            Some(v) => {
                self.at += 4;
                Ok(v)
            }
            None => self.fail("bad \\u escape"),
        }
    }

    fn string(&mut self) -> Result<String, String> {
        self.at += 1; // opening quote
        let mut out: Vec<u8> = Vec::new();
        loop {
            let Some(&b) = self.bytes.get(self.at) else { return self.fail("unfinished string") };
            self.at += 1;
            match b {
                b'"' => break,
                b'\\' => {
                    let Some(&e) = self.bytes.get(self.at) else { return self.fail("unfinished string") };
                    self.at += 1;
                    let c = match e {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let mut code = self.hex4()?;
                            // two escapes in a row make one character outside the basic range
                            if (0xD800..0xDC00).contains(&code) && self.bytes[self.at..].starts_with(b"\\u") {
                                self.at += 2;
                                let low = self.hex4()?;
                                if (0xDC00..0xE000).contains(&low) {
                                    code = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                                }
                            }
                            char::from_u32(code).unwrap_or('\u{FFFD}')
                        }
                        _ => return self.fail("bad escape"),
                    };
                    out.extend(c.encode_utf8(&mut [0; 4]).as_bytes());
                }
                b => out.push(b),
            }
        }
        String::from_utf8(out).or_else(|_| self.fail("text that is not UTF-8"))
    }

    fn value(&mut self) -> Result<Value, String> {
        self.skip_space();
        let Some(&b) = self.bytes.get(self.at) else { return self.fail("unexpected end") };
        match b {
            b'n' => self.literal("null", Value::Null),
            b't' => self.literal("true", Value::Bool(true)),
            b'f' => self.literal("false", Value::Bool(false)),
            b'"' => self.string().map(Value::Str),
            b'[' | b'{' => {
                self.depth += 1;
                if self.depth > 64 {
                    return self.fail("nested too deeply");
                }
                self.at += 1;
                let object = b == b'{';
                let close = if object { b'}' } else { b']' };
                let mut items = Vec::new();
                let mut members = Vec::new();
                loop {
                    self.skip_space();
                    if self.bytes.get(self.at) == Some(&close) && items.is_empty() && members.is_empty() {
                        self.at += 1;
                        break;
                    }
                    if object {
                        if self.bytes.get(self.at) != Some(&b'"') {
                            return self.fail("expected a key");
                        }
                        let key = self.string()?;
                        self.skip_space();
                        if self.bytes.get(self.at) != Some(&b':') {
                            return self.fail("expected a colon");
                        }
                        self.at += 1;
                        members.push((key, self.value()?));
                    } else {
                        items.push(self.value()?);
                    }
                    self.skip_space();
                    match self.bytes.get(self.at) {
                        Some(b',') => self.at += 1,
                        Some(c) if *c == close => {
                            self.at += 1;
                            break;
                        }
                        _ => return self.fail("expected a comma or the end of the list"),
                    }
                }
                self.depth -= 1;
                Ok(if object { Value::Obj(members) } else { Value::Arr(items) })
            }
            b'-' | b'0'..=b'9' => {
                let start = self.at;
                while self.at < self.bytes.len() && matches!(self.bytes[self.at], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
                    self.at += 1;
                }
                match std::str::from_utf8(&self.bytes[start..self.at]).ok().and_then(|t| t.parse::<f64>().ok()) {
                    Some(n) => Ok(Value::Num(n)),
                    None => self.fail("bad number"),
                }
            }
            _ => self.fail("unexpected character"),
        }
    }
}

pub fn parse(text: &str) -> Result<Value, String> {
    let mut p = Parser { bytes: text.as_bytes(), at: 0, depth: 0 };
    let v = p.value()?;
    p.skip_space();
    if p.at != p.bytes.len() {
        return p.fail("text after the end of the value");
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_read_and_written_back() {
        let source = r#"{"id":7,"method":"tools/call","params":{"name":"read_bytes","arguments":{"offset":"0x1F0","length":16,"deep":[true,false,null,-2.5,[]],"empty":{}}}}"#;
        let v = parse(source).unwrap();
        assert_eq!(to_string(&v), source);
        let args = v.get("params").and_then(|p| p.get("arguments")).unwrap();
        assert_eq!(args.get("offset").and_then(Value::as_usize), Some(0x1F0));
        assert_eq!(args.get("length").and_then(Value::as_usize), Some(16));
        assert_eq!(Value::Num(-1.0).as_usize(), None);
        assert_eq!(text("12").as_usize(), Some(12));
    }

    #[test]
    fn strings_keep_their_special_characters() {
        let v = parse(r#""tab\there \"quoted\" \\ \u00e9 \ud83d\ude00 line\nend""#).unwrap();
        assert_eq!(v.as_str(), Some("tab\there \"quoted\" \\ \u{e9} \u{1F600} line\nend"));
        assert_eq!(parse(&to_string(&v)).unwrap(), v);
        assert_eq!(to_string(&text("\u{1}")), "\"\\u0001\"");
    }

    #[test]
    fn broken_input_is_refused() {
        for bad in ["", "{", "[1,]", "{\"a\" 1}", "\"open", "nul", "1 2", "{\"a\":1,}"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(parse(&"[".repeat(100)).is_err());
    }
}
