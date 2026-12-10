//! A small regular expression engine for data contracts and scanners.
//!
//! Patterns compile to a Thompson NFA run by a Pike VM over code points, so matching is
//! O(pattern × text) with no backtracking: hostile patterns such as `(a+)+$` cannot stall.
//!
//! Syntax: literals, `.`, `[abc]` `[a-z]` `[^0-9]`, `\d \D \w \W \s \S`, escaped punctuation and
//! `\t \n \r`, `( )` `(?: )` `|`, `* + ? {n} {n,} {n,m}` (a lazy `?` suffix is accepted), `^ $`, and
//! a leading `(?i)` for ASCII case-insensitivity. Limits: pattern ≤ 2000 bytes, nesting ≤ 64,
//! bounds ≤ 1000, program ≤ 20000 instructions.

#[derive(Clone, Debug)]
struct Class {
    ranges: Vec<(char, char)>,
    negate: bool,
}

impl Class {
    fn hit(&self, c: char, icase: bool) -> bool {
        let inside = |c: char| self.ranges.iter().any(|&(lo, hi)| lo <= c && c <= hi);
        let mut h = inside(c);
        if !h && icase && c.is_ascii_alphabetic() {
            h = inside(c.to_ascii_lowercase()) || inside(c.to_ascii_uppercase());
        }
        h != self.negate
    }
}

#[derive(Clone, Debug)]
enum Node {
    Empty,
    Char(char),
    Any,
    Class(usize),
    Begin,
    End,
    Concat(Vec<Node>),
    Alt(Vec<Node>),
    Repeat(Box<Node>, u32, Option<u32>),
}

#[derive(Clone, Copy, Debug)]
enum Inst {
    Char(char),
    Any,
    Class(usize),
    Split(usize, usize),
    Jmp(usize),
    Begin,
    End,
    Match,
}

#[derive(Clone, Debug)]
pub struct Regex {
    pattern: String,
    prog: Vec<Inst>,
    classes: Vec<Class>,
    icase: bool,
}

const MAX_PATTERN: usize = 2000;
const MAX_DEPTH: usize = 64;
const MAX_BOUND: u32 = 1000;
const MAX_PROG: usize = 20_000;

struct Parser<'a> {
    s: Vec<char>,
    i: usize,
    depth: usize,
    classes: &'a mut Vec<Class>,
}

