//! A small SQL dialect over sheets (ported from the C++ engine, same results and messages):
//!
//! `SELECT [DISTINCT] cols | * | SUM/AVG/MIN/MAX/COUNT([DISTINCT] col) | COUNT(*) [AS alias]
//!  FROM Sheet [alias] [[INNER|LEFT [OUTER]] JOIN Sheet [alias] ON a.x = b.y]...
//!  [WHERE cond] [GROUP BY cols] [HAVING cond] [ORDER BY col | aggregate | position [ASC|DESC], ...]
//!  [LIMIT n] [OFFSET n]`
//!
//! Conditions: comparisons (`= != <> < <= > >=`) against literals or columns, `[NOT] IN (...)`,
//! `[NOT] BETWEEN a AND b`, `[NOT] LIKE` (`%`, `_`, case-insensitive), `IS [NOT] NULL`,
//! `ISNUMERIC(col)`, `TRY_CAST(col AS NUMBER)` / `TO_NUMBER(col)` on the left side, `AND`, `OR`,
//! `NOT` and parentheses. A date column is compared with text such as `'2026-03-15'` as a date.
//!
//! Names may use any letters (`매출`); names with spaces or keywords are written `"Unit Price"`,
//! `[Unit Price]` or `` `Unit Price` ``. When a sheet still has the default column names (A, B,
//! ...) and the query uses other names, the first row is read as the header.
//!
//! A sheet is a table whose column names are the column schema names; every row with a value is
//! a record. Sums of integers and decimals are exact (Decimal128). Encrypted columns: values can
//! be masked, and predicates, joins, grouping, sorting and aggregates on them are refused.

use crate::date::IsoDate;
use crate::history::AuditMeta;
use crate::value::{col_name, CellCoord, StrongType, Value};
use crate::workbook::{ColumnSchema, SecretResults, Sheet, Workbook};
use crate::{Decimal128, Unit};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

/// Value shown for an encrypted cell when masking is on.
pub const REDACTED: &str = "<REDACTED:ENCRYPTED>";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SqlColumn {
    pub name: String,
    pub ty: StrongType,
    pub unit: Option<Unit>,
    pub encrypted: bool,
}

#[derive(Clone, Debug)]
pub struct SqlOptions {
    /// encrypted cells read as `<REDACTED:ENCRYPTED>`
    pub mask_encrypted: bool,
    /// refuse WHERE / JOIN / GROUP BY / ORDER BY / aggregates on encrypted columns
    pub forbid_encrypted_predicates: bool,
    /// empty = every sheet
    pub allowed_sheets: Vec<String>,
    pub max_scan_rows: u64,
}

impl Default for SqlOptions {
    fn default() -> Self {
        SqlOptions { mask_encrypted: false, forbid_encrypted_predicates: true, allowed_sheets: Vec::new(), max_scan_rows: 2_000_000 }
    }
}

#[derive(Clone, Debug, Default)]
pub struct SqlResult {
    pub columns: Vec<SqlColumn>,
    pub rows: Vec<Vec<Value>>,
    pub rows_scanned: u64,
    pub elapsed_ms: f64,
}

// ---- tokens -----------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tk {
    End,
    Ident,
    Str,
    Num,
    Star,
    Comma,
    Dot,
    LParen,
    RParen,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Semi,
}

#[derive(Clone, Debug)]
struct Tok {
    kind: Tk,
    text: String,
    upper: String,
}

fn tok(kind: Tk, text: impl Into<String>) -> Tok {
    let text = text.into();
    Tok { kind, upper: text.to_ascii_uppercase(), text }
}

/// A quoted name: never a keyword.
fn quoted(text: String) -> Tok {
    Tok { kind: Tk::Ident, upper: format!("\"{}", text.to_uppercase()), text }
}

fn word_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80
}

fn tokenize(src: &str) -> Result<Vec<Tok>, String> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if c == b'\'' || c == b'"' {
            i += 1;
            let mut s = Vec::new();
            let mut closed = false;
            while i < b.len() {
                if b[i] == c && i + 1 < b.len() && b[i + 1] == c {
                    s.push(c);
                    i += 2;
                } else if b[i] == c {
                    closed = true;
                    i += 1;
                    break;
                } else {
                    s.push(b[i]);
                    i += 1;
                }
            }
            if !closed {
                return Err("Unterminated SQL string literal".into());
            }
            let s = String::from_utf8_lossy(&s).into_owned();
            out.push(if c == b'\'' { tok(Tk::Str, s) } else { quoted(s) });
            continue;
        }
        if c == b'[' || c == b'`' {
            let close = if c == b'[' { ']' } else { '`' };
            let end = src[i + 1..].find(close).ok_or("Unterminated SQL column name")?;
            out.push(quoted(src[i + 1..i + 1 + end].to_string()));
            i += end + 2;
            continue;
        }
        if c.is_ascii_digit() || (c == b'-' && b.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            let start = i;
            i += 1;
            let mut dot = false;
            while i < b.len() && (b[i].is_ascii_digit() || (b[i] == b'.' && !dot)) {
                dot |= b[i] == b'.';
                i += 1;
            }
            // a name that starts with digits: `2026매출`
            if !dot && c != b'-' && i < b.len() && word_byte(b[i]) {
                while i < b.len() && word_byte(b[i]) {
                    i += 1;
                }
                out.push(tok(Tk::Ident, &src[start..i]));
                continue;
            }
            out.push(tok(Tk::Num, &src[start..i]));
            continue;
        }
        // full-width spaces (typed with a Korean input method) separate words too
        if let Some(ch) = src[i..].chars().next().filter(|ch| !ch.is_ascii() && ch.is_whitespace()) {
            i += ch.len_utf8();
            continue;
        }
        if word_byte(c) {
            let start = i;
            while i < b.len() && word_byte(b[i]) {
                i += 1;
            }
            out.push(tok(Tk::Ident, &src[start..i]));
            continue;
        }
        let next = b.get(i + 1).copied();
        let (kind, len) = match (c, next) {
            (b'<', Some(b'=')) => (Tk::Le, 2),
            (b'<', Some(b'>')) => (Tk::Ne, 2),
            (b'<', _) => (Tk::Lt, 1),
            (b'>', Some(b'=')) => (Tk::Ge, 2),
            (b'>', _) => (Tk::Gt, 1),
            (b'!', Some(b'=')) => (Tk::Ne, 2),
            (b'=', _) => (Tk::Eq, 1),
            (b'*', _) => (Tk::Star, 1),
            (b',', _) => (Tk::Comma, 1),
            (b'.', _) => (Tk::Dot, 1),
            (b'(', _) => (Tk::LParen, 1),
            (b')', _) => (Tk::RParen, 1),
            (b';', _) => (Tk::Semi, 1),
            _ => {
                let ch = src[i..].chars().next().unwrap_or('?');
                return Err(format!("Unexpected SQL token: {ch}"));
            }
        };
        out.push(tok(kind, &src[i..i + len]));
        i += len;
    }
    out.push(tok(Tk::End, ""));
    Ok(out)
}

// ---- syntax tree ------------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
struct ColRef {
    table: String,
    col: String,
}

impl ColRef {
    fn full_name(&self) -> String {
        if self.table.is_empty() {
            self.col.clone()
        } else {
            format!("{}.{}", self.table, self.col)
        }
    }
}

#[derive(Clone, Debug, Default)]
struct SelectItem {
    star: bool,
    agg: String,
    distinct: bool,
    count_star: bool,
    col: ColRef,
    alias: String,
}

#[derive(Clone, Debug)]
struct Join {
    left: bool,
    sheet: String,
    alias: String,
    lkey: ColRef,
    rkey: ColRef,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Debug)]
enum Rhs {
    Lit(Value),
    Col(ColRef),
}

#[derive(Debug)]
enum Cond {
    And(Box<Cond>, Box<Cond>),
    Or(Box<Cond>, Box<Cond>),
    Not(Box<Cond>),
    Cmp { lhs: ColRef, try_num: bool, op: CmpOp, rhs: Rhs },
    Like { lhs: ColRef, pattern: String, not: bool },
    In { lhs: ColRef, try_num: bool, list: Vec<Value>, not: bool },
    Between { lhs: ColRef, try_num: bool, lo: Rhs, hi: Rhs, not: bool },
    IsNull { lhs: ColRef, try_num: bool, not: bool },
    IsNumeric(ColRef),
}

