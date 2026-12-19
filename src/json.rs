//! Just enough JSON for this API: writing strings, and reading an object
//! whose values are strings, booleans, numbers or nulls.

pub enum Value {
    Null,
    Bool(bool),
    /// A number, as it was written.
    Number(Vec<u8>),
    Text(Vec<u8>),
}

/// Writes `text` as a JSON string, quotes included.
pub fn string(out: &mut Vec<u8>, text: &[u8]) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.push(b'"');
    for byte in text {
        let byte = *byte;
        if byte == b'"' || byte == b'\\' {
            out.push(b'\\');
            out.push(byte);
        } else if byte == b'\n' {
            out.extend_from_slice(b"\\n");
        } else if byte < 0x20 {
            out.extend_from_slice(b"\\u00");
            out.push(HEX[(byte >> 4) as usize]);
            out.push(HEX[(byte & 15) as usize]);
        } else {
            out.push(byte);
        }
    }
    out.push(b'"');
}

struct Parser<'a> {
    input: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn peek(&self) -> u8 {
        if self.at < self.input.len() { self.input[self.at] } else { 0 }
    }

    fn skip_space(&mut self) {
        while self.at < self.input.len() && matches!(self.input[self.at], b' ' | b'\t' | b'\n' | b'\r') {
            self.at += 1;
        }
    }

    fn take(&mut self, byte: u8) -> bool {
        if self.peek() == byte && self.at < self.input.len() {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn word(&mut self, word: &[u8]) -> bool {
        if self.input.len() - self.at >= word.len() && &self.input[self.at..self.at + word.len()] == word {
            self.at += word.len();
            true
        } else {
            false
        }
    }

    /// Four hex digits, as after `\u`.
    fn hex(&mut self) -> Option<u32> {
        if self.input.len() - self.at < 4 {
            return None;
        }
        let mut value = 0;
        let mut i = 0;
        while i < 4 {
            let digit = (self.input[self.at + i] as char).to_digit(16)?;
            value = value * 16 + digit;
            i += 1;
        }
        self.at += 4;
        Some(value)
    }

    fn text(&mut self) -> Option<Vec<u8>> {
        if !self.take(b'"') {
            return None;
        }
        let mut out = Vec::new();
        loop {
            if self.at >= self.input.len() {
                return None;
            }
            let byte = self.input[self.at];
            self.at += 1;
            if byte == b'"' {
                break;
            }
            if byte < 0x20 {
                return None;
            }
            if byte != b'\\' {
                out.push(byte);
                continue;
            }
            let escape = self.peek();
            self.at += 1;
            match escape {
                b'"' | b'\\' | b'/' => out.push(escape),
                b'b' => out.push(8),
                b'f' => out.push(12),
                b'n' => out.push(b'\n'),
                b'r' => out.push(b'\r'),
                b't' => out.push(b'\t'),
                b'u' => {
                    let mut code = self.hex()?;
                    // A pair of surrogates is one character.
                    if code >= 0xd800 && code < 0xdc00 {
                        if !self.word(b"\\u") {
                            return None;
                        }
                        let low = self.hex()?;
                        if low < 0xdc00 || low > 0xdfff {
                            return None;
                        }
                        code = 0x1_0000 + ((code - 0xd800) << 10) + (low - 0xdc00);
                    }
                    let character = char::from_u32(code)?;
                    let mut buffer = [0u8; 4];
                    out.extend_from_slice(character.encode_utf8(&mut buffer).as_bytes());
                }
                _ => return None,
            }
        }
        // PostgreSQL refuses a zero byte in text, and anything that isn't UTF-8.
        if out.contains(&0) || std::str::from_utf8(&out).is_err() {
            return None;
        }
        Some(out)
    }

    fn value(&mut self) -> Option<Value> {
        let byte = self.peek();
        if byte == b'"' {
            return Some(Value::Text(self.text()?));
        }
        if self.word(b"true") {
            return Some(Value::Bool(true));
        }
        if self.word(b"false") {
            return Some(Value::Bool(false));
        }
        if self.word(b"null") {
            return Some(Value::Null);
        }
        let start = self.at;
        while matches!(self.peek(), b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E') && self.at < self.input.len() {
            self.at += 1;
        }
        if self.at == start {
            // An array or an object, which this API has no use for, or nothing at all.
            return None;
        }
        Some(Value::Number(self.input[start..self.at].to_vec()))
    }
}

/// The fields of a JSON object, in the order written, or `None` if `input`
/// isn't one, or has an array or an object inside.
pub fn object(input: &[u8]) -> Option<Vec<(Vec<u8>, Value)>> {
    let mut parser = Parser { input, at: 0 };
    let mut fields = Vec::new();
    parser.skip_space();
    if !parser.take(b'{') {
        return None;
    }
    parser.skip_space();
    if !parser.take(b'}') {
        loop {
            parser.skip_space();
            let name = parser.text()?;
            parser.skip_space();
            if !parser.take(b':') {
                return None;
            }
            parser.skip_space();
            let value = parser.value()?;
            fields.push((name, value));
            parser.skip_space();
            if parser.take(b',') {
                continue;
            }
            if parser.take(b'}') {
                break;
            }
            return None;
        }
    }
    parser.skip_space();
    if parser.at != input.len() {
        return None;
    }
    Some(fields)
}
