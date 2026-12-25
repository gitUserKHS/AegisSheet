//! Loading, saving and reshaping data.

use crate::dataset::{clean_name, valid_name, Column, Columns, Dataset, TextOptions, Variable, MAX_OBS};
use crate::expr::{Env, Ex, Val};
use crate::more_cmds;
use crate::run::{groups, key_of, varlist, Ctx};
use crate::script::{self, Command};
use crate::table::{self, pad_left, pad_right};
use aegis_core::value::{CellCoord, Value};
use aegis_core::workbook::{SecretResults, Sheet};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The sheet area the data was read from.
#[derive(Clone, Debug)]
pub struct Source {
    pub sheet: String,
    pub top: u64,
    pub left: u32,
    /// rows including the header, and columns
    pub rows: u64,
    pub cols: u32,
    added_cols: BTreeSet<u32>,
    pub encrypted: bool,
    /// false when the column names live in the column settings and row `top` is already data
    pub header: bool,
}

// ---- loading ------------------------------------------------------------------------------------

/// `A1:C10` as (top, left, bottom, right).
fn parse_range(text: &str) -> Option<(u64, u32, u64, u32)> {
    let (a, b) = text.split_once(':')?;
    let a = CellCoord::from_a1(a.trim())?;
    let b = CellCoord::from_a1(b.trim())?;
    Some((a.row.min(b.row), a.col.min(b.col), a.row.max(b.row), a.col.max(b.col)))
}

/// The data, where it came from and the columns left out: the encrypted ones, and those with
/// results of formulas that read encrypted columns (`secret`).
fn read_area(sheet: &Sheet, range: Option<&str>, secret: &SecretResults) -> Result<(Dataset, Source, Vec<String>), String> {
    let (top, left, rows, cols) = match range {
        Some(text) => {
            let (r0, c0, r1, c1) = parse_range(text).ok_or_else(|| format!("invalid cell range {text}"))?;
            (r0, c0, r1 - r0 + 1, c1 - c0 + 1)
        }
        None => {
            let (rows, cols) = sheet.used_size();
            (0, 0, rows, cols)
        }
    };
    // a sheet imported from CSV has its names in the column settings, not in row 1
    let names = match range {
        None => sheet.schema_header(),
        Some(_) => sheet.titled_by_names(top, left, left + cols - 1).then(|| (left..left + cols).map(|c| sheet.column_title(c)).collect()),
    };
    if rows.saturating_mul(u64::from(cols)) > 5_000_000 || rows > MAX_OBS as u64 + 1 {
        return Err("the sheet is too large to load".into());
    }
    let results = secret.columns(sheet);
    let skip: Vec<bool> = (0..cols).map(|c| sheet.is_encrypted(left + c) || results.contains(&(left + c))).collect();
    let mut values = Vec::with_capacity(((rows + 1) * u64::from(cols)) as usize);
    if let Some(names) = &names {
        values.extend(names.iter().map(|n| Value::text(n.clone())));
    }
    for r in 0..rows {
        for c in 0..cols {
            values.push(if skip[c as usize] { Value::Empty } else { sheet.value(CellCoord::new(top + r, left + c)) });
        }
    }
    let table_rows = rows as usize + usize::from(names.is_some());
    let mut data = Dataset::from_table(table_rows, cols as usize, &values, &skip)?;
    for v in &mut data.vars {
        v.column = v.column.map(|c| c + left);
    }
    let hidden: Vec<String> = (0..cols).filter(|&c| skip[c as usize]).map(|c| aegis_core::value::col_name(left + c)).collect();
    let source =
        Source { sheet: sheet.name.clone(), top, left, rows, cols, added_cols: BTreeSet::new(), encrypted: !hidden.is_empty(), header: names.is_none() };
    Ok((data, source, hidden))
}

/// Makes a sheet (or a range of it) the data in memory.
pub fn load_sheet(ctx: &mut Ctx, name: &str, range: Option<&str>) -> Result<(), String> {
    let wb = ctx.wb.ok_or("no workbook is open")?;
    let sheet = wb.sheet(name).ok_or_else(|| format!("no sheet '{name}'"))?;
    let (data, source, hidden) = read_area(sheet, range, &wb.secret_results())?;
    if !hidden.is_empty() {
        ctx.print(&format!("(encrypted column(s) {} not loaded)", hidden.join(", ")));
    }
    ctx.s.data = data;
    ctx.s.source = Some(source);
    ctx.s.panel = None;
    ctx.s.time = None;
    Ok(())
}

/// A dataset named by `use`, `merge` or `append`: a sheet, `Sheet!A1:C9`, a `.dta` or `.csv` file.
fn read_source(ctx: &mut Ctx, name: &str) -> Result<(Dataset, Option<Source>), String> {
    let name = script::unquote(name);
    if let Some(data) = ctx.s.files.get(&name) {
        return Ok((data.clone(), None));
    }
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".dta") {
        let path = ctx.files.resolve(&name)?;
        return Ok((crate::dta_file::read(&read_file(&path, &name)?)?, None));
    }
    if lower.ends_with(".csv") || lower.ends_with(".tsv") || lower.ends_with(".txt") {
        let path = ctx.files.resolve(&name)?;
        let text = decode_text(&read_file(&path, &name)?)?;
        return Ok((Dataset::from_records(&delimited(&text, &Delimiter::guess(&name, &text))?, &Default::default())?, None));
    }
    let (sheet, range) = match name.split_once('!') {
        Some((s, r)) => (s.trim_matches('\''), Some(r)),
        None => (name.as_str(), None),
    };
    if let Some((w, s)) = ctx.wb.and_then(|w| Some((w, w.sheet(sheet)?))) {
        let (data, source, hidden) = read_area(s, range, &w.secret_results())?;
        if !hidden.is_empty() {
            ctx.print(&format!("(encrypted column(s) {} not loaded)", hidden.join(", ")));
        }
        return Ok((data, Some(source)));
    }
    if range.is_none() {
        if let Ok(path) = ctx.files.resolve(&format!("{name}.dta")) {
            if path.is_file() {
                return Ok((crate::dta_file::read(&read_file(&path, &name)?)?, None));
            }
        }
    }
    Err(format!("no sheet or file named '{name}'"))
}

fn read_file(path: &std::path::Path, shown: &str) -> Result<Vec<u8>, String> {
    let size = std::fs::metadata(path).map_err(|e| format!("cannot open {shown}: {e}"))?.len();
    if size > 100 * 1024 * 1024 {
        return Err(format!("{shown} is too large (limit 100 MB)"));
    }
    std::fs::read(path).map_err(|e| format!("cannot read {shown}: {e}"))
}

fn decode_text(bytes: &[u8]) -> Result<String, String> {
    let text = String::from_utf8(bytes.to_vec()).map_err(|_| "the file is not UTF-8 text")?;
    Ok(text.strip_prefix('\u{feff}').map(String::from).unwrap_or(text))
}

/// What separates the values of a text file: any of `chars` (repeats count once with `collapse`),
/// or one whole `text`.
struct Delimiter {
    chars: Vec<char>,
    text: Option<Vec<char>>,
    collapse: bool,
}

impl Delimiter {
    fn one(c: char) -> Delimiter {
        Delimiter { chars: vec![c], text: None, collapse: false }
    }

    /// `delimiters("chars"[, collapse | asstring])`; a comma may stand between the quotes.
    fn parse(option: &str) -> Result<Delimiter, String> {
        let t = option.trim();
        let (chars, rest) = if let Some(inner) = t.strip_prefix('"') {
            inner.split_once('"').ok_or("delimiters() has an unfinished quote")?
        } else {
            // unquoted: `;`, `tab`, or a lone comma
            match t.char_indices().skip(1).find(|c| c.1 == ',') {
                Some((at, _)) => (t[..at].trim_end(), &t[at..]),
                None => (t, ""),
            }
        };
        let mut out = match chars.to_ascii_lowercase().as_str() {
            "" => return Err("delimiters() is empty".into()),
            "tab" | "\\t" => Delimiter::one('\t'),
            "comma" => Delimiter::one(','),
            "space" => Delimiter::one(' '),
            "whitespace" => Delimiter { chars: vec![' ', '\t'], text: None, collapse: true },
            _ => Delimiter { chars: chars.replace("\\t", "\t").chars().collect(), text: None, collapse: false },
        };
        for word in rest.split([',', ' ']).filter(|w| !w.is_empty()) {
            match word {
                "collapse" => out.collapse = true,
                "asstring" => out.text = Some(std::mem::take(&mut out.chars)),
                other => return Err(format!("delimiters(): {other} is not supported (use collapse or asstring)")),
            }
        }
        Ok(out)
    }

    /// Without the option, a tab counts when the first line has one and no comma, as in Stata.
    fn guess(file: &str, text: &str) -> Delimiter {
        let first = text.lines().next().unwrap_or("");
        let tab = file.to_ascii_lowercase().ends_with(".tsv") || (first.contains('\t') && !first.contains(','));
        Delimiter::one(if tab { '\t' } else { ',' })
    }
}

fn delimited(text: &str, delimiter: &Delimiter) -> Result<Vec<Vec<String>>, String> {
    // a delimiter of several characters is read as one that no text file holds
    const WHOLE: char = '\u{10fffe}';
    let replaced;
    let (text, set) = match &delimiter.text {
        Some(whole) => {
            replaced = text.replace(&whole.iter().collect::<String>(), WHOLE.encode_utf8(&mut [0; 4]));
            (replaced.as_str(), vec![WHOLE])
        }
        None => (text, delimiter.chars.clone()),
    };
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    let mut cells = 0usize;
    while let Some(c) = chars.next() {
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    quoted = false;
                }
            } else {
                field.push(c);
            }
        } else if c == '"' && field.is_empty() {
            quoted = true;
        } else if set.contains(&c) {
            while delimiter.collapse && chars.peek().is_some_and(|n| set.contains(n)) {
                chars.next();
            }
            row.push(std::mem::take(&mut field));
            cells += 1;
        } else if c == '\n' {
            row.push(std::mem::take(&mut field));
            cells += 1;
            rows.push(std::mem::take(&mut row));
        } else if c != '\r' {
            field.push(c);
        }
        if cells > 5_000_000 {
            return Err("the file is too large".into());
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    Ok(rows)
}

pub fn use_data(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("clear", 5)])?;
    let (name, keep) = match &c.using {
        Some(file) => (file.clone(), Some(c.body.clone())),
        None => (c.body.clone(), None),
    };
    if name.trim().is_empty() {
        return Err("use needs a sheet or file name".into());
    }
    let (data, source) = read_source(ctx, name.trim())?;
    ctx.s.data = data;
    ctx.s.source = source;
    ctx.s.panel = None;
    ctx.s.time = None;
    if let Some(list) = keep.filter(|l| !l.trim().is_empty()) {
        let vars = ctx.varlist(&list)?;
        keep_vars(&mut ctx.s.data, &vars);
        // a partial load must not overwrite the whole source
        ctx.s.source = None;
    }
    if c.condition.is_some() || c.range.is_some() {
        let rows = ctx.selection(c)?;
        ctx.s.data.take_rows(&rows);
        ctx.s.source = None;
    }
    let (n, k) = (ctx.s.data.n, ctx.s.data.vars.len());
    ctx.print(&format!("({n} observations, {k} variables)"));
    Ok(())
}

