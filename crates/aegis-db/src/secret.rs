//! Queries over encrypted columns. The engine only ever holds `****` in their place, so nothing can
//! leak, but a sum, a comparison or a sort order over the mask would look like a real answer: such
//! queries are refused. Selecting the column itself (shown as `****`) and counting it are fine.

use crate::compat::{self, Kind, Token};
use crate::engine;
use crate::schema::DbSchema;
use aegis_core::Workbook;
use std::collections::{HashMap, HashSet};

/// The encrypted columns a statement can reach, by name (all in lower case).
#[derive(Clone, Default)]
pub(crate) struct Secrets {
    /// of each sheet
    sheets: HashMap<String, HashSet<String>>,
    /// the names queries give them (`SELECT pay AS p`)
    renamed: HashSet<String>,
    /// saved queries, through which the columns of any of the sheets may come
    queries: HashSet<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Clause {
    List,
    From,
    /// WHERE, ON, GROUP BY, HAVING, ORDER BY, PIVOT
    Filter,
    Other,
}

/// One pair of parentheses, or the whole statement.
struct Level {
    clause: Clause,
    /// the function whose arguments these are
    function: Option<String>,
}

const AFTER_ITEM: [&str; 8] = ["from", "into", "union", "where", "group", "order", "having", "limit"];

/// Where a statement names an encrypted column.
struct Use {
    name: String,
    clause: Clause,
    /// the column alone in the SELECT list, or counted
    plain: bool,
    alias: Option<String>,
}

impl Secrets {
    /// The columns of the sheets that `sql`, and the saved queries it uses, mention; and the SQL of
    /// those queries.
    pub fn collect(wb: &Workbook, schema: &DbSchema, sql: &str) -> Result<(Secrets, Vec<String>), String> {
        Secrets::collect_for(wb, schema, sql, false)
    }

    /// With `common`, for the queries over sheets of `aegis_core::sql`.
    pub fn collect_for(wb: &Workbook, schema: &DbSchema, sql: &str, common: bool) -> Result<(Secrets, Vec<String>), String> {
        let mut out = Secrets::default();
        let mut texts = vec![sql.to_string()];
        let mut pending = compat::mentioned_names(sql)?;
        let mut seen = HashSet::new();
        let results = wb.secret_results();
        while let Some(name) = pending.pop() {
            if !seen.insert(name.to_lowercase()) {
                continue;
            }
            if let Some(sheet) = wb.sheets().iter().find(|s| s.name.eq_ignore_ascii_case(&name)) {
                let mut columns = HashSet::new();
                for c in engine::table_layout(sheet, None, &results).columns.iter().filter(|c| c.encrypted) {
                    columns.insert(c.name.to_lowercase());
                    columns.extend(sheet.column(c.col).map(|s| s.name.to_lowercase()));
                }
                if common {
                    // titles anywhere on the sheet, and the letters of the columns
                    let titles = aegis_core::sql::title_row(sheet, &results).map(|t| t.1).unwrap_or_default();
                    for c in engine::table_layout(sheet, None, &results).columns.iter().filter(|c| c.encrypted) {
                        columns.extend(titles.get(c.col as usize).map(|n| n.to_lowercase()));
                        columns.insert(aegis_core::value::col_name(c.col).to_lowercase());
                    }
                }
                out.sheets.insert(sheet.name.to_lowercase(), columns);
            } else if let Some(query) = schema.query(&name) {
                pending.extend(compat::mentioned_names(&query.sql)?);
                texts.push(query.sql.clone());
                out.queries.insert(name.to_lowercase());
            }
        }
        // `SELECT salary AS s`: s is a secret as well, also in the queries built on this one
        loop {
            let before = out.renamed.len();
            for text in &texts {
                let found: Vec<String> = out.uses(text)?.into_iter().filter(|u| u.plain).filter_map(|u| u.alias).collect();
                out.renamed.extend(found);
            }
            if out.renamed.len() == before {
                break;
            }
        }
        Ok((out, texts))
    }

    /// Refuses a statement that calculates with, filters, groups or sorts by an encrypted column.
    pub fn check(&self, sql: &str) -> Result<(), String> {
        for u in self.uses(sql)? {
            if u.clause == Clause::Filter {
                return Err(format!("Security policy forbids predicates on encrypted column: {}", u.name));
            }
            if !u.plain {
                return Err(format!("Security policy forbids calculations on encrypted column: {}", u.name));
            }
        }
        Ok(())
    }

