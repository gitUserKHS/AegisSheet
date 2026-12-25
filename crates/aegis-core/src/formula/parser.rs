//! Excel-compatible formula lexer and parser.
//!
//! Precedence (lowest first): comparison, `&`, `+ -`, `* /`, `^`, postfix `%`, unary `- +`,
//! references (`A1`, `$A$1:B5`, `A:C`, `Sheet!A1`, `'My Sheet'!A1:B2`, `A1#`).

use crate::decimal::Decimal128;
use crate::value::{col_index, ErrorCode, Value};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RefPart {
    pub row: u64,
    pub col: u32,
    pub row_abs: bool,
    pub col_abs: bool,
}

/// A cell, range or whole-column reference.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RefExpr {
    pub sheet: Option<String>,
    pub start: RefPart,
    pub end: Option<RefPart>,
    /// `A:C` (rows unused)
    pub whole_col: bool,
}

impl RefExpr {
    pub fn is_range(&self) -> bool {
        self.end.is_some() || self.whole_col
    }

    /// The first and last sheet of `Sheet1:Sheet3!A1`, which means A1 on every sheet between them.
    pub fn sheet_span(&self) -> Option<(&str, &str)> {
        self.sheet.as_deref()?.split_once(':')
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Pow,
    Concat,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Lit(Value),
    Ref(RefExpr),
    /// `A1#`: the whole spill range anchored at a cell
    Spill(RefExpr),
    /// defined name or LET variable
    Name(String),
    Neg(Box<Expr>),
    Percent(Box<Expr>),
    Bin(BinOp, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
    Array(Vec<Vec<Expr>>),
    /// an omitted argument: `IF(A1,,1)`
    Missing,
    /// `Table[Column]`, `[Column]`, `[@Column]`: columns found by name, in a table of a sheet or
    /// among the schema names of a sheet, which the table then names
    Struct(StructRef),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct StructRef {
    pub table: Option<String>,
    /// the first column; empty = every column
    pub column: String,
    /// `[[a]:[b]]`: the last column
    pub last: Option<String>,
    /// `[@Column]`: only the formula's own row
    pub at: bool,
    /// `#Headers`, `#Data`, `#Totals` (all three for `#All`); none of them = the records
    pub headers: bool,
    pub data: bool,
    pub totals: bool,
}

/// Name of the call node `LAMBDA(x, x*2)(5)` parses to: the callee, then the arguments.
pub const INVOKE: &str = "#INVOKE";

/// Name of the call node a computed range parses to: `A1:INDEX(A:A,5)`.
pub const RANGE: &str = "#RANGE";

/// Name of the call node `A1:B5 B2:C9` parses to: the cells both references have.
pub const INTERSECT: &str = "#INTERSECT";

/// Name of the call node several areas in parentheses parse to: `(A1:A4,D1:D4)`.
pub const UNION: &str = "#UNION";

/// Strips Excel's `_xlpm.` prefix from a LAMBDA parameter name.
pub fn strip_xlpm(name: &str) -> &str {
    if name.len() > 6 && name.as_bytes()[..6].eq_ignore_ascii_case(b"_xlpm.") {
        &name[6..]
    } else {
        name
    }
}

/// A piece of the text inside a structured reference's brackets.
enum Piece {
    Column(String),
    Item(String),
    Colon,
}

/// `[Col]:[Col 2]`, `[#Headers],[Col]` as pieces. `'` escapes `[`, `]`, `#`, `@` and `'` in a name.
fn pieces(text: &str) -> Option<Vec<Piece>> {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '[' => {
                let (mut name, mut item, mut first) = (String::new(), false, true);
                loop {
                    match chars.next()? {
                        '\'' => name.push(chars.next()?),
                        ']' => break,
                        '[' => return None,
                        '#' if first => item = true,
                        c => name.push(c),
                    }
                    first = false;
                }
                out.push(if item { Piece::Item(name) } else { Piece::Column(name) });
            }
            ':' => out.push(Piece::Colon),
            ',' => {}
            c if c.is_whitespace() => {}
            _ => return None,
        }
    }
    Some(out)
}

/// Reads the text inside a structured reference's brackets: nothing, `Col`, `@`, `@Col`, `@[Col]`,
/// `#Totals`, `[Col]:[Col 2]`, `[#This Row],[Col]`.
pub fn split_struct(inner: &str) -> Option<StructRef> {
    let mut s = StructRef::default();
    let item = |s: &mut StructRef, name: &str| {
        match name.trim().to_lowercase().as_str() {
            "headers" | "머리글" => s.headers = true,
            "data" | "데이터" => s.data = true,
            "totals" | "요약" => s.totals = true,
            "all" | "모두" => (s.headers, s.data, s.totals) = (true, true, true),
            "this row" | "이 행" => s.at = true,
            _ => return None,
        }
        Some(())
    };
    let body = inner.trim();
    if let Some(name) = body.strip_prefix('#') {
        item(&mut s, name)?;
        return Some(s);
    }
    let body = match body.strip_prefix('@') {
        Some(rest) => {
            s.at = true;
            rest.trim()
        }
        None => body,
    };
    if body.is_empty() {
        return Some(s);
    }
    if !body.starts_with('[') {
        // a name without brackets of its own
        let mut chars = body.chars();
        while let Some(c) = chars.next() {
            match c {
                '\'' => s.column.push(chars.next()?),
                '[' | ']' => return None,
                c => s.column.push(c),
            }
        }
        return Some(s);
    }
    // `@[[a]:[b]]`
    let body = body.strip_prefix('[').filter(|b| b.starts_with('[')).and_then(|b| b.strip_suffix(']')).unwrap_or(body);
    let mut range = false;
    for p in pieces(body)? {
        match p {
            Piece::Item(name) => item(&mut s, &name)?,
            Piece::Colon if !s.column.is_empty() && s.last.is_none() => range = true,
            Piece::Column(name) if s.column.is_empty() && !name.is_empty() => s.column = name,
            Piece::Column(name) if range && s.last.is_none() => s.last = Some(name),
            _ => return None,
        }
    }
    (range == s.last.is_some()).then_some(s)
}

#[derive(Clone, Debug, PartialEq)]
pub struct ParseError {
    pub message: String,
    pub position: usize,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (at {})", self.message, self.position + 1)
    }
}