pub fn import(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[
        ("clear", 5),
        ("delimiters", 5),
        ("varnames", 4),
        ("sheet", 5),
        ("firstrow", 8),
        ("encoding", 3),
        ("stringcols", 7),
        ("numericcols", 7),
        ("rowrange", 8),
        ("colrange", 8),
        ("case", 4),
    ])?;
    let mut words = script::words(&c.body).into_iter();
    let kind = words.next().unwrap_or_default();
    let file = c.using.clone().or_else(|| words.next().map(|w| script::unquote(&w))).ok_or("import needs a file name")?;
    let path = ctx.files.resolve(&file)?;
    let bytes = read_file(&path, &file)?;
    let data = match kind.as_str() {
        "delimited" | "delim" | "delimit" => {
            let text = decode_text(&bytes)?;
            let delimiter = match c.option("delimiters", 5) {
                Some(d) => Delimiter::parse(d)?,
                None => Delimiter::guess(&file, &text),
            };
            let mut records = delimited(&text, &delimiter)?;
            let columns = |name: &str, min: usize| -> Result<Columns, String> {
                Ok(match c.option(name, min).map(str::trim) {
                    None => Columns::default(),
                    Some("_all") => Columns { all: true, list: Vec::new() },
                    Some(list) => Columns { all: false, list: super::run::numlist(list)?.into_iter().map(|x| x as usize).collect() },
                })
            };
            let options = TextOptions { strings: columns("stringcols", 7)?, numbers: columns("numericcols", 7)? };
            cut_records(&mut records, c)?;
            let mut data = Dataset::from_records(&records, &options)?;
            match c.option("case", 4).map(str::trim) {
                Some("lower") => rename_all(&mut data, str::to_lowercase),
                Some("upper") => rename_all(&mut data, str::to_uppercase),
                Some("preserve") | None => {}
                Some(other) => return Err(format!("case({other}) is not supported (use lower, upper or preserve)")),
            }
            data
        }
        "excel" => {
            let (book, _) = aegis_io::xlsx::import(&bytes, &Default::default())?;
            let sheet = match c.option("sheet", 5) {
                Some(name) => book.sheet(&script::unquote(name)).ok_or_else(|| format!("{file} has no sheet {name}"))?,
                None => book.sheets().first().ok_or("the workbook has no sheets")?,
            };
            read_area(sheet, None, &book.secret_results())?.0
        }
        other => return Err(format!("import {other} is not supported (use delimited or excel)")),
    };
    ctx.s.data = data;
    ctx.s.data.vars.iter_mut().for_each(|v| v.column = None);
    ctx.s.source = None;
    ctx.s.panel = None;
    ctx.s.time = None;
    let (n, k) = (ctx.s.data.n, ctx.s.data.vars.len());
    ctx.print(&format!("({n} observations, {k} variables)"));
    Ok(())
}

/// `[from]:[to]`, 1-based; a lone number is where to start.
fn span(option: Option<&str>) -> Result<(usize, usize), String> {
    let Some(text) = option.map(str::trim) else { return Ok((1, usize::MAX)) };
    let (a, b) = text.split_once(':').unwrap_or((text, ""));
    let number = |s: &str, empty: usize| match s.trim() {
        "" => Ok(empty),
        s => s.parse::<usize>().ok().filter(|n| *n > 0).ok_or_else(|| format!("'{text}' is not a range (use first:last)")),
    };
    Ok((number(a, 1)?, number(b, usize::MAX)?))
}

/// Applies `varnames()`, `rowrange()` and `colrange()`: afterwards the first record holds the names.
fn cut_records(records: &mut Vec<Vec<String>>, c: &Command) -> Result<(), String> {
    let (top, bottom) = span(c.option("rowrange", 8))?;
    let (left, right) = span(c.option("colrange", 8))?;
    let names = match c.option("varnames", 4).map(str::trim) {
        Some("nonames") => None,
        Some(n) => Some(n.parse::<usize>().ok().filter(|n| *n > 0).ok_or("varnames() takes a row number or nonames")?),
        None => Some(1),
    };
    let width = records.iter().map(Vec::len).max().unwrap_or(0);
    let head = names.map_or_else(|| vec![String::new(); width], |n| records.get(n - 1).cloned().unwrap_or_default());
    let first = names.map_or(top, |n| top.max(n + 1));
    records.truncate(bottom.min(records.len()));
    records.drain(..(first - 1).min(records.len()));
    records.insert(0, head);
    if (left, right) != (1, usize::MAX) {
        for r in records.iter_mut() {
            r.truncate(right.min(r.len()));
            r.drain(..(left - 1).min(r.len()));
        }
    }
    Ok(())
}

/// Changes every variable name; one that would clash keeps its own.
fn rename_all(data: &mut Dataset, change: impl Fn(&str) -> String) {
    for i in 0..data.vars.len() {
        let name = change(&data.vars[i].name);
        if data.find(&name).is_none() {
            data.vars[i].name = name;
        }
    }
}

// ---- saving -------------------------------------------------------------------------------------

pub fn write_file(ctx: &mut Ctx, name: &str, bytes: &[u8], replace: bool) -> Result<(), String> {
    let path = ctx.files.resolve(name)?;
    if path.exists() && !replace {
        return Err(format!("file {name} already exists (add , replace)"));
    }
    std::fs::write(&path, bytes).map_err(|e| format!("cannot write {name}: {e}"))?;
    ctx.print(&format!("file {name} saved"));
    Ok(())
}

fn csv_text(data: &Dataset, delimiter: char, labels: bool) -> String {
    let mut out = String::new();
    for row in data.to_table(labels) {
        let fields: Vec<String> =
            row.iter().map(|v| aegis_io::csv::escape_field(&if v.is_empty() { String::new() } else { v.display() }, matches!(v, Value::Text(_)))).collect();
        out.push_str(&fields.join(&delimiter.to_string()));
        out.push('\n');
    }
    out
}

/// Writes the data to a new sheet (or one this run owns when `replace`).
fn write_sheet(ctx: &mut Ctx, name: &str, replace: bool) -> Result<(), String> {
    let table = ctx.s.data.to_table(true);
    write_table_sheet(ctx, name, &table, replace)?;
    ctx.print(&format!("{} observations written to sheet {name}", ctx.s.data.n));
    Ok(())
}

pub fn write_table_sheet(ctx: &mut Ctx, name: &str, table: &[Vec<Value>], replace: bool) -> Result<(), String> {
    let wb = ctx.wb.ok_or("no workbook is open")?;
    let exists = ctx.changes.has_sheet(wb, name);
    if exists && !replace {
        return Err(format!("sheet {name} already exists (add , replace)"));
    }
    if name.chars().any(|c| "[]:*?/\\".contains(c)) || name.chars().count() > 31 || name.trim().is_empty() {
        return Err(format!("{name} is not a valid sheet name"));
    }
    let queued = ctx.changes.new_sheets.iter().chain(&ctx.changes.replaced_sheets).any(|s| s.eq_ignore_ascii_case(name));
    ctx.changes.cells.retain(|w| !w.sheet.eq_ignore_ascii_case(name));
    if !queued {
        if exists {
            ctx.changes.replaced_sheets.push(name.to_string());
        } else {
            ctx.changes.new_sheets.push(name.to_string());
        }
    }
    ctx.changes.write_rows(name, CellCoord::new(0, 0), table);
    Ok(())
}

/// Does the cell already show this value? Then it is left alone, formulas included.
fn same(old: &Value, new: &Value) -> bool {
    match (old, new) {
        (Value::Error(_), Value::Empty) => true,
        (Value::Bool(b), n) => n.as_f64() == Some(f64::from(u8::from(*b))),
        (Value::Date(a), Value::Date(b)) => a.to_days() == b.to_days(),
        (Value::Text(a), Value::Text(b)) => a == b,
        (Value::Empty, Value::Empty) => true,
        (Value::Text(a), Value::Empty) => a.is_empty(),
        (a, b) => !a.is_empty() && !b.is_empty() && !matches!(a, Value::Text(_)) && !matches!(b, Value::Text(_)) && a.as_f64() == b.as_f64(),
    }
}

/// Writes the data back over the area it came from, touching only cells that changed.
fn write_back(ctx: &mut Ctx) -> Result<(), String> {
    let source = ctx.s.source.clone().ok_or("the data did not come from a sheet: give a name, e.g. save results.dta")?;
    if source.encrypted {
        return Err("the source sheet has encrypted columns or results of them, so rows cannot be written back; use: save NewSheetName".into());
    }
    let wb = ctx.wb.ok_or("no workbook is open")?;
    let sheet = wb.sheet(&source.sheet).ok_or_else(|| format!("sheet {} no longer exists", source.sheet))?;
    let right = source.left + source.cols;
    let mut next = right.max(sheet.used_size().1).max(source.added_cols.last().map_or(0, |col| col + 1));
    let previously_owned: BTreeSet<_> = (source.left..right).chain(source.added_cols.iter().copied()).collect();
    let mut taken = std::collections::HashSet::new();
    let columns: Vec<u32> = ctx
        .s
        .data
        .vars
        .iter()
        .map(|v| match v.column.filter(|c| previously_owned.contains(c) && taken.insert(*c)) {
            Some(c) => c,
            None => {
                next += 1;
                next - 1
            }
        })
        .collect();
    let table = ctx.s.data.to_table(true);
    // without a header row the records start at `top` and names go to the column settings
    let shift = u64::from(!source.header);
    let kept_rows = table.len() as u64 - shift;
    let covered_rows = source.rows.max(kept_rows);
    let covered_cols: BTreeSet<_> = previously_owned.iter().chain(&columns).copied().collect();
    // Each save diffs against the original workbook. Replace earlier writes for this area,
    // including edits that the current dataset has reverted back to the original value.
    ctx.changes.cells.retain(|w| {
        !w.sheet.eq_ignore_ascii_case(&source.sheet) || !(source.top..source.top + covered_rows).contains(&w.at.row) || !covered_cols.contains(&w.at.col)
    });
    if !source.header {
        ctx.changes.column_names.retain(|(sheet, col, _)| !sheet.eq_ignore_ascii_case(&source.sheet) || !covered_cols.contains(col));
    }
    let mut written = 0usize;
    for (i, &col) in columns.iter().enumerate() {
        let at = CellCoord::new(source.top, col);
        let header = if source.header { sheet.value(at).display() } else { sheet.column(col).map(|s| s.name.clone()).unwrap_or_default() };
        let name = &ctx.s.data.vars[i].name;
        // keep the original header text when it still stands for this variable
        if header.is_empty() || clean_name(&header, (col - source.left) as usize) != *name {
            if source.header {
                ctx.changes.write(&source.sheet, at, &Value::text(name.clone()));
                written += 1;
            } else {
                ctx.changes.column_names.push((source.sheet.clone(), col, name.clone()));
            }
        }
        for (r, row) in table.iter().enumerate().skip(1) {
            let at = CellCoord::new(source.top + r as u64 - shift, col);
            if !same(&sheet.value(at), &row[i]) {
                ctx.changes.write(&source.sheet, at, &row[i]);
                written += 1;
            }
        }
    }
    // clear what is left over: dropped observations and dropped variables
    for col in previously_owned {
        let kept = columns.contains(&col);
        let from = if kept { kept_rows } else { 0 };
        if !kept && !source.header && source.top == 0 {
            ctx.changes.column_names.push((source.sheet.clone(), col, aegis_core::value::col_name(col)));
        }
        for r in from..source.rows {
            let at = CellCoord::new(source.top + r, col);
            if !sheet.value(at).is_empty() {
                ctx.changes.write_input(&source.sheet, at, "");
                written += 1;
            }
        }
    }
    for (v, col) in ctx.s.data.vars.iter_mut().zip(columns) {
        v.column = Some(col);
    }
    let added_cols = covered_cols.range(right..).copied().collect();
    ctx.s.source = Some(Source { rows: covered_rows, added_cols, ..source.clone() });
    ctx.print(&format!("data written back to sheet {} ({written} cells changed)", source.sheet));
    Ok(())
}

/// Saves the data in memory under a name from `tempfile`.
fn keep_file(ctx: &mut Ctx, name: &str, replace: bool) -> Result<(), String> {
    if ctx.s.files.contains_key(name) && !replace {
        return Err("the temporary file already exists (add , replace)".into());
    }
    let cells: usize = ctx.s.files.values().map(|d| d.n * d.vars.len()).sum();
    if cells + ctx.s.data.n * ctx.s.data.vars.len() > 20_000_000 {
        return Err("the temporary files are too large".into());
    }
    let mut data = ctx.s.data.clone();
    data.sample.clear();
    ctx.s.files.insert(name.to_string(), data);
    Ok(())
}

pub fn save(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("replace", 7)])?;
    let name = script::unquote(&c.body);
    let replace = c.has("replace", 7);
    if name.is_empty() {
        if !replace {
            return Err("save without a name overwrites the source sheet: use save, replace".into());
        }
        return write_back(ctx);
    }
    if more_cmds::is_temporary_file(&name) {
        return keep_file(ctx, &name, replace);
    }
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".dta") {
        let bytes = crate::dta_file::write(&ctx.s.data)?;
        write_file(ctx, &name, &bytes, replace)
    } else if lower.ends_with(".csv") {
        let text = csv_text(&ctx.s.data, ',', true);
        write_file(ctx, &name, text.as_bytes(), replace)
    } else if replace && ctx.s.source.as_ref().is_some_and(|s| s.sheet.eq_ignore_ascii_case(&name)) {
        write_back(ctx)
    } else {
        write_sheet(ctx, &name, replace)
    }
}