#[derive(Debug, Default)]
struct Query {
    distinct: bool,
    items: Vec<SelectItem>,
    /// aggregates used only by HAVING and ORDER BY, named by `hidden_name`
    hidden: Vec<SelectItem>,
    from: String,
    from_alias: String,
    joins: Vec<Join>,
    filter: Option<Cond>,
    group_by: Vec<ColRef>,
    having: Option<Cond>,
    order_by: Vec<(ColRef, bool)>,
    limit: Option<u64>,
    offset: u64,
}

const MAX_NESTING: usize = 64;
const MAX_TERMS: usize = 1000;

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
    nesting: usize,
    terms: usize,
    /// aggregates may stand where a column does (HAVING, ORDER BY)
    allow_agg: bool,
    hidden: Vec<SelectItem>,
}

/// Internal column name of the n-th hidden aggregate.
fn hidden_name(n: usize) -> String {
    format!("\u{1}{n}")
}

fn is_clause_kw(up: &str) -> bool {
    matches!(up, "FROM" | "WHERE" | "JOIN" | "INNER" | "LEFT" | "GROUP" | "HAVING" | "ORDER" | "LIMIT" | "OFFSET")
}

type PResult<T> = Result<T, String>;

impl Parser {
    fn peek(&self, off: usize) -> &Tok {
        self.toks.get(self.pos + off).unwrap_or_else(|| self.toks.last().expect("End token"))
    }

    fn advance(&mut self) -> Tok {
        let t = self.peek(0).clone();
        if self.pos + 1 < self.toks.len() {
            self.pos += 1;
        }
        t
    }

    fn kind(&self) -> Tk {
        self.peek(0).kind
    }

    fn kw(&mut self, kw: &str) -> bool {
        if self.kind() == Tk::Ident && self.peek(0).upper == kw {
            self.advance();
            true
        } else {
            false
        }
    }

    fn ident_after(&mut self, what: &str) -> PResult<String> {
        if self.kind() != Tk::Ident {
            return Err(what.to_string());
        }
        Ok(self.advance().text)
    }

    /// `SUM(col)`, `COUNT(*)`, `COUNT(DISTINCT col)`
    fn aggregate(&mut self) -> PResult<SelectItem> {
        let mut item = SelectItem::default();
        let f = self.advance().upper;
        if !matches!(f.as_str(), "SUM" | "AVG" | "MIN" | "MAX" | "COUNT") {
            return Err(format!("Unsupported SQL aggregate function: {f}"));
        }
        self.advance();
        if f == "COUNT" && self.kind() == Tk::Star {
            self.advance();
            item.count_star = true;
        } else {
            item.distinct = !matches!(self.peek(1).kind, Tk::RParen | Tk::Dot) && self.kw("DISTINCT");
            let agg = std::mem::replace(&mut self.allow_agg, false);
            item.col = self.col_ref()?;
            self.allow_agg = agg;
        }
        if self.kind() != Tk::RParen {
            return Err("Expected ')' after aggregate argument".into());
        }
        self.advance();
        item.agg = f;
        Ok(item)
    }

    fn col_ref(&mut self) -> PResult<ColRef> {
        if self.allow_agg && self.kind() == Tk::Ident && self.peek(1).kind == Tk::LParen {
            let item = self.aggregate()?;
            self.hidden.push(item);
            return Ok(ColRef { table: String::new(), col: hidden_name(self.hidden.len() - 1) });
        }
        if self.kind() != Tk::Ident {
            return Err(format!("Expected column identifier, got '{}'", self.peek(0).text));
        }
        let first = self.advance().text;
        if self.kind() != Tk::Dot {
            return Ok(ColRef { table: String::new(), col: first });
        }
        let mut rest = String::new();
        while self.kind() == Tk::Dot {
            self.advance();
            if self.kind() != Tk::Ident {
                return Err("Expected column name after '.'".into());
            }
            if !rest.is_empty() {
                rest.push('.');
            }
            rest += &self.advance().text;
        }
        Ok(ColRef { table: first, col: rest })
    }

    fn count(&mut self, clause: &str) -> PResult<u64> {
        if self.kind() != Tk::Num {
            return Err(format!("Expected integer after {clause}"));
        }
        self.advance().text.parse::<u64>().map_err(|_| format!("{clause} must be a whole number below 2^64"))
    }

    fn optional_alias(&mut self, extra_stop: &str) -> PResult<String> {
        if self.kw("AS") {
            return self.ident_after("Expected alias after AS");
        }
        if self.kind() == Tk::Ident && !is_clause_kw(&self.peek(0).upper) && self.peek(0).upper != extra_stop {
            return Ok(self.advance().text);
        }
        Ok(String::new())
    }

    fn parse(mut self) -> PResult<Query> {
        if !self.kw("SELECT") {
            return Err("SQL query must start with SELECT".into());
        }
        let mut q = Query { distinct: !matches!(self.peek(1).kind, Tk::Comma | Tk::Dot) && self.kw("DISTINCT"), ..Default::default() };
        loop {
            let mut item = SelectItem::default();
            if self.kind() == Tk::Star {
                self.advance();
                item.star = true;
            } else if self.kind() == Tk::Ident && self.peek(1).kind == Tk::LParen {
                item = self.aggregate()?;
            } else {
                item.col = self.col_ref()?;
            }
            if self.kw("AS") {
                item.alias = self.ident_after("Expected alias after AS")?;
            } else if !item.star && self.kind() == Tk::Ident && !is_clause_kw(&self.peek(0).upper) {
                item.alias = self.advance().text;
            }
            q.items.push(item);
            if self.kind() == Tk::Comma {
                self.advance();
                continue;
            }
            break;
        }
        if !self.kw("FROM") {
            return Err("Expected FROM clause".into());
        }
        q.from = self.ident_after("Expected sheet name after FROM")?;
        q.from_alias = self.optional_alias("")?;
        while matches!(self.peek(0).upper.as_str(), "INNER" | "LEFT" | "JOIN") {
            let left = if self.kw("LEFT") {
                self.kw("OUTER");
                true
            } else {
                self.kw("INNER");
                false
            };
            if !self.kw("JOIN") {
                return Err("Expected JOIN".into());
            }
            let sheet = self.ident_after("Expected sheet name after JOIN")?;
            let alias = if self.kw("AS") { self.ident_after("Expected alias")? } else { self.optional_alias("ON")? };
            if !self.kw("ON") {
                return Err("Expected ON in JOIN clause".into());
            }
            let lkey = self.col_ref()?;
            if self.kind() != Tk::Eq {
                return Err("JOIN ON supports '=' equality join".into());
            }
            self.advance();
            let rkey = self.col_ref()?;
            q.joins.push(Join { left, sheet, alias, lkey, rkey });
        }
        if self.kw("WHERE") {
            q.filter = Some(self.or()?);
        }
        if self.kw("GROUP") {
            if !self.kw("BY") {
                return Err("Expected BY after GROUP".into());
            }
            loop {
                q.group_by.push(self.col_ref()?);
                if self.kind() != Tk::Comma {
                    break;
                }
                self.advance();
            }
        }
        self.allow_agg = true;
        if self.kw("HAVING") {
            q.having = Some(self.or()?);
        }
        if self.kw("ORDER") {
            if !self.kw("BY") {
                return Err("Expected BY after ORDER".into());
            }
            loop {
                let c = if self.kind() == Tk::Num {
                    // position in the SELECT list
                    let n = self.count("ORDER BY")?;
                    let item = n.checked_sub(1).and_then(|k| q.items.get(k as usize)).filter(|it| !it.star);
                    let item = item.ok_or_else(|| format!("ORDER BY position {n} is not in the SELECT list"))?;
                    if item.agg.is_empty() {
                        item.col.clone()
                    } else {
                        self.hidden.push(item.clone());
                        ColRef { table: String::new(), col: hidden_name(self.hidden.len() - 1) }
                    }
                } else {
                    self.col_ref()?
                };
                let desc = if self.kw("DESC") {
                    true
                } else {
                    self.kw("ASC");
                    false
                };
                q.order_by.push((c, desc));
                if self.kind() != Tk::Comma {
                    break;
                }
                self.advance();
            }
        }
        if self.kw("LIMIT") {
            q.limit = Some(self.count("LIMIT")?);
        }
        if self.kw("OFFSET") {
            q.offset = self.count("OFFSET")?;
        }
        if self.kind() == Tk::Semi {
            self.advance();
        }
        if self.kind() != Tk::End {
            return Err(format!("Unexpected SQL token: '{}'", self.peek(0).text));
        }
        q.hidden = self.hidden;
        Ok(q)
    }

