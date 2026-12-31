//! Zero-dependency strict RFC 8259 JSON parser (depth-bounded, UTF-8 & surrogate-pair safe).
//!
//! Replaces fragile ad-hoc substring scanners across `ai_client`, `rulepack`, and `tools`.

#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code)]
pub enum JsonVal {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<JsonVal>),
    Obj(Vec<(String, JsonVal)>),
}

#[allow(dead_code)]
impl JsonVal {
    pub fn get(&self, key: &str) -> Option<&JsonVal> {
        match self {
            JsonVal::Obj(pairs) => pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            JsonVal::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            JsonVal::Bool(b) => Some(*b),
            _ => None,
        }
    }
    pub fn as_arr(&self) -> Option<&[JsonVal]> {
        match self {
            JsonVal::Arr(a) => Some(a.as_slice()),
            _ => None,
        }
    }
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            JsonVal::Num(n) => Some(*n),
            _ => None,
        }
    }
    pub fn find_first_str(&self, key: &str) -> Option<&str> {
        match self {
            JsonVal::Obj(pairs) => {
                for (k, v) in pairs {
                    if k == key {
                        if let Some(s) = v.as_str() {
                            return Some(s);
                        }
                    }
                    if let Some(s) = v.find_first_str(key) {
                        return Some(s);
                    }
                }
                None
            }
            JsonVal::Arr(items) => {
                for it in items {
                    if let Some(s) = it.find_first_str(key) {
                        return Some(s);
                    }
                }
                None
            }
            _ => None,
        }
    }
}

struct Parser<'a> {
    s: &'a str,
    b: &'a [u8],
    i: usize,
    depth: usize,
}

const MAX_DEPTH: usize = 32;

