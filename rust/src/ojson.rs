// JSON із порядком ключів, як у файлі, і вивід у формі `ConvertTo-Json -Depth N` PowerShell 7 (відступ 2 пробіли,
// `"ключ": значення`, `[]` і `{}` для порожніх, без екранування не-ASCII). Потрібен `kit-setup`: профіль і звіт
// перезаписуються з тим самим порядком ключів, а `serde_json` без `preserve_order` його губить. Числа лежать як
// початковий текст: round-trip не міняє їхнього запису.

#[derive(Debug, Clone, PartialEq)]
pub enum J {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}

impl J {
    pub fn str(s: impl Into<String>) -> J {
        J::Str(s.into())
    }

    pub fn strs<I, S>(items: I) -> J
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        J::Arr(items.into_iter().map(|s| J::Str(s.into())).collect())
    }

    pub fn obj(pairs: Vec<(&str, J)>) -> J {
        J::Obj(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }

    /// Значення за ключем без урахування регістру (як хеш-таблиця PowerShell).
    pub fn get(&self, key: &str) -> Option<&J> {
        match self {
            J::Obj(p) => p
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            J::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn is_obj(&self) -> bool {
        matches!(self, J::Obj(_))
    }
}

pub fn parse(text: &str) -> Result<J, String> {
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let mut p = P {
        s: text.as_bytes(),
        i: 0,
    };
    p.ws();
    let v = p.value(0)?;
    p.ws();
    if p.i != p.s.len() {
        return Err(format!("зайвий текст після JSON на позиції {}", p.i));
    }
    Ok(v)
}

struct P<'a> {
    s: &'a [u8],
    i: usize,
}

impl P<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b'\t' | b'\r' | b'\n') {
            self.i += 1;
        }
    }

    fn err<T>(&self, what: &str) -> Result<T, String> {
        Err(format!("{what} на позиції {}", self.i))
    }

    fn value(&mut self, depth: usize) -> Result<J, String> {
        if depth > 200 {
            return self.err("надто глибока вкладеність");
        }
        match self.s.get(self.i) {
            None => self.err("несподіваний кінець тексту"),
            Some(b'{') => {
                self.i += 1;
                let mut pairs: Vec<(String, J)> = Vec::new();
                self.ws();
                if self.s.get(self.i) == Some(&b'}') {
                    self.i += 1;
                    return Ok(J::Obj(pairs));
                }
                loop {
                    self.ws();
                    if self.s.get(self.i) != Some(&b'"') {
                        return self.err("очікувався ключ-рядок");
                    }
                    let k = self.string()?;
                    self.ws();
                    if self.s.get(self.i) != Some(&b':') {
                        return self.err("очікувалось ':'");
                    }
                    self.i += 1;
                    self.ws();
                    let v = self.value(depth + 1)?;
                    // Повторний ключ: останнє значення, позиція перша (як у хеш-таблиці).
                    match pairs.iter_mut().find(|(x, _)| x.eq_ignore_ascii_case(&k)) {
                        Some(slot) => slot.1 = v,
                        None => pairs.push((k, v)),
                    }
                    self.ws();
                    match self.s.get(self.i) {
                        Some(b',') => {
                            self.i += 1;
                            // Кінцева кома: ConvertFrom-Json її приймає.
                            self.ws();
                            if self.s.get(self.i) == Some(&b'}') {
                                self.i += 1;
                                return Ok(J::Obj(pairs));
                            }
                        }
                        Some(b'}') => {
                            self.i += 1;
                            return Ok(J::Obj(pairs));
                        }
                        _ => return self.err("очікувалось ',' або '}'"),
                    }
                }
            }
            Some(b'[') => {
                self.i += 1;
                let mut items = Vec::new();
                self.ws();
                if self.s.get(self.i) == Some(&b']') {
                    self.i += 1;
                    return Ok(J::Arr(items));
                }
                loop {
                    self.ws();
                    items.push(self.value(depth + 1)?);
                    self.ws();
                    match self.s.get(self.i) {
                        Some(b',') => {
                            self.i += 1;
                            self.ws();
                            if self.s.get(self.i) == Some(&b']') {
                                self.i += 1;
                                return Ok(J::Arr(items));
                            }
                        }
                        Some(b']') => {
                            self.i += 1;
                            return Ok(J::Arr(items));
                        }
                        _ => return self.err("очікувалось ',' або ']'"),
                    }
                }
            }
            Some(b'"') => Ok(J::Str(self.string()?)),
            Some(b't') if self.s[self.i..].starts_with(b"true") => {
                self.i += 4;
                Ok(J::Bool(true))
            }
            Some(b'f') if self.s[self.i..].starts_with(b"false") => {
                self.i += 5;
                Ok(J::Bool(false))
            }
            Some(b'n') if self.s[self.i..].starts_with(b"null") => {
                self.i += 4;
                Ok(J::Null)
            }
            Some(c) if *c == b'-' || c.is_ascii_digit() => {
                let st = self.i;
                self.i += 1;
                while self.i < self.s.len()
                    && matches!(
                        self.s[self.i],
                        b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-'
                    )
                {
                    self.i += 1;
                }
                let t = std::str::from_utf8(&self.s[st..self.i]).unwrap_or("");
                if t.parse::<f64>().is_err() {
                    return self.err("некоректне число");
                }
                Ok(J::Num(t.to_string()))
            }
            Some(_) => self.err("несподіваний символ"),
        }
    }

    fn string(&mut self) -> Result<String, String> {
        self.i += 1;
        let mut out: Vec<u16> = Vec::new();
        loop {
            let Some(&c) = self.s.get(self.i) else {
                return self.err("рядок не закрито");
            };
            match c {
                b'"' => {
                    self.i += 1;
                    return Ok(String::from_utf16_lossy(&out));
                }
                b'\\' => {
                    self.i += 1;
                    let Some(&e) = self.s.get(self.i) else {
                        return self.err("обірвана escape-послідовність");
                    };
                    self.i += 1;
                    let ch = match e {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let h = self
                                .s
                                .get(self.i..self.i + 4)
                                .and_then(|h| std::str::from_utf8(h).ok());
                            let Some(n) = h.and_then(|h| u16::from_str_radix(h, 16).ok()) else {
                                return self.err("некоректний \\u");
                            };
                            self.i += 4;
                            out.push(n);
                            continue;
                        }
                        _ => return self.err("невідома escape-послідовність"),
                    };
                    let mut b = [0u16; 2];
                    out.extend_from_slice(ch.encode_utf16(&mut b));
                }
                _ => {
                    // Весь UTF-8 символ; сирий керівний символ у рядку ConvertFrom-Json приймає.
                    let width = match c {
                        0xC0..=0xDF => 2,
                        0xE0..=0xEF => 3,
                        0xF0..=0xFF => 4,
                        _ => 1,
                    };
                    let end = (self.i + width).min(self.s.len());
                    let ch = std::str::from_utf8(&self.s[self.i..end])
                        .ok()
                        .and_then(|r| r.chars().next());
                    match ch {
                        Some(ch) => {
                            let mut b = [0u16; 2];
                            out.extend_from_slice(ch.encode_utf16(&mut b));
                            self.i += ch.len_utf8();
                        }
                        None => {
                            // Некоректний UTF-8: один байт → U+FFFD.
                            out.push(0xFFFD);
                            self.i += 1;
                        }
                    }
                }
            }
        }
    }
}