    fn term(&mut self) -> PResult<()> {
        self.terms += 1;
        if self.terms > MAX_TERMS {
            return Err("WHERE clause has more than 1000 AND/OR conditions".into());
        }
        Ok(())
    }

    fn nest(&mut self) -> PResult<()> {
        self.nesting += 1;
        if self.nesting > MAX_NESTING {
            return Err("WHERE clause nesting exceeds security limit (64)".into());
        }
        Ok(())
    }

    fn or(&mut self) -> PResult<Cond> {
        let mut lhs = self.and()?;
        while self.kw("OR") {
            self.term()?;
            lhs = Cond::Or(Box::new(lhs), Box::new(self.and()?));
        }
        Ok(lhs)
    }

    fn and(&mut self) -> PResult<Cond> {
        let mut lhs = self.not()?;
        while self.kw("AND") {
            self.term()?;
            lhs = Cond::And(Box::new(lhs), Box::new(self.not()?));
        }
        Ok(lhs)
    }

    fn not(&mut self) -> PResult<Cond> {
        if self.kw("NOT") {
            self.nest()?;
            let inner = self.not()?;
            self.nesting -= 1;
            return Ok(Cond::Not(Box::new(inner)));
        }
        self.predicate()
    }

    fn predicate(&mut self) -> PResult<Cond> {
        if self.kind() == Tk::LParen {
            self.advance();
            self.nest()?;
            let e = self.or()?;
            self.nesting -= 1;
            if self.kind() != Tk::RParen {
                return Err("Expected ')' in WHERE clause".into());
            }
            self.advance();
            return Ok(e);
        }
        let up = self.peek(0).upper.clone();
        if self.kind() == Tk::Ident && (up == "ISNUMERIC" || up == "IS_NUMERIC") && self.peek(1).kind == Tk::LParen {
            self.advance();
            self.advance();
            let c = self.col_ref()?;
            if self.kind() != Tk::RParen {
                return Err("Expected ')' after ISNUMERIC column".into());
            }
            self.advance();
            return Ok(Cond::IsNumeric(c));
        }
        let mut try_num = false;
        let col = if self.kind() == Tk::Ident && (up == "TRY_CAST" || up == "TO_NUMBER") && self.peek(1).kind == Tk::LParen {
            self.advance();
            self.advance();
            let c = self.col_ref()?;
            if up == "TRY_CAST" {
                if !self.kw("AS") {
                    return Err("Expected AS inside TRY_CAST(col AS NUMBER)".into());
                }
                let ty = self.ident_after("Expected target type after AS in TRY_CAST")?.to_ascii_uppercase();
                if !matches!(ty.as_str(), "NUMBER" | "NUMERIC" | "DECIMAL" | "DOUBLE" | "FLOAT" | "REAL" | "INT" | "INTEGER") {
                    return Err(format!("Unsupported TRY_CAST target type (use NUMBER/DECIMAL/DOUBLE/INT): {ty}"));
                }
            }
            if self.kind() != Tk::RParen {
                return Err(format!("Expected ')' after {up}"));
            }
            self.advance();
            try_num = true;
            c
        } else {
            self.col_ref()?
        };
        if self.kw("IS") {
            let not = self.kw("NOT");
            if !self.kw("NULL") {
                return Err("Expected NULL after IS [NOT]".into());
            }
            return Ok(Cond::IsNull { lhs: col, try_num, not });
        }
        let not = self.kw("NOT");
        if self.kw("LIKE") {
            if self.kind() != Tk::Str {
                return Err("Expected string pattern after LIKE".into());
            }
            return Ok(Cond::Like { lhs: col, pattern: self.advance().text, not });
        }
        if self.kw("BETWEEN") {
            let lo = self.operand()?;
            if !self.kw("AND") {
                return Err("Expected AND in BETWEEN".into());
            }
            let hi = self.operand()?;
            return Ok(Cond::Between { lhs: col, try_num, lo, hi, not });
        }
        if self.kw("IN") {
            if self.kind() != Tk::LParen {
                return Err("Expected '(' after IN".into());
            }
            let mut list = Vec::new();
            loop {
                self.advance();
                match self.operand()? {
                    Rhs::Lit(v) => list.push(v),
                    Rhs::Col(c) => return Err(format!("IN accepts only literal values, not column {}", c.full_name())),
                }
                match self.kind() {
                    Tk::Comma => {}
                    Tk::RParen => break,
                    _ => return Err("Expected ',' or ')' in IN list".into()),
                }
            }
            self.advance();
            return Ok(Cond::In { lhs: col, try_num, list, not });
        }
        if not {
            return Err("Expected LIKE, IN or BETWEEN after NOT".into());
        }
        let op = match self.kind() {
            Tk::Eq => CmpOp::Eq,
            Tk::Ne => CmpOp::Ne,
            Tk::Lt => CmpOp::Lt,
            Tk::Le => CmpOp::Le,
            Tk::Gt => CmpOp::Gt,
            Tk::Ge => CmpOp::Ge,
            _ => return Err(format!("Expected comparison operator after '{}'", col.full_name())),
        };
        self.advance();
        let rhs = self.operand()?;
        Ok(Cond::Cmp { lhs: col, try_num, op, rhs })
    }

    /// A literal or a column on the right side of a comparison.
    fn operand(&mut self) -> PResult<Rhs> {
        Ok(match self.kind() {
            Tk::Str => Rhs::Lit(Value::text(self.advance().text)),
            Tk::Num => {
                let n = self.advance().text;
                if let (false, Ok(v)) = (n.contains('.'), n.parse::<i64>()) {
                    Rhs::Lit(Value::int(v))
                } else {
                    match n.parse::<f64>() {
                        Ok(v) if v.is_finite() => Rhs::Lit(Value::num(v)),
                        _ => return Err(format!("Invalid number in WHERE clause: {n}")),
                    }
                }
            }
            Tk::Ident if matches!(self.peek(0).upper.as_str(), "TRUE" | "FALSE") => Rhs::Lit(Value::Bool(self.advance().upper == "TRUE")),
            Tk::Ident => Rhs::Col(self.col_ref()?),
            _ => return Err("Expected literal or column in WHERE comparison".into()),
        })
    }
}

// ---- evaluation -------------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Field {
    alias: String,
    sheet: String,
    meta: SqlColumn,
}

fn resolve(schema: &[Field], r: &ColRef) -> Result<usize, String> {
    let (col, tbl) = (r.col.to_ascii_uppercase(), r.table.to_ascii_uppercase());
    let mut found = None;
    for (i, f) in schema.iter().enumerate() {
        if f.meta.name.to_ascii_uppercase() != col {
            continue;
        }
        if !tbl.is_empty() && f.alias.to_ascii_uppercase() != tbl && f.sheet.to_ascii_uppercase() != tbl {
            continue;
        }
        if found.is_some() {
            return Err(format!("Ambiguous SQL column reference: {}", r.full_name()));
        }
        found = Some(i);
    }
    // flattened dot names (JSONL `user.id`)
    if found.is_none() && !tbl.is_empty() {
        let full = r.full_name().to_ascii_uppercase();
        for (i, f) in schema.iter().enumerate() {
            if f.meta.name.to_ascii_uppercase() == full {
                if found.is_some() {
                    return Err(format!("Ambiguous SQL column reference: {}", r.full_name()));
                }
                found = Some(i);
            }
        }
    }
    found.ok_or_else(|| format!("Unknown SQL column reference: {}", r.full_name()))
}