pub fn export(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("replace", 7), ("delimiter", 5), ("nolabel", 7), ("sheetreplace", 12), ("firstrow", 8)])?;
    let mut words = script::words(&c.body).into_iter();
    let kind = words.next().unwrap_or_default();
    let name = c.using.clone().or_else(|| words.next().map(|w| script::unquote(&w))).ok_or("export needs a name")?;
    let replace = c.has("replace", 7) || c.has("sheetreplace", 12);
    match kind.as_str() {
        "delimited" | "delim" => {
            let delimiter = match c.option("delimiter", 5).map(script::unquote) {
                Some(d) if d == "tab" => '\t',
                Some(d) => d.chars().next().ok_or("empty delimiter")?,
                None => ',',
            };
            let text = csv_text(&ctx.s.data, delimiter, !c.has("nolabel", 7));
            write_file(ctx, &name, text.as_bytes(), replace)
        }
        "sheet" => write_sheet(ctx, &name, replace),
        other => Err(format!("export {other} is not supported (use delimited or sheet)")),
    }
}

pub fn clear(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    ctx.s.data = Dataset::default();
    ctx.s.source = None;
    ctx.s.panel = None;
    ctx.s.time = None;
    if c.body == "all" {
        ctx.s.locals.clear();
        ctx.s.globals.clear();
        ctx.s.scalars.clear();
        ctx.s.stored.clear();
        ctx.s.eststo.clear();
        ctx.s.estimate = None;
        ctx.clear_results();
        ctx.s.e.clear();
        ctx.s.e_mat.clear();
        ctx.s.matrices.clear();
        ctx.s.programs.clear();
        ctx.s.files.clear();
        ctx.s.posts.clear();
        ctx.s.preserved = None;
    }
    Ok(())
}

pub fn set(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    let words = script::words(&c.body);
    match words.first().map(String::as_str) {
        Some("obs") => {
            let n: usize = words.get(1).and_then(|w| w.parse().ok()).ok_or("set obs #")?;
            if n < ctx.s.data.n {
                return Err("the number of observations can only be increased".into());
            }
            if n > MAX_OBS || n.saturating_mul(ctx.s.data.vars.len().max(1)) > 5_000_000 {
                return Err("too many observations".into());
            }
            let before = ctx.s.data.n;
            ctx.s.data.extend(n);
            // an empty dataset with observations must not be replaced by the sheet
            if ctx.s.data.vars.is_empty() {
                ctx.s.source = None;
            }
            ctx.print(&format!("number of observations (_N) was {before}, now {n}"));
            Ok(())
        }
        Some("seed") => {
            let seed: u64 = words.get(1).and_then(|w| w.parse().ok()).ok_or("set seed #")?;
            ctx.s.rng = aegis_stem::rng::Rng::new(seed);
            Ok(())
        }
        _ => Err(format!("set {} is not supported", c.body)),
    }
}

pub fn preserve(ctx: &mut Ctx) -> Result<(), String> {
    if ctx.s.preserved.is_some() {
        return Err("already preserved".into());
    }
    ctx.ensure_data()?;
    ctx.s.preserved = Some((ctx.s.data.clone(), ctx.s.source.clone()));
    Ok(())
}

pub fn restore(ctx: &mut Ctx) -> Result<(), String> {
    let (data, source) = ctx.s.preserved.take().ok_or("nothing to restore")?;
    ctx.s.data = data;
    ctx.s.source = source;
    Ok(())
}

// ---- looking ------------------------------------------------------------------------------------

pub fn storage_type(c: &Column) -> String {
    match c {
        Column::Str(s) => format!("str{}", s.iter().map(String::len).max().unwrap_or(1).max(1)),
        Column::Num(x) => {
            if x.iter().filter(|v| !v.is_nan()).all(|v| v.fract() == 0.0 && v.abs() < 32_000.0) {
                "int".into()
            } else if x.iter().filter(|v| !v.is_nan()).all(|v| v.fract() == 0.0 && v.abs() < 2e9) {
                "long".into()
            } else {
                "double".into()
            }
        }
    }
}

pub fn describe(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("simple", 6), ("short", 5)])?;
    let vars = ctx.varlist_or_all(&c.body)?;
    let mut out = format!("\n  Observations: {}\n     Variables: {}\n", ctx.s.data.n, ctx.s.data.vars.len());
    let mut rows = vec![vec![Value::text("variable"), Value::text("type"), Value::text("format"), Value::text("value label"), Value::text("label")]];
    out.push_str(&"-".repeat(72));
    out.push('\n');
    out.push_str("Variable      Type     Format    Value label   Variable label\n");
    out.push_str(&"-".repeat(72));
    out.push('\n');
    for i in vars {
        let v = &ctx.s.data.vars[i];
        let kind = storage_type(&v.data);
        out.push_str(&format!(
            "{}  {}  {}  {}  {}\n",
            pad_right(&v.name, 12),
            pad_right(&kind, 7),
            pad_right(&v.format, 8),
            pad_right(&v.value_label, 12),
            v.label
        ));
        rows.push([&v.name, &kind, &v.format, &v.value_label, &v.label].iter().map(|s| Value::text(s.to_string())).collect());
    }
    out.push_str(&"-".repeat(72));
    ctx.print(&out);
    ctx.s.r.insert("N".into(), Val::Num(ctx.s.data.n as f64));
    ctx.s.r.insert("k".into(), Val::Num(ctx.s.data.vars.len() as f64));
    ctx.table = Some(rows);
    Ok(())
}

pub fn list(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("noobs", 5), ("clean", 5), ("separator", 3), ("nolabel", 5), ("abbreviate", 2)])?;
    let vars = ctx.varlist_or_all(&c.body)?;
    let rows = ctx.selection(c)?;
    let noobs = c.has("noobs", 5);
    let labels = !c.has("nolabel", 5);
    let shown = &rows[..rows.len().min(200)];
    let text: Vec<Vec<String>> = shown
        .iter()
        .map(|&r| {
            vars.iter()
                .map(|&v| {
                    let s = if labels {
                        ctx.s.data.display(v, r)
                    } else {
                        match ctx.column(v) {
                            Column::Num(x) => table::num(x[r]),
                            Column::Str(x) => x[r].clone(),
                        }
                    };
                    if s.chars().count() > 40 {
                        s.chars().take(38).chain("..".chars()).collect()
                    } else {
                        s
                    }
                })
                .collect()
        })
        .collect();
    let widths: Vec<usize> = vars
        .iter()
        .enumerate()
        .map(|(k, &v)| text.iter().map(|r| table::width(&r[k])).chain([table::width(&ctx.s.data.vars[v].name)]).max().unwrap_or(1))
        .collect();
    let number = shown.last().map_or(1, |r| (r + 1).to_string().len()).max(2);
    let mut out = String::new();
    let mut line = if noobs { String::new() } else { " ".repeat(number + 2) };
    for (k, &v) in vars.iter().enumerate() {
        line.push_str(&pad_left(&ctx.s.data.vars[v].name, widths[k]));
        line.push_str("  ");
    }
    out.push_str(line.trim_end());
    out.push('\n');
    for (row, &r) in text.iter().zip(shown) {
        let mut line = if noobs { String::new() } else { format!("{}. ", pad_left(&(r + 1).to_string(), number)) };
        for (k, s) in row.iter().enumerate() {
            line.push_str(&pad_left(s, widths[k]));
            line.push_str("  ");
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    if rows.len() > shown.len() {
        out.push_str(&format!("... {} more observations\n", rows.len() - shown.len()));
    }
    ctx.print(&out);
    let all = ctx.s.data.to_table(labels);
    let mut result: Vec<Vec<Value>> = vec![vars.iter().map(|&v| all[0][v].clone()).collect()];
    result.extend(rows.iter().map(|&r| vars.iter().map(|&v| all[r + 1][v].clone()).collect()));
    ctx.table = Some(result);
    Ok(())
}

pub fn count(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[])?;
    let n = ctx.selection(c)?.len();
    ctx.clear_results();
    ctx.s.r.insert("N".into(), Val::Num(n as f64));
    ctx.print(&format!("  {n}"));
    ctx.table = Some(vec![vec![Value::int(n as i64)]]);
    Ok(())
}

pub fn assert(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[])?;
    if ctx.s.data.is_empty() {
        if !ctx.evaluate(&c.body)?.truthy()? {
            return Err("assertion is false".into());
        }
        return Ok(());
    }
    let rows = ctx.selection(c)?;
    let values = evaluate_rows(ctx, &c.body, &rows)?;
    let mut failed = 0;
    for v in values {
        if !v.truthy()? {
            failed += 1;
        }
    }
    if failed > 0 {
        return Err(format!("{failed} contradictions in {} observations; assertion is false", rows.len()));
    }
    Ok(())
}

/// An expression on the given observations (in their by-group when one is active).
pub fn evaluate_rows(ctx: &mut Ctx, expression: &str, rows: &[usize]) -> Result<Vec<Val>, String> {
    let (ex, slots) = ctx.compile(expression)?;
    let time = ctx.time_index()?;
    let (start, len) = ctx.group.unwrap_or((0, ctx.s.data.n));
    let mut rng = ctx.s.rng.clone();
    let mut env = Env::new(&ctx.s.data, time.as_ref(), &mut rng, slots);
    env.set_group(start, len);
    let mut out = Vec::with_capacity(rows.len());
    for &r in rows {
        env.row = r;
        out.push(env.eval(&ex)?);
    }
    ctx.s.rng = rng;
    Ok(out)
}

// ---- generate / replace -------------------------------------------------------------------------

/// `[type] name = expression`
fn assignment(body: &str) -> Result<(Option<&str>, &str, &str), String> {
    let (left, right) = body.split_once('=').ok_or("expected: name = expression")?;
    let words: Vec<&str> = left.split_whitespace().collect();
    match words.as_slice() {
        [name] => Ok((None, name, right.trim())),
        [kind, name] if matches!(*kind, "byte" | "int" | "long" | "float" | "double" | "strL") || kind.starts_with("str") => {
            Ok((Some(kind), name, right.trim()))
        }
        _ => Err("expected: name = expression".into()),
    }
}

/// Evaluates row by row, storing each result at once so that `x[_n-1]` sees new values.
fn fill(
    ctx: &mut Ctx,
    var: usize,
    ex: &Ex,
    slots: usize,
    condition: Option<&(Ex, usize)>,
    groups: &[(usize, usize)],
    range: Option<&[usize]>,
) -> Result<usize, String> {
    let time = ctx.time_index()?;
    let mut rng = ctx.s.rng.clone();
    let mut sums = vec![0.0; slots];
    let mut condition_sums = vec![0.0; condition.map_or(0, |c| c.1)];
    let mut captures = Vec::new();
    let mut changed = 0;
    let allowed: Option<std::collections::HashSet<usize>> = range.map(|r| r.iter().copied().collect());
    for &(start, len) in groups {
        sums.iter_mut().for_each(|s| *s = 0.0);
        condition_sums.iter_mut().for_each(|s| *s = 0.0);
        for row in start..start + len {
            if row % 4096 == 0 {
                ctx.step()?;
            }
            if allowed.as_ref().is_some_and(|a| !a.contains(&row)) {
                continue;
            }
            let value = {
                let mut env = Env::new(&ctx.s.data, time.as_ref(), &mut rng, 0);
                env.start = start;
                env.len = len;
                env.row = row;
                env.captures = std::mem::take(&mut captures);
                let selected = match condition {
                    Some((c, _)) => {
                        env.sums = std::mem::take(&mut condition_sums);
                        let keep = env.eval(c)?.truthy()?;
                        condition_sums = std::mem::take(&mut env.sums);
                        keep
                    }
                    None => true,
                };
                let value = if selected {
                    env.sums = std::mem::take(&mut sums);
                    let v = env.eval(ex)?;
                    sums = std::mem::take(&mut env.sums);
                    Some(v)
                } else {
                    None
                };
                captures = std::mem::take(&mut env.captures);
                value
            };
            let Some(value) = value else { continue };
            match (&mut ctx.s.data.vars[var].data, value) {
                (Column::Num(v), Val::Num(x)) => {
                    if !(v[row] == x || (v[row].is_nan() && x.is_nan())) {
                        changed += 1;
                    }
                    v[row] = x;
                }
                (Column::Str(v), Val::Str(s)) => {
                    if v[row] != s {
                        changed += 1;
                    }
                    v[row] = s;
                }
                _ => return Err("type mismatch".into()),
            }
        }
    }
    ctx.s.rng = rng;
    Ok(changed)
}

