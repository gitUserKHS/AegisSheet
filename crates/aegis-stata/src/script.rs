//! A do-file: comments and line continuations removed, `{ }` blocks nested, and each command
//! line split into prefix, name, body, `if`, `in`, `using` and options.

use std::sync::Arc;

const MAX_DEPTH: usize = 50;

#[derive(Debug)]
pub enum Node {
    Line {
        text: String,
        line: u32,
    },
    Block {
        header: String,
        body: Vec<Node>,
        line: u32,
    },
    /// `program define ...` up to its `end`
    Program {
        header: String,
        body: Arc<Vec<Node>>,
        line: u32,
    },
}

/// Joins continuations and strips comments: (statement, line number).
fn statements(code: &str) -> Result<Vec<(String, u32)>, String> {
    let is_input = |text: &str| text.split_whitespace().next().is_some_and(|w| matches!(w, "input" | "inp"));
    // the data lines of `input` are kept as they are, up to `end`
    let mut reading: Option<(String, u32)> = None;
    let mut out = Vec::new();
    let mut current = String::new();
    let mut started = 0u32;
    let mut comment = 0usize;
    let mut semicolons = false;
    for (number, line) in code.lines().enumerate() {
        let number = number as u32 + 1;
        if let Some((text, _)) = &mut reading {
            if line.trim() == "end" {
                out.extend(reading.take());
            } else if !line.trim().is_empty() {
                text.push('\n');
                text.push_str(line.trim());
            }
            continue;
        }
        let chars: Vec<char> = line.chars().collect();
        let at = |i: usize| chars.get(i).copied().unwrap_or('\0');
        let mut i = 0;
        let mut quoted = false;
        let mut continues = false;
        let trimmed = line.trim_start();
        if comment == 0 && current.trim().is_empty() {
            if trimmed.starts_with('*') {
                continue;
            }
            if let Some(mode) = trimmed.strip_prefix("#delimit").or_else(|| trimmed.strip_prefix("#d ")) {
                semicolons = mode.trim().starts_with(';');
                continue;
            }
        }
        while i < chars.len() {
            let c = at(i);
            if comment > 0 {
                if c == '*' && at(i + 1) == '/' {
                    comment -= 1;
                    i += 2;
                } else if c == '/' && at(i + 1) == '*' {
                    comment += 1;
                    i += 2;
                } else {
                    i += 1;
                }
                continue;
            }
            if c == '"' {
                quoted = !quoted;
            }
            if !quoted {
                if c == '/' && at(i + 1) == '*' {
                    comment += 1;
                    i += 2;
                    continue;
                }
                let spaced = i == 0 || at(i - 1).is_whitespace();
                if c == '/' && at(i + 1) == '/' && spaced {
                    continues = at(i + 2) == '/';
                    break;
                }
                if semicolons && c == ';' {
                    if !current.trim().is_empty() {
                        out.push((current.trim().to_string(), started));
                    }
                    current.clear();
                    i += 1;
                    continue;
                }
            }
            if current.trim().is_empty() {
                started = number;
            }
            current.push(c);
            i += 1;
        }
        if continues || comment > 0 || semicolons {
            current.push(' ');
            continue;
        }
        if is_input(&current) {
            reading = Some((current.trim().to_string(), started));
        } else if !current.trim().is_empty() {
            out.push((current.trim().to_string(), started));
        }
        current.clear();
    }
    if let Some((_, line)) = reading {
        return Err(format!("line {line}: input needs a final line 'end'"));
    }
    if !current.trim().is_empty() {
        out.push((current.trim().to_string(), started));
    }
    Ok(out)
}

pub fn parse(code: &str) -> Result<Vec<Node>, String> {
    build(&statements(code)?)
}

/// The rest of `program [define] name` when the line opens a program.
fn program_header(text: &str) -> Option<&str> {
    let (word, rest) = text.split_once(char::is_whitespace)?;
    let rest = rest.trim();
    let next = rest.split_whitespace().next()?;
    (matches_abbrev(word, "program", 2) && !matches!(next, "drop" | "dir" | "list")).then_some(rest)
}