/// `%` and `_` (one character) wildcards, ASCII case-insensitive.
pub fn like(text: &str, pat: &str) -> bool {
    let (t, p): (Vec<char>, Vec<char>) = (text.chars().collect(), pat.chars().collect());
    let (mut ti, mut pi) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '_' || p[pi].eq_ignore_ascii_case(&t[ti])) {
            ti += 1;
            pi += 1;
        } else if pi < p.len() && p[pi] == '%' {
            star = Some(pi);
            pi += 1;
            mark = ti;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '%' {
        pi += 1;
    }
    pi == p.len()
}

/// Text form used for grouping, join keys and text comparison (the C++ `to_raw_string`).
pub fn raw_text(v: &Value) -> String {
    match v {
        Value::Double(d, _) if d.floor() == *d && d.abs() < 1e15 => (*d as i64).to_string(),
        other => other.raw_string(),
    }
}

fn rank(v: &Value) -> u8 {
    match v {
        Value::Empty => 0,
        Value::Error(_) => 1,
        Value::Bool(_) => 2,
        Value::Date(_) => 4,
        Value::Int(..) | Value::Double(..) | Value::Decimal(..) => 5,
        _ => 3,
    }
}

/// Total order across mixed columns: empty < error < bool < text < date < number.
pub fn compare(a: &Value, b: &Value) -> Ordering {
    let (ra, rb) = (rank(a), rank(b));
    if ra != rb {
        return ra.cmp(&rb);
    }
    match (a, b) {
        (Value::Empty, _) => Ordering::Equal,
        (Value::Int(..) | Value::Decimal(..), Value::Int(..) | Value::Decimal(..)) => a.as_decimal().cmp(&b.as_decimal()),
        _ if ra == 5 => {
            let (x, y) = (a.as_f64().unwrap_or(0.0), b.as_f64().unwrap_or(0.0));
            if (x - y).abs() < 1e-12 {
                Ordering::Equal
            } else if x < y {
                Ordering::Less
            } else {
                Ordering::Greater
            }
        }
        (Value::Date(x), Value::Date(y)) => x.cmp(y),
        (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
        _ => raw_text(a).cmp(&raw_text(b)),
    }
}

/// Strict total order for sorting (`compare` treats nearly equal numbers as equal, which is not
/// transitive).
fn sort_compare(a: &Value, b: &Value) -> Ordering {
    if rank(a) != 5 || rank(b) != 5 {
        return compare(a, b);
    }
    let num = |v: &Value| v.as_f64().unwrap_or(0.0) + 0.0;
    let exact = |v: &Value| !matches!(v, Value::Double(..));
    num(a).total_cmp(&num(b)).then_with(|| if exact(a) && exact(b) { a.as_decimal().cmp(&b.as_decimal()) } else { exact(b).cmp(&exact(a)) })
}

/// One comparison of a condition; blanks and errors never match.
fn matches_op(lv: &Value, op: CmpOp, rv: &Value) -> bool {
    if lv.is_empty() || rv.is_empty() || lv.is_error() || rv.is_error() {
        return false;
    }
    // a date column against '2026-03-15'
    let (mut l, mut r) = (lv, rv);
    let parsed;
    match (lv, rv) {
        (Value::Date(_), Value::Text(t)) => {
            let Some(d) = IsoDate::parse_loose(t) else { return false };
            parsed = Value::Date(d);
            r = &parsed;
        }
        (Value::Text(t), Value::Date(_)) => {
            let Some(d) = IsoDate::parse_loose(t) else { return false };
            parsed = Value::Date(d);
            l = &parsed;
        }
        _ => {}
    }
    // never compare text footnotes against numbers (or dates against non-dates)
    if l.is_numeric() != r.is_numeric() || matches!(l, Value::Date(_)) != matches!(r, Value::Date(_)) {
        return false;
    }
    let o = compare(l, r);
    match op {
        CmpOp::Eq => o == Ordering::Equal,
        CmpOp::Ne => o != Ordering::Equal,
        CmpOp::Lt => o == Ordering::Less,
        CmpOp::Le => o != Ordering::Greater,
        CmpOp::Gt => o == Ordering::Greater,
        CmpOp::Ge => o != Ordering::Less,
    }
}

fn try_number(v: &Value) -> Value {
    if v.is_numeric() {
        return v.clone();
    }
    let Value::Text(t) = v else { return Value::Empty };
    let cleaned: String = t.trim().chars().filter(|c| *c != ',').collect();
    if cleaned.is_empty() {
        return Value::Empty;
    }
    if !cleaned.contains(['.', 'e', 'E']) {
        if let Ok(i) = cleaned.parse::<i64>() {
            return Value::int(i);
        }
    }
    if let Some(d) = Decimal128::parse(&cleaned) {
        return Value::dec(d);
    }
    match cleaned.parse::<f64>() {
        Ok(f) if f.is_finite() && !cleaned.chars().any(|c| c.is_ascii_alphabetic() && !matches!(c, 'e' | 'E')) => Value::num(f),
        _ => Value::Empty,
    }
}

struct Ctx<'a> {
    schema: &'a [Field],
    opts: &'a SqlOptions,
}

impl Ctx<'_> {
    fn col(&self, r: &ColRef) -> Result<usize, String> {
        let i = resolve(self.schema, r)?;
        if self.opts.forbid_encrypted_predicates && self.schema[i].meta.encrypted {
            return Err(format!("Security policy forbids predicates on encrypted column: {}", self.schema[i].meta.name));
        }
        Ok(i)
    }

    fn left(&self, c: &ColRef, try_num: bool, row: &[Value]) -> Result<Value, String> {
        let v = &row[self.col(c)?];
        Ok(if try_num { try_number(v) } else { v.clone() })
    }

    fn right(&self, r: &Rhs, row: &[Value]) -> Result<Value, String> {
        Ok(match r {
            Rhs::Lit(v) => v.clone(),
            Rhs::Col(c) => row[self.col(c)?].clone(),
        })
    }

    fn eval(&self, c: &Cond, row: &[Value]) -> Result<bool, String> {
        Ok(match c {
            Cond::And(a, b) => self.eval(a, row)? && self.eval(b, row)?,
            Cond::Or(a, b) => self.eval(a, row)? || self.eval(b, row)?,
            Cond::Not(a) => !self.eval(a, row)?,
            Cond::IsNull { lhs, try_num, not } => {
                let v = &row[self.col(lhs)?];
                let empty = if *try_num { try_number(v).is_empty() } else { v.is_empty() };
                empty != *not
            }
            Cond::IsNumeric(lhs) => row[self.col(lhs)?].is_numeric(),
            Cond::Like { lhs, pattern, not } => {
                let v = &row[self.col(lhs)?];
                !v.is_empty() && like(&raw_text(v), pattern) != *not
            }
            Cond::Cmp { lhs, try_num, op, rhs } => matches_op(&self.left(lhs, *try_num, row)?, *op, &self.right(rhs, row)?),
            Cond::In { lhs, try_num, list, not } => {
                let v = self.left(lhs, *try_num, row)?;
                !v.is_empty() && list.iter().any(|x| matches_op(&v, CmpOp::Eq, x)) != *not
            }
            Cond::Between { lhs, try_num, lo, hi, not } => {
                let v = self.left(lhs, *try_num, row)?;
                let (lo, hi) = (self.right(lo, row)?, self.right(hi, row)?);
                !(v.is_empty() || lo.is_empty() || hi.is_empty()) && (matches_op(&v, CmpOp::Ge, &lo) && matches_op(&v, CmpOp::Le, &hi)) != *not
            }
        })
    }
}

/// SUM / MIN / MAX / AVG: integers and decimals stay exact (Decimal128); the first double makes
/// the group floating point.
#[derive(Default)]
struct NumAgg {
    sum: f64,
    count: u64,
    inexact: bool,
    dec_sum: Decimal128,
    min: Option<(f64, Value)>,
    max: Option<(f64, Value)>,
}

