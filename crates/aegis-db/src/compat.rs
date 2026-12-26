//! Access SQL written for SQLite: `TOP n`, `#date#` literals, `&`, `LIKE 'a*'`, Access function
//! names that clash with SQL keywords, `PARAMETERS` clauses and `TRANSFORM ... PIVOT`.

use aegis_core::IsoDate;
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Word,
    /// `'...'`
    Str,
    /// `"..."`, `[...]` or backticks
    Quoted,
    Number,
    /// `#2024-01-31#`
    Date,
    Punct,
    /// white space and comments
    Space,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub kind: Kind,
    pub text: String,
}

impl Token {
    fn new(kind: Kind, text: impl Into<String>) -> Token {
        Token { kind, text: text.into() }
    }

    pub fn is_word(&self, word: &str) -> bool {
        self.kind == Kind::Word && self.text.eq_ignore_ascii_case(word)
    }

    fn is(&self, punct: &str) -> bool {
        self.kind == Kind::Punct && self.text == punct
    }

    /// The identifier a word or quoted token names.
    pub fn name(&self) -> Option<String> {
        match self.kind {
            Kind::Word => Some(self.text.clone()),
            Kind::Quoted => {
                let inner = &self.text[1..self.text.len() - 1];
                Some(match self.text.chars().next() {
                    Some('"') => inner.replace("\"\"", "\""),
                    Some('`') => inner.replace("``", "`"),
                    _ => inner.to_string(),
                })
            }
            _ => None,
        }
    }
}

/// The closing bracket of a query written as `[SELECT ...].` at `open`. Names in brackets inside it
/// nest, and a `]` in quoted text does not count.
fn derived_table(chars: &[char], open: usize) -> Option<usize> {
    if chars.get(open) != Some(&'[') {
        return None;
    }
    let first: String = chars[open + 1..].iter().skip_while(|c| c.is_whitespace() || **c == '(').take_while(|c| c.is_ascii_alphabetic()).take(10).collect();
    if !["select", "transform", "parameters"].iter().any(|w| first.eq_ignore_ascii_case(w)) {
        return None;
    }
    let mut depth = 0;
    let mut quote = None;
    for (i, &c) in chars.iter().enumerate().skip(open) {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '[') => depth += 1,
            (None, ']') => {
                depth -= 1;
                if depth == 0 {
                    return (chars.get(i + 1) == Some(&'.')).then_some(i);
                }
            }
            _ => {}
        }
    }
    None
}