fn escape(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || matches!(c, '\u{85}' | '\u{2028}' | '\u{2029}') => {
                out.push_str(&format!("\\u{:04x}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write(v: &J, indent: usize, out: &mut String) {
    match v {
        J::Null => out.push_str("null"),
        J::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        J::Num(n) => out.push_str(n),
        J::Str(s) => escape(s, out),
        J::Arr(a) if a.is_empty() => out.push_str("[]"),
        J::Arr(a) => {
            out.push_str("[\n");
            for (i, x) in a.iter().enumerate() {
                out.push_str(&" ".repeat(indent + 2));
                write(x, indent + 2, out);
                out.push_str(if i + 1 < a.len() { ",\n" } else { "\n" });
            }
            out.push_str(&" ".repeat(indent));
            out.push(']');
        }
        J::Obj(p) if p.is_empty() => out.push_str("{}"),
        J::Obj(p) => {
            out.push_str("{\n");
            for (i, (k, x)) in p.iter().enumerate() {
                out.push_str(&" ".repeat(indent + 2));
                escape(k, out);
                out.push_str(": ");
                write(x, indent + 2, out);
                out.push_str(if i + 1 < p.len() { ",\n" } else { "\n" });
            }
            out.push_str(&" ".repeat(indent));
            out.push('}');
        }
    }
}

/// Текст у формі `ConvertTo-Json` (кінці рядків — `\n`, без кінцевого переводу).
pub fn to_text(v: &J) -> String {
    let mut s = String::new();
    write(v, 0, &mut s);
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_keeps_key_order_and_powershell_shape() {
        let src = r#"{"z":1,"a":[ "x", {"k":null} ],"e":[],"o":{},"s":"é\n\"q\""}"#;
        let v = parse(src).unwrap();
        assert_eq!(
            to_text(&v),
            "{\n  \"z\": 1,\n  \"a\": [\n    \"x\",\n    {\n      \"k\": null\n    }\n  ],\n  \"e\": [],\n  \"o\": {},\n  \"s\": \"é\\n\\\"q\\\"\"\n}"
        );
    }

    #[test]
    fn broken_json_is_error() {
        for t in ["", "{", "[1,,2]", "{\"a\":}", "{\"a\":1} x", "[1"] {
            assert!(parse(t).is_err(), "{t:?}");
        }
    }
}

#[cfg(test)]
mod lenient_tests {
    use super::*;

    #[test]
    fn accepts_trailing_commas_and_raw_tab_and_escapes_line_separators() {
        let v = parse("{\"a\":[1,2,],\"b\":\"x\ty\",}").unwrap();
        assert_eq!(
            v.get("a"),
            Some(&J::Arr(vec![J::Num("1".into()), J::Num("2".into())]))
        );
        assert_eq!(to_text(&J::str("a\u{2028}b\u{85}")), "\"a\\u2028b\\u0085\"");
    }
}