impl NumAgg {
    fn add(&mut self, v: &Value) {
        let Some(d) = v.as_f64().filter(|_| v.is_numeric()) else { return };
        let exact_val = matches!(v, Value::Int(..) | Value::Decimal(..));
        if !exact_val {
            self.inexact = true;
        }
        self.sum += d;
        let better = |cur: &Option<(f64, Value)>, less: bool, inexact: bool| match cur {
            None => true,
            Some((cd, cv)) => {
                if !inexact && exact_val {
                    let (x, y) = (v.as_decimal(), cv.as_decimal());
                    if less {
                        x < y
                    } else {
                        x > y
                    }
                } else if less {
                    d < *cd
                } else {
                    d > *cd
                }
            }
        };
        if better(&self.min, true, self.inexact) {
            self.min = Some((d, v.clone()));
        }
        if better(&self.max, false, self.inexact) {
            self.max = Some((d, v.clone()));
        }
        if exact_val {
            match v.as_decimal().and_then(|x| self.dec_sum.checked_add(&x)) {
                Some(s) => self.dec_sum = s,
                None => self.inexact = true,
            }
        }
        self.count += 1;
    }

    fn result(&self, f: &str, ty: StrongType, unit: &Option<Unit>) -> Value {
        let u = unit.clone().map(Arc::new);
        let dec = !self.inexact && ty != StrongType::Double;
        if f == "SUM" {
            return if dec { Value::Decimal(self.dec_sum, None).with_unit(u) } else { Value::num(self.sum).with_unit(u) };
        }
        if self.count == 0 {
            return Value::Empty;
        }
        if f == "AVG" {
            return Value::num(self.sum / self.count as f64).with_unit(u);
        }
        let (d, v) = if f == "MIN" { self.min.clone() } else { self.max.clone() }.expect("count > 0");
        if dec {
            match v {
                Value::Decimal(x, _) => Value::Decimal(x, None).with_unit(u),
                other => other,
            }
        } else {
            Value::num(d).with_unit(u)
        }
    }
}

fn aggregate_type(f: &str, src: StrongType) -> StrongType {
    match f {
        "COUNT" => StrongType::Int64,
        "AVG" => StrongType::Double,
        "SUM" if src == StrongType::Int64 => StrongType::Decimal128,
        _ => src,
    }
}

fn sheet_allowed(sheet: &str, opts: &SqlOptions) -> bool {
    opts.allowed_sheets.is_empty() || opts.allowed_sheets.iter().any(|s| s.eq_ignore_ascii_case(sheet))
}

/// Column schemas of a sheet as a table (columns past the declared schema get letter names).
fn table_columns(sh: &Sheet) -> Vec<ColumnSchema> {
    let used = sh.cells.keys().map(|a| a.col + 1).chain(sh.ghosts.keys().map(|a| a.col + 1)).chain(sh.blobs.keys().map(|a| a.col + 1)).max().unwrap_or(0);
    let n = (sh.columns.len() as u32).max(used);
    (0..n).map(|c| sh.column(c).cloned().unwrap_or_else(|| ColumnSchema::new(c))).collect()
}

/// Names in the first used row of a sheet whose columns still have their default letters, with
/// the row they are in. An encrypted column whose title is hidden keeps its letter.
fn header_row(sh: &Sheet, secret: &SecretResults) -> Option<(u64, Vec<String>)> {
    let cols = table_columns(sh);
    if cols.iter().all(|c| c.encrypted) || cols.iter().enumerate().any(|(i, c)| !c.encrypted && c.name != col_name(i as u32)) {
        return None;
    }
    let row = sh.cells.keys().map(|a| a.row).min()?;
    let mut names: Vec<String> = Vec::with_capacity(cols.len());
    for (c, cs) in cols.iter().enumerate() {
        match sh.value(CellCoord::new(row, c as u32)) {
            _ if sh.is_encrypted_cell(CellCoord::new(row, c as u32)) || secret.has(sh, CellCoord::new(row, c as u32)) => names.push(cs.name.clone()),
            Value::Text(t) if !t.trim().is_empty() && !names.iter().any(|n| n.eq_ignore_ascii_case(t.trim())) => names.push(t.trim().to_string()),
            _ => return None,
        }
    }
    Some((row, names))
}

struct Table {
    schema: Vec<Field>,
    rows: Vec<Vec<Value>>,
}

fn load_table(wb: &Workbook, name: &str, alias: &str, opts: &SqlOptions, secret: &SecretResults, headers: bool, scanned: &mut u64) -> Result<Table, String> {
    if !sheet_allowed(name, opts) {
        return Err(format!("Access denied to sheet: {name}"));
    }
    let sh = wb.sheet(name).ok_or_else(|| format!("Sheet not found: {name}"))?;
    let mut cols = table_columns(sh);
    let header = if headers { header_row(sh, secret) } else { None };
    let results = secret.columns(sh);
    if let Some((_, names)) = &header {
        cols.iter_mut().zip(names).for_each(|(c, n)| c.name = n.clone());
    }
    let alias = if alias.is_empty() { sh.name.clone() } else { alias.to_string() };
    let schema = cols
        .iter()
        .enumerate()
        .map(|(i, c)| Field {
            alias: alias.clone(),
            sheet: sh.name.clone(),
            meta: SqlColumn { name: c.name.clone(), ty: c.ty, unit: c.unit.clone(), encrypted: c.encrypted || results.contains(&(i as u32)) },
        })
        .collect();
    let mut row_ids: Vec<u64> = sh.cells.keys().map(|a| a.row).chain(sh.ghosts.keys().map(|a| a.row)).chain(sh.blobs.keys().map(|a| a.row)).collect();
    row_ids.sort_unstable();
    row_ids.dedup();
    let mut rows = Vec::new();
    let skip = header.map(|(r, _)| r);
    let titles: Vec<Option<u64>> = (0..cols.len()).map(|c| sh.readable_title(c as u32).map(|(row, _)| row)).collect();
    for r in row_ids.into_iter().take_while(|r| *r < opts.max_scan_rows).filter(|r| Some(*r) != skip) {
        let mut any = false;
        let row: Vec<Value> = cols
            .iter()
            .enumerate()
            .map(|(c, cs)| {
                let at = CellCoord::new(r, c as u32);
                let v = if (cs.encrypted && opts.mask_encrypted && titles[c] != Some(r)) || secret.has(sh, at) {
                    if sh.blob(at).is_some() || !sh.value(at).is_empty() {
                        Value::text(REDACTED)
                    } else {
                        Value::Empty
                    }
                } else {
                    sh.value(at)
                };
                any |= !v.is_empty();
                v
            })
            .collect();
        if any {
            rows.push(row);
            *scanned += 1;
        }
    }
    Ok(Table { schema, rows })
}

fn output_meta(item: &SelectItem, idx: Option<usize>, schema: &[Field]) -> SqlColumn {
    let name = if !item.alias.is_empty() {
        item.alias.clone()
    } else if item.count_star {
        "COUNT(*)".into()
    } else if !item.agg.is_empty() {
        format!("{}({}{})", item.agg, if item.distinct { "DISTINCT " } else { "" }, item.col.col)
    } else {
        item.col.col.clone()
    };
    let mut m = SqlColumn { name, ..Default::default() };
    if item.agg == "COUNT" {
        m.ty = StrongType::Int64;
    } else if let Some(i) = idx {
        let src = &schema[i].meta;
        m.unit = src.unit.clone();
        if item.agg.is_empty() {
            m.ty = src.ty;
            m.encrypted = src.encrypted;
        } else {
            m.ty = aggregate_type(&item.agg, src.ty);
        }
    }
    m
}

/// Equal values have equal keys; `1` and `'1'` differ.
fn distinct_key(v: &Value) -> (u8, String) {
    (rank(v), raw_text(v))
}

fn sort_rows(rows: &mut [Vec<Value>], keys: &[(usize, bool)]) {
    rows.sort_by(|a, b| {
        for &(i, desc) in keys {
            let o = sort_compare(&a[i], &b[i]);
            if o != Ordering::Equal {
                return if desc { o.reverse() } else { o };
            }
        }
        Ordering::Equal
    });
}

/// Every column a condition reads.
fn cond_columns<'c>(c: &'c mut Cond, out: &mut Vec<&'c mut ColRef>) {
    let rhs = |r: &'c mut Rhs, out: &mut Vec<&'c mut ColRef>| {
        if let Rhs::Col(c) = r {
            out.push(c);
        }
    };
    match c {
        Cond::And(a, b) | Cond::Or(a, b) => {
            cond_columns(a, out);
            cond_columns(b, out);
        }
        Cond::Not(a) => cond_columns(a, out),
        Cond::Cmp { lhs, rhs: r, .. } => {
            out.push(lhs);
            rhs(r, out);
        }
        Cond::Between { lhs, lo, hi, .. } => {
            out.push(lhs);
            rhs(lo, out);
            rhs(hi, out);
        }
        Cond::Like { lhs, .. } | Cond::In { lhs, .. } | Cond::IsNull { lhs, .. } | Cond::IsNumeric(lhs) => out.push(lhs),
    }
}