fn generate_in(ctx: &mut Ctx, c: &Command, grouped: &[(usize, usize)]) -> Result<(), String> {
    c.allow(&[])?;
    let (kind, name, expression) = assignment(&c.body)?;
    valid_name(name)?;
    if ctx.s.data.find(name).is_some() {
        return Err(format!("variable {name} already defined"));
    }
    let (ex, slots) = ctx.compile(expression)?;
    let condition = c.condition.as_deref().map(|t| ctx.compile(t)).transpose()?;
    let range = match &c.range {
        Some(_) => Some(ctx.selection(&Command { condition: None, ..c.clone() })?),
        None => None,
    };
    let n = ctx.s.data.n;
    let string = match kind {
        Some(k) => k.starts_with("str"),
        None if n == 0 => false,
        None => {
            let time = ctx.time_index()?;
            let mut rng = ctx.s.rng.clone();
            let mut env = Env::new(&ctx.s.data, time.as_ref(), &mut rng, slots);
            matches!(env.eval(&ex)?, Val::Str(_))
        }
    };
    let empty = if string { Column::Str(vec![String::new(); n]) } else { Column::Num(vec![f64::NAN; n]) };
    let var = ctx.s.data.add(Variable::new(name, empty))?;
    if let Err(e) = fill(ctx, var, &ex, slots, condition.as_ref(), grouped, range.as_deref()) {
        ctx.s.data.vars.remove(var);
        return Err(e);
    }
    let missing = (0..ctx.s.data.n).filter(|&i| ctx.column(var).is_missing(i)).count();
    if missing > 0 {
        ctx.print(&format!("({missing} missing values generated)"));
    }
    Ok(())
}

pub fn generate(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    let group = ctx.group.unwrap_or((0, ctx.s.data.n));
    generate_in(ctx, c, &[group])
}

fn replace_in(ctx: &mut Ctx, c: &Command, grouped: &[(usize, usize)]) -> Result<(), String> {
    c.allow(&[("nopromote", 9)])?;
    let (_, name, expression) = assignment(&c.body)?;
    let var = ctx.s.data.index_of(name)?;
    let (ex, slots) = ctx.compile(expression)?;
    let condition = c.condition.as_deref().map(|t| ctx.compile(t)).transpose()?;
    let range = match &c.range {
        Some(_) => Some(ctx.selection(&Command { condition: None, ..c.clone() })?),
        None => None,
    };
    let backup = ctx.s.data.vars[var].data.clone();
    match fill(ctx, var, &ex, slots, condition.as_ref(), grouped, range.as_deref()) {
        Ok(changed) => {
            ctx.print(&format!("({changed} real changes made)"));
            Ok(())
        }
        Err(e) => {
            ctx.s.data.vars[var].data = backup;
            Err(e)
        }
    }
}

pub fn replace(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    let group = ctx.group.unwrap_or((0, ctx.s.data.n));
    replace_in(ctx, c, &[group])
}

/// `by g: generate/replace/egen`
pub fn generate_by(ctx: &mut Ctx, c: &Command, name: &str, grouped: &[(usize, usize)]) -> Result<(), String> {
    match name {
        "generate" => generate_in(ctx, c, grouped),
        "replace" => replace_in(ctx, c, grouped),
        _ => {
            let sets: Vec<Vec<usize>> = grouped.iter().map(|&(s, l)| (s..s + l).collect()).collect();
            egen_in(ctx, c, Some(sets))
        }
    }
}

// ---- egen ---------------------------------------------------------------------------------------

pub fn egen(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    egen_in(ctx, c, None)
}

fn median(sorted: &[f64]) -> f64 {
    percentile(sorted, 50.0)
}

/// Stata's default percentile: the average of the two neighbours when n*p/100 is whole.
pub fn percentile(sorted: &[f64], p: f64) -> f64 {
    let n = sorted.len();
    if n == 0 {
        return f64::NAN;
    }
    let h = n as f64 * p / 100.0;
    let k = h.floor() as usize;
    if (h - h.floor()).abs() < 1e-10 && k >= 1 && k < n {
        (sorted[k - 1] + sorted[k]) / 2.0
    } else {
        sorted[k.min(n - 1)]
    }
}

pub fn sorted_present(values: impl Iterator<Item = f64>) -> Vec<f64> {
    let mut v: Vec<f64> = values.filter(|x| !x.is_nan()).collect();
    v.sort_by(f64::total_cmp);
    v
}

fn mean(x: &[f64]) -> f64 {
    if x.is_empty() {
        f64::NAN
    } else {
        x.iter().sum::<f64>() / x.len() as f64
    }
}

fn sd(x: &[f64]) -> f64 {
    if x.len() < 2 {
        return f64::NAN;
    }
    let m = mean(x);
    (x.iter().map(|v| (v - m) * (v - m)).sum::<f64>() / (x.len() - 1) as f64).sqrt()
}

/// One summary of the sorted non-missing values, used by `egen`, `collapse` and `tabstat`.
pub fn statistic(name: &str, sorted: &[f64]) -> Result<f64, String> {
    let n = sorted.len();
    let m = mean(sorted);
    let sum_sq = |power: i32| sorted.iter().map(|v| (v - m).powi(power)).sum::<f64>() / n.max(1) as f64;
    Ok(match name {
        "mean" => m,
        "median" | "p50" => median(sorted),
        "sd" => sd(sorted),
        "variance" | "var" => sd(sorted).powi(2),
        "semean" | "semeannormal" => sd(sorted) / (n as f64).sqrt(),
        "sum" | "total" => sorted.iter().sum(),
        "count" | "n" | "N" => n as f64,
        "min" => sorted.first().copied().unwrap_or(f64::NAN),
        "max" => sorted.last().copied().unwrap_or(f64::NAN),
        "range" => sorted.last().copied().unwrap_or(f64::NAN) - sorted.first().copied().unwrap_or(f64::NAN),
        "iqr" => percentile(sorted, 75.0) - percentile(sorted, 25.0),
        "cv" => sd(sorted) / m,
        "skewness" => sum_sq(3) / sum_sq(2).powf(1.5),
        "kurtosis" => sum_sq(4) / sum_sq(2).powi(2),
        other => match other.strip_prefix('p').and_then(|p| p.parse::<u32>().ok()) {
            Some(p) if (1..100).contains(&p) => percentile(sorted, f64::from(p)),
            _ => return Err(format!("unknown statistic {other}")),
        },
    })
}

fn egen_in(ctx: &mut Ctx, c: &Command, by: Option<Vec<Vec<usize>>>) -> Result<(), String> {
    c.allow(&[
        ("by", 2),
        ("p", 1),
        ("field", 5),
        ("track", 5),
        ("unique", 6),
        ("missing", 7),
        ("punct", 5),
        ("decode", 6),
        ("label", 5),
        ("values", 1),
        ("at", 2),
        ("group", 1),
        ("icodes", 2),
        ("minmode", 4),
        ("maxmode", 4),
        ("prop", 4),
        ("strok", 5),
    ])?;
    let (kind, name, call) = assignment(&c.body)?;
    valid_name(name)?;
    if ctx.s.data.find(name).is_some() {
        return Err(format!("variable {name} already defined"));
    }
    let open = call.find('(').ok_or("egen needs a function: name = fcn(...)")?;
    let function = call[..open].trim();
    let argument = call[open + 1..].trim_end().strip_suffix(')').ok_or("egen: missing )")?.trim();
    let n = ctx.s.data.n;
    let rows = ctx.selection(c)?;
    let selected: std::collections::HashSet<usize> = rows.iter().copied().collect();
    let sets: Vec<Vec<usize>> = match (by, c.option("by", 2)) {
        (Some(sets), _) => sets.into_iter().map(|s| s.into_iter().filter(|i| selected.contains(i)).collect()).collect(),
        (None, Some(list)) => {
            let keys = ctx.varlist(list)?;
            groups(&ctx.s.data, &keys, &rows)
        }
        (None, None) => vec![rows.clone()],
    };
    let mut out = vec![f64::NAN; n];
    let result = match function {
        "group" => {
            let keys = ctx.varlist(argument)?;
            let usable: Vec<usize> = rows.iter().copied().filter(|&i| c.has("missing", 7) || keys.iter().all(|&k| !ctx.column(k).is_missing(i))).collect();
            for (g, members) in groups(&ctx.s.data, &keys, &usable).iter().enumerate() {
                members.iter().for_each(|&i| out[i] = (g + 1) as f64);
            }
            Column::Num(out)
        }
        "tag" => {
            let keys = ctx.varlist(argument)?;
            rows.iter().for_each(|&i| out[i] = 0.0);
            for members in groups(&ctx.s.data, &keys, &rows) {
                if keys.iter().all(|&k| !ctx.column(k).is_missing(members[0])) {
                    out[members.iter().copied().min().unwrap_or(0)] = 1.0;
                }
            }
            Column::Num(out)
        }
        "rowmiss" | "rownonmiss" => {
            // strings count, too
            let list = ctx.varlist(argument)?;
            for &i in &rows {
                out[i] = list.iter().filter(|&&v| ctx.column(v).is_missing(i) == (function == "rowmiss")).count() as f64;
            }
            Column::Num(out)
        }
        "rowfirst" | "rowlast" | "anycount" | "anymatch" | "anyvalue" | "diff" => {
            let list = ctx.numeric_list(argument)?;
            let wanted = match (function, c.option("values", 1)) {
                ("anycount" | "anymatch" | "anyvalue", Some(v)) => crate::run::numlist(v)?,
                ("anycount" | "anymatch" | "anyvalue", None) => return Err(format!("egen {function}() needs values(numbers)")),
                _ => Vec::new(),
            };
            for &i in &rows {
                let mut values = Vec::with_capacity(list.len());
                for &v in &list {
                    values.push(ctx.s.data.vars[v].numbers()?[i]);
                }
                let hits = values.iter().filter(|x| wanted.contains(x)).count();
                out[i] = match function {
                    "rowfirst" => values.iter().copied().find(|x| !x.is_nan()).unwrap_or(f64::NAN),
                    "rowlast" => values.iter().rev().copied().find(|x| !x.is_nan()).unwrap_or(f64::NAN),
                    "anycount" => hits as f64,
                    "anymatch" => f64::from(u8::from(hits > 0)),
                    "anyvalue" => values.first().copied().filter(|x| wanted.contains(x)).unwrap_or(f64::NAN),
                    _ => f64::from(u8::from(values.iter().any(|x| crate::dataset::compare_numbers(*x, values[0]).is_ne()))),
                };
            }
            Column::Num(out)
        }
        "cut" => {
            let var = ctx.s.data.index_of(argument)?;
            let x = ctx.s.data.vars[var].numbers()?.to_vec();
            if let Some(list) = c.option("at", 2) {
                let at = crate::run::numlist(list)?;
                if at.len() < 2 || at.windows(2).any(|w| !(w[0] < w[1])) {
                    return Err("at() needs increasing numbers".into());
                }
                for &i in &rows {
                    // each interval holds its lower limit; the last limit belongs to none
                    let k = at.partition_point(|a| *a <= x[i]);
                    if x[i] >= at[0] && k < at.len() {
                        out[i] = if c.has("icodes", 2) { (k - 1) as f64 } else { at[k - 1] };
                    }
                }
            } else {
                let g: usize = c.option("group", 1).and_then(|g| g.parse().ok()).filter(|g| *g > 1).ok_or("egen cut() needs at(numbers) or group(#)")?;
                let sorted = sorted_present(rows.iter().map(|&i| x[i]));
                let limits: Vec<f64> = (1..g).map(|k| percentile(&sorted, 100.0 * k as f64 / g as f64)).collect();
                for &i in rows.iter().filter(|&&i| !x[i].is_nan()) {
                    out[i] = limits.iter().filter(|l| x[i] >= **l).count() as f64;
                }
            }
            Column::Num(out)
        }
        "rowmean" | "rowtotal" | "rowmin" | "rowmax" | "rowsd" | "rowmedian" => {
            let list = ctx.numeric_list(argument)?;
            for &i in &rows {
                let mut values = Vec::with_capacity(list.len());
                for &v in &list {
                    values.push(ctx.s.data.vars[v].numbers()?[i]);
                }
                let present = sorted_present(values.into_iter());
                out[i] = match function {
                    "rowtotal" if present.is_empty() && c.has("missing", 7) => f64::NAN,
                    "rowtotal" => present.iter().sum(),
                    other => statistic(&other[3..], &present)?,
                };
            }
            Column::Num(out)
        }
        "concat" => {
            let list = ctx.varlist(argument)?;
            let punct = c.option("punct", 5).map(script::unquote).unwrap_or_default();
            let mut text = vec![String::new(); n];
            for &i in &rows {
                let parts: Vec<String> = list.iter().map(|&v| if ctx.column(v).is_missing(i) { String::new() } else { ctx.s.data.display(v, i) }).collect();
                text[i] = parts.join(&punct);
            }
            Column::Str(text)
        }
        "seq" => {
            for members in &sets {
                for (k, &i) in members.iter().enumerate() {
                    out[i] = (k + 1) as f64;
                }
            }
            Column::Num(out)
        }
        _ => {
            let values = evaluate_rows(ctx, argument, &(0..n).collect::<Vec<_>>())?;
            let mut x = Vec::with_capacity(n);
            for v in &values {
                x.push(match (function, v) {
                    ("count", Val::Str(s)) => {
                        if s.is_empty() {
                            f64::NAN
                        } else {
                            1.0
                        }
                    }
                    _ => v.num()?,
                });
            }
            let mut several = false;
            let p: f64 = c.option("p", 1).map_or(Ok(50.0), |s| s.parse().map_err(|_| "p() needs a number"))?;
            for members in &sets {
                let sorted = sorted_present(members.iter().map(|&i| x[i]));
                match function {
                    "rank" => {
                        for &i in members {
                            if !x[i].is_nan() {
                                let below = sorted.partition_point(|v| *v < x[i]);
                                let upto = sorted.partition_point(|v| *v <= x[i]);
                                out[i] = if c.has("track", 5) {
                                    (below + 1) as f64
                                } else if c.has("field", 5) {
                                    (sorted.len() - upto + 1) as f64
                                } else {
                                    (below + 1 + upto) as f64 / 2.0
                                };
                            }
                        }
                    }
                    "pc" | "prop" => {
                        let total: f64 = sorted.iter().sum();
                        let factor = if function == "pc" && !c.has("prop", 4) { 100.0 } else { 1.0 };
                        members.iter().for_each(|&i| out[i] = factor * x[i] / total);
                    }
                    "std" => {
                        let (m, s) = (mean(&sorted), sd(&sorted));
                        members.iter().for_each(|&i| out[i] = (x[i] - m) / s);
                    }
                    _ => {
                        let value = match function {
                            "pctile" => percentile(&sorted, p),
                            "mode" => {
                                let mut best: (Vec<f64>, usize) = (Vec::new(), 0);
                                let mut i = 0;
                                while i < sorted.len() {
                                    let run = sorted[i..].partition_point(|v| *v == sorted[i]);
                                    if run > best.1 {
                                        best = (vec![sorted[i]], run);
                                    } else if run == best.1 {
                                        best.0.push(sorted[i]);
                                    }
                                    i += run.max(1);
                                }
                                // several modes are none, unless one of them is asked for
                                match best.0.as_slice() {
                                    [one] => *one,
                                    [first, ..] if c.has("minmode", 4) => *first,
                                    [.., last] if c.has("maxmode", 4) => *last,
                                    _ => {
                                        several = !best.0.is_empty();
                                        f64::NAN
                                    }
                                }
                            }
                            "mad" | "mdev" => {
                                let center = if function == "mad" { median(&sorted) } else { mean(&sorted) };
                                let away = sorted_present(sorted.iter().map(|v| (v - center).abs()));
                                if function == "mad" {
                                    median(&away)
                                } else {
                                    mean(&away)
                                }
                            }
                            "mean" | "median" | "sd" | "min" | "max" | "sum" | "total" | "count" | "iqr" | "skew" | "kurt" => statistic(
                                match function {
                                    "skew" => "skewness",
                                    "kurt" => "kurtosis",
                                    other => other,
                                },
                                &sorted,
                            )?,
                            other => return Err(format!("egen function {other}() is not supported")),
                        };
                        members.iter().for_each(|&i| out[i] = value);
                    }
                }
            }
            if several {
                ctx.print("(at least one group has multiple modes; the result is missing there. Use minmode or maxmode)");
            }
            Column::Num(out)
        }
    };
    let _ = kind;
    ctx.s.data.add(Variable::new(name, result))?;
    Ok(())
}

