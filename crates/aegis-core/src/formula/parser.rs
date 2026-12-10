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
    /// `Table[Column]`, `[Column]`, `[@Column]`: a column found by its schema name (the table is
    /// a sheet name)
    Struct(StructRef),
}

#[derive(Clone, Debug, PartialEq)]
pub struct StructRef {
    pub table: Option<String>,
    pub column: String,
    /// `[@Column]`: only the formula's own row
    pub at: bool,
}

/// Name of the call node `LAMBDA(x, x*2)(5)` parses to: the callee, then the arguments.
pub const INVOKE: &str = "#INVOKE";

/// Strips Excel's `_xlpm.` prefix from a LAMBDA parameter name.
pub fn strip_xlpm(name: &str) -> &str {
    if name.len() > 6 && name.as_bytes()[..6].eq_ignore_ascii_case(b"_xlpm.") {
        &name[6..]
    } else {
        name
    }
}

/// Splits the text inside a structured reference's brackets: `Col`, `@Col`, `@[Col]`, `[Col]`,
/// `[#This Row],[Col]`. `'` escapes `[`, `]`, `#` and `'` in a column name.
pub fn split_struct(inner: &str) -> Option<(String, bool)> {
    let mut body = inner.trim();
    let mut at = false;
    if body.len() >= 11 && body.is_char_boundary(11) && body[..11].eq_ignore_ascii_case("[#this row]") {
        at = true;
        body = body[11..].trim_start().strip_prefix(',')?.trim();
    } else if let Some(rest) = body.strip_prefix('@') {
        at = true;
        body = rest.trim();
    }
    if let Some(b) = body.strip_prefix('[').and_then(|b| b.strip_suffix(']')) {
        body = b;
    }
    if body.is_empty() || body.starts_with('#') {
        return None;
    }
    let mut col = String::new();
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => col.push(chars.next()?),
            '[' | ']' => return None,
            c => col.push(c),
        }
    }
    Some((col, at))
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
            // whole-row reference like 1:3 is not supported; plain number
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
            _ => return Err(ParseError { message: format!("unexpected character '{c}'"), position: pos(k) }),
        };
        out.push(Spanned { tok, start: pos(k), end: pos(k + 1) });
        k += 1;
    }
    out.push(Spanned { tok: Tok::End, start: src.len(), end: src.len() });
    Ok(out)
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
                let e = self.unary()?;
                Ok(match e {
                    Expr::Lit(Value::Int(v, None)) if v != i64::MIN => Expr::Lit(Value::Int(-v, None)),
                    Expr::Lit(Value::Decimal(d, None)) => Expr::Lit(Value::Decimal(d.neg(), None)),
                    Expr::Lit(Value::Double(d, None)) => Expr::Lit(Value::Double(-d, None)),
                    other => Expr::Neg(Box::new(other)),
                })
            }
            Tok::Op("+") => {
                self.next();
                self.unary()
            }
            _ => self.postfix(),
        }
    }

    fn postfix(&mut self) -> Result<Expr, ParseError> {
        let mut e = self.primary()?;
        loop {
            match self.peek() {
                Tok::Op("%") => {
                    self.next();
                    e = Expr::Percent(Box::new(e));
                }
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
                Some((column, at)) => Ok(Expr::Struct(StructRef { table, column, at })),
                None => self.err(format!("unsupported structured reference [{inner}]")),
            },
            Tok::LParen => {
                let e = self.expr()?;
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
    let body = src.trim_start();
    let body = body.strip_prefix('=').unwrap_or(body);
    let toks = lex(body)?;
    let mut p = Parser { toks, i: 0, depth: 0 };
    let e = p.expr()?;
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
        assert!(parse_formula("=[#Headers]").is_err());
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