/// Runs a query.
pub fn execute(wb: &Workbook, sql: &str, opts: &SqlOptions) -> Result<SqlResult, String> {
    let secret = if opts.mask_encrypted { wb.secret_results() } else { SecretResults::default() };
    match run(wb, sql, opts, &secret, false) {
        // the names may be those of a header row typed above the data
        Err(e) if e.starts_with("Unknown SQL column reference") => run(wb, sql, opts, &secret, true).map_err(|_| e),
        r => r,
    }
}

fn run(wb: &Workbook, sql: &str, opts: &SqlOptions, secret: &SecretResults, headers: bool) -> Result<SqlResult, String> {
    let t0 = Instant::now();
    let mut q = Parser { toks: tokenize(sql)?, pos: 0, nesting: 0, terms: 0, allow_agg: false, hidden: Vec::new() }.parse()?;
    let mut res = SqlResult::default();
    let has_agg = !q.group_by.is_empty() || q.having.is_some() || q.items.iter().chain(&q.hidden).any(|i| !i.agg.is_empty());
    if has_agg && q.items.iter().any(|i| i.star) {
        return Err("SELECT * cannot be combined with aggregates/GROUP BY".into());
    }

    let mut table = load_table(wb, &q.from, &q.from_alias, opts, secret, headers, &mut res.rows_scanned)?;
    for j in &q.joins {
        let rhs = load_table(wb, &j.sheet, &j.alias, opts, secret, headers, &mut res.rows_scanned)?;
        let (lk, rk) = match resolve(&table.schema, &j.lkey) {
            Ok(l) => (l, resolve(&rhs.schema, &j.rkey)?),
            Err(_) => (resolve(&table.schema, &j.rkey)?, resolve(&rhs.schema, &j.lkey)?),
        };
        if opts.forbid_encrypted_predicates && (table.schema[lk].meta.encrypted || rhs.schema[rk].meta.encrypted) {
            return Err("Security policy forbids JOIN on encrypted column".into());
        }
        let mut index: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, r) in rhs.rows.iter().enumerate() {
            if !r[rk].is_empty() {
                index.entry(raw_text(&r[rk])).or_default().push(i);
            }
        }
        let width = rhs.schema.len();
        let mut joined = Vec::new();
        for l in &table.rows {
            let hits = if l[lk].is_empty() { None } else { index.get(&raw_text(&l[lk])) };
            match hits {
                Some(ids) => {
                    for &i in ids {
                        joined.push(l.iter().chain(&rhs.rows[i]).cloned().collect());
                    }
                }
                None if j.left => {
                    let mut row = l.clone();
                    row.resize(l.len() + width, Value::Empty);
                    joined.push(row);
                }
                None => {}
            }
        }
        table.schema.extend(rhs.schema);
        table.rows = joined;
    }

    let ctx = Ctx { schema: &table.schema, opts };
    if let Some(cond) = &q.filter {
        let mut kept = Vec::with_capacity(table.rows.len());
        for row in std::mem::take(&mut table.rows) {
            if ctx.eval(cond, &row)? {
                kept.push(row);
            }
        }
        table.rows = kept;
    }

    if has_agg {
        let mut gb = Vec::new();
        for g in &q.group_by {
            let i = resolve(&table.schema, g)?;
            if opts.forbid_encrypted_predicates && table.schema[i].meta.encrypted {
                return Err("Security policy forbids GROUP BY on encrypted column".into());
            }
            gb.push(i);
        }
        // HAVING and ORDER BY may use grouped columns and aggregates that are not selected
        let shown = q.items.len();
        let names: Vec<String> = q.items.iter().map(|it| output_meta(it, None, &[]).name).collect();
        for (n, it) in std::mem::take(&mut q.hidden).into_iter().enumerate() {
            q.items.push(SelectItem { alias: hidden_name(n), ..it });
        }
        let mut refs: Vec<&mut ColRef> = q.order_by.iter_mut().map(|(c, _)| c).collect();
        if let Some(h) = &mut q.having {
            cond_columns(h, &mut refs);
        }
        for c in refs {
            if c.col.starts_with('\u{1}') {
                continue;
            }
            if let Some(n) = names.iter().find(|n| n.eq_ignore_ascii_case(&c.col) || n.eq_ignore_ascii_case(&c.full_name())) {
                *c = ColRef { table: String::new(), col: n.clone() };
            } else if resolve(&table.schema, c).is_ok_and(|i| gb.contains(&i)) {
                let alias = format!("\u{1}g{}", q.items.len());
                q.items.push(SelectItem { col: c.clone(), alias: alias.clone(), ..Default::default() });
                *c = ColRef { table: String::new(), col: alias };
            }
        }
        let mut idx = Vec::new();
        for it in &q.items {
            if it.count_star {
                idx.push(None);
                continue;
            }
            let i = resolve(&table.schema, &it.col)?;
            if !it.agg.is_empty() && table.schema[i].meta.encrypted && (opts.mask_encrypted || opts.forbid_encrypted_predicates) {
                return Err("Security policy forbids aggregate functions on encrypted column".into());
            }
            idx.push(Some(i));
        }
        res.columns = q.items.iter().zip(&idx).map(|(it, i)| output_meta(it, *i, &table.schema)).collect();
        // groups in order of first appearance (a join groups by sorted key, as the C++ engine)
        let mut order: Vec<Vec<String>> = Vec::new();
        let mut groups: HashMap<Vec<String>, Vec<usize>> = HashMap::new();
        for (r, row) in table.rows.iter().enumerate() {
            let key: Vec<String> = gb.iter().map(|&g| raw_text(&row[g])).collect();
            let slot = groups.entry(key.clone()).or_default();
            if slot.is_empty() {
                order.push(key);
            }
            slot.push(r);
        }
        if !q.joins.is_empty() {
            order.sort();
        }
        if order.is_empty() && gb.is_empty() {
            order.push(Vec::new());
        }
        for key in order {
            let ids = groups.get(&key).map(Vec::as_slice).unwrap_or(&[]);
            let out: Vec<Value> = q
                .items
                .iter()
                .zip(&idx)
                .map(|(it, i)| {
                    if it.agg.is_empty() {
                        return ids.first().map_or(Value::Empty, |&r| table.rows[r][i.expect("plain column")].clone());
                    }
                    if it.count_star {
                        return Value::int(ids.len() as i64);
                    }
                    let c = i.expect("aggregate column");
                    let unique: Vec<usize>;
                    let ids = if it.distinct {
                        let mut seen = HashSet::new();
                        unique = ids.iter().copied().filter(|&r| seen.insert(distinct_key(&table.rows[r][c]))).collect();
                        &unique[..]
                    } else {
                        ids
                    };
                    if it.agg == "COUNT" {
                        return Value::int(ids.iter().filter(|&&r| !table.rows[r][c].is_empty()).count() as i64);
                    }
                    let mut agg = NumAgg::default();
                    for &r in ids {
                        agg.add(&table.rows[r][c]);
                    }
                    if agg.count == 0 && matches!(it.agg.as_str(), "MIN" | "MAX") {
                        // dates and text
                        let vals = ids.iter().map(|&r| &table.rows[r][c]).filter(|v| !v.is_empty() && !v.is_error());
                        let best = if it.agg == "MIN" { vals.min_by(|a, b| sort_compare(a, b)) } else { vals.max_by(|a, b| sort_compare(a, b)) };
                        return best.cloned().unwrap_or(Value::Empty);
                    }
                    agg.result(&it.agg, table.schema[c].meta.ty, &table.schema[c].meta.unit)
                })
                .collect();
            res.rows.push(out);
        }
        if let Some(h) = &q.having {
            let schema: Vec<Field> = res.columns.iter().map(|m| Field { alias: String::new(), sheet: String::new(), meta: m.clone() }).collect();
            let having = Ctx { schema: &schema, opts };
            let mut kept = Vec::new();
            for row in std::mem::take(&mut res.rows) {
                if having.eval(h, &row)? {
                    kept.push(row);
                }
            }
            res.rows = kept;
        }
        if !q.order_by.is_empty() {
            let mut keys = Vec::new();
            for (c, desc) in &q.order_by {
                let i = res
                    .columns
                    .iter()
                    .position(|m| m.name.eq_ignore_ascii_case(&c.col) || m.name.eq_ignore_ascii_case(&c.full_name()))
                    .ok_or_else(|| format!("ORDER BY column must appear in aggregated SELECT list: {}", c.full_name()))?;
                keys.push((i, *desc));
            }
            sort_rows(&mut res.rows, &keys);
        }
        res.columns.truncate(shown);
        res.rows.iter_mut().for_each(|r| r.truncate(shown));
    } else {
        let mut items = Vec::new();
        for it in &q.items {
            if it.star {
                items.extend(table.schema.iter().map(|f| SelectItem {
                    col: ColRef { table: f.alias.clone(), col: f.meta.name.clone() },
                    alias: f.meta.name.clone(),
                    ..Default::default()
                }));
            } else {
                items.push(it.clone());
            }
        }
        let mut idx = Vec::new();
        for it in &items {
            let i = resolve(&table.schema, &it.col)?;
            let mut m = table.schema[i].meta.clone();
            if !it.alias.is_empty() {
                m.name = it.alias.clone();
            }
            res.columns.push(m);
            idx.push(i);
        }
        if !q.order_by.is_empty() {
            let mut keys = Vec::new();
            for (c, desc) in &q.order_by {
                let i = match resolve(&table.schema, c) {
                    Ok(i) => i,
                    // an alias of the SELECT list
                    Err(e) => items.iter().position(|it| c.table.is_empty() && it.alias.eq_ignore_ascii_case(&c.col)).map(|k| idx[k]).ok_or(e)?,
                };
                if opts.forbid_encrypted_predicates && table.schema[i].meta.encrypted {
                    return Err("Security policy forbids ORDER BY on encrypted column".into());
                }
                keys.push((i, *desc));
            }
            sort_rows(&mut table.rows, &keys);
        }
        res.rows = table.rows.iter().map(|r| idx.iter().map(|&i| r[i].clone()).collect()).collect();
    }

    if q.distinct {
        let mut seen = HashSet::new();
        res.rows.retain(|r| seen.insert(r.iter().map(distinct_key).collect::<Vec<_>>()));
    }
    let off = q.offset.min(res.rows.len() as u64) as usize;
    res.rows.drain(..off);
    if let Some(l) = q.limit {
        res.rows.truncate(l.min(usize::MAX as u64) as usize);
    }
    res.elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    Ok(res)
}