// ---- variables and observations -----------------------------------------------------------------

fn keep_vars(data: &mut Dataset, keep: &[usize]) {
    let mut i = 0;
    data.vars.retain(|_| {
        let k = keep.contains(&i);
        i += 1;
        k
    });
}

pub fn drop_keep(ctx: &mut Ctx, c: &Command, keep: bool) -> Result<(), String> {
    c.allow(&[])?;
    let verb = if keep { "keep" } else { "drop" };
    if c.condition.is_some() || c.range.is_some() {
        if !c.body.is_empty() {
            return Err(format!("{verb} takes a variable list or if/in, not both"));
        }
        let selected: std::collections::HashSet<usize> = ctx.selection(c)?.into_iter().collect();
        if let Some((start, len)) = ctx.group {
            // the groups still to come are known by their observation numbers
            ctx.doomed.extend((start..start + len).filter(|i| selected.contains(i) != keep));
            return Ok(());
        }
        let rows: Vec<usize> = (0..ctx.s.data.n).filter(|i| selected.contains(i) == keep).collect();
        let dropped = ctx.s.data.n - rows.len();
        ctx.s.data.take_rows(&rows);
        ctx.print(&format!("({dropped} observations deleted)"));
        return Ok(());
    }
    if c.body.is_empty() {
        return Err(format!("{verb} needs variables or an if condition"));
    }
    let list = ctx.varlist(&c.body)?;
    let kept: Vec<usize> = (0..ctx.s.data.vars.len()).filter(|i| list.contains(i) == keep).collect();
    keep_vars(&mut ctx.s.data, &kept);
    if kept.is_empty() {
        ctx.s.data.n = 0;
    }
    Ok(())
}

pub fn rename(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("upper", 5), ("lower", 5)])?;
    let words = script::words(&c.body);
    let group = |w: &str| w.trim_start_matches('(').trim_end_matches(')').split_whitespace().map(String::from).collect::<Vec<_>>();
    let (old, new): (Vec<usize>, Vec<String>) = if c.has("upper", 5) || c.has("lower", 5) {
        let vars = ctx.varlist(&c.body)?;
        let names =
            vars.iter().map(|&i| if c.has("upper", 5) { ctx.s.data.vars[i].name.to_uppercase() } else { ctx.s.data.vars[i].name.to_lowercase() }).collect();
        (vars, names)
    } else if words.len() == 2 {
        let first = group(&words[0]);
        let mut old = Vec::new();
        for name in &first {
            old.push(ctx.s.data.index_of(name)?);
        }
        (old, group(&words[1]))
    } else {
        return Err("rename old new".into());
    };
    if old.len() != new.len() {
        return Err("rename: the two lists differ in length".into());
    }
    for name in &new {
        valid_name(name)?;
    }
    let mut names: Vec<String> = ctx.s.data.vars.iter().map(|v| v.name.clone()).collect();
    for (&i, name) in old.iter().zip(&new) {
        names[i] = name.clone();
    }
    let mut seen = std::collections::HashSet::new();
    if let Some(duplicate) = names.iter().find(|n| !seen.insert(n.as_str())) {
        return Err(format!("variable {duplicate} already defined"));
    }
    for (v, name) in ctx.s.data.vars.iter_mut().zip(names) {
        v.name = name;
    }
    Ok(())
}

/// Stable sort by (variable, descending).
pub fn sort_by(data: &mut Dataset, keys: &[(usize, bool)]) {
    let mut order: Vec<usize> = (0..data.n).collect();
    order.sort_by(|&a, &b| {
        keys.iter()
            .map(|&(v, descending)| {
                let o = data.vars[v].data.compare(a, b);
                if descending {
                    o.reverse()
                } else {
                    o
                }
            })
            .find(|o| o.is_ne())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    data.take_rows(&order);
}

pub fn sort(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("stable", 6)])?;
    let keys: Vec<(usize, bool)> = ctx.varlist(&c.body)?.into_iter().map(|v| (v, false)).collect();
    if keys.is_empty() {
        return Err("sort needs a variable".into());
    }
    sort_by(&mut ctx.s.data, &keys);
    Ok(())
}

pub fn gsort(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("mfirst", 1), ("generate", 1), ("stable", 6)])?;
    let mut keys = Vec::new();
    for word in c.body.split_whitespace() {
        let (descending, name) = match word.strip_prefix('-') {
            Some(n) => (true, n),
            None => (false, word.strip_prefix('+').unwrap_or(word)),
        };
        keys.push((ctx.s.data.index_of(name)?, descending));
    }
    if keys.is_empty() {
        return Err("gsort needs a variable".into());
    }
    // missing values stay last in descending order, too, unless mfirst puts them first
    let first = c.has("mfirst", 1);
    let data = &ctx.s.data;
    let compare = |a: usize, b: usize| {
        keys.iter()
            .map(|&(v, descending)| {
                let x = &data.vars[v].data;
                match (descending && !first, x.is_missing(a), x.is_missing(b)) {
                    (true, true, true) => std::cmp::Ordering::Equal,
                    (true, a, b) if a != b => a.cmp(&b),
                    _ if descending => x.compare(b, a),
                    _ => x.compare(a, b),
                }
            })
            .find(|o| o.is_ne())
            .unwrap_or(std::cmp::Ordering::Equal)
    };
    let mut order: Vec<usize> = (0..data.n).collect();
    order.sort_by(|&a, &b| compare(a, b));
    let mut group = Vec::with_capacity(order.len());
    let mut k = 0.0;
    for (i, &row) in order.iter().enumerate() {
        if i == 0 || compare(order[i - 1], row).is_ne() {
            k += 1.0;
        }
        group.push(k);
    }
    ctx.s.data.take_rows(&order);
    if let Some(name) = c.option("generate", 1) {
        valid_name(name)?;
        ctx.s.data.add(Variable::new(name, Column::Num(group)))?;
    }
    Ok(())
}

pub fn order(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("last", 4), ("first", 5), ("alphabetic", 5)])?;
    let mut list = ctx.varlist(&c.body)?;
    list.dedup();
    if c.has("alphabetic", 5) {
        list.sort_by(|&a, &b| ctx.s.data.vars[a].name.cmp(&ctx.s.data.vars[b].name));
    }
    let rest: Vec<usize> = (0..ctx.s.data.vars.len()).filter(|i| !list.contains(i)).collect();
    let arrangement: Vec<usize> = if c.has("last", 4) { rest.into_iter().chain(list).collect() } else { list.into_iter().chain(rest).collect() };
    let mut vars: Vec<Option<Variable>> = std::mem::take(&mut ctx.s.data.vars).into_iter().map(Some).collect();
    ctx.s.data.vars = arrangement.into_iter().filter_map(|i| vars[i].take()).collect();
    // a new order is written back in that order
    let mut columns: Vec<u32> = ctx.s.data.vars.iter().filter_map(|v| v.column).collect();
    columns.sort_unstable();
    let mut next = columns.into_iter();
    for v in &mut ctx.s.data.vars {
        if v.column.is_some() {
            v.column = next.next();
        }
    }
    Ok(())
}

pub fn format(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    let words = script::words(&c.body);
    let format = words.iter().find(|w| w.starts_with('%')).ok_or("format varlist %fmt")?.clone();
    let names: Vec<&str> = words.iter().filter(|w| !w.starts_with('%')).map(String::as_str).collect();
    for i in ctx.varlist(&names.join(" "))? {
        let v = &mut ctx.s.data.vars[i];
        if format.starts_with("%t") && matches!(v.data, Column::Str(_)) {
            return Err(format!("{0} holds text, not dates; make a date first: generate d = date({0}, \"YMD\")", v.name));
        }
        v.format = format.clone();
    }
    Ok(())
}

// ---- labels and types ---------------------------------------------------------------------------