pub fn tokenize(sql: &str) -> Result<Vec<Token>, String> {
    if sql.len() > 100_000 {
        return Err("the SQL text is too long".into());
    }
    let chars: Vec<char> = sql.chars().collect();
    let at = |i: usize| chars.get(i).copied().unwrap_or('\0');
    let mut out = Vec::new();
    let mut i = 0;
    let take = |from: usize, to: usize| chars[from..to.min(chars.len())].iter().collect::<String>();
    while i < chars.len() {
        let c = at(i);
        let start = i;
        let kind = if c.is_whitespace() {
            while at(i).is_whitespace() {
                i += 1;
            }
            Kind::Space
        } else if c == '-' && at(i + 1) == '-' {
            while i < chars.len() && at(i) != '\n' {
                i += 1;
            }
            Kind::Space
        } else if c == '/' && at(i + 1) == '*' {
            i += 2;
            while i < chars.len() && !(at(i) == '*' && at(i + 1) == '/') {
                i += 1;
            }
            i += 2;
            Kind::Space
        } else if let Some(end) = derived_table(&chars, i) {
            // the way Access stores a query in FROM: `[SELECT ...]. AS x`
            out.push(Token::new(Kind::Punct, "("));
            out.extend(tokenize(&take(i + 1, end))?);
            out.push(Token::new(Kind::Punct, ")"));
            i = end + 2;
            continue;
        } else if matches!(c, '\'' | '"' | '`' | '[') {
            let close = if c == '[' { ']' } else { c };
            i += 1;
            loop {
                if i >= chars.len() {
                    return Err(format!("unterminated {c} in the SQL"));
                }
                if at(i) == close {
                    if close != ']' && at(i + 1) == close {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            if c == '\'' {
                Kind::Str
            } else {
                Kind::Quoted
            }
        } else if c == '#' {
            i += 1;
            while i < chars.len() && at(i) != '#' && at(i) != '\n' {
                i += 1;
            }
            if at(i) != '#' {
                return Err("unterminated #date# in the SQL".into());
            }
            i += 1;
            Kind::Date
        } else if c.is_ascii_digit() || (c == '.' && at(i + 1).is_ascii_digit()) {
            while at(i).is_ascii_alphanumeric() || at(i) == '.' || (matches!(at(i), '+' | '-') && matches!(at(i - 1), 'e' | 'E')) {
                i += 1;
            }
            Kind::Number
        } else if c.is_alphabetic() || c == '_' {
            while at(i).is_alphanumeric() || at(i) == '_' {
                i += 1;
            }
            Kind::Word
        } else {
            let two = take(i, i + 2);
            i += if matches!(two.as_str(), "<>" | "<=" | ">=" | "!=" | "==" | "||") { 2 } else { 1 };
            Kind::Punct
        };
        out.push(Token::new(kind, take(start, i)));
    }
    Ok(out)
}

pub fn join(tokens: &[Token]) -> String {
    tokens.iter().map(|t| t.text.as_str()).collect()
}

fn next_solid(tokens: &[Token], from: usize) -> Option<usize> {
    (from..tokens.len()).find(|&i| tokens[i].kind != Kind::Space)
}

/// Index of the `)` closing the `(` at `open`.
fn matching(tokens: &[Token], open: usize) -> Option<usize> {
    let mut depth = 0;
    for (i, t) in tokens.iter().enumerate().skip(open) {
        if t.is("(") {
            depth += 1;
        } else if t.is(")") {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

/// Seconds of a time of day: `13:45`, `13:45:10`, `1:45 PM`.
pub(crate) fn clock(text: &str) -> Option<i64> {
    let up = text.trim().to_ascii_uppercase();
    let (t, half) = match (up.strip_suffix("AM"), up.strip_suffix("PM")) {
        (Some(t), _) => (t.trim_end(), Some(0)),
        (_, Some(t)) => (t.trim_end(), Some(12)),
        _ => (up.as_str(), None),
    };
    let parts: Vec<i64> = t.split(':').map(|p| p.trim().parse().ok().filter(|n| (0..60).contains(n))).collect::<Option<_>>()?;
    let (h, m, s) = match parts.as_slice() {
        [h, m] => (*h, *m, 0),
        [h, m, s] => (*h, *m, *s),
        _ => return None,
    };
    let h = match half {
        Some(add) if (1..=12).contains(&h) => h % 12 + add,
        None if h < 24 => h,
        _ => return None,
    };
    Some(h * 3600 + m * 60 + s)
}

/// Access keeps a time without a date on the day its dates are counted from.
pub(crate) fn time_only(secs: i64) -> IsoDate {
    IsoDate::from_days_secs(IsoDate::ymd(1899, 12, 30).to_days(), secs)
}

/// `#1/31/2024#`, `#2024-01-31 13:00#` or `#13:45:10#` as an ISO string literal.
fn date_literal(text: &str) -> Result<String, String> {
    let inner = text.trim_matches('#').trim();
    let bad = || format!("{text} is not a date (use #yyyy-mm-dd#, #mm/dd/yyyy# or #hh:mm:ss#)");
    if inner.contains(':') && !inner.contains(['/', '-']) {
        return clock(inner).map(|secs| format!("'{}'", time_only(secs))).ok_or_else(bad);
    }
    let (date, time) = inner.split_once(' ').unwrap_or((inner, ""));
    let parts: Vec<u32> = date.split(['/', '-']).map(|p| p.parse().map_err(|_| bad())).collect::<Result<_, _>>()?;
    let [a, b, c] = parts.as_slice() else { return Err(bad()) };
    let (y, m, d) = match (*a, *b, *c) {
        (a, b, c) if a > 31 => (a, b, c),
        // the day first where there is no such month
        (a, b, c) if a > 12 && b <= 12 => (c, b, a),
        (a, b, c) => (c, a, b),
    };
    // years of two digits, as Access reads them
    let y = match y {
        0..=29 => y + 2000,
        30..=99 => y + 1900,
        _ => y,
    };
    let real = |y, m, d| {
        let day = IsoDate::ymd(y, m, d);
        IsoDate::from_days(day.to_days()) == day
    };
    if !(100..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) || !real(y as i32, m as u8, d as u8) {
        return Err(bad());
    }
    let secs = if time.trim().is_empty() { 0 } else { clock(time).ok_or_else(bad)? };
    // written as the cells of a table are, so that equal times are equal texts
    let day = IsoDate::ymd(y as i32, m as u8, d as u8);
    Ok(if secs == 0 { format!("'{y:04}-{m:02}-{d:02}'") } else { format!("'{}'", IsoDate::from_days_secs(day.to_days(), secs)) })
}

/// In Access double quotes hold text. They hold a name only where nothing but a name can stand:
/// tables, aliases, `t."c"`, the list of `INSERT INTO t (...)`, `SET "c" =`, and whole items of
/// `ORDER BY` and `GROUP BY`.
fn double_quoted_text(tokens: &mut [Token]) {
    const NAMES: &str = "names";
    let mut clause = String::new();
    let mut outer: Vec<String> = Vec::new();
    for i in 0..tokens.len() {
        let t = &tokens[i];
        if t.is("(") {
            let inside = if clause == "into" { NAMES.to_string() } else { String::new() };
            outer.push(std::mem::replace(&mut clause, inside));
        } else if t.is(")") {
            clause = outer.pop().unwrap_or_default();
        } else if t.kind == Kind::Word {
            let word = t.text.to_ascii_lowercase();
            match word.as_str() {
                "from" | "join" | "update" => clause = NAMES.into(),
                "select" | "where" | "on" | "by" | "having" | "set" | "into" | "values" | "limit" | "union" => clause = word,
                _ => {}
            }
        } else if t.kind == Kind::Quoted && t.text.starts_with('"') {
            let previous = previous_solid(tokens, i).map(|p| &tokens[p]);
            let next = next_solid(tokens, i + 1).map(|n| &tokens[n]);
            let first = previous.is_none_or(|p| p.is(",") || p.is_word(&clause));
            let last = next.is_none_or(|n| n.is(",") || n.is(")") || n.is(";") || is_keyword(n) || n.text.starts_with(" LIMIT "));
            let name = previous.is_some_and(|p| p.is(".") || p.is_word("as") || p.is_word("into") || ends_operand(p))
                || next.is_some_and(|n| n.is("."))
                || clause == NAMES
                || (clause == "by" && first && last)
                || (clause == "set" && first && next.is_some_and(|n| n.is("=")));
            if !name {
                let text = t.name().unwrap_or_default().replace('\'', "''");
                tokens[i] = Token::new(Kind::Str, format!("'{text}'"));
            }
        }
    }
}

fn is_comparison(t: &Token) -> bool {
    t.kind == Kind::Punct && matches!(t.text.as_str(), "=" | "==" | "<" | ">" | "<=" | ">=" | "<>" | "!=")
}

/// `x > ALL (SELECT ...)` and `x = ANY (SELECT ...)`, which SQLite does not have.
fn rewrite_quantified(tokens: &mut Vec<Token>) -> Result<(), String> {
    let mut i = 0;
    while i < tokens.len() {
        let all = tokens[i].is_word("all");
        let found = (all || tokens[i].is_word("any") || tokens[i].is_word("some"))
            .then(|| {
                let op = previous_solid(tokens, i).filter(|&p| is_comparison(&tokens[p]))?;
                let open = next_solid(tokens, i + 1).filter(|&k| tokens[k].is("("))?;
                next_solid(tokens, open + 1).filter(|&k| tokens[k].is_word("select"))?;
                let mut start = operand_start(tokens, op)?;
                while let Some(p) = previous_solid(tokens, start).filter(|&p| strength(&tokens[p]).is_some() || tokens[p].is("&")) {
                    match operand_start(tokens, p) {
                        Some(s) => start = s,
                        None => {
                            // a sign
                            start = p;
                            break;
                        }
                    }
                }
                Some((start, op, open, matching(tokens, open)?))
            })
            .flatten();
        let Some((start, op, open, close)) = found else {
            i += 1;
            continue;
        };
        if tokens.len() > 50_000 {
            return Err("the query is too long".into());
        }
        let (left, sign, query) = (join(&tokens[start..op]), &tokens[op].text, join(&tokens[open + 1..close]));
        let (how, wanted) = if all { ("NOT EXISTS", "IS NOT 1") } else { ("EXISTS", "IS 1") };
        let new = format!("({how} (WITH aegis_q(aegis_c) AS ({query}) SELECT 1 FROM aegis_q WHERE (({left}) {sign} aegis_c) {wanted}))");
        tokens.splice(start..=close, tokenize(&new)?);
        i = start;
    }
    Ok(())
}

/// Does the expression give Yes or No: a comparison or a logical operator outside parentheses?
fn is_condition(tokens: &[Token]) -> bool {
    let first = next_solid(tokens, 0).map(|i| &tokens[i]);
    if first.is_none_or(|t| ["select", "with", "values"].iter().any(|w| t.is_word(w))) {
        return false;
    }
    let mut depth = 0i32;
    tokens.iter().any(|t| {
        if t.is("(") || t.is_word("case") {
            depth += 1;
        } else if t.is(")") || t.is_word("end") {
            depth -= 1;
        }
        depth == 0 && (is_comparison(t) || ["and", "or", "not", "like", "alike", "is", "in", "between"].iter().any(|w| t.is_word(w)))
    })
}

/// Yes is -1 in Access and 1 in SQLite: conditions used as values (selected, sorted, added up or
/// compared) are turned round. Conditions that only filter stay as they are.
fn yes_is_minus_one(tokens: &mut Vec<Token>) {
    let mut wraps: Vec<(usize, usize)> = Vec::new();
    let value_operator = |t: &Token| is_comparison(t) || strength(t).is_some() || t.is("&");
    for i in 0..tokens.len() {
        let t = &tokens[i];
        if t.is("(") {
            let Some(close) = matching(tokens, i) else { continue };
            let previous = previous_solid(tokens, i);
            let aggregate = previous.is_some_and(|p| ["sum", "avg", "min", "max", "first", "last"].iter().any(|w| tokens[p].is_word(w)));
            if aggregate && is_condition(&tokens[i + 1..close]) {
                wraps.push((i + 1, close - 1));
            } else if (previous.is_some_and(|p| value_operator(&tokens[p])) || next_solid(tokens, close + 1).is_some_and(|n| value_operator(&tokens[n])))
                && previous.is_none_or(|p| tokens[p].kind == Kind::Punct || is_keyword(&tokens[p]))
                && is_condition(&tokens[i + 1..close])
            {
                wraps.push((i, close));
            }
            continue;
        }
        // the items of SELECT and BY
        let by = t.is_word("by");
        if !(by || t.is_word("select")) {
            continue;
        }
        // first token of the item, or none between its end and the next comma
        let mut item = Some(i + 1);
        let mut depth = 0i32;
        for k in i + 1..=tokens.len() {
            let t = tokens.get(k);
            let ends = t.is_none_or(|t| {
                let inner = depth;
                if t.is("(") {
                    depth += 1;
                } else if t.is(")") {
                    depth -= 1;
                }
                let word = ["from", "where", "group", "having", "order", "limit", "union", "into", "pivot", "as", "asc", "desc"].iter().any(|w| t.is_word(w));
                depth < 0 || (inner == 0 && (word || t.is(",") || t.is(";") || t.text.starts_with(" LIMIT ")))
            });
            if !ends {
                if t.is_some_and(|t| t.is_word("distinct") || t.is_word("all")) && depth == 0 {
                    item = Some(k + 1);
                }
                continue;
            }
            if let (Some(first), Some(mut last)) = (item.and_then(|s| next_solid(tokens, s)), previous_solid(tokens, k)) {
                // an alias without AS
                let named = !by && matches!(tokens[last].kind, Kind::Word | Kind::Quoted) && !is_keyword(&tokens[last]);
                if let Some(p) = previous_solid(tokens, last).filter(|&p| named && !tokens[p].is(".") && ends_operand(&tokens[p])) {
                    last = p;
                }
                let grouped = tokens[first].is("(") && matching(tokens, first) == Some(last);
                if first < last && is_condition(if grouped { &tokens[first + 1..last] } else { &tokens[first..=last] }) {
                    wraps.push((first, last));
                }
            }
            item = t.is_some_and(|t| t.is(",")).then_some(k + 1);
            if item.is_none() && !t.is_some_and(|t| ["as", "asc", "desc"].iter().any(|w| t.is_word(w))) {
                break;
            }
        }
    }
    wraps.sort_unstable();
    wraps.dedup();
    let mut opens = vec![0usize; tokens.len() + 1];
    let mut closes = vec![0usize; tokens.len() + 1];
    for (a, b) in wraps {
        opens[a] += 1;
        closes[b] += 1;
    }
    if opens.iter().all(|n| *n == 0) {
        return;
    }
    let old = std::mem::take(tokens);
    for (i, t) in old.into_iter().enumerate() {
        for _ in 0..opens[i] {
            tokens.extend([Token::new(Kind::Word, "access_yes"), Token::new(Kind::Punct, "(")]);
        }
        tokens.push(t);
        for _ in 0..closes[i] {
            tokens.push(Token::new(Kind::Punct, ")"));
        }
    }
}

/// `True` as a value.
fn rewrite_true(tokens: &mut [Token]) {
    for i in 0..tokens.len() {
        if tokens[i].is_word("true") {
            let previous = previous_solid(tokens, i).map(|p| &tokens[p]);
            let next = next_solid(tokens, i + 1).map(|n| &tokens[n]);
            if !previous.is_some_and(|p| p.is(".") || p.is_word("is") || p.is_word("not") || p.is_word("as")) && !next.is_some_and(|n| n.is(".") || n.is("(")) {
                tokens[i] = Token::new(Kind::Punct, "(-1)");
            }
        }
    }
}

/// The functions that look something up in a table or query named by a text.
pub(crate) const DOMAIN_FUNCTIONS: &[(&str, &str)] = &[
    ("dlookup", ""),
    ("dcount", "count"),
    ("dsum", "sum"),
    ("davg", "avg"),
    ("dmin", "min"),
    ("dmax", "max"),
    ("dfirst", "first"),
    ("dlast", "last"),
    ("dstdev", "stdev"),
    ("dstdevp", "stdevp"),
    ("dvar", "var"),
    ("dvarp", "varp"),
];

/// The texts inside the calls of `DLookup`, `DCount`...: they name tables and columns.
fn domain_texts(tokens: &[Token]) -> Vec<String> {
    let mut out = Vec::new();
    for i in 0..tokens.len() {
        if DOMAIN_FUNCTIONS.iter().any(|(n, _)| tokens[i].is_word(n)) {
            let Some(open) = next_solid(tokens, i + 1).filter(|&k| tokens[k].is("(")) else { continue };
            let close = matching(tokens, open).unwrap_or(tokens.len());
            out.extend(tokens[open..close].iter().filter_map(|t| match t.kind {
                Kind::Str => Some(t.text[1..t.text.len() - 1].replace("''", "'")),
                Kind::Quoted if t.text.starts_with('"') => t.name(),
                _ => None,
            }));
        }
    }
    out
}

/// True when the statement calls `DLookup`, `DCount`...
pub fn uses_domains(sql: &str) -> Result<bool, String> {
    let tokens = tokenize(sql)?;
    Ok((0..tokens.len()).any(|i| DOMAIN_FUNCTIONS.iter().any(|(n, _)| tokens[i].is_word(n)) && next_solid(&tokens, i + 1).is_some_and(|k| tokens[k].is("("))))
}

/// Double-quoted names written with backticks, for SQL that comes from SQLite.
pub fn from_sqlite(sql: &str) -> String {
    let Ok(mut tokens) = tokenize(sql) else { return sql.to_string() };
    for t in tokens.iter_mut().filter(|t| t.kind == Kind::Quoted && t.text.starts_with('"')) {
        t.text = format!("`{}`", t.name().unwrap_or_default().replace('`', "``"));
    }
    join(&tokens)
}

/// Access functions whose names SQLite reserves or defines differently.
fn function_name(name: &str) -> Option<&'static str> {
    Some(match name.to_ascii_lowercase().as_str() {
        "left" => "access_left",
        "right" => "access_right",
        "isnull" => "is_null",
        "len" => "access_len",
        "hex" => "access_hex",
        "replace" => "access_replace",
        "round" => "access_round",
        "ucase" => "access_ucase",
        "lcase" => "access_lcase",
        "mid" => "substr",
        "format" => "access_format",
        "int" => "access_int",
        "instr" => "access_instr",
        "string" => "access_string",
        "mod" => "access_mod",
        _ => return None,
    })
}

#[derive(Debug)]
pub struct Translated {
    pub sql: String,
    /// names declared by a `PARAMETERS` clause, bound as `:name`
    pub parameters: Vec<String>,
    headings: Vec<Heading>,
}

/// What the column of an item of SELECT is called.
#[derive(Clone, Debug, PartialEq)]
enum Heading {
    /// `*`: as many columns as there are
    Star,
    /// a column or an alias, which SQLite names itself
    Named,
    /// an expression, as it was written
    Text(String),
}

impl Translated {
    /// Expressions without an alias are headed by what the query says, not by its translation.
    pub fn name_columns(&self, columns: &mut [String]) {
        let is_star = |h: &Heading| *h == Heading::Star;
        let first = self.headings.iter().position(is_star).unwrap_or(self.headings.len());
        let after = self.headings.iter().rposition(is_star).map_or(self.headings.len(), |i| i + 1);
        let back = self.headings.len() - after;
        if first + back > columns.len() || (first == self.headings.len() && first != columns.len()) {
            return;
        }
        let shift = columns.len() - back;
        let pairs = (0..first).map(|i| (i, i)).chain((0..back).map(|i| (shift + i, after + i)));
        for (column, item) in pairs {
            if let Heading::Text(text) = &self.headings[item] {
                columns[column].clone_from(text);
            }
        }
    }
}

/// The names an expression may use.
#[derive(Clone, Debug, Default)]
pub struct Names {
    /// lower-case names of the columns of the tables
    pub columns: HashSet<String>,
    /// a column holds decimals with more digits than a number has; they compare in their own way
    pub decimals: bool,
}

/// An item of a SELECT list: the tokens of its expression and its alias.
struct Item {
    start: usize,
    end: usize,
    alias: Option<usize>,
}

fn select_items(tokens: &[Token], select: usize) -> Vec<Item> {
    let mut out = Vec::new();
    let Some(mut at) = next_solid(tokens, select + 1) else { return out };
    while ["distinct", "distinctrow", "all", "top"].iter().any(|w| tokens[at].is_word(w)) {
        let top = tokens[at].is_word("top");
        let Some(mut next) = next_solid(tokens, at + 1) else { return out };
        while top && (tokens[next].kind == Kind::Number || tokens[next].is_word("percent")) {
            let Some(k) = next_solid(tokens, next + 1) else { return out };
            next = k;
        }
        at = next;
    }
    let mut depth = 0i32;
    let mut start = at;
    for k in at..=tokens.len() {
        let t = tokens.get(k);
        let inner = depth;
        if let Some(t) = t {
            depth += i32::from(t.is("(")) - i32::from(t.is(")"));
        }
        let word = |t: &Token| ["from", "into", "where", "group", "order", "limit", "union", "except", "intersect"].iter().any(|w| t.is_word(w));
        let last = t.is_none_or(|t| depth < 0 || (inner == 0 && (t.is(";") || t.text.starts_with(" LIMIT ") || word(t))));
        if !last && !(inner == 0 && t.is_some_and(|t| t.is(","))) {
            continue;
        }
        if let (Some(first), Some(end)) = (next_solid(tokens, start).filter(|&f| f < k), previous_solid(tokens, k)) {
            let is_name = matches!(tokens[end].kind, Kind::Word | Kind::Quoted) && !tokens[end].is_word("end") && !is_keyword(&tokens[end]);
            let before = previous_solid(tokens, end).filter(|&p| is_name && p >= first);
            out.push(match before {
                Some(p) if tokens[p].is_word("as") => Item { start: first, end: p, alias: Some(end) },
                Some(p) if ends_operand(&tokens[p]) => Item { start: first, end, alias: Some(end) },
                _ => Item { start: first, end: end + 1, alias: None },
            });
        }
        if last {
            break;
        }
        start = k + 1;
    }
    out
}

fn headings(tokens: &[Token]) -> Vec<Heading> {
    let mut depth = 0i32;
    let select = tokens.iter().position(|t| {
        depth += i32::from(t.is("(")) - i32::from(t.is(")"));
        depth == 0 && t.is_word("select")
    });
    let Some(select) = select else { return Vec::new() };
    let of = |item: Item| {
        let solid: Vec<&Token> = tokens[item.start..item.end].iter().filter(|t| t.kind != Kind::Space).collect();
        match solid.last() {
            Some(t) if t.is("*") => Heading::Star,
            _ if item.alias.is_some() || solid.iter().all(|t| t.is(".") || matches!(t.kind, Kind::Word | Kind::Quoted)) => Heading::Named,
            _ => Heading::Text(join(&tokens[item.start..item.end]).trim().to_string()),
        }
    };
    select_items(tokens, select).into_iter().map(of).collect()
}

/// `SELECT a * 2 AS x, x + 1 AS y`: Access lets an item use the alias of an earlier one.
fn rewrite_aliases(tokens: &mut Vec<Token>, names: &Names) -> Result<(), String> {
    let mut select = 0;
    while select < tokens.len() {
        if !tokens[select].is_word("select") {
            select += 1;
            continue;
        }
        let mut known: Vec<(String, Vec<Token>)> = Vec::new();
        for n in 0.. {
            let Some(item) = select_items(tokens, select).into_iter().nth(n) else { break };
            let mut end = item.end;
            let mut nested = false;
            let mut k = item.start;
            while k < end && !known.is_empty() {
                nested |= tokens[k].is_word("select");
                let used = tokens[k].name().map(|n| n.to_lowercase()).and_then(|n| known.iter().find(|x| x.0 == n)).filter(|_| {
                    let part = |t: Option<usize>, marks: &[&str]| t.is_some_and(|i| marks.iter().any(|m| tokens[i].is(m)));
                    !nested && !part(previous_solid(tokens, k), &["."]) && !part(next_solid(tokens, k + 1), &[".", "("])
                });
                let Some((_, expression)) = used else {
                    k += 1;
                    continue;
                };
                let mut new = vec![Token::new(Kind::Punct, "(")];
                new.extend(expression.iter().cloned());
                new.push(Token::new(Kind::Punct, ")"));
                let added = new.len();
                tokens.splice(k..=k, new);
                (k, end) = (k + added, end + added - 1);
                if tokens.len() > 50_000 {
                    return Err("the query is too long".into());
                }
            }
            let Some(item) = select_items(tokens, select).into_iter().nth(n) else { break };
            if let Some(alias) = item.alias.and_then(|a| tokens[a].name()).map(|a| a.to_lowercase()).filter(|a| !names.columns.contains(a)) {
                known.push((alias, tokens[item.start..item.end].to_vec()));
            }
        }
        select += 1;
    }
    Ok(())
}

/// `PARAMETERS [from] DateTime, n Long;` declares names used later in the query.
fn parameters(tokens: &mut Vec<Token>) -> Result<Vec<String>, String> {
    let Some(first) = next_solid(tokens, 0) else { return Ok(Vec::new()) };
    if !tokens[first].is_word("parameters") {
        return Ok(Vec::new());
    }
    let end = (first..tokens.len()).find(|&i| tokens[i].is(";")).ok_or("PARAMETERS needs a ; before the query")?;
    let mut names = Vec::new();
    let mut expect_name = true;
    for t in &tokens[first + 1..end] {
        if t.is(",") {
            expect_name = true;
        } else if expect_name && t.kind != Kind::Space {
            names.push(t.name().ok_or("bad PARAMETERS clause")?);
            expect_name = false;
        }
    }
    tokens.drain(..=end);
    let safe = |n: &str| n.chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect::<String>();
    for t in tokens.iter_mut() {
        if let Some(name) = t.name() {
            if names.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
                *t = Token::new(Kind::Punct, format!(":{}", safe(&name)));
            }
        }
    }
    Ok(names.iter().map(|n| safe(n)).collect())
}

/// The statement with its `PARAMETERS` clause turned into `:name` references.
pub fn translate_parameters(sql: &str) -> Result<String, String> {
    let mut tokens = tokenize(sql)?;
    parameters(&mut tokens)?;
    Ok(join(&tokens))
}

/// SQL with a call of `function` for each `:name`.
pub fn parameters_as_calls(sql: &str, function: &str) -> Result<String, String> {
    let mut tokens = tokenize(sql)?;
    for i in (1..tokens.len()).rev() {
        if tokens[i - 1].is(":") && tokens[i].kind == Kind::Word {
            let call = Token::new(Kind::Punct, format!("{function}('{}')", tokens[i].text));
            tokens.splice(i - 1..=i, [call]);
        }
    }
    Ok(join(&tokens))
}

/// Adds the lower-case names compared with `=` to `out`; returns how many SELECTs there are.
pub fn compared_columns(sql: &str, out: &mut std::collections::HashSet<String>) -> Result<usize, String> {
    let tokens: Vec<Token> = tokenize(sql)?.into_iter().filter(|t| t.kind != Kind::Space).collect();
    for i in (0..tokens.len()).filter(|&i| tokens[i].is("=")) {
        let before = i.checked_sub(1).and_then(|k| tokens[k].name());
        // `= t.name`, `= t!name` or `= name`
        let qualified = tokens.get(i + 2).is_some_and(|t| t.is(".") || t.is("!"));
        let after = tokens.get(if qualified { i + 3 } else { i + 1 }).and_then(Token::name);
        out.extend(before.into_iter().chain(after).map(|n| n.to_lowercase()));
    }
    Ok(tokens.iter().filter(|t| t.is_word("select")).count())
}

// ---- Access operators -----------------------------------------------------------------------------

/// Words that cannot be an operand of an arithmetic operator.
fn is_keyword(t: &Token) -> bool {
    const WORDS: &str =
        " select distinct distinctrow all as from where on by having limit offset and or not is in like alike glob between when then else union order \
        group asc desc collate returning except intersect set values into insert update delete join inner left right full outer cross natural using with \
        recursive exists partition rows range filter over top ";
    t.kind == Kind::Word && WORDS.contains(&format!(" {} ", t.text.to_ascii_lowercase()))
}

fn previous_solid(tokens: &[Token], before: usize) -> Option<usize> {
    (0..before).rev().find(|&i| tokens[i].kind != Kind::Space)
}

fn is_parameter(t: &Token) -> bool {
    t.kind == Kind::Punct && t.text.len() > 1 && t.text.starts_with(':')
}

fn starts_operand(tokens: &[Token], i: usize) -> bool {
    let t = &tokens[i];
    let call = t.kind == Kind::Word && tokens.get(i + 1).is_some_and(|n| n.is("(")) && !["and", "or", "not", "in", "exists"].iter().any(|w| t.is_word(w));
    match t.kind {
        Kind::Punct => t.is("(") || is_parameter(t) || matches!(t.text.as_str(), ":" | "@" | "$" | "?"),
        Kind::Space => false,
        _ => call || !is_keyword(t),
    }
}

fn ends_operand(t: &Token) -> bool {
    match t.kind {
        Kind::Punct => t.is(")") || is_parameter(t) || t.is("?"),
        Kind::Space => false,
        _ => !is_keyword(t),
    }
}

/// Last token of the operand that starts at or after `from`: a sign, a name with its call, a
/// literal, a parenthesis or a CASE.
fn operand_end(tokens: &[Token], from: usize) -> Option<usize> {
    let mut i = next_solid(tokens, from)?;
    while tokens[i].is("-") || tokens[i].is("+") {
        i = next_solid(tokens, i + 1)?;
    }
    if !starts_operand(tokens, i) {
        return None;
    }
    if tokens[i].is_word("case") {
        let mut depth = 0;
        return (i..tokens.len()).find(|&k| {
            depth += i32::from(tokens[k].is_word("case")) - i32::from(tokens[k].is_word("end"));
            depth == 0
        });
    }
    if matches!(tokens[i].text.as_str(), ":" | "@" | "$") {
        i += 1;
    }
    let mut end = if tokens.get(i)?.is("(") { matching(tokens, i)? } else { i };
    while let Some(k) = next_solid(tokens, end + 1) {
        if tokens[k].is("(") && tokens[end].kind == Kind::Word {
            end = matching(tokens, k)?;
        } else if tokens[k].is(".") {
            end = next_solid(tokens, k + 1)?;
        } else if (tokens[k].is_word("over") || tokens[k].is_word("filter")) && tokens[end].is(")") {
            let open = next_solid(tokens, k + 1)?;
            end = if tokens[open].is("(") { matching(tokens, open)? } else { open };
        } else {
            break;
        }
    }
    Some(end)
}

/// First token of the operand whose last token is before `before` (without its sign).
fn operand_start(tokens: &[Token], before: usize) -> Option<usize> {
    let end = previous_solid(tokens, before)?;
    if !ends_operand(&tokens[end]) {
        return None;
    }
    if tokens[end].is_word("end") {
        let mut depth = 0;
        return (0..=end).rev().find(|&k| {
            depth += i32::from(tokens[k].is_word("end")) - i32::from(tokens[k].is_word("case"));
            depth == 0
        });
    }
    let mut start = end;
    if tokens[end].is(")") {
        let mut depth = 0;
        start = (0..=end).rev().find(|&k| {
            depth += i32::from(tokens[k].is(")")) - i32::from(tokens[k].is("("));
            depth == 0
        })?;
        if let Some(p) = previous_solid(tokens, start) {
            if tokens[p].is_word("over") || tokens[p].is_word("filter") {
                return operand_start(tokens, p);
            }
            if tokens[p].kind == Kind::Word && starts_operand(tokens, p) {
                start = p;
            }
        }
    } else if let Some(p) = previous_solid(tokens, end).filter(|&p| tokens[p].is_word("over")) {
        return operand_start(tokens, p);
    }
    while let Some(p) = previous_solid(tokens, start) {
        if tokens[p].is(".") {
            start = previous_solid(tokens, p)?;
        } else if p + 1 == start && matches!(tokens[p].text.as_str(), ":" | "@" | "$") {
            start = p;
        } else {
            break;
        }
    }
    Some(start)
}

/// Binding strength of the arithmetic operators of Access, strongest last.
fn strength(t: &Token) -> Option<u8> {
    if t.is_word("mod") {
        return Some(2);
    }
    match (t.kind == Kind::Punct).then_some(t.text.as_str())? {
        "&" => Some(0),
        "+" | "-" => Some(1),
        "%" => Some(2),
        "\\" => Some(3),
        "*" | "/" => Some(4),
        "^" => Some(5),
        "||" => Some(6),
        _ => None,
    }
}

/// Is the `-` or `+` at `at` a sign?
fn is_sign(tokens: &[Token], at: usize) -> bool {
    (tokens[at].is("-") || tokens[at].is("+")) && previous_solid(tokens, at).is_none_or(|p| !ends_operand(&tokens[p]))
}

/// The tokens an operator at `at` applies to: operands joined by stronger operators.
fn operands(tokens: &[Token], at: usize) -> Option<(usize, usize)> {
    let level = strength(&tokens[at])?;
    let stronger = |k: usize| strength(&tokens[k]).is_some_and(|s| s > level);
    let mut start = operand_start(tokens, at)?;
    while let Some(p) = previous_solid(tokens, start).filter(|&p| stronger(p)) {
        start = operand_start(tokens, p)?;
    }
    // the sign of a number belongs to it: -2^2 is 4, although -n^2 is -(n^2)
    if let Some(p) = previous_solid(tokens, start).filter(|&p| tokens[start].kind == Kind::Number && is_sign(tokens, p)) {
        start = p;
    }
    let mut end = operand_end(tokens, at + 1)?;
    while let Some(p) = next_solid(tokens, end + 1).filter(|&p| stronger(p)) {
        end = operand_end(tokens, p + 1)?;
    }
    Some((start, end))
}

/// Signs of anything but numbers: the negative of a date is a number, and of a text an error.
fn rewrite_signs(tokens: &mut Vec<Token>) {
    for i in (0..tokens.len()).rev() {
        if !tokens[i].is("-") || !is_sign(tokens, i) || next_solid(tokens, i + 1).is_none_or(|k| tokens[k].kind == Kind::Number) {
            continue;
        }
        if let Some(end) = operand_end(tokens, i + 1) {
            tokens.insert(end + 1, Token::new(Kind::Punct, ")"));
            tokens.splice(i..=i, [Token::new(Kind::Word, "access_neg"), Token::new(Kind::Punct, "(")]);
        }
    }
}

/// `\\`, `Mod`, `^` and `&` do not exist in SQLite, and the others work in another way there: it cuts
/// the quotient of whole numbers, takes text for 0 and cannot count with dates. All become calls,
/// the strongest first. With `access` off only what SQLite lacks is replaced.
fn rewrite_operators(tokens: &mut Vec<Token>, access: bool) -> Result<(), String> {
    if tokens.iter().filter(|t| strength(t).is_some()).count() > 5_000 {
        return Err("the query has too many operators".into());
    }
    for pass in ["^", "*/", "\\", "mod", "+-", "&"] {
        let mut i = 0;
        while i < tokens.len() {
            let t = &tokens[i];
            let function = match pass {
                "^" if t.is("^") => "access_power",
                "*/" if access && t.is("*") => "access_mul",
                "*/" if access && t.is("/") => "access_div",
                "\\" if t.is("\\") => "access_idiv",
                "mod" if t.is_word("mod") => "access_mod",
                "+-" if access && t.is("+") => "access_add",
                "+-" if access && t.is("-") => "access_sub",
                "&" if t.is("&") => "access_concat",
                _ => {
                    i += 1;
                    continue;
                }
            };
            let Some((start, end)) = operands(tokens, i) else {
                if pass == "&" {
                    return Err("missing operand of &".into());
                }
                i += 1;
                continue;
            };
            tokens.insert(end + 1, Token::new(Kind::Punct, ")"));
            tokens[i] = Token::new(Kind::Punct, ",");
            // a & b & c is one call: each part that is not Null counts
            let chained = pass == "&" && tokens[start].is_word(function);
            if let Some(close) = previous_solid(tokens, i).filter(|_| chained) {
                tokens.remove(close);
                continue;
            }
            tokens.splice(start..start, [Token::new(Kind::Word, function), Token::new(Kind::Punct, "(")]);
            i += 3;
        }
        if pass == "^" && access {
            rewrite_signs(tokens);
        }
    }
    for t in tokens.iter_mut().filter(|t| t.is("/")) {
        t.text = DIVIDE.into();
    }
    Ok(())
}

/// `Xor`, `Eqv` and `Imp`, which bind less than `Or`.
fn rewrite_logic(tokens: &mut Vec<Token>) {
    const OPERATORS: [(&str, &str); 3] = [("xor", "access_xor"), ("eqv", "access_eqv"), ("imp", "access_imp")];
    for (word, function) in OPERATORS {
        let mut i = 0;
        while i < tokens.len() {
            let left = previous_solid(tokens, i).filter(|&p| tokens[i].is_word(word) && ends_operand(&tokens[p]));
            let right = next_solid(tokens, i + 1).filter(|&n| starts_operand(tokens, n) || tokens[n].is("-") || tokens[n].is_word("not"));
            if left.is_none() || right.is_none() {
                i += 1;
                continue;
            }
            let ends = |t: &Token, words: &str| {
                t.is(",")
                    || t.is(";")
                    || t.text.starts_with(" LIMIT ")
                    || OPERATORS.iter().any(|o| t.is_word(o.0))
                    || (t.kind == Kind::Word && words.contains(&format!(" {} ", t.text.to_ascii_lowercase())))
            };
            let opens = |t: &Token| i32::from(t.is("(") || t.is_word("case"));
            let closes = |t: &Token| i32::from(t.is(")") || t.is_word("end"));
            let mut depth = 0;
            let start = (0..i).rev().find(|&k| {
                let t = &tokens[k];
                depth += closes(t) - opens(t);
                depth < 0 || (depth == 0 && ends(t, " select distinct all where on having by when then else "))
            });
            let start = next_solid(tokens, start.map_or(0, |s| s + 1)).unwrap_or(i);
            depth = 0;
            let stop = (i + 1..tokens.len()).find(|&k| {
                let t = &tokens[k];
                depth += opens(t) - closes(t);
                let join = ["left", "right"].iter().any(|w| t.is_word(w)) && !next_solid(tokens, k + 1).is_some_and(|n| tokens[n].is("("));
                let words = " as from where group order having union except intersect limit when then else asc desc inner join pivot ";
                depth < 0 || (depth == 0 && (join || ends(t, words)))
            });
            let end = previous_solid(tokens, stop.unwrap_or(tokens.len())).unwrap_or(i);
            tokens.insert(end + 1, Token::new(Kind::Punct, ")"));
            tokens[i] = Token::new(Kind::Punct, ",");
            tokens.splice(start..start, [Token::new(Kind::Word, function), Token::new(Kind::Punct, "(")]);
            i += 3;
        }
    }
}

/// Texts compare without regard to case and in the order of a Korean Access. Columns bring that rule
/// along; literals, calls and aliases need it written out. Also gives `LIKE` the mark that stands
/// for the patterns of Access and puts the limits of `BETWEEN` in order.
fn rewrite_comparisons(tokens: &mut Vec<Token>, names: Option<&Names>) {
    // does the operand that ends at `end` bring its own rule?
    let column = |tokens: &[Token], end: usize| match tokens[end].kind {
        Kind::Word | Kind::Quoted if !tokens[end].is_word("end") => {
            names.is_none_or(|n| n.decimals || tokens[end].name().is_some_and(|x| n.columns.contains(&x.to_lowercase())))
        }
        Kind::Number => true,
        Kind::Punct if tokens[end].is(")") => {
            let open = operand_start(tokens, end + 1).unwrap_or(end);
            let mut depth = 0;
            // `(a, b) IN ...`
            tokens[open].is("(")
                && (names.is_some_and(|n| n.decimals)
                    || tokens[open..end].iter().any(|t| {
                        depth += i32::from(t.is("(")) - i32::from(t.is(")"));
                        depth == 1 && t.is(",")
                    }))
        }
        _ => false,
    };
    let rule = || {
        [
            Token::new(Kind::Space, " "),
            Token::new(Kind::Word, "COLLATE"),
            Token::new(Kind::Space, " "),
            Token::new(Kind::Word, crate::access_fn::TEXT_COLLATION),
        ]
    };
    let mut assigns = false;
    let mut depth = 0i32;
    let mut i = 0;
    while i < tokens.len() {
        let t = &tokens[i];
        depth += i32::from(t.is("(")) - i32::from(t.is(")"));
        if t.is_word("set") {
            assigns = true;
        } else if t.is_word("where") || t.is_word("from") {
            assigns = false;
        }
        if t.is_word("like") || t.is_word("alike") {
            let mark = if t.is_word("like") { "'*'" } else { "'%'" };
            tokens[i] = Token::new(Kind::Word, "LIKE");
            if let Some(end) = operand_end(tokens, i + 1).filter(|&e| !next_solid(tokens, e + 1).is_some_and(|k| tokens[k].is_word("escape"))) {
                tokens.splice(end + 1..end + 1, tokenize(&format!(" ESCAPE {mark}")).unwrap_or_default());
            }
        } else if t.is_word("by") {
            let mut inner = 0i32;
            let mut start = i + 1;
            let mut k = i + 1;
            loop {
                let t = tokens.get(k);
                let level = inner;
                if let Some(t) = t {
                    inner += i32::from(t.is("(")) - i32::from(t.is(")"));
                }
                let word = |t: &Token| "asc desc having order limit union except intersect rows range nulls pivot collate".split(' ').any(|w| t.is_word(w));
                let last = t.is_none_or(|t| inner < 0 || (level == 0 && (t.is(";") || t.text.starts_with(" LIMIT ") || word(t))));
                if !last && !(level == 0 && t.is_some_and(|t| t.is(","))) {
                    k += 1;
                    continue;
                }
                let ordered = t.is_some_and(|t| t.is_word("asc") || t.is_word("desc"));
                let end = previous_solid(tokens, k).filter(|&e| e >= start && !t.is_some_and(|t| t.is_word("collate")) && !column(tokens, e));
                if let Some(end) = end {
                    tokens.splice(end + 1..end + 1, rule());
                    k += 4;
                }
                if ordered {
                    // on to the next item
                    k += 1;
                    if next_solid(tokens, k).is_some_and(|n| tokens[n].is(",")) {
                        k = next_solid(tokens, k).unwrap_or(k) + 1;
                        start = k;
                        continue;
                    }
                    break;
                }
                if last {
                    break;
                }
                k += 1;
                start = k;
            }
        } else if (is_comparison(t) && !(assigns && depth == 0)) || t.is_word("in") || t.is_word("between") {
            let between = t.is_word("between");
            let left = previous_solid(tokens, i).and_then(|p| if tokens[p].is_word("not") { previous_solid(tokens, p) } else { Some(p) });
            let left = left.filter(|&p| ends_operand(&tokens[p]) && !column(tokens, p));
            let right = operand_end(tokens, i + 1);
            if between {
                let and = right.and_then(|e| next_solid(tokens, e + 1)).filter(|&a| tokens[a].is_word("and"));
                let limits = and.and_then(|a| Some(((next_solid(tokens, i + 1)?, right?), (next_solid(tokens, a + 1)?, operand_end(tokens, a + 1)?))));
                if let Some(((a, b), (c, d))) = limits {
                    let text = |a: usize, b: usize| join(&tokens[a..=b]);
                    let order = match (tokens[b].kind.clone(), tokens[d].kind.clone()) {
                        (Kind::Number, Kind::Number) => text(a, b).parse::<f64>().ok().zip(text(c, d).parse::<f64>().ok()).and_then(|(x, y)| x.partial_cmp(&y)),
                        (Kind::Str, Kind::Str) => Some(crate::access_fn::compare_texts(&text(a, b), &text(c, d))),
                        _ => None,
                    };
                    if order == Some(std::cmp::Ordering::Greater) {
                        let (low, high) = (tokens[c..=d].to_vec(), tokens[a..=b].to_vec());
                        tokens.splice(c..=d, high);
                        tokens.splice(a..=b, low);
                    }
                }
            }
            // a column on the right brings its rule
            let brings = right.is_some_and(|e| matches!(tokens[e].kind, Kind::Word | Kind::Quoted) && column(tokens, e));
            if let Some(p) = left.filter(|_| !brings) {
                tokens.splice(p + 1..p + 1, rule());
                i += 4;
            }
        }
        i += 1;
    }
}

/// The tables of a FROM clause: the token that names each one and what the query calls it.
fn sources(tokens: &[Token], from: usize, to: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut expected = true;
    let mut k = from;
    while k < to {
        let t = &tokens[k];
        if t.is(",") || t.is_word("join") {
            expected = true;
        } else if expected && matches!(t.kind, Kind::Word | Kind::Quoted) {
            expected = false;
            let mut alias = next_solid(tokens, k + 1).filter(|&n| n < to);
            if alias.is_some_and(|a| tokens[a].is_word("as")) {
                alias = alias.and_then(|a| next_solid(tokens, a + 1));
            }
            let alias = alias.filter(|&a| matches!(tokens[a].kind, Kind::Word | Kind::Quoted) && !is_keyword(&tokens[a]));
            out.push((k, alias.unwrap_or(k)));
        }
        k += 1;
    }
    out
}

/// `UPDATE a INNER JOIN b ON ... SET a.x = b.y` and `DELETE a.* FROM a INNER JOIN b ON ...`: the
/// records of one table are found with a query over all of them.
fn rewrite_joined_write(tokens: &mut Vec<Token>) -> Result<(), String> {
    let Some(first) = next_solid(tokens, 0) else { return Ok(()) };
    let mut depth = 0i32;
    let clauses: Vec<usize> = (0..tokens.len())
        .filter(|&k| {
            depth += i32::from(tokens[k].is("(")) - i32::from(tokens[k].is(")"));
            depth == 0
        })
        .collect();
    let find = |word: &str| clauses.iter().copied().find(|&k| tokens[k].is_word(word));
    let end = clauses.iter().copied().find(|&k| tokens[k].is(";")).unwrap_or(tokens.len());
    let filter = find("where").unwrap_or(end);
    let pick = |tables: &[(usize, usize)], wanted: Option<String>| {
        let named = |k: usize, name: &str| tokens[k].name().is_some_and(|n| n.eq_ignore_ascii_case(name));
        match wanted {
            None => tables.first().copied().ok_or_else(|| "no table name in the statement".to_string()),
            Some(name) => {
                tables.iter().copied().find(|t| named(t.0, &name) || named(t.1, &name)).ok_or_else(|| format!("unknown table '{name}' in the statement"))
            }
        }
    };
    let several = |from: usize, to: usize| tokens[from..to].iter().any(|t| t.is(",") || t.is_word("join"));
    let text = |s: &str| tokenize(s);
    if tokens[first].is_word("delete") {
        let Some(from) = find("from") else { return Ok(()) };
        if !several(from + 1, filter) {
            // Access allows `DELETE * FROM t` and `DELETE t.* FROM t`
            tokens.splice(first + 1..from, [Token::new(Kind::Space, " ")]);
            return Ok(());
        }
        let wanted = (first + 1..from).find(|&k| tokens[k].is(".")).and_then(|k| tokens[previous_solid(tokens, k)?].name());
        let (table, called) = pick(&sources(tokens, from + 1, filter), wanted)?;
        let mut new = text(&format!("DELETE FROM {} WHERE rowid IN (SELECT {}.rowid ", tokens[table].text, tokens[called].text))?;
        new.extend(tokens[from..end].iter().cloned());
        new.push(Token::new(Kind::Punct, ")"));
        tokens.splice(first..end, new);
        return Ok(());
    }
    let Some(set) = find("set").filter(|_| tokens[first].is_word("update")) else { return Ok(()) };
    // column, its table and the expression of each assignment
    let mut assignments: Vec<(usize, Option<usize>, usize, usize)> = Vec::new();
    let mut start = set + 1;
    for k in clauses.iter().copied().filter(|&k| k > set && k < filter && tokens[k].is(",")).chain([filter]).collect::<Vec<_>>() {
        let equals = (start..k).find(|&e| tokens[e].is("=")).ok_or("SET needs column = value")?;
        let column = previous_solid(tokens, equals).filter(|&c| c >= start).ok_or("SET needs a column name")?;
        let owner = previous_solid(tokens, column).filter(|&d| d >= start && tokens[d].is(".")).and_then(|d| previous_solid(tokens, d));
        assignments.push((column, owner, equals, k));
        start = k + 1;
    }
    if !several(first + 1, set) {
        // SQLite takes no `t.` before the column
        for (column, owner, ..) in assignments.into_iter().rev() {
            if let Some(owner) = owner {
                tokens.drain(owner..column);
            }
        }
        return Ok(());
    }
    let owners: Vec<String> = assignments.iter().filter_map(|a| tokens[a.1?].name()).collect();
    if owners.iter().any(|o| !o.eq_ignore_ascii_case(&owners[0])) {
        return Err("an UPDATE may change the columns of one table only".into());
    }
    let (table, called) = pick(&sources(tokens, first + 1, set), owners.into_iter().next())?;
    let table = tokens[table].text.clone();
    let mut new = text(&format!("UPDATE {table} SET "))?;
    let mut query = text(&format!("SELECT {}.rowid AS aegis_id", tokens[called].text))?;
    for (n, (column, _, equals, to)) in assignments.iter().enumerate() {
        new.extend(text(&format!("{}{} = aegis_q.aegis_v{n}", if n > 0 { ", " } else { "" }, tokens[*column].text))?);
        query.extend(text(", ")?);
        query.extend(tokens[equals + 1..*to].iter().cloned());
        query.extend(text(&format!(" AS aegis_v{n}"))?);
    }
    query.extend(text(" FROM ")?);
    query.extend(tokens[first + 1..set].iter().cloned());
    query.extend(tokens[filter..end].iter().cloned());
    new.extend(text(" FROM (")?);
    new.extend(query);
    new.extend(text(&format!(") AS aegis_q WHERE {table}.rowid = aegis_q.aegis_id"))?);
    tokens.splice(first..end, new);
    Ok(())
}

/// How a division is written for SQLite, which would cut the quotient of two whole numbers.
const DIVIDE: &str = " * 1.0 / ";

/// A column heading without the names used inside the engine.
pub fn heading(text: &str) -> String {
    let text = text.replace(DIVIDE, "/");
    if text.contains('(') {
        text.replace("access_", "").replace("(-1)", "True")
    } else {
        text
    }
}

/// An Access pattern with `#` or `[a-z]` as a GLOB pattern that ignores the case of letters.
fn glob_pattern(pattern: &str) -> String {
    let mut out = String::new();
    let mut set = false;
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '[' if !set => {
                set = true;
                out.push('[');
                if chars.peek() == Some(&'!') {
                    chars.next();
                    out.push('^');
                }
                // both cases of everything in the brackets
                let inner: String = chars.clone().take_while(|c| *c != ']').collect();
                if inner.to_lowercase() != inner.to_uppercase() && !inner.is_empty() {
                    out.push_str(&inner.to_lowercase());
                    out.push_str(&inner.to_uppercase());
                    for _ in inner.chars() {
                        chars.next();
                    }
                }
            }
            ']' if set => {
                set = false;
                out.push(']');
            }
            '#' if !set => out.push_str("[0-9]"),
            c if !set && c.is_ascii_alphabetic() => {
                out.extend(['[', c.to_ascii_lowercase(), c.to_ascii_uppercase(), ']']);
            }
            c => out.push(c),
        }
    }
    out
}

/// How many columns the SELECT at `select` gives when it is a subquery used as a value (after IN,
/// `=`, in a function...), which may refer to the query around it. None for other queries and when
/// the list holds a `*`.
fn value_columns(tokens: &[Token], select: usize, end: usize) -> Option<usize> {
    let before = |i: usize| (0..i).rev().find(|&k| tokens[k].kind != Kind::Space);
    let mut at = before(select).filter(|&k| tokens[k].is("("))?;
    if tokens.get(end).is_none_or(|t| !t.is(")")) {
        return None;
    }
    // a table of the FROM clause?
    let mut depth = 0;
    let mut listed = false;
    while let Some(k) = before(at) {
        let t = &tokens[k];
        at = k;
        if t.is(")") {
            depth += 1;
        } else if t.is("(") {
            if depth > 0 {
                depth -= 1;
            } else if listed {
                break;
            }
        } else if depth == 0 {
            if t.is_word("from") || t.is_word("join") {
                return None;
            }
            let clause = ["select", "where", "on", "by", "having", "set", "values"].iter().any(|w| t.is_word(w));
            if clause || !(listed || t.is(",")) {
                break;
            }
            listed = true;
        }
    }
    let mut columns = 1;
    let mut last: Option<usize> = None;
    for k in select + 1..end {
        let t = &tokens[k];
        if t.kind == Kind::Space {
            continue;
        }
        if t.is("(") {
            depth += 1;
        } else if t.is(")") {
            depth -= 1;
        } else if depth == 0 {
            if t.is_word("from") {
                break;
            }
            // `*` and `t.*`, not a product
            let starts = last.is_none_or(|l| [",", "."].iter().any(|p| tokens[l].is(p)) || tokens[l].is_word("distinct") || tokens[l].is_word("all"));
            if t.is("*") && starts {
                return None;
            }
            columns += usize::from(t.is(","));
        }
        last = Some(k);
    }
    Some(columns)
}

pub fn translate(sql: &str) -> Result<Translated, String> {
    rewrite(sql, None, Dialect::Access)
}

/// With the names of the columns, so that aliases can be told from them.
pub fn translate_with(sql: &str, names: &Names) -> Result<Translated, String> {
    rewrite(sql, Some(names), Dialect::Access)
}

/// For a database in which Yes is 1, as SQLite writes it.
pub fn translate_for_sqlite(sql: &str) -> Result<Translated, String> {
    rewrite(sql, None, Dialect::Sqlite)
}

/// Common SQL, as in the queries over sheets: double quotes hold names, texts differ by case and
/// conditions give 1 and 0. Divisions keep their fractions and dates can be calculated with.
pub fn translate_common(sql: &str, names: &Names) -> Result<Translated, String> {
    rewrite(&from_sqlite(sql), Some(names), Dialect::Common)
}

#[derive(Clone, Copy, PartialEq)]
enum Dialect {
    Access,
    Common,
    /// what SQLite itself is to understand
    Sqlite,
}

fn rewrite(sql: &str, names: Option<&Names>, dialect: Dialect) -> Result<Translated, String> {
    let access_yes = dialect == Dialect::Access;
    let mut tokens = tokenize(sql)?;
    let declared = parameters(&mut tokens)?;
    let headings = headings(&tokens);
    rewrite_joined_write(&mut tokens)?;
    // TOP n: remove it and remember where the LIMIT goes
    let mut i = 0;
    while i < tokens.len() {
        if !tokens[i].is_word("select") {
            i += 1;
            continue;
        }
        let mut j = next_solid(&tokens, i + 1);
        if j.is_some_and(|j| tokens[j].is_word("distinct") || tokens[j].is_word("all") || tokens[j].is_word("distinctrow")) {
            let k = j.unwrap_or(0);
            if tokens[k].is_word("distinctrow") {
                // each record of the tables once, which is what one table gives anyway
                let from = (k..tokens.len()).find(|&f| tokens[f].is_word("from")).unwrap_or(k);
                let stop = |t: &Token| ["where", "group", "order", "having", "union"].iter().any(|w| t.is_word(w));
                let several = tokens[from..].iter().take_while(|t| !stop(t)).any(|t| t.is(",") || t.is_word("join"));
                tokens[k] = Token::new(Kind::Word, if several { "DISTINCT" } else { "ALL" });
            }
            j = next_solid(&tokens, k + 1);
        }
        let Some(top) = j.filter(|&j| tokens[j].is_word("top")) else {
            i += 1;
            continue;
        };
        let count = next_solid(&tokens, top + 1).filter(|&k| tokens[k].kind == Kind::Number).ok_or("TOP needs a number")?;
        let n: u64 = tokens[count].text.parse().map_err(|_| "TOP needs a whole number")?;
        let percent = next_solid(&tokens, count + 1).filter(|&k| tokens[k].is_word("percent"));
        if percent.is_some() && n > 100 {
            return Err("TOP n PERCENT needs a number from 0 to 100".into());
        }
        tokens.drain(top..=percent.unwrap_or(count));
        let mut depth = 0i32;
        let mut end = tokens.len();
        for (k, t) in tokens.iter().enumerate().skip(i + 1) {
            if t.is("(") {
                depth += 1;
            } else if t.is(")") {
                depth -= 1;
            }
            if depth < 0 || (depth == 0 && (t.is(";") || t.is_word("union") || t.is_word("except") || t.is_word("intersect"))) {
                end = k;
                break;
            }
        }
        if percent.is_some() {
            // that share of the rows the same query gives, rounded up
            let body = tokens[i..end].to_vec();
            if tokens.len() + body.len() > 100_000 {
                return Err("the query is too long".into());
            }
            let punct = |texts: &[&str]| texts.iter().map(|t| Token::new(Kind::Punct, *t)).collect::<Vec<_>>();
            if let Some(columns) = value_columns(&tokens, i, end) {
                // LIMIT cannot see the columns of the query around this one, so number the rows
                let names = (1..=columns).map(|k| format!("aegis_c{k}")).collect::<Vec<_>>().join(", ");
                let mut new = punct(&["WITH ", &format!("aegis_q({names})"), " AS ", "("]);
                new.extend(body);
                let numbered = format!("SELECT {names}, ROW_NUMBER() OVER () AS aegis_r, COUNT(*) OVER () AS aegis_n FROM aegis_q");
                let wanted = format!(" WHERE aegis_r <= (aegis_n * {n} + 99) / 100 ORDER BY aegis_r");
                // the LIMIT makes SQLite keep the order of the rows
                new.extend(punct(&[" LIMIT -1 ", ")", &format!(" SELECT {names} FROM "), "(", &numbered, ")", &wanted]));
                tokens.splice(i..end, new);
            } else {
                let mut limit = punct(&[" LIMIT ", "(", &format!("SELECT (COUNT(*) * {n} + 99) / 100 FROM "), "("]);
                limit.extend(body);
                limit.extend(punct(&[")", ")"]));
                tokens.splice(end..end, limit);
            }
        } else {
            tokens.insert(end, Token::new(Kind::Punct, format!(" LIMIT {n} ")));
        }
        i += 1;
    }
    double_quoted_text(&mut tokens);
    rewrite_quantified(&mut tokens)?;
    rewrite_logic(&mut tokens);
    if let Some(names) = names {
        rewrite_aliases(&mut tokens, names)?;
    }
    if access_yes {
        yes_is_minus_one(&mut tokens);
    }
    rewrite_operators(&mut tokens, dialect != Dialect::Sqlite)?;
    if access_yes {
        rewrite_true(&mut tokens);
    }
    let mut i = 0;
    while i < tokens.len() {
        let call = tokens[i].kind == Kind::Word && next_solid(&tokens, i + 1).is_some_and(|k| tokens[k].is("("));
        if tokens[i].kind == Kind::Date {
            // a difference of dates is a number of days, and so is the time it is compared with
            let difference = previous_solid(&tokens, i)
                .filter(|&p| is_comparison(&tokens[p]))
                .and_then(|p| operand_start(&tokens, p))
                .is_some_and(|s| tokens[s].is_word("access_sub"));
            if let Some(secs) = clock(tokens[i].text.trim_matches('#')).filter(|_| difference) {
                tokens[i] = Token::new(Kind::Number, (secs as f64 / 86_400.0).to_string());
                i += 1;
                continue;
            }
            tokens[i] = Token::new(Kind::Str, date_literal(&tokens[i].text)?);
        } else if tokens[i].is_word("like") && dialect == Dialect::Sqlite {
            if let Some(k) = next_solid(&tokens, i + 1).filter(|&k| tokens[k].kind != Kind::Word) {
                let t = &tokens[k];
                if matches!(t.kind, Kind::Str | Kind::Quoted) && !t.text.starts_with('[') {
                    let body = &t.text[1..t.text.len() - 1];
                    if body.contains(['[', '#']) && !body.contains(['%', '_']) {
                        let body = if t.text.starts_with('"') { body.replace('\'', "''") } else { body.to_string() };
                        tokens[k] = Token::new(Kind::Str, format!("'{}'", glob_pattern(&body)));
                        tokens[i] = Token::new(Kind::Word, "GLOB");
                    } else if body.contains(['*', '?']) && !body.contains('%') {
                        let body = body.replace('*', "%").replace('?', "_");
                        let body = if t.text.starts_with('"') { body.replace('\'', "''") } else { body };
                        tokens[k] = Token::new(Kind::Str, format!("'{body}'"));
                    }
                }
            }
        } else if call && (tokens[i].is_word("now") || tokens[i].is_word("date")) {
            // Access Now() and Date() are local time
            let open = next_solid(&tokens, i + 1).unwrap_or(i + 1);
            if let Some(close) = next_solid(&tokens, open + 1).filter(|&k| tokens[k].is(")")) {
                let new = if tokens[i].is_word("now") { "datetime('now','localtime')" } else { "date('now','localtime')" };
                // an operand like any other text
                tokens.splice(i..=close, [Token::new(Kind::Str, new)]);
            }
        } else if call && tokens[i].is_word("try_cast") {
            let open = next_solid(&tokens, i + 1).unwrap_or(i + 1);
            let close = matching(&tokens, open).ok_or("TRY_CAST is missing )")?;
            let as_at = (open..close).rev().find(|&k| tokens[k].is_word("as")).ok_or("TRY_CAST needs AS NUMBER")?;
            tokens.drain(as_at..close);
            tokens[i] = Token::new(Kind::Word, "to_number");
        } else if call {
            let own = dialect == Dialect::Common && ["replace", "hex", "instr"].iter().any(|w| tokens[i].is_word(w));
            if let Some(new) = function_name(&tokens[i].text).filter(|_| !own) {
                tokens[i] = Token::new(Kind::Word, new);
            }
        }
        i += 1;
    }
    if access_yes {
        rewrite_comparisons(&mut tokens, names);
    }
    Ok(Translated { sql: join(&tokens), parameters: declared, headings })
}

/// The parts of `TRANSFORM agg(x) SELECT rows FROM ... GROUP BY ... PIVOT column [IN (...)]`.
#[derive(Debug)]
pub struct Crosstab {
    pub aggregate: String,
    pub argument: String,
    /// the SELECT list (row headings)
    pub select: String,
    /// `FROM ... [WHERE ...]`
    pub source: String,
    pub group_by: String,
    pub order_by: String,
    pub pivot: String,
    pub headings: Vec<String>,
}

pub fn crosstab(sql: &str) -> Result<Option<Crosstab>, String> {
    let tokens = tokenize(sql)?;
    let Some(first) = next_solid(&tokens, 0) else { return Ok(None) };
    if !tokens[first].is_word("transform") {
        return Ok(None);
    }
    // clause keywords outside parentheses
    let mut depth = 0i32;
    let find = |word: &str, tokens: &[Token], from: usize, depth: &mut i32| {
        for (i, t) in tokens.iter().enumerate().skip(from) {
            if t.is("(") {
                *depth += 1;
            } else if t.is(")") {
                *depth -= 1;
            } else if *depth == 0 && t.is_word(word) {
                return Some(i);
            }
        }
        None
    };
    let select = find("select", &tokens, first + 1, &mut depth).ok_or("TRANSFORM needs a SELECT")?;
    depth = 0;
    let from = find("from", &tokens, select + 1, &mut depth).ok_or("TRANSFORM needs FROM")?;
    depth = 0;
    let group = find("group", &tokens, from + 1, &mut depth).ok_or("TRANSFORM needs GROUP BY")?;
    depth = 0;
    let pivot = find("pivot", &tokens, group + 1, &mut depth).ok_or("TRANSFORM needs PIVOT")?;
    depth = 0;
    let order = find("order", &tokens[..pivot], group + 1, &mut depth);
    let by = next_solid(&tokens, group + 1).filter(|&k| tokens[k].is_word("by")).ok_or("GROUP BY expected")?;
    let end = tokens.iter().rposition(|t| t.kind != Kind::Space && !t.is(";")).map_or(tokens.len(), |i| i + 1);
    // the aggregate call of TRANSFORM
    let name = next_solid(&tokens, first + 1).filter(|&k| tokens[k].kind == Kind::Word).ok_or("TRANSFORM needs an aggregate such as Sum(x)")?;
    let open = next_solid(&tokens, name + 1).filter(|&k| tokens[k].is("(")).ok_or("TRANSFORM needs an aggregate such as Sum(x)")?;
    let close = matching(&tokens, open).ok_or("missing ) in TRANSFORM")?;
    depth = 0;
    let within = find("in", &tokens[..end], pivot + 1, &mut depth);
    let mut headings = Vec::new();
    if let Some(within) = within {
        for t in &tokens[within + 1..end] {
            match t.kind {
                Kind::Str => headings.push(t.text[1..t.text.len() - 1].replace("''", "'")),
                Kind::Number => headings.push(t.text.clone()),
                Kind::Quoted => headings.push(t.name().unwrap_or_default()),
                _ => {}
            }
        }
    }
    let text = |a: usize, b: usize| join(&tokens[a..b.max(a)]).trim().to_string();
    Ok(Some(Crosstab {
        aggregate: tokens[name].text.clone(),
        argument: text(open + 1, close),
        select: text(select + 1, from),
        source: text(from, group),
        group_by: text(by + 1, order.unwrap_or(pivot)),
        order_by: order.map_or_else(String::new, |o| text(o, pivot)),
        pivot: text(pivot + 1, within.unwrap_or(end)),
        headings,
    }))
}

/// Names a statement mentions: the sheets to load.
pub fn mentioned_names(sql: &str) -> Result<Vec<String>, String> {
    let tokens = tokenize(sql)?;
    let mut out: Vec<String> = tokens.iter().filter_map(Token::name).collect();
    for text in domain_texts(&tokens) {
        // `Order Details` needs no brackets there
        out.push(text.trim().trim_start_matches('[').trim_end_matches(']').to_string());
        out.extend(tokenize(&text).unwrap_or_default().iter().filter_map(Token::name));
    }
    // a double-quoted token may be a table name written as a string
    out.dedup();
    Ok(out)
}

/// The first keyword of a statement, upper case.
pub fn statement_kind(sql: &str) -> Result<String, String> {
    let tokens = tokenize(sql)?;
    let mut i = 0;
    while let Some(k) = next_solid(&tokens, i) {
        if tokens[k].is_word("parameters") {
            i = (k..tokens.len()).find(|&j| tokens[j].is(";")).map_or(tokens.len(), |j| j + 1);
            continue;
        }
        return Ok(tokens[k].text.to_ascii_uppercase());
    }
    Err("the SQL is empty".into())
}

/// The table an `INSERT`, `UPDATE` or `DELETE` changes.
pub fn write_target(sql: &str) -> Result<String, String> {
    let tokens = tokenize(&translate(sql)?.sql)?;
    let solid: Vec<&Token> = tokens.iter().filter(|t| t.kind != Kind::Space).collect();
    let after = |word: &str| solid.iter().position(|t| t.is_word(word)).map(|i| i + 1);
    let at = match solid.first() {
        Some(t) if t.is_word("insert") => after("into"),
        Some(t) if t.is_word("delete") => after("from"),
        Some(t) if t.is_word("update") => Some(1),
        _ => None,
    };
    let token = at.and_then(|i| solid.get(i));
    match token {
        Some(t) if t.kind == Kind::Str => Ok(t.text.trim_matches('\'').replace("''", "'")),
        Some(t) => t.name().ok_or_else(|| "no table name in the statement".into()),
        None => Err("supported DB write statements: INSERT INTO ..., UPDATE ..., DELETE FROM ...".into()),
    }
}

/// `SELECT ... INTO name FROM ...` split into the query and the new table's name.
pub fn make_table(sql: &str) -> Result<Option<(String, String)>, String> {
    let mut tokens = tokenize(sql)?;
    if statement_kind(sql)? != "SELECT" {
        return Ok(None);
    }
    let mut depth = 0i32;
    for i in 0..tokens.len() {
        if tokens[i].is("(") {
            depth += 1;
        } else if tokens[i].is(")") {
            depth -= 1;
        } else if depth == 0 && tokens[i].is_word("into") {
            let name = next_solid(&tokens, i + 1).and_then(|k| tokens[k].name().map(|n| (k, n))).ok_or("INTO needs a table name")?;
            tokens.drain(i..=name.0);
            return Ok(Some((join(&tokens), name.1)));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(sql: &str) -> String {
        translate(sql).unwrap().sql.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn access_syntax_is_rewritten() {
        assert_eq!(t("SELECT TOP 3 a FROM t ORDER BY a"), "SELECT a FROM t ORDER BY a LIMIT 3");
        assert_eq!(t("SELECT * FROM (SELECT TOP 1 a FROM t) x"), "SELECT * FROM (SELECT a FROM t LIMIT 1 ) x");
        assert_eq!(t("WHERE d >= #3/1/2024# AND n LIKE 'Kim*'"), "WHERE d >= '2024-03-01' AND n LIKE 'Kim*' ESCAPE '*'");
        assert_eq!(
            t("SELECT Left(n,1) & UCase(n) FROM t LEFT JOIN (u) ON 1"),
            "SELECT access_concat(access_left(n,1) , access_ucase(n)) FROM t LEFT JOIN (u) ON 1"
        );
        assert_eq!(t("SELECT x.a FROM [SELECT a FROM t WHERE b = '].'].  AS x"), "SELECT x.a FROM (SELECT a FROM t WHERE b = '].') AS x");
        assert_eq!(t("SELECT [Order Date] FROM [Select one]"), "SELECT [Order Date] FROM [Select one]");
        assert_eq!(t("SELECT '&' , \"a&b\", [x&y]"), "SELECT '&' , 'a&b', [x&y]");
        let p = translate("PARAMETERS [Min amount] Long; SELECT * FROM t WHERE a > [Min amount]").unwrap();
        assert_eq!(p.parameters, ["Min_amount"]);
        assert!(p.sql.contains("a > :Min_amount"), "{}", p.sql);
        assert!(translate("SELECT '").is_err());
        assert_eq!(make_table("SELECT a, b INTO [New one] FROM t").unwrap().unwrap().1, "New one");
        let c = crosstab("TRANSFORM Sum(o.amt) SELECT o.who FROM o WHERE o.amt > 0 GROUP BY o.who PIVOT o.yr IN (2023, 2024);").unwrap().unwrap();
        assert_eq!((c.aggregate.as_str(), c.argument.as_str(), c.group_by.as_str(), c.pivot.as_str()), ("Sum", "o.amt", "o.who", "o.yr"));
        assert_eq!(c.headings, ["2023", "2024"]);
    }

    #[test]
    fn double_quotes_hold_text() {
        assert_eq!(t(r#"SELECT IIf([a],"a","it's ""b""") AS "s" FROM "t" AS "x""#), r#"SELECT IIf([a],'a','it''s "b"') AS "s" FROM "t" AS "x""#);
        assert_eq!(
            t(r#"SELECT a "n", x."b" FROM "t", "u" WHERE "a" = b ORDER BY "a" DESC, "b""#),
            r#"SELECT a "n", x."b" FROM "t", "u" WHERE 'a' = b ORDER BY "a" DESC, "b""#
        );
        assert_eq!(t(r#"INSERT INTO "t" ("a", "b") VALUES ("a", "b")"#), r#"INSERT INTO "t" ("a", "b") VALUES ('a', 'b')"#);
        assert_eq!(t(r#"UPDATE "t" SET "a" = "b", "c" = 1 WHERE d = "e""#), r#"UPDATE "t" SET "a" = 'b', "c" = 1 WHERE d = 'e'"#);
        assert_eq!(from_sqlite(r#"SELECT "a" FROM "t" WHERE b = 'c'"#), "SELECT `a` FROM `t` WHERE b = 'c'");
    }

    #[test]
    fn yes_is_minus_one_where_it_is_a_value() {
        assert_eq!(t("SELECT a>b AS x, c FROM t WHERE (a=1) AND (b=2)"), "SELECT access_yes(a>b) AS x, c FROM t WHERE (a=1) AND (b=2)");
        assert_eq!(t("SELECT a AS n, b = c d FROM t"), "SELECT a AS n, access_yes(b = c) d FROM t");
        assert_eq!(t("SELECT SUM(a>b), IIf(a>b,1,0) FROM t"), "SELECT SUM(access_yes(a>b)), IIf(a>b,1,0) FROM t");
        assert_eq!(t("SELECT a FROM t WHERE (a>b) = True AND c IS TRUE"), "SELECT a FROM t WHERE access_yes((a>b)) COLLATE AEGIS_TEXT = (-1) AND c IS TRUE");
        assert_eq!(t("SELECT a FROM t WHERE a IN (1,2) AND NOT b ORDER BY a"), "SELECT a FROM t WHERE a IN (1,2) AND NOT b ORDER BY a");
        assert_eq!(translate_for_sqlite("SELECT a>b FROM t WHERE c = TRUE").unwrap().sql, "SELECT a>b FROM t WHERE c = TRUE");
    }

    #[test]
    fn times_and_names_in_domain_functions() {
        assert_eq!(t("SELECT #13:45:10#, #1:05 PM#, #3/1/2026 1:45:10 PM#"), "SELECT '1899-12-30 13:45:10', '1899-12-30 13:05', '2026-03-01 13:45:10'");
        assert!(translate("SELECT #25:00#").is_err());
        let names = mentioned_names(r#"SELECT DSum("amt * 2", "Order Details", "who IN (SELECT id FROM people)") FROM t"#).unwrap();
        for n in ["t", "Order Details", "people", "amt"] {
            assert!(names.iter().any(|x| x == n), "{n}: {names:?}");
        }
        assert!(uses_domains("SELECT DCount('*', 't')").unwrap() && !uses_domains("SELECT dcount FROM t").unwrap());
    }
}
