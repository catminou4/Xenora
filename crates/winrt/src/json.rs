//! Bounded JSON parsing and deterministic serialization (RFC 8259).
use std::collections::BTreeMap;

pub const MAX_DEPTH: usize = 128;
const MAX_JSON_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Value>),
    Object(BTreeMap<String, Value>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JsonError {
    Syntax,
    Encoding,
    Depth,
    Bounds,
    Number,
}

pub fn parse(input: &[u8]) -> Result<Value, JsonError> {
    if input.len() > MAX_JSON_BYTES {
        return Err(JsonError::Bounds);
    }
    let input = std::str::from_utf8(input).map_err(|_| JsonError::Encoding)?;
    let mut parser = Parser { input };
    let value = parser.value(0)?;
    parser.whitespace();
    if !parser.input.is_empty() {
        return Err(JsonError::Syntax);
    }
    Ok(value)
}

struct Parser<'a> {
    input: &'a str,
}

impl Parser<'_> {
    fn whitespace(&mut self) {
        self.input = self.input.trim_start_matches([' ', '\r', '\n', '\t']);
    }

    fn take(&mut self, token: &str) -> bool {
        match self.input.strip_prefix(token) {
            Some(rest) => {
                self.input = rest;
                true
            }
            None => false,
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, JsonError> {
        if depth > MAX_DEPTH {
            return Err(JsonError::Depth);
        }
        self.whitespace();
        match self.input.as_bytes().first() {
            Some(b'n') if self.take("null") => Ok(Value::Null),
            Some(b't') if self.take("true") => Ok(Value::Bool(true)),
            Some(b'f') if self.take("false") => Ok(Value::Bool(false)),
            Some(b'"') => self.string().map(Value::String),
            Some(b'[') => {
                self.take("[");
                let mut items = Vec::new();
                self.whitespace();
                if self.take("]") {
                    return Ok(Value::Array(items));
                }
                loop {
                    items.push(self.value(depth + 1)?);
                    self.whitespace();
                    if self.take("]") {
                        return Ok(Value::Array(items));
                    }
                    if !self.take(",") {
                        return Err(JsonError::Syntax);
                    }
                }
            }
            Some(b'{') => {
                self.take("{");
                let mut items = BTreeMap::new();
                self.whitespace();
                if self.take("}") {
                    return Ok(Value::Object(items));
                }
                loop {
                    self.whitespace();
                    let key = self.string()?;
                    self.whitespace();
                    if !self.take(":") {
                        return Err(JsonError::Syntax);
                    }
                    items.insert(key, self.value(depth + 1)?);
                    self.whitespace();
                    if self.take("}") {
                        return Ok(Value::Object(items));
                    }
                    if !self.take(",") {
                        return Err(JsonError::Syntax);
                    }
                }
            }
            Some(b'-' | b'0'..=b'9') => self.number().map(Value::Number),
            _ => Err(JsonError::Syntax),
        }
    }

    fn hex4(&mut self) -> Result<u16, JsonError> {
        let digits = self.input.get(..4).ok_or(JsonError::Syntax)?;
        if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(JsonError::Syntax);
        }
        let value = u16::from_str_radix(digits, 16).map_err(|_| JsonError::Syntax)?;
        self.input = &self.input[4..];
        Ok(value)
    }

    fn string(&mut self) -> Result<String, JsonError> {
        if !self.take("\"") {
            return Err(JsonError::Syntax);
        }
        let mut output = String::new();
        while let Some(ch) = self.input.chars().next() {
            self.input = &self.input[ch.len_utf8()..];
            match ch {
                '"' => return Ok(output),
                '\u{0}'..='\u{1f}' => return Err(JsonError::Syntax),
                '\\' => {
                    let escape = self.input.chars().next().ok_or(JsonError::Syntax)?;
                    self.input = &self.input[escape.len_utf8()..];
                    let ch = match escape {
                        '"' | '\\' | '/' => escape,
                        'b' => '\u{8}',
                        'f' => '\u{c}',
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        'u' => {
                            let first = self.hex4()?;
                            let code = if (0xd800..=0xdbff).contains(&first) {
                                if !self.take("\\u") {
                                    return Err(JsonError::Encoding);
                                }
                                let second = self.hex4()?;
                                if !(0xdc00..=0xdfff).contains(&second) {
                                    return Err(JsonError::Encoding);
                                }
                                0x10000 + ((u32::from(first) - 0xd800) << 10) + u32::from(second)
                                    - 0xdc00
                            } else {
                                u32::from(first)
                            };
                            char::from_u32(code).ok_or(JsonError::Encoding)?
                        }
                        _ => return Err(JsonError::Syntax),
                    };
                    output.push(ch);
                }
                _ => output.push(ch),
            }
        }
        Err(JsonError::Syntax)
    }

    fn number(&mut self) -> Result<f64, JsonError> {
        let start = self.input;
        self.take("-");
        if !self.take("0") && self.digits() == 0 {
            return Err(JsonError::Syntax);
        }
        if self.take(".") && self.digits() == 0 {
            return Err(JsonError::Syntax);
        }
        if self.take("e") || self.take("E") {
            if !self.take("+") {
                self.take("-");
            }
            if self.digits() == 0 {
                return Err(JsonError::Syntax);
            }
        }
        let length = start.len() - self.input.len();
        let value: f64 = start[..length].parse().map_err(|_| JsonError::Number)?;
        if !value.is_finite() {
            return Err(JsonError::Number);
        }
        Ok(value)
    }

    fn digits(&mut self) -> usize {
        let count = self.input.bytes().take_while(u8::is_ascii_digit).count();
        self.input = &self.input[count..];
        count
    }
}

impl Value {
    pub fn stringify(&self) -> Result<String, JsonError> {
        let mut output = String::new();
        self.serialize(&mut output, 0)?;
        Ok(output)
    }

    fn serialize(&self, output: &mut String, depth: usize) -> Result<(), JsonError> {
        if depth > MAX_DEPTH {
            return Err(JsonError::Depth);
        }
        match self {
            Self::Null => output.push_str("null"),
            Self::Bool(value) => output.push_str(if *value { "true" } else { "false" }),
            Self::Number(value) if value.is_finite() => output.push_str(&value.to_string()),
            Self::Number(_) => return Err(JsonError::Number),
            Self::String(value) => quote(output, value)?,
            Self::Array(items) => {
                output.push('[');
                for (i, value) in items.iter().enumerate() {
                    if i != 0 {
                        output.push(',');
                    }
                    value.serialize(output, depth + 1)?;
                }
                output.push(']');
            }
            Self::Object(items) => {
                output.push('{');
                for (i, (key, value)) in items.iter().enumerate() {
                    if i != 0 {
                        output.push(',');
                    }
                    quote(output, key)?;
                    output.push(':');
                    value.serialize(output, depth + 1)?;
                }
                output.push('}');
            }
        }
        if output.len() > MAX_JSON_BYTES {
            return Err(JsonError::Bounds);
        }
        Ok(())
    }
}

fn quote(output: &mut String, value: &str) -> Result<(), JsonError> {
    use std::fmt::Write;
    output.push('"');
    for ch in value.chars() {
        match ch {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\u{0}'..='\u{1f}' => {
                write!(output, "\\u{:04x}", u32::from(ch)).map_err(|_| JsonError::Bounds)?
            }
            _ => output.push(ch),
        }
        if output.len() > MAX_JSON_BYTES {
            return Err(JsonError::Bounds);
        }
    }
    output.push('"');
    Ok(())
}