pub fn label(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    // labels are quoted text, so parse the whole line here rather than as options
    let words = script::words(&c.body);
    let what = words.first().cloned().unwrap_or_default();
    match what.as_str() {
        "variable" | "var" => {
            let var = ctx.s.data.index_of(words.get(1).ok_or("label variable name \"text\"")?)?;
            ctx.s.data.vars[var].label = words.get(2).map(|w| script::unquote(w)).unwrap_or_default().chars().take(80).collect();
            Ok(())
        }
        "define" | "def" => {
            c.allow(&[("add", 3), ("modify", 6), ("replace", 7)])?;
            let name = words.get(1).ok_or("label define name # \"text\" ...")?.clone();
            valid_name(&name)?;
            if ctx.s.data.value_labels.contains_key(&name) && !c.has("add", 3) && !c.has("modify", 6) && !c.has("replace", 7) {
                return Err(format!("label {name} already defined"));
            }
            let mut map = if c.has("add", 3) || c.has("modify", 6) { ctx.s.data.value_labels.get(&name).cloned().unwrap_or_default() } else { BTreeMap::new() };
            for pair in words[2..].chunks(2) {
                let [value, text] = pair else { return Err("label define needs pairs of value and text".into()) };
                let value: i64 = value.parse().map_err(|_| format!("{value} is not a whole number"))?;
                map.insert(value, script::unquote(text));
            }
            ctx.s.data.value_labels.insert(name, map);
            Ok(())
        }
        "values" | "val" => {
            if words.len() < 2 {
                return Err("label values varlist labelname".into());
            }
            let (list, name) = if words.len() == 2 { (&words[1..2], String::new()) } else { (&words[1..words.len() - 1], words[words.len() - 1].clone()) };
            let name = if name == "." { String::new() } else { name };
            for i in ctx.varlist(&list.join(" "))? {
                ctx.s.data.vars[i].numbers()?;
                ctx.s.data.vars[i].value_label = name.clone();
            }
            Ok(())
        }
        "list" => {
            let mut out = String::new();
            for (name, map) in &ctx.s.data.value_labels {
                if words.len() > 1 && !words[1..].contains(name) {
                    continue;
                }
                out.push_str(&format!("{name}:\n"));
                for (v, text) in map {
                    out.push_str(&format!("{} {text}\n", pad_left(&v.to_string(), 12)));
                }
            }
            ctx.print(&out);
            Ok(())
        }
        "drop" => {
            for name in &words[1..] {
                ctx.s.data.value_labels.remove(name);
            }
            Ok(())
        }
        other => Err(format!("label {other} is not supported")),
    }
}

fn target(c: &Command) -> Result<&str, String> {
    c.option("generate", 1).filter(|s| !s.is_empty()).ok_or_else(|| format!("{} needs generate(newvar)", c.name))
}

/// `input x str10 name` followed by data lines and `end`.
pub fn input(ctx: &mut Ctx, text: &str) -> Result<(), String> {
    if !ctx.s.data.is_empty() {
        return Err("input needs empty memory: use 'clear' first".into());
    }
    let mut lines = text.lines();
    let mut columns: Vec<(String, bool)> = Vec::new();
    let mut string = false;
    for word in lines.next().unwrap_or("").split_whitespace() {
        let kind = word.strip_prefix("str").is_some_and(|w| w == "L" || (!w.is_empty() && w.chars().all(|c| c.is_ascii_digit())));
        if kind {
            string = true;
        } else if !matches!(word, "byte" | "int" | "long" | "float" | "double") {
            valid_name(word)?;
            columns.push((word.to_string(), std::mem::take(&mut string)));
        }
    }
    if columns.is_empty() {
        return Err("input needs variable names".into());
    }
    let mut data: Vec<Column> = columns.iter().map(|c| if c.1 { Column::Str(Vec::new()) } else { Column::Num(Vec::new()) }).collect();
    let mut n = 0;
    for line in lines {
        let words = script::words(line);
        if words.len() != columns.len() {
            return Err(format!("input: '{line}' has {} values for {} variables", words.len(), columns.len()));
        }
        n += 1;
        if n > MAX_OBS {
            return Err("too many observations".into());
        }
        for (w, (c, (name, _))) in words.iter().zip(data.iter_mut().zip(&columns)) {
            match c {
                Column::Str(v) => v.push(script::unquote(w)),
                Column::Num(v) => {
                    let missing = w == "." || (w.len() == 2 && w.starts_with('.') && w.ends_with(|c: char| c.is_ascii_lowercase()));
                    v.push(if missing { f64::NAN } else { w.parse().map_err(|_| format!("input: '{w}' is not a number for {name}"))? });
                }
            }
        }
    }
    ctx.s.source = None;
    for ((name, _), c) in columns.iter().zip(data) {
        ctx.s.data.add(Variable::new(name, c))?;
    }
    ctx.print(&format!("({n} observations read)"));
    Ok(())
}

/// `xtile new = variable, nquantiles(4)`: the quantile group of every observation.
pub fn xtile(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("nquantiles", 1), ("nq", 2)])?;
    let (_, name, expression) = assignment(&c.body)?;
    valid_name(name)?;
    let name = name.to_string();
    let n: usize = match c.option("nquantiles", 1) {
        Some(k) => k.parse().ok().filter(|k| (2..=1000).contains(k)).ok_or("nquantiles() must be between 2 and 1000")?,
        None => 2,
    };
    let rows = ctx.selection(c)?;
    let values = evaluate_rows(ctx, expression, &rows)?.iter().map(Val::num).collect::<Result<Vec<f64>, _>>()?;
    let sorted = sorted_present(values.iter().copied());
    let cuts: Vec<f64> = (1..n).map(|k| percentile(&sorted, 100.0 * k as f64 / n as f64)).collect();
    let mut out = vec![f64::NAN; ctx.s.data.n];
    for (&row, x) in rows.iter().zip(values) {
        if !x.is_nan() {
            out[row] = 1.0 + cuts.partition_point(|cut| *cut < x) as f64;
        }
    }
    ctx.s.data.add(Variable::new(&name, Column::Num(out)))?;
    Ok(())
}

pub fn encode(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("generate", 1), ("label", 5)])?;
    let var = ctx.s.data.index_of(&c.body)?;
    let name = target(c)?.to_string();
    valid_name(&name)?;
    let Column::Str(text) = &ctx.s.data.vars[var].data else { return Err(format!("{} is not a string variable", c.body)) };
    let mut distinct: Vec<&String> = text.iter().filter(|s| !s.is_empty()).collect();
    distinct.sort();
    distinct.dedup();
    if distinct.len() > 65_000 {
        return Err("too many distinct values to encode".into());
    }
    let codes: HashMap<&String, usize> = distinct.iter().enumerate().map(|(i, s)| (*s, i + 1)).collect();
    let values = text.iter().map(|s| codes.get(s).map_or(f64::NAN, |&k| k as f64)).collect();
    let labels: BTreeMap<i64, String> = distinct.iter().enumerate().map(|(i, s)| ((i + 1) as i64, (*s).clone())).collect();
    let label_name = c.option("label", 5).filter(|s| !s.is_empty()).map_or_else(|| name.clone(), String::from);
    let mut v = Variable::new(&name, Column::Num(values));
    v.value_label = label_name.clone();
    v.label = ctx.s.data.vars[var].label.clone();
    ctx.s.data.add(v)?;
    ctx.s.data.value_labels.insert(label_name, labels);
    Ok(())
}

pub fn decode(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("generate", 1)])?;
    let var = ctx.s.data.index_of(&c.body)?;
    let name = target(c)?.to_string();
    valid_name(&name)?;
    let v = &ctx.s.data.vars[var];
    let x = v.numbers()?;
    if v.value_label.is_empty() {
        return Err(format!("{} has no value label", v.name));
    }
    let text = x.iter().map(|&x| ctx.s.data.label_of(v, x).unwrap_or("").to_string()).collect();
    ctx.s.data.add(Variable::new(&name, Column::Str(text)))?;
    Ok(())
}

/// The new names of `destring`/`tostring`: either the same variables (`replace`) or `generate()`.
fn conversion_targets(ctx: &Ctx, c: &Command, vars: &[usize]) -> Result<Vec<Option<String>>, String> {
    if c.has("replace", 7) {
        return Ok(vec![None; vars.len()]);
    }
    let names: Vec<String> = target(c)?.split_whitespace().map(String::from).collect();
    if names.len() != vars.len() {
        return Err("generate() needs one name per variable".into());
    }
    for n in &names {
        valid_name(n)?;
        if ctx.s.data.find(n).is_some() {
            return Err(format!("variable {n} already defined"));
        }
    }
    Ok(names.into_iter().map(Some).collect())
}

fn store_conversion(ctx: &mut Ctx, var: usize, name: Option<String>, data: Column) -> Result<(), String> {
    match name {
        Some(name) => {
            let mut v = Variable::new(&name, data);
            v.label = ctx.s.data.vars[var].label.clone();
            ctx.s.data.add(v)?;
        }
        None => {
            ctx.s.data.vars[var].data = data;
            ctx.s.data.vars[var].value_label.clear();
            ctx.s.data.vars[var].format.clear();
        }
    }
    Ok(())
}

pub fn destring(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("replace", 7), ("generate", 3), ("force", 5), ("ignore", 6), ("percent", 7)])?;
    let vars = ctx.varlist_or_all(&c.body)?;
    let targets = conversion_targets(ctx, c, &vars)?;
    let ignore: Vec<char> = c.option("ignore", 6).map(|s| script::unquote(s).chars().collect()).unwrap_or_default();
    let percent = c.has("percent", 7);
    for (var, name) in vars.into_iter().zip(targets) {
        let Column::Str(text) = &ctx.s.data.vars[var].data else { continue };
        let mut values = Vec::with_capacity(text.len());
        let mut bad = false;
        for s in text {
            let cleaned: String = s.chars().filter(|ch| !ignore.contains(ch) && !(percent && *ch == '%')).collect();
            let cleaned = cleaned.trim();
            let x = if cleaned.is_empty() || cleaned == "." {
                f64::NAN
            } else {
                match cleaned.parse::<f64>() {
                    Ok(x) if x.is_finite() => {
                        if percent {
                            x / 100.0
                        } else {
                            x
                        }
                    }
                    _ => {
                        bad = true;
                        f64::NAN
                    }
                }
            };
            values.push(x);
        }
        if bad && !c.has("force", 5) {
            let n = ctx.s.data.vars[var].name.clone();
            ctx.print(&format!("{n}: contains nonnumeric characters; no change (use force to convert anyway)"));
            continue;
        }
        store_conversion(ctx, var, name, Column::Num(values))?;
    }
    Ok(())
}

pub fn tostring(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("replace", 7), ("generate", 3), ("force", 5), ("format", 6)])?;
    let vars = ctx.varlist(&c.body)?;
    let targets = conversion_targets(ctx, c, &vars)?;
    let format = c.option("format", 6).map(script::unquote);
    for (var, name) in vars.into_iter().zip(targets) {
        let Column::Num(x) = &ctx.s.data.vars[var].data else { continue };
        let is_date = ctx.s.data.vars[var].is_date();
        let text = x
            .iter()
            .map(|&x| match &format {
                Some(f) if f.starts_with("%td") => crate::dataset::date_of(x).map_or_else(|| ".".into(), |d| d.to_string()),
                Some(f) => table::format_number(x, f),
                None if is_date => crate::dataset::date_of(x).map_or_else(|| ".".into(), |d| d.to_string()),
                None if x.is_nan() => ".".into(),
                None => x.to_string(),
            })
            .collect();
        store_conversion(ctx, var, name, Column::Str(text))?;
    }
    Ok(())
}