    fn uses(&self, sql: &str) -> Result<Vec<Use>, String> {
        if self.sheets.values().all(HashSet::is_empty) {
            return Ok(Vec::new());
        }
        let tokens = compat::tokenize(sql)?;
        let t: Vec<&Token> = tokens.iter().filter(|t| t.kind != Kind::Space).collect();
        let punct = |i: usize, p: &str| t.get(i).is_some_and(|t| t.kind == Kind::Punct && t.text == p);
        let word = |i: usize, w: &str| t.get(i).is_some_and(|t| t.is_word(w));
        // a double-quoted token is text in Access
        let name = |i: usize| t.get(i).filter(|t| !t.text.starts_with('"')).and_then(|t| t.name());
        // where a column without the name of its table may come from
        let mentioned: HashSet<String> = (0..t.len()).filter_map(name).map(|n| n.to_lowercase()).collect();
        let through_query = mentioned.iter().any(|n| self.queries.contains(n));
        let sources: Vec<&HashSet<String>> = self.sheets.iter().filter(|(s, _)| through_query || mentioned.contains(*s)).map(|(_, c)| c).collect();
        let mut aliases: HashMap<String, String> = HashMap::new();
        for i in 0..t.len() {
            if let Some(sheet) = name(i).map(|n| n.to_lowercase()).filter(|n| self.sheets.contains_key(n)) {
                if let Some(alias) = name(i + 1 + usize::from(word(i + 1, "as"))) {
                    aliases.insert(alias.to_lowercase(), sheet);
                }
            }
        }
        let mut levels = vec![Level { clause: Clause::Other, function: None }];
        let mut out = Vec::new();
        for i in 0..t.len() {
            let clause = levels.last().map_or(Clause::Other, |l| l.clause);
            if punct(i, "(") {
                let function = i.checked_sub(1).and_then(name).map(|n| n.to_lowercase());
                levels.push(Level { clause, function });
                continue;
            }
            if punct(i, ")") {
                if levels.len() > 1 {
                    levels.pop();
                }
                continue;
            }
            let level = levels.last_mut().expect("the statement itself");
            if t[i].kind == Kind::Word {
                let next = match t[i].text.to_ascii_lowercase().as_str() {
                    "select" | "transform" => Some(Clause::List),
                    "from" | "join" => Some(Clause::From),
                    "where" | "on" | "group" | "order" | "having" | "pivot" | "using" => Some(Clause::Filter),
                    _ => None,
                };
                if let Some(next) = next {
                    level.clause = next;
                    if next == Clause::List {
                        level.function = None;
                    }
                    continue;
                }
            }
            // a table (`pay.name`), a function and a new name are no use of the column
            if !matches!(clause, Clause::List | Clause::Filter) || punct(i + 1, ".") || punct(i + 1, "(") || (i > 0 && word(i - 1, "as")) {
                continue;
            }
            let Some(column) = name(i) else { continue };
            let lower = column.to_lowercase();
            let mut start = i;
            while start >= 2 && punct(start - 1, ".") {
                start -= 2;
            }
            let table = (start < i).then(|| name(i - 2)).flatten().map(|q| q.to_lowercase());
            let table = table.and_then(|q| self.sheets.get(aliases.get(&q).unwrap_or(&q)));
            let secret = match table {
                Some(columns) => columns.contains(&lower),
                None => self.renamed.contains(&lower) || sources.iter().any(|columns| columns.contains(&lower)),
            };
            if !secret {
                continue;
            }
            let before = |w: &str| start > 0 && word(start - 1, w);
            let opens = ["select", "distinct", "distinctrow", "all", "percent"].iter().any(|w| before(w))
                || (start > 0 && punct(start - 1, ","))
                || (start >= 2 && t[start - 1].kind == Kind::Number && word(start - 2, "top"));
            let named = word(i + 1, "as") || name(i + 1).is_some_and(|n| !AFTER_ITEM.contains(&n.to_lowercase().as_str()));
            let closes = i + 1 == t.len() || named || [",", ")", ";"].iter().any(|p| punct(i + 1, p)) || AFTER_ITEM.iter().any(|w| word(i + 1, w));
            let plain = match level.function.as_deref() {
                None => opens && closes,
                Some("count") => start > 0 && punct(start - 1, "(") && punct(i + 1, ")"),
                Some(_) => false,
            };
            let alias = if named && plain { name(i + 1 + usize::from(word(i + 1, "as"))).map(|n| n.to_lowercase()) } else { None };
            out.push(Use { name: column, clause, plain, alias });
        }
        Ok(out)
    }
}