impl Workbook {
    /// Writes a query result into a sheet (created or replaced; its formatting stays, merges and
    /// the filter go) and records a commit.
    pub fn materialize_query(&mut self, target: &str, sql: &str, opts: &SqlOptions, author: &str) -> Result<SqlResult, String> {
        let res = execute(self, sql, opts)?;
        let si = match self.sheet_index(target) {
            Some(i) => i,
            None => self.add_sheet(target)?,
        };
        let sh = &mut self.sheets[si];
        sh.cells.clear();
        sh.ghosts.clear();
        sh.blobs.clear();
        sh.extras.retain(|(k, _)| !matches!(k.as_str(), "merges" | "filter" | "sql_binding"));
        sh.columns = res
            .columns
            .iter()
            .enumerate()
            .map(|(i, c)| ColumnSchema { name: c.name.clone(), ty: c.ty, unit: c.unit.clone(), ..ColumnSchema::new(i as u32) })
            .collect();
        for (r, row) in res.rows.iter().enumerate() {
            for (c, v) in row.iter().enumerate() {
                if !v.is_empty() {
                    sh.put_value(CellCoord::new(r as u64, c as u32), crate::value::input_text(v), v.clone());
                }
            }
        }
        self.dirty = true;
        let msg = format!("Materialized SQL query into sheet '{target}' ({} rows)", res.rows.len());
        self.history.record_commit("main", author, "sql_materialize", msg, Vec::new(), AuditMeta::default());
        self.recalc();
        Ok(res)
    }

    /// Materializes a query and binds it to the sheet so it can be refreshed later.
    pub fn bind_query(&mut self, target: &str, sql: &str, opts: &SqlOptions, author: &str) -> Result<SqlResult, String> {
        let res = self.materialize_query(target, sql, opts, author)?;
        if let Some(sh) = self.sheet_mut(target) {
            let mut b = crate::json::Json::obj();
            b.set("active", crate::json::Json::Bool(true));
            b.set("sql", crate::json::Json::str(sql));
            b.set("last_rows", crate::json::Json::Int(res.rows.len() as i64));
            sh.extras.push(("sql_binding".into(), b.dump()));
        }
        Ok(res)
    }

    /// The SQL bound to a sheet, if any.
    pub fn bound_query(&self, sheet: &str) -> Option<String> {
        let sh = self.sheet(sheet)?;
        let (_, raw) = sh.extras.iter().find(|(k, _)| k == "sql_binding")?;
        let j = crate::json::Json::parse(raw).ok()?;
        if j.get("active").and_then(crate::json::Json::as_bool) != Some(true) {
            return None;
        }
        j.str_of("sql").filter(|s| !s.is_empty()).map(str::to_string)
    }

    pub fn refresh_query(&mut self, sheet: &str, opts: &SqlOptions, author: &str) -> Result<SqlResult, String> {
        if self.sheet(sheet).is_none() {
            return Err(format!("Bound view sheet not found: {sheet}"));
        }
        let sql = self.bound_query(sheet).ok_or_else(|| format!("Sheet '{sheet}' is not dynamically bound to a SQL query"))?;
        self.bind_query(sheet, &sql, opts, author)
    }