pub fn recode(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("generate", 1), ("prefix", 3), ("label", 5)])?;
    let open = c.body.find('(').ok_or("recode varlist (rule) ... [, generate(newvar)]")?;
    let vars = ctx.numeric_list(c.body[..open].trim())?;
    if vars.is_empty() {
        return Err("recode needs a variable".into());
    }
    // rules: (list = new ["label"])
    struct Rule {
        ranges: Vec<(f64, f64)>,
        missing: bool,
        other: bool,
        to: Option<f64>,
        label: String,
    }
    let mut rules = Vec::new();
    for rule in script::words(&c.body[open..]) {
        let inner = rule.strip_prefix('(').and_then(|r| r.strip_suffix(')')).ok_or_else(|| format!("recode: bad rule {rule}"))?;
        let (from, to) = inner.split_once('=').ok_or_else(|| format!("recode: rule {rule} needs ="))?;
        let words = script::words(to);
        let to = match words.first().map(String::as_str) {
            Some("copy") => None,
            Some(".") => Some(f64::NAN),
            Some(v) => Some(v.parse().map_err(|_| format!("recode: {v} is not a number"))?),
            None => return Err(format!("recode: rule {rule} has no result")),
        };
        let mut r = Rule { ranges: Vec::new(), missing: false, other: false, to, label: words.get(1).map(|w| script::unquote(w)).unwrap_or_default() };
        for item in from.split_whitespace() {
            match item {
                "." | "missing" | "mis" => r.missing = true,
                "else" | "*" => r.other = true,
                "nonmissing" | "nonm" => r.ranges.push((f64::NEG_INFINITY, f64::INFINITY)),
                _ => {
                    let (a, b) = item.split_once('/').unwrap_or((item, item));
                    let bound = |s: &str| match s {
                        "min" => Ok(f64::NEG_INFINITY),
                        "max" => Ok(f64::INFINITY),
                        v => v.parse::<f64>().map_err(|_| format!("recode: {v} is not a number")),
                    };
                    r.ranges.push((bound(a)?, bound(b)?));
                }
            }
        }
        rules.push(r);
    }
    let names: Vec<Option<String>> = match (c.option("generate", 1), c.option("prefix", 3)) {
        (Some(list), _) => {
            let names: Vec<String> = list.split_whitespace().map(String::from).collect();
            if names.len() != vars.len() {
                return Err("generate() needs one name per variable".into());
            }
            names.into_iter().map(Some).collect()
        }
        (None, Some(prefix)) => vars.iter().map(|&v| Some(format!("{prefix}{}", ctx.s.data.vars[v].name))).collect(),
        (None, None) => vec![None; vars.len()],
    };
    for (var, name) in vars.into_iter().zip(names) {
        let selected = ctx.selection(c)?;
        let x = ctx.s.data.vars[var].numbers()?.to_vec();
        let mut out = if name.is_some() { vec![f64::NAN; x.len()] } else { x.clone() };
        let mut changes = 0;
        for i in selected {
            let v = x[i];
            let rule = rules.iter().find(|r| (v.is_nan() && r.missing) || r.ranges.iter().any(|&(a, b)| v >= a && v <= b) || r.other);
            let new = rule.and_then(|r| r.to).unwrap_or(v);
            if !(new == v || (new.is_nan() && v.is_nan())) {
                changes += 1;
            }
            out[i] = new;
        }
        let labels: BTreeMap<i64, String> =
            rules.iter().filter(|r| !r.label.is_empty()).filter_map(|r| r.to.filter(|t| t.fract() == 0.0).map(|t| (t as i64, r.label.clone()))).collect();
        let target = match name {
            Some(name) => {
                valid_name(&name)?;
                ctx.s.data.add(Variable::new(&name, Column::Num(out)))?
            }
            None => {
                ctx.s.data.vars[var].data = Column::Num(out);
                var
            }
        };
        if !labels.is_empty() {
            let name = c.option("label", 5).filter(|s| !s.is_empty()).map_or_else(|| ctx.s.data.vars[target].name.clone(), String::from);
            ctx.s.data.value_labels.insert(name.clone(), labels);
            ctx.s.data.vars[target].value_label = name;
        }
        ctx.print(&format!("({changes} changes made to {})", ctx.s.data.vars[target].name));
    }
    Ok(())
}

// ---- collapse and reshape -----------------------------------------------------------------------

pub fn collapse(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("by", 2), ("cw", 2)])?;
    let mut stat = "mean".to_string();
    // (statistic, source variable, new name)
    let mut targets: Vec<(String, usize, String)> = Vec::new();
    let mut pending: Option<String> = None;
    for word in script::words(&c.body.replace(" =", "=").replace("= ", "=")) {
        if let Some(inner) = word.strip_prefix('(').and_then(|w| w.strip_suffix(')')) {
            stat = inner.trim().to_string();
            continue;
        }
        let (new, old) = match word.split_once('=') {
            Some((a, b)) => (Some(a.to_string()), b.to_string()),
            None => (pending.take(), word.clone()),
        };
        for var in ctx.varlist(&old)? {
            let name = new.clone().unwrap_or_else(|| ctx.s.data.vars[var].name.clone());
            valid_name(&name)?;
            targets.push((stat.clone(), var, name));
        }
    }
    if targets.is_empty() {
        return Err("collapse needs variables".into());
    }
    let keys = match c.option("by", 2) {
        Some(list) => ctx.varlist(list)?,
        None => Vec::new(),
    };
    let mut rows = ctx.selection(c)?;
    if c.has("cw", 2) {
        rows.retain(|&i| targets.iter().all(|t| !ctx.column(t.1).is_missing(i)));
    }
    if rows.is_empty() {
        return Err("no observations".into());
    }
    let sets = if keys.is_empty() { vec![rows] } else { groups(&ctx.s.data, &keys, &rows) };
    let mut out = Dataset { n: sets.len(), value_labels: ctx.s.data.value_labels.clone(), ..Dataset::default() };
    for &k in &keys {
        let v = &ctx.s.data.vars[k];
        let firsts: Vec<usize> = sets.iter().map(|s| s[0]).collect();
        let mut new = v.clone();
        new.data = v.data.take(&firsts);
        new.column = None;
        out.add(new)?;
    }
    for (stat, var, name) in targets {
        let source = &ctx.s.data.vars[var];
        let data = match (&source.data, stat.as_str()) {
            (Column::Str(s), "first" | "firstnm" | "last" | "lastnm") => Column::Str(
                sets.iter()
                    .map(|set| {
                        let pick = match stat.as_str() {
                            "first" => set.first(),
                            "last" => set.last(),
                            "firstnm" => set.iter().find(|&&i| !s[i].is_empty()),
                            _ => set.iter().rev().find(|&&i| !s[i].is_empty()),
                        };
                        pick.map_or_else(String::new, |&i| s[i].clone())
                    })
                    .collect(),
            ),
            (Column::Str(s), "count") => Column::Num(sets.iter().map(|set| set.iter().filter(|&&i| !s[i].is_empty()).count() as f64).collect()),
            _ => {
                let x = source.numbers()?;
                let mut values = Vec::with_capacity(sets.len());
                for set in &sets {
                    values.push(match stat.as_str() {
                        "first" => x[set[0]],
                        "last" => x[set[set.len() - 1]],
                        "firstnm" => set.iter().map(|&i| x[i]).find(|v| !v.is_nan()).unwrap_or(f64::NAN),
                        "lastnm" => set.iter().rev().map(|&i| x[i]).find(|v| !v.is_nan()).unwrap_or(f64::NAN),
                        "rawsum" => set.iter().map(|&i| x[i]).filter(|v| !v.is_nan()).sum(),
                        "percent" => {
                            100.0 * set.iter().filter(|&&i| !x[i].is_nan()).count() as f64
                                / sets.iter().flatten().filter(|&&i| !x[i].is_nan()).count().max(1) as f64
                        }
                        other => statistic(other, &sorted_present(set.iter().map(|&i| x[i])))?,
                    });
                }
                Column::Num(values)
            }
        };
        let mut v = Variable::new(&name, data);
        v.label = format!("({stat}) {}", source.name);
        out.add(v)?;
    }
    ctx.s.data = out;
    ctx.s.panel = None;
    ctx.s.time = None;
    Ok(())
}

pub fn reshape(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("i", 1), ("j", 1), ("string", 6)])?;
    let words = script::words(&c.body);
    let (direction, stubs) = words.split_first().ok_or("reshape long|wide stubs, i(id) j(name)")?;
    if stubs.is_empty() {
        return Err("reshape needs at least one stub name".into());
    }
    let ids = ctx.varlist(c.option("i", 1).ok_or("reshape needs i(varlist)")?)?;
    let j = c.option("j", 1).filter(|s| !s.is_empty()).ok_or("reshape needs j(name)")?.split_whitespace().next().unwrap_or("_j").to_string();
    match direction.as_str() {
        "long" => reshape_long(ctx, c, stubs, &ids, &j),
        "wide" => reshape_wide(ctx, stubs, &ids, &j),
        other => Err(format!("reshape {other} is not supported")),
    }
}

fn reshape_long(ctx: &mut Ctx, c: &Command, stubs: &[String], ids: &[usize], j: &str) -> Result<(), String> {
    valid_name(j)?;
    let data = &ctx.s.data;
    if data.find(j).is_some() {
        return Err(format!("variable {j} already defined"));
    }
    let strings = c.has("string", 6);
    // suffixes present for any stub, in column order
    let mut suffixes: Vec<String> = Vec::new();
    let mut used = Vec::new();
    for stub in stubs {
        for (i, v) in data.vars.iter().enumerate() {
            if let Some(suffix) = v.name.strip_prefix(stub.as_str()) {
                if !suffix.is_empty() && (strings || suffix.chars().all(|c| c.is_ascii_digit())) && !ids.contains(&i) {
                    used.push(i);
                    if !suffixes.iter().any(|s| s == suffix) {
                        suffixes.push(suffix.to_string());
                    }
                }
            }
        }
    }
    if suffixes.is_empty() {
        return Err("no variables match the stubs (for text suffixes add the string option)".into());
    }
    if !strings {
        suffixes.sort_by_key(|s| s.parse::<u64>().unwrap_or(0));
    }
    let n = data.n.saturating_mul(suffixes.len());
    if n > MAX_OBS || n.saturating_mul(data.vars.len()) > 5_000_000 {
        return Err("the long data would be too large".into());
    }
    let mut seen = std::collections::HashSet::new();
    if (0..data.n).any(|r| !seen.insert(key_of(data, ids, r))) {
        return Err("variable i() does not uniquely identify the observations".into());
    }
    let repeat: Vec<usize> = (0..data.n).flat_map(|r| std::iter::repeat_n(r, suffixes.len())).collect();
    let mut out = Dataset { n, value_labels: data.value_labels.clone(), ..Dataset::default() };
    for &i in ids {
        let mut v = data.vars[i].clone();
        v.data = v.data.take(&repeat);
        v.column = None;
        out.add(v)?;
    }
    let jdata = if strings {
        Column::Str((0..data.n).flat_map(|_| suffixes.iter().cloned()).collect())
    } else {
        Column::Num((0..data.n).flat_map(|_| suffixes.iter().map(|s| s.parse().unwrap_or(f64::NAN))).collect())
    };
    out.add(Variable::new(j, jdata))?;
    for (i, v) in data.vars.iter().enumerate() {
        if !ids.contains(&i) && !used.contains(&i) {
            let mut v = v.clone();
            v.data = v.data.take(&repeat);
            v.column = None;
            out.add(v)?;
        }
    }
    for stub in stubs {
        let sources: Vec<Option<usize>> = suffixes.iter().map(|s| data.find(&format!("{stub}{s}"))).collect();
        let string = sources.iter().flatten().any(|&i| data.vars[i].data.is_string());
        let column = if string {
            let mut x = Vec::with_capacity(n);
            for r in 0..data.n {
                for s in &sources {
                    x.push(s.map_or_else(String::new, |i| match &data.vars[i].data {
                        Column::Str(v) => v[r].clone(),
                        Column::Num(v) => table::num(v[r]),
                    }));
                }
            }
            Column::Str(x)
        } else {
            let mut x = Vec::with_capacity(n);
            for r in 0..data.n {
                for s in &sources {
                    x.push(s.map_or(Ok(f64::NAN), |i| data.vars[i].numbers().map(|v| v[r]))?);
                }
            }
            Column::Num(x)
        };
        valid_name(stub)?;
        out.add(Variable::new(stub, column))?;
    }
    ctx.s.data = out;
    ctx.print(&format!("reshaped to long: {n} observations"));
    Ok(())
}

fn reshape_wide(ctx: &mut Ctx, stubs: &[String], ids: &[usize], j: &str) -> Result<(), String> {
    let data = &ctx.s.data;
    let jvar = data.index_of(j)?;
    let stubs: Vec<usize> = {
        let mut v = Vec::new();
        for s in stubs {
            v.push(data.index_of(s)?);
        }
        v
    };
    let all: Vec<usize> = (0..data.n).collect();
    let levels = groups(data, &[jvar], &all);
    let sets = groups(data, ids, &all);
    if levels.len() > 500 || sets.len().saturating_mul(levels.len() * stubs.len()) > 5_000_000 {
        return Err("the wide data would be too large".into());
    }
    let suffixes: Vec<String> = levels.iter().map(|l| data.display_raw(jvar, l[0])).collect();
    let level_of: HashMap<String, usize> = levels.iter().enumerate().map(|(k, l)| (key_of(data, &[jvar], l[0]), k)).collect();
    let firsts: Vec<usize> = sets.iter().map(|s| s.iter().copied().min().unwrap_or(0)).collect();
    let mut out = Dataset { n: sets.len(), value_labels: data.value_labels.clone(), ..Dataset::default() };
    for &i in ids {
        let mut v = data.vars[i].clone();
        v.data = v.data.take(&firsts);
        v.column = None;
        out.add(v)?;
    }
    // observation of each (id, level)
    let mut cell = vec![None; sets.len() * levels.len()];
    for (s, set) in sets.iter().enumerate() {
        for &r in set {
            let k = level_of[&key_of(data, &[jvar], r)];
            if cell[s * levels.len() + k].replace(r).is_some() {
                return Err("j() values are not unique within i()".into());
            }
        }
    }
    for (k, suffix) in suffixes.iter().enumerate() {
        for &stub in &stubs {
            let name = format!("{}{suffix}", data.vars[stub].name);
            valid_name(&name)?;
            let column = match &data.vars[stub].data {
                Column::Num(x) => Column::Num((0..sets.len()).map(|s| cell[s * levels.len() + k].map_or(f64::NAN, |r| x[r])).collect()),
                Column::Str(x) => Column::Str((0..sets.len()).map(|s| cell[s * levels.len() + k].map_or_else(String::new, |r| x[r].clone())).collect()),
            };
            out.add(Variable::new(&name, column))?;
        }
    }
    for (i, v) in data.vars.iter().enumerate() {
        if ids.contains(&i) || stubs.contains(&i) || i == jvar {
            continue;
        }
        if sets.iter().any(|set| set.iter().any(|&r| v.data.compare(set[0], r).is_ne())) {
            return Err(format!("variable {} is not constant within i(); list it as a stub or drop it", v.name));
        }
        let mut v = v.clone();
        v.data = v.data.take(&firsts);
        v.column = None;
        out.add(v)?;
    }
    let n = out.n;
    ctx.s.data = out;
    ctx.print(&format!("reshaped to wide: {n} observations"));
    Ok(())
}

