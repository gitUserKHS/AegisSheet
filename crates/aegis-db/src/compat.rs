//! Access SQL written for SQLite: `TOP n`, `#date#` literals, `&`, `LIKE 'a*'`, Access function
//! names that clash with SQL keywords, `PARAMETERS` clauses and `TRANSFORM ... PIVOT`.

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

/// `#1/31/2024#` or `#2024-01-31 13:00#` as an ISO string literal.
fn date_literal(text: &str) -> Result<String, String> {
    let inner = text.trim_matches('#').trim();
    let bad = || format!("{text} is not a date (use #yyyy-mm-dd# or #mm/dd/yyyy#)");
    let (date, time) = inner.split_once(' ').unwrap_or((inner, ""));
    let parts: Vec<u32> = date.split(['/', '-']).map(|p| p.parse().map_err(|_| bad())).collect::<Result<_, _>>()?;
    let [a, b, c] = parts.as_slice() else { return Err(bad()) };
    let (y, m, d) = if *a > 31 { (*a, *b, *c) } else { (*c, *a, *b) };
    if !(1..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return Err(bad());
    }
    let time = time.trim();
    let time = if time.is_empty() { String::new() } else { format!(" {}", time.replace('\'', "")) };
    Ok(format!("'{y:04}-{m:02}-{d:02}{time}'"))
}

/// Access functions whose names SQLite reserves or defines differently.
fn function_name(name: &str) -> Option<&'static str> {
    Some(match name.to_ascii_lowercase().as_str() {
        "left" => "access_left",
        "right" => "access_right",
        "isnull" => "is_null",
        "len" => "length",
        "ucase" => "access_ucase",
        "lcase" => "access_lcase",
        "mid" => "substr",
        "format" => "access_format",
        "int" => "access_int",
        _ => return None,
    })
}

