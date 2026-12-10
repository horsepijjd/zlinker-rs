//! JSON configuration reader and response writer. The reader bounds nesting depth.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::io;

pub type Object = BTreeMap<String, Value>;

#[derive(Debug)]
pub enum Value {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<Value>),
    Object(Object),
}

pub fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\0'..='\u{1f}' => write!(out, "\\u{:04x}", c as u32).unwrap(),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

pub fn parse(mut input: &str) -> io::Result<Value> {
    let value = take_value(&mut input, 0)?;
    if !skip(&mut input).is_empty() {
        return Err(invalid("trailing data in JSON"));
    }
    Ok(value)
}

fn skip<'a>(input: &mut &'a str) -> &'a str {
    *input = input.trim_start_matches([' ', '\t', '\r', '\n']);
    input
}

fn take(input: &mut &str, prefix: &str) -> bool {
    if let Some(rest) = skip(input).strip_prefix(prefix) {
        *input = rest;
        true
    } else {
        false
    }
}

fn expect(input: &mut &str, prefix: &str) -> io::Result<()> {
    take(input, prefix)
        .then_some(())
        .ok_or_else(|| invalid(format!("expected {prefix} in JSON")))
}

fn take_value(input: &mut &str, depth: u8) -> io::Result<Value> {
    if depth >= 32 {
        return Err(invalid("JSON nesting limit exceeded"));
    }
    match skip(input).as_bytes().first().copied() {
        Some(b'{') => {
            let mut obj = Object::new();
            expect(input, "{")?;
            if !take(input, "}") {
                loop {
                    let key = string(input)?;
                    expect(input, ":")?;
                    if obj.insert(key, take_value(input, depth + 1)?).is_some() {
                        return Err(invalid("duplicate JSON key"));
                    }
                    if take(input, "}") {
                        break;
                    }
                    expect(input, ",")?;
                }
            }
            Ok(Value::Object(obj))
        }
        Some(b'[') => {
            let mut arr = Vec::new();
            expect(input, "[")?;
            if !take(input, "]") {
                loop {
                    arr.push(take_value(input, depth + 1)?);
                    if take(input, "]") {
                        break;
                    }
                    expect(input, ",")?;
                }
            }
            Ok(Value::Array(arr))
        }
        Some(b'"') => Ok(Value::String(string(input)?)),
        Some(b't') => {
            expect(input, "true")?;
            Ok(Value::Bool(true))
        }
        Some(b'f') => {
            expect(input, "false")?;
            Ok(Value::Bool(false))
        }
        Some(b'n') => {
            expect(input, "null")?;
            Ok(Value::Null)
        }
        Some(b'-' | b'0'..=b'9') => number(input),
        _ => Err(invalid("expected JSON value")),
    }
}

fn digits(input: &mut &str) -> bool {
    let len = input.bytes().take_while(u8::is_ascii_digit).count();
    *input = &input[len..];
    len != 0
}

fn number(input: &mut &str) -> io::Result<Value> {
    let start = *input;
    *input = input.strip_prefix('-').unwrap_or(input);
    if let Some(rest) = input.strip_prefix('0') {
        *input = rest;
    } else if !digits(input) {
        return Err(invalid("expected JSON digits"));
    }
    if let Some(rest) = input.strip_prefix('.') {
        *input = rest;
        if !digits(input) {
            return Err(invalid("expected JSON fraction"));
        }
    }
    if let Some(rest) = input.strip_prefix(['e', 'E']) {
        *input = rest.strip_prefix(['+', '-']).unwrap_or(rest);
        if !digits(input) {
            return Err(invalid("expected JSON exponent"));
        }
    }
    Ok(Value::Number(start[..start.len() - input.len()].into()))
}

fn string(input: &mut &str) -> io::Result<String> {
    expect(input, "\"")?;
    let mut out = String::new();
    loop {
        let Some(c) = input.chars().next() else {
            return Err(invalid("unterminated JSON string"));
        };
        *input = &input[c.len_utf8()..];
        match c {
            '"' => return Ok(out),
            '\0'..='\u{1f}' => return Err(invalid("control character in JSON string")),
            '\\' => out.push(match input.as_bytes().first().copied() {
                Some(b'u') => {
                    *input = &input[1..];
                    let first = unicode_unit(input)?;
                    let scalar = if (0xd800..=0xdbff).contains(&first) {
                        *input = input
                            .strip_prefix("\\u")
                            .ok_or_else(|| invalid("missing low surrogate"))?;
                        let second = unicode_unit(input)?;
                        if !(0xdc00..=0xdfff).contains(&second) {
                            return Err(invalid("invalid low surrogate"));
                        }
                        0x10000 + ((first - 0xd800) << 10) + second - 0xdc00
                    } else {
                        first
                    };
                    char::from_u32(scalar).ok_or_else(|| invalid("invalid Unicode scalar"))?
                }
                Some(escape) if escape.is_ascii() => {
                    *input = &input[1..];
                    match escape {
                        b'"' | b'\\' | b'/' => char::from(escape),
                        b'b' => '\x08',
                        b'f' => '\x0c',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        _ => return Err(invalid("invalid JSON escape")),
                    }
                }
                _ => return Err(invalid("invalid JSON escape")),
            }),
            _ => out.push(c),
        }
    }
}

fn unicode_unit(input: &mut &str) -> io::Result<u32> {
    let text = input
        .get(..4)
        .filter(|s| s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| invalid("invalid JSON Unicode escape"))?;
    *input = &input[4..];
    Ok(u32::from_str_radix(text, 16).unwrap())
}

impl Value {
    pub fn object(self) -> io::Result<Object> {
        match self {
            Self::Object(v) => Ok(v),
            _ => Err(invalid("expected JSON object")),
        }
    }

    pub fn array(self) -> io::Result<Vec<Self>> {
        match self {
            Self::Array(v) => Ok(v),
            _ => Err(invalid("expected JSON array")),
        }
    }

    pub fn text(self) -> io::Result<String> {
        match self {
            Self::String(v) => Ok(v),
            _ => Err(invalid("expected JSON string")),
        }
    }

    pub fn boolean(self) -> io::Result<bool> {
        match self {
            Self::Bool(v) => Ok(v),
            _ => Err(invalid("expected JSON boolean")),
        }
    }

    pub fn uint<T: std::str::FromStr>(self) -> io::Result<T> {
        match self {
            Self::Number(v) => v.parse().map_err(|_| invalid("invalid JSON integer")),
            _ => Err(invalid("expected JSON integer")),
        }
    }
}