// ---- merge and append ---------------------------------------------------------------------------

/// Copies value labels the master does not have yet.
fn merge_labels(master: &mut Dataset, using: &Dataset) {
    for (name, map) in &using.value_labels {
        master.value_labels.entry(name.clone()).or_insert_with(|| map.clone());
    }
}

pub fn merge(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("keep", 4), ("nogenerate", 5), ("keepusing", 7), ("generate", 3)])?;
    let words = script::words(&c.body);
    let (kind, keys) = words.split_first().ok_or("merge 1:1|m:1|1:m keyvars using name")?;
    let (unique_master, unique_using) = match kind.as_str() {
        "1:1" => (true, true),
        "m:1" => (false, true),
        "1:m" => (true, false),
        other => return Err(format!("merge {other} is not supported (use 1:1, m:1 or 1:m)")),
    };
    let file = c.using.clone().ok_or("merge needs: using name")?;
    let (mut using, _) = read_source(ctx, &file)?;
    if let Some(list) = c.option("keepusing", 7) {
        let mut keep = varlist(&using, list)?;
        for k in keys {
            keep.push(using.index_of(k)?);
        }
        keep_vars(&mut using, &keep);
    }
    let master = &ctx.s.data;
    let mut master_keys = Vec::new();
    let mut using_keys = Vec::new();
    for k in keys {
        let (a, b) = (master.index_of(k)?, using.index_of(k)?);
        if master.vars[a].data.is_string() != using.vars[b].data.is_string() {
            return Err(format!("key variable {k} is a string in one dataset and numeric in the other"));
        }
        master_keys.push(a);
        using_keys.push(b);
    }
    if master_keys.is_empty() {
        return Err("merge needs key variables".into());
    }
    let mut lookup: HashMap<String, Vec<usize>> = HashMap::new();
    for r in 0..using.n {
        lookup.entry(key_of(&using, &using_keys, r)).or_default().push(r);
    }
    if unique_using && lookup.values().any(|v| v.len() > 1) {
        return Err(format!("{} do not uniquely identify observations in the using data", keys.join(" ")));
    }
    let mut seen = std::collections::HashSet::new();
    if unique_master && (0..master.n).any(|r| !seen.insert(key_of(master, &master_keys, r))) {
        return Err(format!("{} do not uniquely identify observations in the master data", keys.join(" ")));
    }
    // pairs of (master row, using row)
    let mut pairs: Vec<(Option<usize>, Option<usize>)> = Vec::new();
    let mut matched = vec![false; using.n];
    for r in 0..master.n {
        match lookup.get(&key_of(master, &master_keys, r)) {
            Some(hits) => {
                for &u in hits {
                    matched[u] = true;
                    pairs.push((Some(r), Some(u)));
                }
            }
            None => pairs.push((Some(r), None)),
        }
        if pairs.len() > MAX_OBS {
            return Err("the merged data would be too large".into());
        }
    }
    pairs.extend((0..using.n).filter(|&u| !matched[u]).map(|u| (None, Some(u))));
    let result = |p: &(Option<usize>, Option<usize>)| match p {
        (Some(_), None) => 1,
        (None, Some(_)) => 2,
        _ => 3,
    };
    let counts: [usize; 3] = [1, 2, 3].map(|k| pairs.iter().filter(|p| result(p) == k).count());
    if let Some(keep) = c.option("keep", 4) {
        let mut wanted = [false; 4];
        for word in keep.split_whitespace() {
            let k = match word {
                "1" | "master" | "mas" => 1,
                "2" | "using" | "usi" => 2,
                "3" | "match" | "matched" | "mat" => 3,
                other => return Err(format!("keep({other}) is not understood")),
            };
            wanted[k] = true;
        }
        pairs.retain(|p| wanted[result(p)]);
    }
    if pairs.len().saturating_mul(master.vars.len() + using.vars.len()) > 5_000_000 {
        return Err("the merged data would be too large".into());
    }
    let mut out = Dataset { n: pairs.len(), value_labels: master.value_labels.clone(), ..Dataset::default() };
    for (i, v) in master.vars.iter().enumerate() {
        let key = master_keys.iter().position(|&k| k == i).map(|k| &using.vars[using_keys[k]]);
        // keys come from whichever side has them; shared variables keep the master's value
        let other = key.or_else(|| using.find(&v.name).map(|k| &using.vars[k]));
        let column = match &v.data {
            Column::Num(x) => Column::Num(
                pairs
                    .iter()
                    .map(|&(m, u)| match (m, u, other.map(|o| &o.data)) {
                        (Some(m), _, _) => x[m],
                        (None, Some(u), Some(Column::Num(y))) => y[u],
                        _ => f64::NAN,
                    })
                    .collect(),
            ),
            Column::Str(x) => Column::Str(
                pairs
                    .iter()
                    .map(|&(m, u)| match (m, u, other.map(|o| &o.data)) {
                        (Some(m), _, _) => x[m].clone(),
                        (None, Some(u), Some(Column::Str(y))) => y[u].clone(),
                        _ => String::new(),
                    })
                    .collect(),
            ),
        };
        let mut new = v.clone();
        new.data = column;
        new.column = None;
        out.add(new)?;
    }
    for v in &using.vars {
        if out.find(&v.name).is_some() {
            continue;
        }
        let column = match &v.data {
            Column::Num(y) => Column::Num(pairs.iter().map(|p| p.1.map_or(f64::NAN, |u| y[u])).collect()),
            Column::Str(y) => Column::Str(pairs.iter().map(|p| p.1.map_or_else(String::new, |u| y[u].clone())).collect()),
        };
        let mut new = v.clone();
        new.data = column;
        new.column = None;
        out.add(new)?;
    }
    if !c.has("nogenerate", 5) {
        let name = c.option("generate", 3).filter(|s| !s.is_empty()).unwrap_or("_merge").to_string();
        valid_name(&name)?;
        let mut v = Variable::new(&name, Column::Num(pairs.iter().map(|p| result(p) as f64).collect()));
        v.value_label = "_merge".into();
        out.add(v)?;
        out.value_labels
            .insert("_merge".into(), [(1, "master only"), (2, "using only"), (3, "matched")].map(|(k, s)| (k, s.to_string())).into_iter().collect());
    }
    merge_labels(&mut out, &using);
    ctx.s.data = out;
    ctx.print(&format!(
        "\n    Result                      Number of obs\n    -----------------------------------------\n    Not matched                 {}\n        from master             {}\n        from using              {}\n    Matched                     {}\n    -----------------------------------------",
        pad_left(&(counts[0] + counts[1]).to_string(), 13),
        pad_left(&counts[0].to_string(), 13),
        pad_left(&counts[1].to_string(), 13),
        pad_left(&counts[2].to_string(), 13),
    ));
    Ok(())
}

pub fn append(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("force", 5), ("generate", 3)])?;
    let file = c.using.clone().ok_or("append needs: using name")?;
    let (using, _) = read_source(ctx, &file)?;
    let master = &ctx.s.data;
    let n = master.n + using.n;
    let new_vars: Vec<&Variable> = using.vars.iter().filter(|v| master.find(&v.name).is_none()).collect();
    if n > MAX_OBS || n.saturating_mul(master.vars.len() + new_vars.len()) > 5_000_000 {
        return Err("the combined data would be too large".into());
    }
    let mut out = Dataset { n, value_labels: master.value_labels.clone(), ..Dataset::default() };
    for v in master.vars.iter().chain(new_vars.iter().copied()) {
        let a = master.find(&v.name).map(|i| &master.vars[i].data);
        let b = using.find(&v.name).map(|i| &using.vars[i].data);
        if let (Some(a), Some(b)) = (a, b) {
            if a.is_string() != b.is_string() && !c.has("force", 5) {
                return Err(format!("{} is a string in one dataset and numeric in the other (use force)", v.name));
            }
        }
        let column = if v.data.is_string() {
            let part = |c: Option<&Column>, len: usize| match c {
                Some(Column::Str(s)) => s.clone(),
                _ => vec![String::new(); len],
            };
            let mut x = part(a, master.n);
            x.extend(part(b, using.n));
            Column::Str(x)
        } else {
            let part = |c: Option<&Column>, len: usize| match c {
                Some(Column::Num(s)) => s.clone(),
                _ => vec![f64::NAN; len],
            };
            let mut x = part(a, master.n);
            x.extend(part(b, using.n));
            Column::Num(x)
        };
        let mut new = v.clone();
        new.data = column;
        out.add(new)?;
    }
    if let Some(name) = c.option("generate", 3) {
        valid_name(name)?;
        out.add(Variable::new(name, Column::Num((0..n).map(|i| f64::from(u8::from(i >= master.n))).collect())))?;
    }
    merge_labels(&mut out, &using);
    ctx.s.data = out;
    ctx.print(&format!("({} observations appended)", using.n));
    Ok(())
}

pub fn duplicates(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("force", 5), ("generate", 3)])?;
    let words = script::words(&c.body);
    let (what, list) = words.split_first().ok_or("duplicates report|drop|tag|list [varlist]")?;
    let vars = ctx.varlist_or_all(&list.join(" "))?;
    let rows = ctx.selection(c)?;
    let sets = groups(&ctx.s.data, &vars, &rows);
    match what.as_str() {
        "report" => {
            let mut counts: BTreeMap<usize, usize> = BTreeMap::new();
            for s in &sets {
                *counts.entry(s.len()).or_default() += s.len();
            }
            let body: Vec<Vec<String>> =
                counts.iter().map(|(&copies, &obs)| vec![copies.to_string(), obs.to_string(), (obs - obs / copies).to_string()]).collect();
            ctx.print(&table::render(&["Copies".into(), "Observations".into(), "Surplus".into()], &body));
            let mut result = vec![vec![Value::text("copies"), Value::text("observations"), Value::text("surplus")]];
            result
                .extend(counts.iter().map(|(&copies, &obs)| vec![Value::int(copies as i64), Value::int(obs as i64), Value::int((obs - obs / copies) as i64)]));
            ctx.table = Some(result);
        }
        "drop" => {
            if !list.is_empty() && !c.has("force", 5) {
                return Err("duplicates drop with a variable list needs the force option".into());
            }
            let mut keep: Vec<usize> = sets.iter().filter_map(|s| s.iter().copied().min()).collect();
            let selected: std::collections::HashSet<usize> = rows.iter().copied().collect();
            keep.extend((0..ctx.s.data.n).filter(|i| !selected.contains(i)));
            keep.sort_unstable();
            let dropped = ctx.s.data.n - keep.len();
            ctx.s.data.take_rows(&keep);
            ctx.print(&format!("({dropped} observations deleted)"));
        }
        "tag" => {
            let name = target(c)?.to_string();
            valid_name(&name)?;
            let mut out = vec![f64::NAN; ctx.s.data.n];
            for s in &sets {
                s.iter().for_each(|&i| out[i] = (s.len() - 1) as f64);
            }
            ctx.s.data.add(Variable::new(&name, Column::Num(out)))?;
        }
        "list" => {
            let mut dup: Vec<usize> = sets.iter().filter(|s| s.len() > 1).flatten().copied().collect();
            dup.sort_unstable();
            if dup.is_empty() {
                ctx.print("(no duplicates)");
            } else {
                for &r in dup.iter().take(200) {
                    let values: Vec<String> = vars.iter().map(|&v| ctx.s.data.display(v, r)).collect();
                    ctx.print(&format!("{}. {}", pad_left(&(r + 1).to_string(), 6), values.join("  ")));
                }
            }
        }
        other => return Err(format!("duplicates {other} is not supported")),
    }
    Ok(())
}