impl std::error::Error for ParseError {}

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Num(String),
    Str(String),
    Err(ErrorCode),
    Ref(RefExpr),
    Ident(String),
    Op(&'static str),
    LParen,
    RParen,
    Comma,
    Semi,
    LBrace,
    RBrace,
    Hash,
    /// `:` between computed references
    Colon,
    /// `@`: implicit intersection
    At,
    /// `Table[...]` or `[...]`: table and the text inside the outer brackets
    Struct(Option<String>, String),
    End,
}

/// A token with its byte span in the source (used by reference rewriting).
#[derive(Clone, Debug)]
pub struct Spanned {
    pub tok: Tok,
    pub start: usize,
    pub end: usize,
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '.' || c == '$' || c == '\\' || (c as u32) >= 0x80
}

/// `$A$1` -> RefPart (columns limited to XFD like Excel, so names such as RATE1 stay names)
pub fn parse_cell_part(s: &str) -> Option<RefPart> {
    let b = s.as_bytes();
    let mut i = 0;
    let col_abs = b.first() == Some(&b'$');
    if col_abs {
        i += 1;
    }
    let ls = i;
    while i < b.len() && b[i].is_ascii_alphabetic() {
        i += 1;
    }
    if i == ls || i - ls > 3 {
        return None;
    }
    let col = col_index(&s[ls..i])?;
    if col > 16_383 {
        return None;
    }
    let row_abs = b.get(i) == Some(&b'$');
    if row_abs {
        i += 1;
    }
    let ds = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i == ds || i != b.len() || b[ds] == b'0' {
        return None;
    }
    let row: u64 = s[ds..].parse().ok()?;
    if row == 0 || row > (1u64 << 40) {
        return None;
    }
    Some(RefPart { row: row - 1, col, row_abs, col_abs })
}

const LAST_COL: u32 = 16_383;

fn parse_row_part(s: &str) -> Option<(u64, bool)> {
    let (abs, digits) = s.strip_prefix('$').map_or((false, s), |r| (true, r));
    if digits.is_empty() || digits.starts_with('0') || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u64>().ok().filter(|r| *r <= 1 << 40).map(|r| (r - 1, abs))
}

fn parse_col_part(s: &str) -> Option<(u32, bool)> {
    let (abs, letters) = match s.strip_prefix('$') {
        Some(r) => (true, r),
        None => (false, s),
    };
    if letters.is_empty() || letters.len() > 3 || !letters.bytes().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    let c = col_index(letters)?;
    if c > 16_383 {
        return None;
    }
    Some((c, abs))
}

