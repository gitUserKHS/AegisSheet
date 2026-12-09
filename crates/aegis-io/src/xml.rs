//! Minimal non-validating XML pull parser and escaping, enough for Office Open XML parts.
//!
//! DOCTYPE and entity declarations are rejected up front (`aegis_security::guard::validate_xml`),
//! so only the five predefined entities and character references are expanded.

#[derive(Debug, PartialEq)]
pub enum Event<'a> {
    /// local name (prefix removed), attributes (local name, unescaped value), self-closing
    Start(&'a str, Vec<(&'a str, String)>, bool),
    End(&'a str),
    Text(String),
}

pub struct Reader<'a> {
    s: &'a str,
    i: usize,
}

fn local(q: &str) -> &str {
    q.rsplit(':').next().unwrap_or(q)
}

/// Expands `&lt;` `&gt;` `&amp;` `&quot;` `&apos;` and `&#..;` references.
pub fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(p) = rest.find('&') {
        out.push_str(&rest[..p]);
        rest = &rest[p..];
        let Some(end) = rest.find(';').filter(|e| *e <= 12) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..end];
        let ch = match ent {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => ent
                .strip_prefix("#x")
                .or_else(|| ent.strip_prefix("#X"))
                .map(|h| u32::from_str_radix(h, 16).ok())
                .unwrap_or_else(|| ent.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Escapes text for element content (`attr` also escapes quotes and line breaks).
pub fn escape(s: &str, attr: bool) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' if attr => out.push_str("&quot;"),
            '\n' if attr => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            '\t' if attr => out.push_str("&#9;"),
            // characters XML 1.0 cannot carry are written as OOXML _xHHHH_ escapes
            c if (c as u32) < 0x20 && c != '\n' && c != '\t' => out.push_str(&format!("_x{:04X}_", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Decodes OOXML `_xHHHH_` escapes (control characters in strings).
pub fn ooxml_unescape(s: &str) -> String {
    if !s.contains("_x") {
        return s.to_string();
    }
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if b[i] == b'_' && i + 7 <= s.len() && b[i + 1] == b'x' && b[i + 6] == b'_' {
            if let Some(c) = std::str::from_utf8(&b[i + 2..i + 6]).ok().and_then(|h| u32::from_str_radix(h, 16).ok()).and_then(char::from_u32) {
                out.push(c);
                i += 7;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap_or('\u{FFFD}');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

impl<'a> Reader<'a> {
    pub fn new(s: &'a str) -> Reader<'a> {
        Reader { s: s.strip_prefix('\u{feff}').unwrap_or(s), i: 0 }
    }

    /// Next event; None at the end. Errors on malformed markup.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<Result<Event<'a>, String>> {
        loop {
            if self.i >= self.s.len() {
                return None;
            }
            let rest = &self.s[self.i..];
            if !rest.starts_with('<') {
                let end = rest.find('<').unwrap_or(rest.len());
                self.i += end;
                return Some(Ok(Event::Text(unescape(&rest[..end]))));
            }
            if rest.starts_with("<?") {
                match rest.find("?>") {
                    Some(e) => self.i += e + 2,
                    None => return Some(Err("unterminated processing instruction".into())),
                }
                continue;
            }
            if rest.starts_with("<!--") {
                match rest.find("-->") {
                    Some(e) => self.i += e + 3,
                    None => return Some(Err("unterminated comment".into())),
                }
                continue;
            }
            if let Some(cd) = rest.strip_prefix("<![CDATA[") {
                return match cd.find("]]>") {
                    Some(e) => {
                        self.i += 9 + e + 3;
                        Some(Ok(Event::Text(cd[..e].to_string())))
                    }
                    None => Some(Err("unterminated CDATA".into())),
                };
            }
            if rest.starts_with("<!") {
                return Some(Err("markup declarations are not allowed".into()));
            }
            // find the end of the tag, skipping quoted attribute values
            let b = rest.as_bytes();
            let mut j = 1;
            let mut quote = 0u8;
            while j < b.len() {
                let c = b[j];
                if quote != 0 {
                    if c == quote {
                        quote = 0;
                    }
                } else if c == b'"' || c == b'\'' {
                    quote = c;
                } else if c == b'>' {
                    break;
                }
                j += 1;
            }
            if j >= b.len() {
                return Some(Err("unterminated tag".into()));
            }
            let inner = &rest[1..j];
            self.i += j + 1;
            if let Some(name) = inner.strip_prefix('/') {
                return Some(Ok(Event::End(local(name.trim()))));
            }
            let (inner, empty) = match inner.strip_suffix('/') {
                Some(x) => (x, true),
                None => (inner, false),
            };
            let name_end = inner.find(|c: char| c.is_ascii_whitespace()).unwrap_or(inner.len());
            let name = local(&inner[..name_end]);
            let mut attrs = Vec::new();
            let mut a = &inner[name_end..];
            loop {
                a = a.trim_start();
                if a.is_empty() {
                    break;
                }
                let Some(eq) = a.find('=') else { return Some(Err(format!("bad attribute in <{name}>"))) };
                let key = local(a[..eq].trim());
                let v = a[eq + 1..].trim_start();
                let Some(q) = v.chars().next().filter(|c| *c == '"' || *c == '\'') else { return Some(Err(format!("unquoted attribute in <{name}>"))) };
                let Some(close) = v[1..].find(q) else { return Some(Err(format!("unterminated attribute in <{name}>"))) };
                attrs.push((key, unescape(&v[1..1 + close])));
                a = &v[close + 2..];
            }
            return Some(Ok(Event::Start(name, attrs, empty)));
        }
    }

    /// Text content up to the end tag of an element just started (nested markup is skipped,
    /// its text kept). Used for `<t>`, `<v>`, `<f>`.
    pub fn text_until_end(&mut self, name: &str) -> Result<String, String> {
        let mut out = String::new();
        let mut depth = 0;
        while let Some(ev) = self.next() {
            match ev? {
                Event::Text(t) => out.push_str(&t),
                Event::Start(_, _, empty) => {
                    if !empty {
                        depth += 1;
                    }
                }
                Event::End(n) => {
                    if depth == 0 && n == name {
                        return Ok(out);
                    }
                    depth -= 1;
                }
            }
        }
        Err(format!("missing </{name}>"))
    }
}

pub fn attr<'v>(attrs: &'v [(&str, String)], key: &str) -> Option<&'v str> {
    attrs.iter().find(|(k, _)| *k == key).map(|(_, v)| v.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ooxml_like_markup() {
        let x = r#"<?xml version="1.0"?><x:root a='1' b="&lt;&amp;&#x41;"><!-- c --><c r="A1" t="s"><v>3</v></c><e/><![CDATA[<raw>]]></x:root>"#;
        let mut r = Reader::new(x);
        let mut evs = Vec::new();
        while let Some(e) = r.next() {
            evs.push(e.unwrap());
        }
        assert_eq!(evs[0], Event::Start("root", vec![("a", "1".into()), ("b", "<&A".into())], false));
        assert_eq!(evs[1], Event::Start("c", vec![("r", "A1".into()), ("t", "s".into())], false));
        assert_eq!(evs[3], Event::Text("3".into()));
        assert_eq!(evs[6], Event::Start("e", vec![], true));
        assert_eq!(evs[7], Event::Text("<raw>".into()));
        assert!(Reader::new("<a b=1>").next().unwrap().is_err());
        assert_eq!(escape("a<b & \"c\"", true), "a&lt;b &amp; &quot;c&quot;");
        assert_eq!(ooxml_unescape("a_x000D_b_x41"), "a\rb_x41");
    }
}