    /// Refreshes every bound sheet; returns (refreshed, errors).
    pub fn refresh_all_queries(&mut self, opts: &SqlOptions, author: &str) -> (usize, Vec<String>) {
        let targets: Vec<String> = self.sheets.iter().map(|s| s.name.clone()).filter(|n| self.bound_query(n).is_some()).collect();
        let mut ok = 0;
        let mut errors = Vec::new();
        for t in targets {
            match self.refresh_query(&t, opts, author) {
                Ok(_) => ok += 1,
                Err(e) => errors.push(format!("{t}: {e}")),
            }
        }
        (ok, errors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wb() -> Workbook {
        let mut wb = Workbook::new();
        let names = ["Region", "Product", "Qty", "Price"];
        for (i, n) in names.iter().enumerate() {
            wb.sheet_mut("Sheet1").unwrap().column_mut(i as u32).name = n.to_string();
        }
        let rows = [("East", "A", "3", "1.10"), ("West", "B", "5", "2.25"), ("East", "B", "2", "2.25"), ("North", "A", "x", "")];
        for (r, (a, b, c, d)) in rows.iter().enumerate() {
            for (col, t) in [a, b, c, d].iter().enumerate() {
                if !t.is_empty() {
                    wb.set("Sheet1", CellCoord::new(r as u64, col as u32), t).unwrap();
                }
            }
        }
        wb.add_sheet("Regions").unwrap();
        wb.sheet_mut("Regions").unwrap().column_mut(0).name = "Region".into();
        wb.sheet_mut("Regions").unwrap().column_mut(1).name = "Manager".into();
        for (r, (a, b)) in [("East", "Kim"), ("West", "Lee")].iter().enumerate() {
            wb.set("Regions", CellCoord::new(r as u64, 0), a).unwrap();
            wb.set("Regions", CellCoord::new(r as u64, 1), b).unwrap();
        }
        wb.recalc();
        wb
    }

    fn cells(r: &SqlResult) -> Vec<Vec<String>> {
        r.rows.iter().map(|row| row.iter().map(Value::display).collect()).collect()
    }

    #[test]
    fn select_filter_order() {
        let wb = wb();
        let o = SqlOptions::default();
        let r = execute(&wb, "SELECT Region, Qty FROM Sheet1 WHERE Qty >= 3 ORDER BY Qty DESC", &o).unwrap();
        assert_eq!(cells(&r), vec![vec!["West", "5"], vec!["East", "3"]]);
        let r = execute(&wb, "select * from Sheet1 where Product like 'b' and not Region = 'West'", &o).unwrap();
        assert_eq!(cells(&r), vec![vec!["East", "B", "2", "2.25"]]);
        let r = execute(&wb, "SELECT Region FROM Sheet1 WHERE TRY_CAST(Qty AS NUMBER) IS NULL", &o).unwrap();
        assert_eq!(cells(&r), vec![vec!["North"]]);
        let r = execute(&wb, "SELECT Region FROM Sheet1 LIMIT 2 OFFSET 1", &o).unwrap();
        assert_eq!(cells(&r), vec![vec!["West"], vec!["East"]]);
    }

    #[test]
    fn aggregates_are_exact() {
        let wb = wb();
        let o = SqlOptions::default();
        let r = execute(&wb, "SELECT Region, SUM(Price) AS total, COUNT(*) FROM Sheet1 GROUP BY Region ORDER BY total DESC", &o).unwrap();
        assert_eq!(cells(&r), vec![vec!["East", "3.35", "2"], vec!["West", "2.25", "1"], vec!["North", "0", "1"]]);
        assert_eq!(r.columns[1].name, "total");
        let r = execute(&wb, "SELECT COUNT(Qty), MAX(Price), AVG(Qty) FROM Sheet1", &o).unwrap();
        assert_eq!(cells(&r), vec![vec!["4", "2.25", "3.333333333"]]);
        let r = execute(&wb, "SELECT s.Region, r.Manager, SUM(s.Qty) FROM Sheet1 s LEFT JOIN Regions r ON s.Region = r.Region GROUP BY s.Region", &o).unwrap();
        assert_eq!(cells(&r), vec![vec!["East", "Kim", "5"], vec!["North", "", "0"], vec!["West", "Lee", "5"]]);
    }

    #[test]
    fn korean_names_and_wider_syntax() {
        let mut wb = Workbook::new();
        let mut sheet = |name: &str, rows: &[&str]| {
            wb.add_sheet(name).unwrap();
            for (r, line) in rows.iter().enumerate() {
                for (c, t) in line.split('|').enumerate().filter(|(_, t)| !t.is_empty()) {
                    wb.set(name, CellCoord::new(r as u64, c as u32), t).unwrap();
                }
            }
        };
        // a header row above the data, columns still named A, B, ...
        sheet("매출", &["지역|단가 표|수량|날짜", "서울|10|3|2026-01-05", "부산|20|5|2026-02-10", "서울|30|2|2026-03-15", "대구||1|2026-03-20"]);
        wb.recalc();
        let o = SqlOptions::default();
        let q = |s: &str| execute(&wb, s, &o).map(|r| cells(&r).iter().map(|r| r.join(",")).collect::<Vec<_>>().join(";")).unwrap_or_else(|e| e);
        assert_eq!(q("SELECT 지역, 수량 FROM 매출 WHERE 수량 >= 3 ORDER BY 수량 DESC"), "부산,5;서울,3");
        assert_eq!(q("SELECT 매출.[단가 표] FROM 매출 WHERE `단가 표` BETWEEN 15 AND 40"), "20;30");
        assert_eq!(q("SELECT DISTINCT 지역 FROM 매출"), "서울;부산;대구");
        assert_eq!(q("SELECT COUNT(DISTINCT 지역) FROM 매출"), "3");
        assert_eq!(q("SELECT 수량 FROM 매출 WHERE 지역 IN ('서울', '대구')"), "3;2;1");
        assert_eq!(q("SELECT 수량 FROM 매출 WHERE 지역 NOT IN ('서울') AND 지역 NOT LIKE '대_'"), "5");
        assert_eq!(q("SELECT 지역 FROM 매출 WHERE 날짜 > '2026-02-28'"), "서울;대구");
        assert_eq!(q("SELECT MIN(날짜), MAX(날짜) FROM 매출"), "2026-01-05,2026-03-20");
        assert_eq!(q("SELECT 지역 FROM 매출 GROUP BY 지역 HAVING SUM(수량) >= 5 ORDER BY SUM(수량), 지역 DESC"), "서울;부산");
        assert_eq!(q("SELECT 지역, SUM(수량) AS 합 FROM 매출 GROUP BY 지역 HAVING 합 > 1 ORDER BY 2 DESC, 지역"), "부산,5;서울,5");
        assert_eq!(q("SELECT 수량 AS n FROM 매출 ORDER BY n LIMIT 2"), "1;2");
        assert_eq!(q("SELECT 없는열 FROM 매출"), "Unknown SQL column reference: 없는열");
        assert_eq!(q("SELECT 지역 FROM 매출 WHERE 지역 NOT 3"), "Expected LIKE, IN or BETWEEN after NOT");
        // letters still work and then the header is a row like any other
        assert_eq!(q("SELECT A FROM 매출 LIMIT 1"), "지역");
    }

    #[test]
    fn errors_and_policy() {
        let mut wb = wb();
        let o = SqlOptions::default();
        assert_eq!(execute(&wb, "DELETE FROM Sheet1", &o).unwrap_err(), "SQL query must start with SELECT");
        assert_eq!(execute(&wb, "SELECT Nope FROM Sheet1", &o).unwrap_err(), "Unknown SQL column reference: Nope");
        assert_eq!(execute(&wb, "SELECT * FROM Missing", &o).unwrap_err(), "Sheet not found: Missing");
        let deep = format!("SELECT Qty FROM Sheet1 WHERE {}Qty = 1{}", "(".repeat(70), ")".repeat(70));
        assert!(execute(&wb, &deep, &o).unwrap_err().contains("nesting"));
        let denied = SqlOptions { allowed_sheets: vec!["Regions".into()], ..Default::default() };
        assert_eq!(execute(&wb, "SELECT * FROM Sheet1", &denied).unwrap_err(), "Access denied to sheet: Sheet1");
        wb.sheet_mut("Sheet1").unwrap().column_mut(3).encrypted = true;
        assert!(execute(&wb, "SELECT Region FROM Sheet1 WHERE Price > 1", &o).unwrap_err().contains("encrypted column: Price"));
        let masked = SqlOptions { mask_encrypted: true, ..Default::default() };
        let r = execute(&wb, "SELECT Price FROM Sheet1", &masked).unwrap();
        assert_eq!(r.rows[0][0].display(), REDACTED);
        assert_eq!(r.rows[3][0], Value::Empty);

        // a formula over the column says as much as the column
        wb.set_a1("Sheet1", "F1", "=D1").unwrap();
        wb.recalc();
        let shown = wb.value_a1("Sheet1", "F1").display();
        assert_eq!(execute(&wb, "SELECT F FROM Sheet1", &o).unwrap().rows[0][0].display(), shown);
        assert_eq!(execute(&wb, "SELECT F FROM Sheet1", &masked).unwrap().rows[0][0].display(), REDACTED);
        for q in ["SELECT SUM(F) FROM Sheet1", "SELECT Region FROM Sheet1 WHERE F > 1"] {
            assert!(execute(&wb, q, &masked).unwrap_err().contains("encrypted"), "{q}");
        }
    }

    #[test]
    fn bound_views_refresh() {
        let mut wb = wb();
        let o = SqlOptions::default();
        wb.bind_query("East", "SELECT Product, Qty FROM Sheet1 WHERE Region = 'East'", &o, "alice").unwrap();
        assert_eq!(wb.value_a1("East", "B2").display(), "2");
        wb.set("Sheet1", CellCoord::new(4, 0), "East").unwrap();
        wb.set("Sheet1", CellCoord::new(4, 2), "9").unwrap();
        wb.recalc();
        let (n, errs) = wb.refresh_all_queries(&o, "alice");
        assert_eq!((n, errs.len()), (1, 0));
        assert_eq!(wb.value_a1("East", "B3").display(), "9");
        assert_eq!(wb.sheet("East").unwrap().column(1).unwrap().name, "Qty");
        assert!(wb.history.commits().last().unwrap().message.starts_with("Materialized SQL query into sheet 'East'"));
    }
}