fn build(statements: &[(String, u32)]) -> Result<Vec<Node>, String> {
    let mut stack: Vec<(String, Vec<Node>, u32)> = Vec::new();
    let mut top = Vec::new();
    let mut at = 0;
    while let Some((text, line)) = statements.get(at) {
        let line = *line;
        at += 1;
        if let Some(header) = program_header(text) {
            let end = statements[at..].iter().position(|s| s.0 == "end").ok_or_else(|| format!("line {line}: the program is not closed with end"))?;
            let body = Arc::new(build(&statements[at..at + end])?);
            stack.last_mut().map_or(&mut top, |s| &mut s.1).push(Node::Program { header: header.to_string(), body, line });
            at += end + 1;
            continue;
        }
        // `} else {` on one line
        let mut text = text.as_str();
        if let Some(rest) = text.strip_prefix('}') {
            let Some((header, body, opened)) = stack.pop() else { return Err(format!("line {line}: unexpected }}")) };
            let node = Node::Block { header, body, line: opened };
            stack.last_mut().map_or(&mut top, |s| &mut s.1).push(node);
            text = rest.trim_start();
            if text.is_empty() {
                continue;
            }
        }
        if let Some(header) = text.strip_suffix('{') {
            if stack.len() >= MAX_DEPTH {
                return Err(format!("line {line}: blocks are nested too deeply"));
            }
            stack.push((header.trim().to_string(), Vec::new(), line));
            continue;
        }
        stack.last_mut().map_or(&mut top, |s| &mut s.1).push(Node::Line { text: text.to_string(), line });
    }
    if let Some((header, _, line)) = stack.pop() {
        return Err(format!("line {line}: the block '{header}' is not closed with }}"));
    }
    Ok(top)
}

/// Splits at `separator` outside quotes and brackets.
pub fn split_top(text: &str, separator: char) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut depth = 0i32;
    let mut quoted = false;
    for c in text.chars() {
        match c {
            '"' => quoted = !quoted,
            '(' | '[' if !quoted => depth += 1,
            ')' | ']' if !quoted => depth -= 1,
            _ => {}
        }
        if c == separator && depth <= 0 && !quoted {
            parts.push(std::mem::take(&mut current));
        } else {
            current.push(c);
        }
    }
    parts.push(current);
    parts
}