pub fn lex(src: &str) -> Result<Vec<Spanned>, ParseError> {
    let chars: Vec<(usize, char)> = src.char_indices().collect();
    let n = chars.len();
    let at = |k: usize| -> char { chars.get(k).map_or('\0', |c| c.1) };
    let pos = |k: usize| -> usize { chars.get(k).map_or(src.len(), |c| c.0) };
    let mut out: Vec<Spanned> = Vec::new();
    // `[` at k: the text inside the brackets and the index after the closing one
    let bracket = |k: usize| -> Result<(String, usize), ParseError> {
        let mut j = k + 1;
        let mut depth = 1;
        while j < n && depth > 0 {
            match at(j) {
                '\'' if j + 1 < n => j += 1,
                '[' => depth += 1,
                ']' => depth -= 1,
                _ => {}
            }
            j += 1;
        }
        if depth != 0 {
            return Err(ParseError { message: "unterminated [ in a structured reference".into(), position: pos(k) });
        }
        Ok((chars[k + 1..j - 1].iter().map(|c| c.1).collect(), j))
    };
    // `first` is followed by `:` and a row number at k: the reference and the index after it
    let row_range = |first: &str, k: usize| -> Option<(RefExpr, usize)> {
        if at(k) != ':' {
            return None;
        }
        let mut j = k + 1;
        while j < n && is_word_char(at(j)) {
            j += 1;
        }
        let second: String = chars[k + 1..j].iter().map(|c| c.1).collect();
        let (a, abs_a) = parse_row_part(first)?;
        let (b, abs_b) = parse_row_part(&second)?;
        let part = |row, col, row_abs| RefPart { row, col, row_abs, col_abs: true };
        let (start, end) = if a <= b { (part(a, 0, abs_a), part(b, LAST_COL, abs_b)) } else { (part(b, 0, abs_b), part(a, LAST_COL, abs_a)) };
        Some((RefExpr { sheet: None, start, end: Some(end), whole_col: false }, j))
    };
    let mut k = 0;
    while k < n {
        let c = at(k);
        if c == '[' {
            let (inner, j) = bracket(k)?;
            out.push(Spanned { tok: Tok::Struct(None, inner), start: pos(k), end: pos(j) });
            k = j;
            continue;
        }
        if c.is_whitespace() {
            k += 1;
            continue;
        }
        let start = k;
        // String literal
        if c == '"' {
            let mut s = String::new();
            k += 1;
            loop {
                if k >= n {
                    return Err(ParseError { message: "unterminated string".into(), position: pos(start) });
                }
                if at(k) == '"' {
                    if at(k + 1) == '"' {
                        s.push('"');
                        k += 2;
                        continue;
                    }
                    k += 1;
                    break;
                }
                s.push(at(k));
                k += 1;
            }
            out.push(Spanned { tok: Tok::Str(s), start: pos(start), end: pos(k) });
            continue;
        }
        // Error literal
        if c == '#' {
            let prev_is_ref = matches!(out.last(), Some(Spanned { tok: Tok::Ref(_), end, .. }) if *end == pos(k));
            if prev_is_ref {
                out.push(Spanned { tok: Tok::Hash, start: pos(k), end: pos(k + 1) });
                k += 1;
                continue;
            }
            let rest: String = chars[k..].iter().map(|c| c.1).take(8).collect();
            let up = rest.to_ascii_uppercase();
            let mut found = None;
            for lit in
                ["#DIV/0!", "#N/A", "#NAME?", "#NAME!", "#NULL!", "#NUM!", "#REF!", "#VALUE!", "#SPILL!", "#UNIT!", "#CYCLE!", "#TYPE!", "#CALC!", "#SEC!"]
            {
                if up.starts_with(lit) {
                    found = Some(lit);
                    break;
                }
            }
            let lit = found.ok_or_else(|| ParseError { message: "unknown error literal".into(), position: pos(k) })?;
            let code = ErrorCode::parse(lit).unwrap_or(ErrorCode::Value);
            k += lit.chars().count();
            out.push(Spanned { tok: Tok::Err(code), start: pos(start), end: pos(k) });
            continue;
        }
        // Number
        if c.is_ascii_digit() || (c == '.' && at(k + 1).is_ascii_digit()) {
            let mut s = String::new();
            while at(k).is_ascii_digit() || at(k) == '.' {
                s.push(at(k));
                k += 1;
            }
            if (at(k) == 'e' || at(k) == 'E') && (at(k + 1).is_ascii_digit() || ((at(k + 1) == '+' || at(k + 1) == '-') && at(k + 2).is_ascii_digit())) {
                s.push('e');
                k += 1;
                if at(k) == '+' || at(k) == '-' {
                    s.push(at(k));
                    k += 1;
                }
                while at(k).is_ascii_digit() {
                    s.push(at(k));
                    k += 1;
                }
            }
            // whole rows: 1:3
            if let Some((r, j)) = row_range(&s, k) {
                k = j;
                out.push(Spanned { tok: Tok::Ref(r), start: pos(start), end: pos(k) });
                continue;
            }
            out.push(Spanned { tok: Tok::Num(s), start: pos(start), end: pos(k) });
            continue;
        }
        // Quoted sheet name
        let mut sheet: Option<String> = None;
        if c == '\'' {
            let mut s = String::new();
            k += 1;
            loop {
                if k >= n {
                    return Err(ParseError { message: "unterminated sheet name".into(), position: pos(start) });
                }
                if at(k) == '\'' {
                    if at(k + 1) == '\'' {
                        s.push('\'');
                        k += 2;
                        continue;
                    }
                    k += 1;
                    break;
                }
                s.push(at(k));
                k += 1;
            }
            if at(k) == '[' {
                let (inner, j) = bracket(k)?;
                out.push(Spanned { tok: Tok::Struct(Some(s), inner), start: pos(start), end: pos(j) });
                k = j;
                continue;
            }
            if at(k) != '!' {
                return Err(ParseError { message: "expected '!' after quoted sheet name".into(), position: pos(k) });
            }
            k += 1;
            sheet = Some(s);
        }
        if sheet.is_some() || is_word_char(c) {
            let w0 = k;
            while k < n && is_word_char(at(k)) {
                k += 1;
            }
            let mut word: String = chars[w0..k].iter().map(|c| c.1).collect();
            if sheet.is_none() && at(k) == '[' {
                let (inner, j) = bracket(k)?;
                out.push(Spanned { tok: Tok::Struct(Some(word), inner), start: pos(start), end: pos(j) });
                k = j;
                continue;
            }
            // Sheet1:Sheet3!A1
            if sheet.is_none() && at(k) == ':' && !word.contains('$') {
                let mut j = k + 1;
                while j < n && is_word_char(at(j)) {
                    j += 1;
                }
                if j > k + 1 && at(j) == '!' {
                    word = chars[w0..j].iter().map(|c| c.1).collect();
                    k = j;
                }
            }
            if sheet.is_none() && at(k) == '!' {
                sheet = Some(word.clone());
                k += 1;
                let w1 = k;
                while k < n && is_word_char(at(k)) {
                    k += 1;
                }
                word = chars[w1..k].iter().map(|c| c.1).collect();
            }
            // Range A1:B2 or column range A:C
            let try_second = |k: usize| -> (String, usize) {
                let mut j = k + 1;
                while j < n && is_word_char(at(j)) {
                    j += 1;
                }
                (chars[k + 1..j].iter().map(|c| c.1).collect(), j)
            };
            if let Some(a) = parse_cell_part(&word) {
                if at(k) == '(' && sheet.is_none() {
                    out.push(Spanned { tok: Tok::Ident(word), start: pos(start), end: pos(k) });
                    continue;
                }
                let mut r = RefExpr { sheet: sheet.clone(), start: a, end: None, whole_col: false };
                if at(k) == ':' {
                    let (w2, j) = try_second(k);
                    if let Some(b) = parse_cell_part(&w2) {
                        r.end = Some(b);
                        k = j;
                    }
                }
                out.push(Spanned { tok: Tok::Ref(r), start: pos(start), end: pos(k) });
                continue;
            }
            if let Some((ca, abs_a)) = parse_col_part(&word) {
                if at(k) == ':' {
                    let (w2, j) = try_second(k);
                    if let Some((cb, abs_b)) = parse_col_part(&w2) {
                        let r = RefExpr {
                            sheet: sheet.clone(),
                            start: RefPart { row: 0, col: ca.min(cb), row_abs: false, col_abs: abs_a },
                            end: Some(RefPart { row: 0, col: ca.max(cb), row_abs: false, col_abs: abs_b }),
                            whole_col: true,
                        };
                        k = j;
                        out.push(Spanned { tok: Tok::Ref(r), start: pos(start), end: pos(k) });
                        continue;
                    }
                }
            }
            if let Some((mut r, j)) = row_range(&word, k) {
                r.sheet = sheet;
                k = j;
                out.push(Spanned { tok: Tok::Ref(r), start: pos(start), end: pos(k) });
                continue;
            }
            if sheet.is_some() {
                return Err(ParseError { message: format!("'{word}' is not a cell reference"), position: pos(start) });
            }
            if word.contains('$') {
                return Err(ParseError { message: format!("invalid reference '{word}'"), position: pos(start) });
            }
            out.push(Spanned { tok: Tok::Ident(word), start: pos(start), end: pos(k) });
            continue;
        }
        let two: String = chars[k..(k + 2).min(n)].iter().map(|c| c.1).collect();
        let op2 = match two.as_str() {
            "<=" => Some("<="),
            ">=" => Some(">="),
            "<>" => Some("<>"),
            _ => None,
        };
        if let Some(op) = op2 {
            out.push(Spanned { tok: Tok::Op(op), start: pos(k), end: pos(k + 2) });
            k += 2;
            continue;
        }
        let tok = match c {
            '+' => Tok::Op("+"),
            '-' => Tok::Op("-"),
            '*' => Tok::Op("*"),
            '/' => Tok::Op("/"),
            '^' => Tok::Op("^"),
            '&' => Tok::Op("&"),
            '=' => Tok::Op("="),
            '<' => Tok::Op("<"),
            '>' => Tok::Op(">"),
            '%' => Tok::Op("%"),
            '(' => Tok::LParen,
            ')' => Tok::RParen,
            ',' => Tok::Comma,
            ';' => Tok::Semi,
            '{' => Tok::LBrace,
            '}' => Tok::RBrace,
            ':' => Tok::Colon,
            '@' => Tok::At,
            _ => return Err(ParseError { message: format!("unexpected character '{c}'"), position: pos(k) }),
        };
        out.push(Spanned { tok, start: pos(k), end: pos(k + 1) });
        k += 1;
    }
    out.push(Spanned { tok: Tok::End, start: src.len(), end: src.len() });
    Ok(out)
}