fn digit() -> Vec<(char, char)> {
    vec![('0', '9')]
}
fn word() -> Vec<(char, char)> {
    vec![('0', '9'), ('A', 'Z'), ('a', 'z'), ('_', '_')]
}
fn space() -> Vec<(char, char)> {
    vec![(' ', ' '), ('\t', '\r')]
}

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }

    fn alt(&mut self) -> Result<Node, String> {
        let mut alts = vec![self.concat()?];
        while self.peek() == Some('|') {
            self.i += 1;
            alts.push(self.concat()?);
        }
        Ok(if alts.len() == 1 { alts.pop().unwrap_or(Node::Empty) } else { Node::Alt(alts) })
    }

    fn concat(&mut self) -> Result<Node, String> {
        let mut items = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            let atom = self.atom()?;
            items.push(self.quant(atom)?);
        }
        Ok(match items.len() {
            0 => Node::Empty,
            1 => items.pop().unwrap_or(Node::Empty),
            _ => Node::Concat(items),
        })
    }

    fn number(&mut self) -> Option<u32> {
        let start = self.i;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.i += 1;
        }
        if start == self.i {
            return None;
        }
        self.s[start..self.i].iter().collect::<String>().parse().ok()
    }

    fn quant(&mut self, atom: Node) -> Result<Node, String> {
        let (min, max) = match self.peek() {
            Some('*') => (0, None),
            Some('+') => (1, None),
            Some('?') => (0, Some(1)),
            Some('{') => {
                let save = self.i;
                self.i += 1;
                let Some(n) = self.number() else {
                    self.i = save;
                    return Ok(atom);
                };
                let m = if self.peek() == Some(',') {
                    self.i += 1;
                    if self.peek() == Some('}') {
                        None
                    } else {
                        Some(self.number().ok_or("bad {n,m} bound")?)
                    }
                } else {
                    Some(n)
                };
                if self.peek() != Some('}') {
                    return Err("unterminated {n,m}".into());
                }
                if n > MAX_BOUND || m.is_some_and(|m| m > MAX_BOUND || m < n) {
                    return Err("bad {n,m} bound".into());
                }
                (n, m)
            }
            _ => return Ok(atom),
        };
        self.i += 1;
        if self.peek() == Some('?') {
            self.i += 1; // lazy: same result for match tests
        }
        if matches!(atom, Node::Begin | Node::End | Node::Empty) {
            return Err("nothing to repeat".into());
        }
        Ok(Node::Repeat(Box::new(atom), min, max))
    }

    fn escape(&mut self, in_class: bool) -> Result<Result<char, Vec<(char, char)>>, String> {
        let c = self.peek().ok_or("trailing backslash")?;
        self.i += 1;
        Ok(match c {
            'd' => Err(digit()),
            'w' => Err(word()),
            's' => Err(space()),
            'D' | 'W' | 'S' if in_class => return Err("negated class escape inside [] is not supported".into()),
            't' => Ok('\t'),
            'n' => Ok('\n'),
            'r' => Ok('\r'),
            c if c.is_ascii_alphanumeric() => return Err(format!("unknown escape \\{c}")),
            c => Ok(c),
        })
    }

    fn class_node(&mut self, ranges: Vec<(char, char)>, negate: bool) -> Node {
        self.classes.push(Class { ranges, negate });
        Node::Class(self.classes.len() - 1)
    }

    fn atom(&mut self) -> Result<Node, String> {
        let c = self.peek().ok_or("unexpected end")?;
        self.i += 1;
        Ok(match c {
            '.' => Node::Any,
            '^' => Node::Begin,
            '$' => Node::End,
            '*' | '+' | '?' => return Err("nothing to repeat".into()),
            '(' => {
                if self.s.get(self.i..self.i + 2) == Some(&['?', ':']) {
                    self.i += 2;
                }
                self.depth += 1;
                if self.depth > MAX_DEPTH {
                    return Err("groups nest too deeply".into());
                }
                let n = self.alt()?;
                self.depth -= 1;
                if self.peek() != Some(')') {
                    return Err("missing )".into());
                }
                self.i += 1;
                n
            }
            ')' => return Err("unbalanced )".into()),
            '\\' => {
                let neg = matches!(self.peek(), Some('D' | 'W' | 'S'));
                if neg {
                    let k = self.peek().unwrap_or('D');
                    self.i += 1;
                    let r = match k {
                        'D' => digit(),
                        'W' => word(),
                        _ => space(),
                    };
                    return Ok(self.class_node(r, true));
                }
                match self.escape(false)? {
                    Ok(ch) => Node::Char(ch),
                    Err(r) => self.class_node(r, false),
                }
            }
            '[' => {
                let negate = self.peek() == Some('^');
                if negate {
                    self.i += 1;
                }
                let mut ranges = Vec::new();
                let mut first = true;
                loop {
                    let c = self.peek().ok_or("missing ]")?;
                    self.i += 1;
                    if c == ']' && !first {
                        break;
                    }
                    first = false;
                    let lo = if c == '\\' {
                        match self.escape(true)? {
                            Ok(ch) => ch,
                            Err(r) => {
                                ranges.extend(r);
                                continue;
                            }
                        }
                    } else {
                        c
                    };
                    if self.peek() == Some('-') && self.s.get(self.i + 1).is_some_and(|&n| n != ']') {
                        self.i += 1;
                        let mut hi = self.peek().ok_or("missing ]")?;
                        self.i += 1;
                        if hi == '\\' {
                            hi = self.escape(true)?.map_err(|_| "bad class range")?;
                        }
                        if hi < lo {
                            return Err("bad class range".into());
                        }
                        ranges.push((lo, hi));
                    } else {
                        ranges.push((lo, lo));
                    }
                }
                self.class_node(ranges, negate)
            }
            c => Node::Char(c),
        })
    }
}

fn emit(n: &Node, prog: &mut Vec<Inst>) -> Result<(), String> {
    if prog.len() > MAX_PROG {
        return Err("pattern is too large".into());
    }
    match n {
        Node::Empty => {}
        Node::Char(c) => prog.push(Inst::Char(*c)),
        Node::Any => prog.push(Inst::Any),
        Node::Class(i) => prog.push(Inst::Class(*i)),
        Node::Begin => prog.push(Inst::Begin),
        Node::End => prog.push(Inst::End),
        Node::Concat(v) => {
            for x in v {
                emit(x, prog)?;
            }
        }
        Node::Alt(v) => {
            let mut jumps = Vec::new();
            for (k, x) in v.iter().enumerate() {
                if k + 1 < v.len() {
                    let split = prog.len();
                    prog.push(Inst::Split(split + 1, 0));
                    emit(x, prog)?;
                    jumps.push(prog.len());
                    prog.push(Inst::Jmp(0));
                    let next = prog.len();
                    prog[split] = Inst::Split(split + 1, next);
                } else {
                    emit(x, prog)?;
                }
            }
            let end = prog.len();
            for j in jumps {
                prog[j] = Inst::Jmp(end);
            }
        }
        Node::Repeat(x, min, max) => {
            for _ in 0..*min {
                emit(x, prog)?;
            }
            match max {
                None => {
                    let l = prog.len();
                    prog.push(Inst::Split(l + 1, 0));
                    emit(x, prog)?;
                    prog.push(Inst::Jmp(l));
                    let end = prog.len();
                    prog[l] = Inst::Split(l + 1, end);
                }
                Some(m) => {
                    let mut splits = Vec::new();
                    for _ in *min..*m {
                        splits.push(prog.len());
                        prog.push(Inst::Split(0, 0));
                        emit(x, prog)?;
                    }
                    let end = prog.len();
                    for s in splits {
                        prog[s] = Inst::Split(s + 1, end);
                    }
                }
            }
        }
    }
    if prog.len() > MAX_PROG {
        return Err("pattern is too large".into());
    }
    Ok(())
}