#[derive(Debug)]
pub struct Translated {
    pub sql: String,
    /// names declared by a `PARAMETERS` clause, bound as `:name`
    pub parameters: Vec<String>,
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

// Access & binds below arithmetic and above comparisons. SQLite || binds
// above arithmetic and propagates a single NULL, so wrap each chain as a
// variadic call. Track nested expressions separately, without recursive parsing.
fn rewrite_concat(tokens: &mut [Token]) -> Result<(), String> {
    if !tokens.iter().any(|t| t.is("&")) {
        return Ok(());
    }
    let mut stack = Vec::new();
    let mut start = None;
    let mut active = false;
    let mut prev: Option<usize> = None;
    for i in 0..tokens.len() {
        let t = &tokens[i];
        if t.kind == Kind::Space {
            continue;
        }
        let open = t.is("(") || t.is_word("case");
        let close = t.is(")") || t.is_word("end");
        let separator = match t.kind {
            Kind::Punct => matches!(t.text.as_str(), "," | ";" | "=" | "==" | "<" | ">" | "<=" | ">=" | "<>" | "!=") || t.text.starts_with(" LIMIT "),
            Kind::Word => matches!(
                t.text.to_ascii_lowercase().as_str(),
                "select"
                    | "distinct"
                    | "all"
                    | "as"
                    | "from"
                    | "where"
                    | "on"
                    | "by"
                    | "having"
                    | "limit"
                    | "offset"
                    | "and"
                    | "or"
                    | "not"
                    | "is"
                    | "in"
                    | "like"
                    | "between"
                    | "when"
                    | "then"
                    | "else"
                    | "union"
                    | "order"
                    | "group"
                    | "asc"
                    | "desc"
                    | "collate"
                    | "returning"
                    | "except"
                    | "intersect"
            ),
            _ => false,
        };
        // An unadorned output alias after the right operand is outside the expression.
        let alias = active
            && matches!(t.kind, Kind::Word | Kind::Quoted)
            && prev.is_some_and(|p| matches!(tokens[p].kind, Kind::Word | Kind::Quoted | Kind::Str | Kind::Number) || tokens[p].is(")"));
        if separator || close || alias {
            if active {
                tokens[prev.ok_or("missing concatenation operand")?].text.push(')');
            }
            (start, active) = if close { stack.pop().ok_or("unbalanced SQL expression")? } else { (None, false) };
        } else if open {
            stack.push((start.or(Some(i)), active));
            (start, active) = (None, false);
        } else if t.is("&") {
            let first: usize = start.ok_or("missing left operand of &")?;
            if !active {
                tokens[first].text.insert_str(0, "access_concat(");
                active = true;
            }
            tokens[i].text = ",".into();
        } else {
            start.get_or_insert(i);
        }
        prev = Some(i);
    }
    if active {
        tokens[prev.ok_or("missing concatenation operand")?].text.push(')');
    }
    Ok(())
}

pub fn translate(sql: &str) -> Result<Translated, String> {
    let mut tokens = tokenize(sql)?;
    let declared = parameters(&mut tokens)?;
    // Access allows `DELETE * FROM t` and `DELETE t.* FROM t`
    if let Some(first) = next_solid(&tokens, 0).filter(|&i| tokens[i].is_word("delete")) {
        if let Some(from) = (first..tokens.len()).find(|&i| tokens[i].is_word("from")) {
            tokens.splice(first + 1..from, [Token::new(Kind::Space, " ")]);
        }
    }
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
                tokens[k] = Token::new(Kind::Word, "DISTINCT");
            }
            j = next_solid(&tokens, k + 1);
        }
        let Some(top) = j.filter(|&j| tokens[j].is_word("top")) else {
            i += 1;
            continue;
        };
        let count = next_solid(&tokens, top + 1).filter(|&k| tokens[k].kind == Kind::Number).ok_or("TOP needs a number")?;
        let n: u64 = tokens[count].text.parse().map_err(|_| "TOP needs a whole number")?;
        if next_solid(&tokens, count + 1).is_some_and(|k| tokens[k].is_word("percent")) {
            return Err("TOP ... PERCENT is not supported".into());
        }
        tokens.drain(top..=count);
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
        tokens.insert(end, Token::new(Kind::Punct, format!(" LIMIT {n} ")));
        i += 1;
    }
    let mut i = 0;
    while i < tokens.len() {
        let call = tokens[i].kind == Kind::Word && next_solid(&tokens, i + 1).is_some_and(|k| tokens[k].is("("));
        if tokens[i].kind == Kind::Date {
            tokens[i] = Token::new(Kind::Str, date_literal(&tokens[i].text)?);
        } else if tokens[i].is_word("like") {
            if let Some(k) = next_solid(&tokens, i + 1).filter(|&k| tokens[k].kind != Kind::Word) {
                let t = &tokens[k];
                if matches!(t.kind, Kind::Str | Kind::Quoted) && !t.text.starts_with('[') {
                    let body = &t.text[1..t.text.len() - 1];
                    if body.contains(['*', '?']) && !body.contains('%') {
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
                tokens.splice(i..=close, [Token::new(Kind::Punct, new)]);
            }
        } else if call && tokens[i].is_word("try_cast") {
            let open = next_solid(&tokens, i + 1).unwrap_or(i + 1);
            let close = matching(&tokens, open).ok_or("TRY_CAST is missing )")?;
            let as_at = (open..close).rev().find(|&k| tokens[k].is_word("as")).ok_or("TRY_CAST needs AS NUMBER")?;
            tokens.drain(as_at..close);
            tokens[i] = Token::new(Kind::Word, "to_number");
        } else if call {
            if let Some(new) = function_name(&tokens[i].text) {
                tokens[i] = Token::new(Kind::Word, new);
            }
        }
        i += 1;
    }
    rewrite_concat(&mut tokens)?;
    Ok(Translated { sql: join(&tokens), parameters: declared })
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
    let mut out: Vec<String> = tokenize(sql)?.iter().filter_map(Token::name).collect();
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
        assert_eq!(t("WHERE d >= #3/1/2024# AND n LIKE 'Kim*'"), "WHERE d >= '2024-03-01' AND n LIKE 'Kim%'");
        assert_eq!(
            t("SELECT Left(n,1) & UCase(n) FROM t LEFT JOIN (u) ON 1"),
            "SELECT access_concat(access_left(n,1) , access_ucase(n)) FROM t LEFT JOIN (u) ON 1"
        );
        assert_eq!(t("SELECT '&' , \"a&b\", [x&y]"), "SELECT '&' , \"a&b\", [x&y]");
        let p = translate("PARAMETERS [Min amount] Long; SELECT * FROM t WHERE a > [Min amount]").unwrap();
        assert_eq!(p.parameters, ["Min_amount"]);
        assert!(p.sql.contains("a > :Min_amount"), "{}", p.sql);
        assert!(translate("SELECT '").is_err());
        assert_eq!(make_table("SELECT a, b INTO [New one] FROM t").unwrap().unwrap().1, "New one");
        let c = crosstab("TRANSFORM Sum(o.amt) SELECT o.who FROM o WHERE o.amt > 0 GROUP BY o.who PIVOT o.yr IN (2023, 2024);").unwrap().unwrap();
        assert_eq!((c.aggregate.as_str(), c.argument.as_str(), c.group_by.as_str(), c.pivot.as_str()), ("Sum", "o.amt", "o.who", "o.yr"));
        assert_eq!(c.headings, ["2023", "2024"]);
    }
}