/// What may stand on either side of a computed `:`.
fn is_range_end(e: &Expr) -> bool {
    matches!(e, Expr::Ref(_) | Expr::Name(_) | Expr::Struct(_))
        || matches!(e, Expr::Call(n, _) if matches!(n.as_str(), "INDEX" | "OFFSET" | "INDIRECT" | RANGE))
}

/// What may stand on either side of the space of an intersection.
fn is_cells(e: &Expr) -> bool {
    is_range_end(e) || matches!(e, Expr::Spill(_)) || matches!(e, Expr::Call(n, _) if matches!(n.as_str(), INTERSECT | UNION | "CHOOSE" | "IF"))
}

/// What may be one of the areas of `(A1:A4,D1:D4)`.
fn is_area(e: &Expr) -> bool {
    matches!(e, Expr::Ref(_) | Expr::Name(_) | Expr::Struct(_) | Expr::Spill(_)) || matches!(e, Expr::Call(n, _) if n != "LAMBDA")
}

struct Parser {
    toks: Vec<Spanned>,
    i: usize,
    depth: usize,
}

impl Parser {
    fn peek(&self) -> &Tok {
        &self.toks[self.i].tok
    }
    fn pos(&self) -> usize {
        self.toks[self.i].start
    }
    fn next(&mut self) -> Tok {
        let t = self.toks[self.i].tok.clone();
        if self.i + 1 < self.toks.len() {
            self.i += 1;
        }
        t
    }
    fn err<T>(&self, msg: impl Into<String>) -> Result<T, ParseError> {
        Err(ParseError { message: msg.into(), position: self.pos() })
    }