impl<'a> Parser<'a> {
    fn skip_ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\r' | b'\n') {
            self.i += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn parse_val(&mut self) -> Result<JsonVal, String> {
        if self.depth >= MAX_DEPTH {
            return Err("JSON nesting too deep".into());
        }
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_obj(),
            Some(b'[') => self.parse_arr(),
            Some(b'"') => self.parse_str().map(JsonVal::Str),
            Some(b't') => self.consume_lit(b"true", JsonVal::Bool(true)),
            Some(b'f') => self.consume_lit(b"false", JsonVal::Bool(false)),
            Some(b'n') => self.consume_lit(b"null", JsonVal::Null),
            Some(b'-') | Some(b'0'..=b'9') => self.parse_num(),
            Some(c) => Err(format!("unexpected byte 0x{c:02x} at {}", self.i)),
            None => Err("unexpected end of JSON".into()),
        }
    }

    fn consume_lit(&mut self, lit: &[u8], val: JsonVal) -> Result<JsonVal, String> {
        if self.b.get(self.i..self.i + lit.len()) == Some(lit) {
            self.i += lit.len();
            Ok(val)
        } else {
            Err(format!("invalid literal at {}", self.i))
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        let slice = self.b.get(self.i..self.i + 4).ok_or("truncated \\u escape")?;
        let s = std::str::from_utf8(slice).map_err(|_| "invalid \\u escape")?;
        let v = u16::from_str_radix(s, 16).map_err(|_| "invalid hex in \\u escape")?;
        self.i += 4;
        Ok(v)
    }

    fn parse_str(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err("expected '\"'".into());
        }
        self.i += 1;
        let mut out = String::new();
        while self.i < self.b.len() {
            let byte = self.b[self.i];
            if byte == b'"' {
                self.i += 1;
                return Ok(out);
            }
            if byte == b'\\' {
                self.i += 1;
                let esc = *self.b.get(self.i).ok_or("truncated escape")?;
                self.i += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let hi = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&hi) {
                            if self.b.get(self.i..self.i + 2) == Some(b"\\u") {
                                self.i += 2;
                                let lo = self.parse_hex4()?;
                                if (0xDC00..=0xDFFF).contains(&lo) {
                                    let cp = 0x10000
                                        + (((hi - 0xD800) as u32) << 10)
                                        + ((lo - 0xDC00) as u32);
                                    if let Some(ch) = char::from_u32(cp) {
                                        out.push(ch);
                                    }
                                    continue;
                                }
                            }
                            out.push('\u{FFFD}');
                        } else if (0xDC00..=0xDFFF).contains(&hi) {
                            out.push('\u{FFFD}');
                        } else if let Some(ch) = char::from_u32(hi as u32) {
                            out.push(ch);
                        }
                    }
                    _ => return Err(format!("invalid escape '\\{}'", esc as char)),
                }
            } else if byte < 0x20 {
                return Err("unescaped control character in JSON string".into());
            } else {
                let ch = self.s.get(self.i..).and_then(|t| t.chars().next()).ok_or("invalid UTF-8")?;
                out.push(ch);
                self.i += ch.len_utf8();
            }
        }
        Err("unterminated JSON string".into())
    }

    fn parse_num(&mut self) -> Result<JsonVal, String> {
        let start = self.i;
        if self.peek() == Some(b'-') {
            self.i += 1;
        }
        if self.peek() == Some(b'0') {
            self.i += 1;
        } else if matches!(self.peek(), Some(b'1'..=b'9')) {
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.i += 1;
            }
        } else {
            return Err("invalid number".into());
        }
        if self.peek() == Some(b'.') {
            self.i += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err("invalid fraction".into());
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.i += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.i += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err("invalid exponent".into());
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.i += 1;
            }
        }
        let num_s = self.s.get(start..self.i).ok_or("number slice out of range")?;
        let n = num_s.parse::<f64>().map_err(|_| "number overflow")?;
        Ok(JsonVal::Num(n))
    }

    fn parse_arr(&mut self) -> Result<JsonVal, String> {
        self.i += 1; // '['
        self.depth += 1;
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.i += 1;
            self.depth -= 1;
            return Ok(JsonVal::Arr(items));
        }
        loop {
            items.push(self.parse_val()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b']') => {
                    self.i += 1;
                    self.depth -= 1;
                    return Ok(JsonVal::Arr(items));
                }
                _ => return Err("expected ',' or ']'".into()),
            }
        }
    }

    fn parse_obj(&mut self) -> Result<JsonVal, String> {
        self.i += 1; // '{'
        self.depth += 1;
        let mut pairs = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.i += 1;
            self.depth -= 1;
            return Ok(JsonVal::Obj(pairs));
        }
        loop {
            self.skip_ws();
            let k = self.parse_str()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err("expected ':'".into());
            }
            self.i += 1;
            let v = self.parse_val()?;
            pairs.push((k, v));
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b'}') => {
                    self.i += 1;
                    self.depth -= 1;
                    return Ok(JsonVal::Obj(pairs));
                }
                _ => return Err("expected ',' or '}'".into()),
            }
        }
    }
}

pub fn parse_json(input: &str) -> Result<JsonVal, String> {
    let mut p = Parser { s: input, b: input.as_bytes(), i: 0, depth: 0 };
    let val = p.parse_val()?;
    p.skip_ws();
    if p.i != p.b.len() {
        return Err(format!("trailing bytes at {}", p.i));
    }
    Ok(val)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nested_unicode_surrogate_and_rejects_malformed() {
        let raw = r#"{"ok":true,"arr":[1,-2.5,null],"msg":"你好 \uD83D\uDE80 \"quoted\""}"#;
        let v = parse_json(raw).unwrap();
        assert_eq!(v.get("ok").and_then(JsonVal::as_bool), Some(true));
        assert_eq!(v.get("msg").and_then(JsonVal::as_str), Some("你好 🚀 \"quoted\""));
        assert_eq!(v.get("arr").and_then(JsonVal::as_arr).map(|a| a.len()), Some(3));
        assert!(parse_json("{\"a\":1,}").is_err());
        assert!(parse_json("{\"a\":\"unterminated").is_err());
        assert!(parse_json(&"[".repeat(40)).is_err(), "depth cap must reject deeply nested input");
    }
}