/// Words separated by white space, keeping quoted strings and bracketed groups together.
pub fn words(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut depth = 0i32;
    let mut quoted = false;
    for c in text.chars() {
        match c {
            '"' => quoted = !quoted,
            '(' | '[' if !quoted => depth += 1,
            ')' | ']' if !quoted => depth -= 1,
            _ => {}
        }
        if c.is_whitespace() && depth <= 0 && !quoted {
            if !current.is_empty() {
                parts.push(std::mem::take(&mut current));
            }
        } else {
            current.push(c);
        }
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

pub fn unquote(s: &str) -> String {
    let t = s.trim();
    if let Some(inner) = t.strip_prefix("`\"").and_then(|r| r.strip_suffix("\"'")) {
        return inner.to_string();
    }
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

/// The text between quotes with its blanks, for lists of separators.
pub fn unquote_keep(s: &str) -> String {
    let t = s.trim();
    t.strip_prefix('"').and_then(|t| t.strip_suffix('"')).unwrap_or(t).to_string()
}

#[derive(Debug, Default, Clone)]
pub struct Command {
    pub name: String,
    /// text between the command name and `if` / `in` / `using` / `,`
    pub body: String,
    pub condition: Option<String>,
    pub range: Option<String>,
    pub using: Option<String>,
    /// (name, argument)
    pub options: Vec<(String, Option<String>)>,
}

impl Command {
    /// The argument of an option whose name starts with at least `min` letters of `full`.
    pub fn option(&self, full: &str, min: usize) -> Option<&str> {
        self.options.iter().find(|o| matches_abbrev(&o.0, full, min)).map(|o| o.1.as_deref().unwrap_or(""))
    }

    /// The command as a line again.
    pub fn text(&self) -> String {
        let mut out = format!("{} {}", self.name, self.body);
        for (word, clause) in [("if", &self.condition), ("in", &self.range)] {
            if let Some(c) = clause {
                out.push_str(&format!(" {word} {c}"));
            }
        }
        if let Some(u) = &self.using {
            out.push_str(&format!(" using \"{u}\""));
        }
        if !self.options.is_empty() {
            out.push(',');
        }
        for (name, argument) in &self.options {
            out.push_str(&argument.as_ref().map_or_else(|| format!(" {name}"), |a| format!(" {name}({a})")));
        }
        out
    }

    pub fn has(&self, full: &str, min: usize) -> bool {
        self.option(full, min).is_some()
    }

    /// Refuses options a command does not understand rather than ignoring them.
    pub fn allow(&self, allowed: &[(&str, usize)]) -> Result<(), String> {
        for (name, _) in &self.options {
            if !allowed.iter().any(|(full, min)| matches_abbrev(name, full, *min)) {
                return Err(format!("option {name} is not supported by {}", self.name));
            }
        }
        Ok(())
    }
}

pub fn matches_abbrev(word: &str, full: &str, min: usize) -> bool {
    word.len() >= min && full.starts_with(word)
}

/// Finds a keyword (`if`, `in`, `using`) standing alone outside quotes and brackets.
fn find_keyword(text: &str, keyword: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut quoted = false;
    for (i, c) in text.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '(' | '[' if !quoted => depth += 1,
            ')' | ']' if !quoted => depth -= 1,
            _ => {}
        }
        if quoted || depth > 0 || !text[i..].starts_with(keyword) {
            continue;
        }
        let before = i == 0 || bytes[i - 1].is_ascii_whitespace();
        let end = i + keyword.len();
        let after = end >= text.len() || bytes[end].is_ascii_whitespace();
        if before && after {
            return Some(i);
        }
    }
    None
}

fn parse_options(text: &str) -> Result<Vec<(String, Option<String>)>, String> {
    let mut out = Vec::new();
    for word in words(text) {
        match word.split_once('(') {
            Some((name, rest)) => {
                let inner = rest.strip_suffix(')').ok_or_else(|| format!("option {name} is missing a )"))?;
                out.push((name.trim().to_lowercase(), Some(inner.trim().to_string())));
            }
            None => out.push((word.to_lowercase(), None)),
        }
    }
    Ok(out)
}

/// Splits everything after the command name.
pub fn command(name: &str, rest: &str) -> Result<Command, String> {
    let mut parts = split_top(rest, ',').into_iter();
    let main = parts.next().unwrap_or_default();
    let options: Vec<String> = parts.collect();
    let options = parse_options(&options.join(" "))?;
    let mut cmd = Command { name: name.to_string(), options, ..Command::default() };
    // cut the clauses off the end, whichever order they were written in
    let mut cuts: Vec<(usize, &str)> = ["if", "in", "using"].iter().filter_map(|k| find_keyword(&main, k).map(|i| (i, *k))).collect();
    cuts.sort_unstable();
    let body_end = cuts.first().map_or(main.len(), |c| c.0);
    cmd.body = main[..body_end].trim().to_string();
    for (k, &(start, keyword)) in cuts.iter().enumerate() {
        let end = cuts.get(k + 1).map_or(main.len(), |c| c.0);
        let value = main[start + keyword.len()..end].trim().to_string();
        match keyword {
            "if" => cmd.condition = Some(value),
            "in" => cmd.range = Some(value),
            _ => cmd.using = Some(unquote(&value)),
        }
    }
    if cmd.body.ends_with(']') && ["[aw", "[fw", "[pw", "[iw", "[w=", "[weight"].iter().any(|w| cmd.body.contains(w)) {
        return Err("weights are not supported".into());
    }
    Ok(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_blocks_and_clauses() {
        let nodes = parse("* note\ngen x = 1 // trailing\nforeach v in a b {\n  su `v' ///\n  , detail /* c */\n}\n").unwrap();
        assert_eq!(nodes.len(), 2);
        let Node::Block { header, body, .. } = &nodes[1] else { panic!() };
        assert_eq!(header, "foreach v in a b");
        let Node::Line { text, .. } = &body[0] else { panic!() };
        assert!(text.starts_with("su `v'") && text.contains(", detail"), "{text}");
        let c = command("regress", "y x1 i.g if g != \"in\" & inlist(g, 1, 2) in 1/10, vce(cluster id) nocons").unwrap();
        assert_eq!(c.body, "y x1 i.g");
        assert_eq!(c.condition.as_deref(), Some("g != \"in\" & inlist(g, 1, 2)"));
        assert_eq!(c.range.as_deref(), Some("1/10"));
        assert_eq!(c.option("vce", 3), Some("cluster id"));
        assert!(c.has("noconstant", 4));
    }
}