impl Regex {
    pub fn new(pattern: &str) -> Result<Regex, String> {
        if pattern.len() > MAX_PATTERN {
            return Err("pattern is longer than 2000 bytes".into());
        }
        let (icase, body) = match pattern.strip_prefix("(?i)") {
            Some(rest) => (true, rest),
            None => (false, pattern),
        };
        let mut classes = Vec::new();
        let mut p = Parser { s: body.chars().collect(), i: 0, depth: 0, classes: &mut classes };
        let node = p.alt()?;
        if p.i < p.s.len() {
            return Err("unbalanced )".into());
        }
        let mut prog = Vec::new();
        emit(&node, &mut prog)?;
        prog.push(Inst::Match);
        Ok(Regex { pattern: pattern.to_string(), prog, classes, icase })
    }

    pub fn pattern(&self) -> &str {
        &self.pattern
    }

    /// True when the whole text matches.
    pub fn full_match(&self, text: &str) -> bool {
        self.run(text, true)
    }

    /// True when some part of the text matches.
    pub fn search(&self, text: &str) -> bool {
        self.run(text, false)
    }

    fn add(&self, list: &mut Vec<usize>, mark: &mut [usize], gen: usize, pc: usize, pos: usize, len: usize) {
        let mut stack = vec![pc];
        while let Some(pc) = stack.pop() {
            if mark[pc] == gen {
                continue;
            }
            mark[pc] = gen;
            match self.prog[pc] {
                Inst::Jmp(t) => stack.push(t),
                Inst::Split(a, b) => {
                    stack.push(b);
                    stack.push(a);
                }
                Inst::Begin if pos == 0 => stack.push(pc + 1),
                Inst::End if pos == len => stack.push(pc + 1),
                Inst::Begin | Inst::End => {}
                _ => list.push(pc),
            }
        }
    }

    fn run(&self, text: &str, full: bool) -> bool {
        let chars: Vec<char> = text.chars().collect();
        let n = chars.len();
        let mut mark = vec![usize::MAX; self.prog.len()];
        let mut cur = Vec::new();
        let mut next = Vec::new();
        let mut gen = 0;
        self.add(&mut cur, &mut mark, gen, 0, 0, n);
        for pos in 0..=n {
            if cur.iter().any(|&pc| matches!(self.prog[pc], Inst::Match)) && (!full || pos == n) {
                return true;
            }
            let Some(&c) = chars.get(pos) else { break };
            gen += 1;
            next.clear();
            for &pc in &cur {
                let ok = match self.prog[pc] {
                    Inst::Char(x) => x == c || (self.icase && x.eq_ignore_ascii_case(&c)),
                    Inst::Any => c != '\n',
                    Inst::Class(i) => self.classes[i].hit(c, self.icase),
                    _ => false,
                };
                if ok {
                    self.add(&mut next, &mut mark, gen, pc + 1, pos + 1, n);
                }
            }
            if !full {
                self.add(&mut next, &mut mark, gen, 0, pos + 1, n);
            }
            std::mem::swap(&mut cur, &mut next);
            if cur.is_empty() && full {
                return false;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_and_limits() {
        let r = Regex::new(r"[A-Z]{2}-\d{3,4}").unwrap();
        assert!(r.full_match("AB-123") && r.full_match("XY-9999"));
        assert!(!r.full_match("ab-123") && !r.full_match("AB-12") && !r.full_match("AB-12345"));
        assert!(Regex::new(r"(?i)^[a-z]+@[a-z]+\.com$").unwrap().full_match("Kim@Mail.COM"));
        assert!(Regex::new(r"0\d{1,2}-\d{3,4}-\d{4}").unwrap().search("전화: 010-1234-5678 입니다"));
        assert!(Regex::new("(?:ab|cd)+e?").unwrap().full_match("abcdab"));
        assert!(Regex::new("[^0-9]*").unwrap().full_match("서울"));
        assert!(Regex::new(r"\W\s\D").unwrap().full_match("! x"));
        assert!(Regex::new("가.다").unwrap().full_match("가나다"));
        // no catastrophic backtracking
        let evil = Regex::new("(a+)+$").unwrap();
        assert!(!evil.full_match(&("a".repeat(5000) + "b")));
        for bad in ["(", "a)", "*a", "[z-a]", "a{3,1}", r"\q", "a{2000}"] {
            assert!(Regex::new(bad).is_err(), "{bad}");
        }
    }
}