    fn expr(&mut self) -> Result<Expr, ParseError> {
        self.depth += 1;
        if self.depth > 200 {
            return self.err("formula nested too deeply");
        }
        let r = self.comparison();
        self.depth -= 1;
        r
    }

    fn comparison(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.concat()?;
        loop {
            let op = match self.peek() {
                Tok::Op("=") => BinOp::Eq,
                Tok::Op("<>") => BinOp::Ne,
                Tok::Op("<") => BinOp::Lt,
                Tok::Op("<=") => BinOp::Le,
                Tok::Op(">") => BinOp::Gt,
                Tok::Op(">=") => BinOp::Ge,
                _ => return Ok(lhs),
            };
            self.next();
            let rhs = self.concat()?;
            lhs = Expr::Bin(op, Box::new(lhs), Box::new(rhs));
        }
    }

    fn concat(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.additive()?;
        while *self.peek() == Tok::Op("&") {
            self.next();
            let rhs = self.additive()?;
            lhs = Expr::Bin(BinOp::Concat, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn additive(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.multiplicative()?;
        loop {
            let op = match self.peek() {
                Tok::Op("+") => BinOp::Add,
                Tok::Op("-") => BinOp::Sub,
                _ => return Ok(lhs),
            };
            self.next();
            let rhs = self.multiplicative()?;
            lhs = Expr::Bin(op, Box::new(lhs), Box::new(rhs));
        }
    }

    fn multiplicative(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.power()?;
        loop {
            let op = match self.peek() {
                Tok::Op("*") => BinOp::Mul,
                Tok::Op("/") => BinOp::Div,
                _ => return Ok(lhs),
            };
            self.next();
            let rhs = self.power()?;
            lhs = Expr::Bin(op, Box::new(lhs), Box::new(rhs));
        }
    }

    fn power(&mut self) -> Result<Expr, ParseError> {
        // Excel: left-associative, unary minus binds tighter (-2^2 = 4)
        let mut lhs = self.unary()?;
        while *self.peek() == Tok::Op("^") {
            self.next();
            let rhs = self.unary()?;
            lhs = Expr::Bin(BinOp::Pow, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn unary(&mut self) -> Result<Expr, ParseError> {
        match self.peek() {
            Tok::Op("-") => {
                self.next();
                let e = self.signed()?;
                Ok(match e {
                    Expr::Lit(Value::Int(v, None)) if v != i64::MIN => Expr::Lit(Value::Int(-v, None)),
                    Expr::Lit(Value::Decimal(d, None)) => Expr::Lit(Value::Decimal(d.neg(), None)),
                    Expr::Lit(Value::Double(d, None)) => Expr::Lit(Value::Double(-d, None)),
                    other => Expr::Neg(Box::new(other)),
                })
            }
            Tok::Op("+") => {
                self.next();
                self.signed()
            }
            Tok::At => {
                self.next();
                Ok(Expr::Call("SINGLE".into(), vec![self.signed()?]))
            }
            _ => self.postfix(),
        }
    }

    /// The operand of a prefix operator (a long run of signs must not exhaust the stack).
    fn signed(&mut self) -> Result<Expr, ParseError> {
        self.depth += 1;
        if self.depth > 200 {
            return self.err("formula nested too deeply");
        }
        let r = self.unary();
        self.depth -= 1;
        r
    }

    fn postfix(&mut self) -> Result<Expr, ParseError> {
        let mut e = self.reference()?;
        // `A1:B5 B2:C9`: a space between two references is an operator
        while is_cells(&e)
            && self.i > 0
            && self.toks[self.i - 1].end < self.pos()
            && matches!(self.peek(), Tok::Ref(_) | Tok::Ident(_) | Tok::Struct(..) | Tok::LParen)
        {
            let start = self.i;
            let right = self.reference()?;
            if !is_cells(&right) {
                self.i = start;
                return self.err("a space between two values is not an operator");
            }
            e = Expr::Call(INTERSECT.into(), vec![e, right]);
        }
        while *self.peek() == Tok::Op("%") {
            self.next();
            e = Expr::Percent(Box::new(e));
        }
        Ok(e)
    }

    /// A value or a reference with what belongs to it: `#`, `:` and the arguments of a LAMBDA.
    fn reference(&mut self) -> Result<Expr, ParseError> {
        let mut e = self.primary()?;
        loop {
            match self.peek() {
                Tok::Hash => {
                    self.next();
                    e = match e {
                        Expr::Ref(r) if !r.is_range() => Expr::Spill(r),
                        _ => return self.err("'#' must follow a single cell reference"),
                    };
                }
                Tok::LParen if matches!(&e, Expr::Call(n, _) if n == "LAMBDA" || n == INVOKE) => {
                    self.next();
                    let mut args = vec![e];
                    args.extend(self.args()?);
                    e = Expr::Call(INVOKE.into(), args);
                }
                Tok::Colon if is_range_end(&e) => {
                    self.next();
                    let end = self.primary()?;
                    if !is_range_end(&end) {
                        return self.err("':' must join two references");
                    }
                    e = Expr::Call(RANGE.into(), vec![e, end]);
                }
                _ => return Ok(e),
            }
        }
    }

    fn args(&mut self) -> Result<Vec<Expr>, ParseError> {
        // after '('
        let mut args = Vec::new();
        if *self.peek() == Tok::RParen {
            self.next();
            return Ok(args);
        }
        loop {
            if matches!(self.peek(), Tok::Comma | Tok::RParen) {
                args.push(Expr::Missing);
            } else {
                args.push(self.expr()?);
            }
            match self.next() {
                Tok::Comma => continue,
                Tok::RParen => return Ok(args),
                _ => return self.err("expected ',' or ')' in argument list"),
            }
        }
    }

    /// The areas after `first`, when a comma follows it.
    fn areas(&mut self, first: Expr) -> Result<Expr, ParseError> {
        if *self.peek() != Tok::Comma {
            return Ok(first);
        }
        let mut areas = vec![first];
        while *self.peek() == Tok::Comma {
            self.next();
            areas.push(self.expr()?);
        }
        if !areas.iter().all(is_area) {
            return self.err("only cell references can be listed with ',' in parentheses");
        }
        Ok(Expr::Call(UNION.into(), areas))
    }

    fn primary(&mut self) -> Result<Expr, ParseError> {
        match self.next() {
            Tok::Num(s) => Ok(Expr::Lit(number_literal(&s).ok_or(ParseError { message: format!("bad number '{s}'"), position: self.pos() })?)),
            Tok::Str(s) => Ok(Expr::Lit(Value::Text(s))),
            Tok::Err(e) => Ok(Expr::Lit(Value::Error(e))),
            Tok::Ref(r) => Ok(Expr::Ref(r)),
            Tok::Ident(name) => {
                if *self.peek() == Tok::LParen {
                    self.next();
                    let args = self.args()?;
                    let up = name.to_ascii_uppercase();
                    let up = up.strip_prefix("_XLFN.").map(str::to_string).unwrap_or(up);
                    let up = up.strip_prefix("_XLWS.").map(str::to_string).unwrap_or(up);
                    let up = up.strip_prefix("_XLPM.").map(str::to_string).unwrap_or(up);
                    Ok(Expr::Call(up, args))
                } else {
                    match name.to_ascii_uppercase().as_str() {
                        "TRUE" => Ok(Expr::Lit(Value::Bool(true))),
                        "FALSE" => Ok(Expr::Lit(Value::Bool(false))),
                        _ => Ok(Expr::Name(strip_xlpm(&name).to_string())),
                    }
                }
            }
            Tok::Struct(table, inner) => match split_struct(&inner) {
                Some(s) => Ok(Expr::Struct(StructRef { table, ..s })),
                None => self.err(format!("unsupported structured reference [{inner}]")),
            },
            Tok::LParen => {
                let e = self.expr()?;
                let e = self.areas(e)?;
                if self.next() != Tok::RParen {
                    return self.err("missing ')'");
                }
                Ok(e)
            }
            Tok::LBrace => {
                let mut rows = vec![Vec::new()];
                loop {
                    let e = self.unary()?;
                    if !matches!(e, Expr::Lit(_)) {
                        return self.err("array constants may contain only values");
                    }
                    if let Some(r) = rows.last_mut() {
                        r.push(e);
                    }
                    match self.next() {
                        Tok::Comma => {}
                        Tok::Semi => rows.push(Vec::new()),
                        Tok::RBrace => break,
                        _ => return self.err("expected ',', ';' or '}' in array constant"),
                    }
                }
                let w = rows[0].len();
                if rows.iter().any(|r| r.len() != w) {
                    return self.err("array constant rows differ in length");
                }
                Ok(Expr::Array(rows))
            }
            Tok::End => self.err("formula ends unexpectedly"),
            t => self.err(format!("unexpected {t:?}")),
        }
    }
}

/// Integer literals are Int64, plain decimals (<= 9 fraction digits) are exact Decimal128,
/// exponent forms are Double.
pub fn number_literal(s: &str) -> Option<Value> {
    if !s.contains(['.', 'e', 'E']) {
        if let Ok(v) = s.parse::<i64>() {
            return Some(Value::Int(v, None));
        }
    }
    if !s.contains(['e', 'E']) {
        let frac = s.split_once('.').map_or(0, |(_, f)| f.len());
        if frac <= 9 && s.len() - frac <= 21 {
            if let Some(d) = Decimal128::parse(s) {
                return Some(Value::Decimal(d, None));
            }
        }
    }
    let v: f64 = s.parse().ok()?;
    v.is_finite().then_some(Value::Double(v, None))
}

/// Parses formula text (with or without the leading `=`).
pub fn parse_formula(src: &str) -> Result<Expr, ParseError> {
    parse(src, false)
}

/// Parses the formula of a defined name, which may also be a bare list of areas
/// (`Sheet1!$A$1:$A$4,Sheet1!$D$1:$D$4`, as Excel stores it).
pub fn parse_name_formula(src: &str) -> Result<Expr, ParseError> {
    parse(src, true)
}

fn parse(src: &str, list: bool) -> Result<Expr, ParseError> {
    let body = src.trim_start();
    let body = body.strip_prefix('=').unwrap_or(body);
    let toks = lex(body)?;
    let mut p = Parser { toks, i: 0, depth: 0 };
    let mut e = p.expr()?;
    if list {
        e = p.areas(e)?;
    }
    if *p.peek() != Tok::End {
        return p.err(format!("unexpected {:?} after the end of the formula", p.peek()));
    }
    Ok(e)
}

impl Expr {
    /// Visits every reference (cells, ranges, spill anchors).
    pub fn visit_refs(&self, f: &mut dyn FnMut(&RefExpr, bool)) {
        match self {
            Expr::Ref(r) => f(r, false),
            Expr::Spill(r) => f(r, true),
            Expr::Neg(a) | Expr::Percent(a) => a.visit_refs(f),
            Expr::Bin(_, a, b) => {
                a.visit_refs(f);
                b.visit_refs(f);
            }
            Expr::Call(_, args) => args.iter().for_each(|a| a.visit_refs(f)),
            Expr::Array(rows) => rows.iter().flatten().for_each(|a| a.visit_refs(f)),
            Expr::Lit(_) | Expr::Name(_) | Expr::Missing | Expr::Struct(_) => {}
        }
    }

    /// `visit_refs` without the references whose cells are not read: `ROW(A1)` in A1 is no cycle.
    pub fn visit_read_refs(&self, f: &mut dyn FnMut(&RefExpr, bool)) {
        match self {
            Expr::Call(n, args) if matches!(n.as_str(), "ROW" | "ROWS" | "COLUMN" | "COLUMNS" | "SHEET" | "ISREF") => {
                args.iter().filter(|a| !matches!(a, Expr::Ref(_))).for_each(|a| a.visit_read_refs(f));
            }
            Expr::Neg(a) | Expr::Percent(a) => a.visit_read_refs(f),
            Expr::Bin(_, a, b) => {
                a.visit_read_refs(f);
                b.visit_read_refs(f);
            }
            Expr::Call(_, args) => args.iter().for_each(|a| a.visit_read_refs(f)),
            e => e.visit_refs(f),
        }
    }

    /// Visits every node, parents first.
    pub fn visit(&self, f: &mut dyn FnMut(&Expr)) {
        f(self);
        match self {
            Expr::Neg(a) | Expr::Percent(a) => a.visit(f),
            Expr::Bin(_, a, b) => {
                a.visit(f);
                b.visit(f);
            }
            Expr::Call(_, args) => args.iter().for_each(|a| a.visit(f)),
            Expr::Array(rows) => rows.iter().flatten().for_each(|a| a.visit(f)),
            _ => {}
        }
    }

    pub fn visit_names(&self, f: &mut dyn FnMut(&str)) {
        match self {
            Expr::Name(n) => f(n),
            Expr::Neg(a) | Expr::Percent(a) => a.visit_names(f),
            Expr::Bin(_, a, b) => {
                a.visit_names(f);
                b.visit_names(f);
            }
            Expr::Call(_, args) => args.iter().for_each(|a| a.visit_names(f)),
            Expr::Array(rows) => rows.iter().flatten().for_each(|a| a.visit_names(f)),
            _ => {}
        }
    }

    pub fn visit_calls(&self, f: &mut dyn FnMut(&str)) {
        match self {
            Expr::Call(n, args) => {
                f(n);
                args.iter().for_each(|a| a.visit_calls(f));
            }
            Expr::Neg(a) | Expr::Percent(a) => a.visit_calls(f),
            Expr::Bin(_, a, b) => {
                a.visit_calls(f);
                b.visit_calls(f);
            }
            Expr::Array(rows) => rows.iter().flatten().for_each(|a| a.visit_calls(f)),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_references() {
        let e = parse_formula("=SUM($A$1:B5) + Sheet2!C3 + 'My Sheet'!A1:A2 + A:C").unwrap();
        let mut refs = Vec::new();
        e.visit_refs(&mut |r, _| refs.push(r.clone()));
        assert_eq!(refs.len(), 4);
        assert!(refs[0].start.col_abs && refs[0].start.row_abs);
        assert_eq!(refs[1].sheet.as_deref(), Some("Sheet2"));
        assert_eq!(refs[2].sheet.as_deref(), Some("My Sheet"));
        for t in ["=SUM(Jan:Mar!A1:B2)", "=SUM('Jan:Mar'!A1:B2)"] {
            let mut spans = Vec::new();
            parse_formula(t).unwrap().visit_refs(&mut |r, _| spans.push(r.sheet_span().map(|(a, b)| format!("{a}-{b}"))));
            assert_eq!(spans, [Some("Jan-Mar".to_string())], "{t}");
        }
        assert!(refs[3].whole_col);
        assert!(matches!(parse_formula("=A1#").unwrap(), Expr::Spill(_)));
        assert!(matches!(parse_formula("=LOG10(100)").unwrap(), Expr::Call(..)));
        assert!(matches!(parse_formula("=rate").unwrap(), Expr::Name(_)));
        assert!(matches!(parse_formula("=데이터!A1").unwrap(), Expr::Ref(_)));
        let s = |f: &str| match parse_formula(f).unwrap() {
            Expr::Struct(s) => (s.table, s.column, s.at),
            e => panic!("{e:?}"),
        };
        assert_eq!(s("=[매출]"), (None, "매출".into(), false));
        assert_eq!(s("=Data[@[Unit Price]]"), (Some("Data".into()), "Unit Price".into(), true));
        assert_eq!(s("='My Data'[[#This Row],[a']b]]"), (Some("My Data".into()), "a]b".into(), true));
        let s = |f: &str| match parse_formula(f).unwrap() {
            Expr::Struct(s) => s,
            e => panic!("{e:?}"),
        };
        assert!(s("=[#Headers]").headers);
        assert!(s("=T[#All]").totals && s("=T[[#Headers],[#Data],[a]]").data);
        assert_eq!(s("=T[[a]:[b c]]"), StructRef { table: Some("T".into()), column: "a".into(), last: Some("b c".into()), ..Default::default() });
        assert_eq!(s("=[@[a]:[b]]"), StructRef { column: "a".into(), last: Some("b".into()), at: true, ..Default::default() });
        assert_eq!(s("=T[[#This Row],[a]:[b]]").last.as_deref(), Some("b"));
        assert!(s("=T[]").column.is_empty() && s("=T[@]").at);
        assert!(parse_formula("=T[#Nothing]").is_err() && parse_formula("=T[[a]:]").is_err());
        assert!(matches!(parse_formula("=SUM(A1:B5 B2:C9)").unwrap(), Expr::Call(_, a) if matches!(&a[0], Expr::Call(n, _) if n == INTERSECT)));
        assert!(parse_formula("=1 2").is_err() && parse_formula("=A1 2").is_err());
        assert!(matches!(parse_formula("=LAMBDA(x,x*2)(5)").unwrap(), Expr::Call(n, a) if n == INVOKE && a.len() == 2));
        assert_eq!(parse_formula("=_xlpm.x").unwrap(), Expr::Name("x".into()));
    }

    #[test]
    fn precedence_and_literals() {
        assert_eq!(parse_formula("=0.1").unwrap(), Expr::Lit(Value::Decimal(Decimal128::parse("0.1").unwrap(), None)));
        assert_eq!(parse_formula("=-2").unwrap(), Expr::Lit(Value::Int(-2, None)));
        assert!(matches!(parse_formula("=1+2*3").unwrap(), Expr::Bin(BinOp::Add, ..)));
        assert!(matches!(parse_formula("=1&2=\"12\"").unwrap(), Expr::Bin(BinOp::Eq, ..)));
        assert!(matches!(parse_formula("={1,2;3,4}").unwrap(), Expr::Array(_)));
        assert!(matches!(parse_formula("=IF(A1,,2)").unwrap(), Expr::Call(_, ref a) if a[1] == Expr::Missing));
        assert!(parse_formula("=1+").is_err());
        assert!(parse_formula("=SUM(1").is_err());
        assert!(parse_formula("=\"abc").is_err());
    }
}
