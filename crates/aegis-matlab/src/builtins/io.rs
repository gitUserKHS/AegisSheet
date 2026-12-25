//! Reading and writing sheets and files, and plotting.

use super::{arg, data, matrix, one, reals, text_arg, Handled, Outputs};
use crate::format;
use crate::host::{Block, Series};
use crate::interp::Interp;
use crate::value::{CellArray, Class, MValue, Matrix, StructValue};
use crate::{matfile, time};
use aegis_core::present::{ChartKind, Mark};
use aegis_core::value::{parse_field, Value};
use aegis_io::csv;

const MAX_FILE: u64 = 64 << 20;

fn is_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [".csv", ".txt", ".tsv", ".dat", ".mat", ".xlsx", ".xls"].iter().any(|e| lower.ends_with(e))
}

/// `'Name', value` pairs after the first argument.
fn option(args: &[MValue], from: usize, name: &str) -> Result<Option<String>, String> {
    let mut i = from;
    while i + 1 < args.len() {
        if args[i].is_char() && args[i].to_text()?.eq_ignore_ascii_case(name) {
            return Ok(Some(args[i + 1].to_text()?));
        }
        i += 1;
    }
    Ok(None)
}

/// Refuses options that would otherwise be passed over in silence.
fn check_options(args: &[MValue], from: usize, what: &str) -> Result<(), String> {
    for pair in args.get(from..).unwrap_or_default().chunks(2) {
        let word = pair[0].to_text().map_err(|_| format!("{what}: the name of an option is expected, such as 'Sheet' or 'Range'"))?;
        // the second group changes nothing here
        if !["sheet", "range", "variablenamingrule", "encoding", "filetype"].contains(&word.to_ascii_lowercase().as_str()) {
            return Err(format!("{what}: the option '{word}' is not supported (Sheet and Range are)"));
        }
        if pair.len() < 2 {
            return Err(format!("{what}: the option '{word}' has no value"));
        }
    }
    Ok(())
}

/// `xlsread(name, range)`, `xlsread(name, sheet)` and `xlsread(name, sheet, range)` as named options.
fn named_options(args: &[MValue]) -> Result<Vec<MValue>, String> {
    let mut out: Vec<MValue> = args.iter().take(1).cloned().collect();
    let words: Vec<String> = args.iter().skip(1).map(MValue::to_text).collect::<Result<_, _>>()?;
    match &words[..] {
        [] => {}
        [one] => out.extend([MValue::string(if one.contains(':') { "Range" } else { "Sheet" }), MValue::string(one)]),
        [sheet, range] => out.extend([MValue::string("Sheet"), MValue::string(sheet), MValue::string("Range"), MValue::string(range)]),
        _ => return Err("xlsread takes a sheet and a range".into()),
    }
    Ok(out)
}

fn read_file(it: &mut Interp, name: &str) -> Result<Vec<u8>, String> {
    let path = it.host.files.resolve(name)?;
    let size = std::fs::metadata(&path).map_err(|e| format!("cannot open '{name}': {e}"))?.len();
    if size > MAX_FILE {
        return Err(format!("'{name}' is larger than {} MB", MAX_FILE >> 20));
    }
    std::fs::read(&path).map_err(|e| format!("cannot read '{name}': {e}"))
}

fn write_file(it: &mut Interp, name: &str, bytes: &[u8]) -> Result<(), String> {
    let path = it.host.files.resolve(name)?;
    std::fs::write(&path, bytes).map_err(|e| format!("cannot write '{name}': {e}"))
}

/// The table named by the arguments of a read function: a file or a sheet range.
fn read_table(it: &mut Interp, args: &[MValue]) -> Result<Block, String> {
    let name = match args.first() {
        Some(a) => a.to_text()?,
        None => String::new(),
    };
    check_options(args, 1, "reading")?;
    if is_file(&name) {
        if option(args, 1, "Range")?.is_some() || option(args, 1, "Sheet")?.is_some() {
            return Err("'Sheet' and 'Range' are for sheets; a text file is read whole".into());
        }
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".xlsx") || lower.ends_with(".xls") {
            return Err("open the Excel file in AegisSheet (or import it) and read its sheet instead".into());
        }
        let bytes = read_file(it, &name)?;
        let text = String::from_utf8(bytes).map_err(|_| format!("'{name}' is not UTF-8 text"))?;
        let text = text.trim_start_matches('\u{feff}');
        let tabbed = lower.ends_with(".tsv") || text.lines().next().is_some_and(|l| l.contains('\t'));
        let records: Vec<Vec<String>> = if tabbed {
            text.lines().map(|l| l.split('\t').map(String::from).collect()).collect()
        } else {
            csv::parse_records(text, &csv::ImportOptions::default())?
        };
        let cols = records.iter().map(Vec::len).max().unwrap_or(0);
        let rows = records.len();
        crate::value::check_size(rows, cols)?;
        let mut values = Vec::with_capacity(rows * cols);
        for record in records {
            for c in 0..cols {
                values.push(record.get(c).map_or(Value::Empty, |f| parse_field(f)));
            }
        }
        return Ok(Block { rows, cols, values, warning: None });
    }
    let (mut sheet, mut address) = it.host.split_reference(&name);
    if let Some(s) = option(args, 1, "Sheet")? {
        sheet = s;
    }
    if let Some(r) = option(args, 1, "Range")? {
        address = Some(r);
    }
    let block = it.host.read_block(&sheet, address.as_deref())?;
    if let Some(w) = &block.warning {
        it.print(&format!("Warning: {w}\n"));
    }
    Ok(block)
}

fn is_number(v: &Value) -> bool {
    v.as_f64().is_some() && !matches!(v, Value::Text(_))
}

/// Rows and columns that hold at least one number, as `readmatrix` trims headers and labels.
fn numeric_bounds(b: &Block) -> (usize, usize, usize, usize) {
    let numeric_row = |r: usize| (0..b.cols).any(|c| is_number(&b.values[r * b.cols + c]));
    let first_row = (0..b.rows).find(|&r| numeric_row(r)).unwrap_or(b.rows);
    let last_row = (0..b.rows).rev().find(|&r| numeric_row(r)).map_or(first_row, |r| r + 1);
    let numeric_col = |c: usize| (first_row..last_row).any(|r| is_number(&b.values[r * b.cols + c]));
    let first_col = (0..b.cols).find(|&c| numeric_col(c)).unwrap_or(b.cols);
    let last_col = (0..b.cols).rev().find(|&c| numeric_col(c)).map_or(first_col, |c| c + 1);
    (first_row, last_row, first_col, last_col)
}

fn to_number(v: &Value) -> f64 {
    match v {
        Value::Text(_) | Value::Empty | Value::Error(_) => f64::NAN,
        // as in formulas: the day number Excel shows, datetime(x, 'ConvertFrom', 'excel') reads it
        Value::Date(d) => d.to_excel_serial(),
        other => other.as_f64().unwrap_or(f64::NAN),
    }
}

fn to_cell_value(v: &Value) -> MValue {
    match v {
        Value::Empty => MValue::empty(),
        Value::Bool(b) => MValue::boolean(*b),
        Value::Text(s) => MValue::string(s),
        Value::Date(_) | Value::Error(_) => MValue::string(&v.display()),
        other => MValue::scalar(other.as_f64().unwrap_or(f64::NAN)),
    }
}

fn read_matrix(b: &Block) -> Matrix {
    let (r0, r1, c0, c1) = numeric_bounds(b);
    let (rows, cols) = (r1 - r0, c1 - c0);
    let mut out = Vec::with_capacity(rows * cols);
    for c in c0..c1 {
        for r in r0..r1 {
            out.push(to_number(&b.values[r * b.cols + c]));
        }
    }
    if out.is_empty() {
        Matrix::empty()
    } else {
        Matrix::new(rows, cols, out)
    }
}

fn read_cell(b: &Block) -> MValue {
    let mut data = Vec::with_capacity(b.values.len());
    for c in 0..b.cols {
        for r in 0..b.rows {
            data.push(to_cell_value(&b.values[r * b.cols + c]));
        }
    }
    MValue::Cell(CellArray { rows: b.rows, cols: b.cols, data })
}

/// A sheet or a block of it whose column names are only in the column settings (a CSV import) gets
/// them as the header row `readtable` expects.
fn add_schema_header(it: &Interp, args: &[MValue], b: &mut Block) {
    let Some(name) = args.first().and_then(|a| a.to_text().ok()) else { return };
    if is_file(&name) {
        return;
    }
    let (sheet, address) = it.host.split_reference(&name);
    let address = option(args, 1, "Range").ok().flatten().or(address);
    let sheet = option(args, 1, "Sheet").ok().flatten().unwrap_or(sheet);
    if let Some(names) = it.host.schema_header(&sheet, address.as_deref()) {
        if names.len() == b.cols {
            b.values.splice(0..0, names.into_iter().map(Value::text));
            b.rows += 1;
        }
    }
}

/// A struct with one field per column, named after the header row.
fn read_columns(b: &Block) -> MValue {
    let mut s = StructValue::default();
    for c in 0..b.cols {
        let header = if b.rows > 0 { b.values[c].display() } else { String::new() };
        let mut name: String = header.trim().chars().map(|ch| if ch.is_alphanumeric() || ch == '_' { ch } else { '_' }).collect();
        if name.is_empty() {
            name = format!("Var{}", c + 1);
        }
        if name.starts_with(|ch: char| ch.is_ascii_digit()) {
            name = format!("x{name}");
        }
        while s.get(&name).is_some() {
            name.push('_');
        }
        let values: Vec<&Value> = (1..b.rows).map(|r| &b.values[r * b.cols + c]).collect();
        let numeric = values.iter().all(|v| v.is_empty() || is_number(v)) && values.iter().any(|v| !v.is_empty());
        let column = if numeric {
            MValue::Num(Matrix::column(values.iter().map(|v| to_number(v)).collect()))
        } else {
            let data: Vec<MValue> = values.iter().map(|v| MValue::string(&v.display())).collect();
            let n = data.len();
            MValue::Cell(CellArray { rows: n, cols: usize::from(n > 0), data })
        };
        s.set(&name, column);
    }
    crate::tables::value(s)
}

fn value_of(v: &MValue) -> Result<Value, String> {
    match v {
        MValue::Str(s) if s.data.len() == 1 => Ok(Value::text(s.data[0].clone())),
        MValue::Num(m) if m.class == Class::Char => Ok(Value::text(m.text())),
        MValue::Num(m) if m.is_empty() => Ok(Value::Empty),
        MValue::Num(m) if m.is_scalar() => Ok(number_value(m, 0)),
        MValue::Num(m) => Ok(Value::text(format::brief(&MValue::Num(m.clone()), false))),
        other => Err(format!("a {} cannot be stored in one cell", other.class_name())),
    }
}

fn number_value(m: &Matrix, i: usize) -> Value {
    if time::is_time(m.class) {
        return time::to_cell(m.class, m.re[i]);
    }
    if m.class == Class::Logical {
        return Value::Bool(m.re[i] != 0.0);
    }
    match &m.im {
        Some(im) if im[i] != 0.0 => Value::text(format::complex_str(m.re[i], im[i], &|x| format::fmt_g(x, 15))),
        _ if m.re[i].is_nan() => Value::Empty,
        _ => Value::num(m.re[i]),
    }
}

/// The rows a matrix, cell array or column struct occupies on a sheet.
pub fn table_of(v: &MValue) -> Result<Vec<Vec<Value>>, String> {
    match v {
        MValue::Num(m) if m.class == Class::Char => {
            Ok((0..m.rows).map(|r| vec![Value::text((0..m.cols).map(|c| crate::value::char_of(m.at(r, c))).collect::<String>())]).collect())
        }
        MValue::Num(m) => Ok((0..m.rows).map(|r| (0..m.cols).map(|c| number_value(m, c * m.rows + r)).collect()).collect()),
        MValue::Cell(a) => (0..a.rows).map(|r| (0..a.cols).map(|c| value_of(&a.data[c * a.rows + r])).collect()).collect(),
        MValue::Str(s) => Ok((0..s.rows).map(|r| (0..s.cols).map(|c| Value::text(s.data[c * s.rows + r].clone())).collect()).collect()),
        MValue::Struct(s) => {
            // columns side by side under their field names
            let mut columns = Vec::new();
            for (name, value) in &s.fields {
                let (rows, cols) = value.dims();
                if value.is_char() {
                    columns.push((name.clone(), vec![value_of(value)?]));
                    continue;
                }
                for c in 0..cols.max(1) {
                    let header = if cols > 1 { format!("{name}_{}", c + 1) } else { name.clone() };
                    let mut cells = Vec::with_capacity(rows);
                    for r in 0..if cols == 0 { 0 } else { rows } {
                        cells.push(match value {
                            MValue::Num(m) => number_value(m, c * rows + r),
                            MValue::Cell(a) => value_of(&a.data[c * rows + r])?,
                            MValue::Str(s) => Value::text(s.data[c * rows + r].clone()),
                            other => value_of(other)?,
                        });
                    }
                    columns.push((header, cells));
                }
            }
            let height = columns.iter().map(|c| c.1.len()).max().unwrap_or(0);
            let mut out = vec![columns.iter().map(|c| Value::text(c.0.clone())).collect::<Vec<_>>()];
            for r in 0..height {
                out.push(columns.iter().map(|c| c.1.get(r).cloned().unwrap_or(Value::Empty)).collect());
            }
            Ok(out)
        }
        MValue::Structs(a) => {
            // one row for each struct
            let mut out = vec![a.keys.iter().map(|k| Value::text(k.clone())).collect::<Vec<_>>()];
            for row in &a.data {
                out.push(row.iter().map(|x| value_of(x).or_else(|_| Ok::<_, String>(Value::text(format::brief(x, false))))).collect::<Result<_, _>>()?);
            }
            Ok(out)
        }
        MValue::Nd(_) => Err(format!("a {} array cannot be written to a sheet; write one page at a time, as in A(:,:,1)", v.size_text())),
        other => Err(format!("a {} cannot be written to a sheet", other.class_name())),
    }
}

fn write_table(it: &mut Interp, args: &[MValue]) -> Outputs {
    let value = arg(args, 0)?;
    let target = match args.get(1) {
        Some(a) => a.to_text()?,
        None => "Output".to_string(),
    };
    let rows = table_of(value)?;
    check_options(args, 2, "writing")?;
    if is_file(&target) {
        let lower = target.to_ascii_lowercase();
        if lower.ends_with(".mat") || lower.ends_with(".xlsx") || lower.ends_with(".xls") {
            return Err("write to a .csv or .txt file, or to a sheet".into());
        }
        let separator = if lower.ends_with(".tsv") { "\t" } else { "," };
        let mut out = String::new();
        for row in &rows {
            let fields: Vec<String> = row.iter().map(|v| csv::escape_field(&v.storage_string(), matches!(v, Value::Text(_)))).collect();
            out.push_str(&fields.join(separator));
            out.push('\n');
        }
        write_file(it, &target, out.as_bytes())?;
    } else {
        let mut reference = target.clone();
        if let Some(s) = option(args, 2, "Sheet")? {
            reference = s;
        }
        if let Some(r) = option(args, 2, "Range")? {
            let (sheet, _) = it.host.split_reference(&reference);
            reference = format!("{sheet}!{r}");
        }
        it.host.write_table(&reference, &rows)?;
    }
    Ok(Vec::new())
}

fn load(it: &mut Interp, args: &[MValue], nargout: usize) -> Outputs {
    let name = text_arg(args, 0)?;
    if !name.to_ascii_lowercase().ends_with(".mat") {
        let block = read_table(it, args)?;
        return one(read_matrix(&block));
    }
    let variables = matfile::read(&read_file(it, &name)?)?;
    let wanted: Vec<String> = args[1..].iter().map(MValue::to_text).collect::<Result<_, _>>()?;
    let chosen = variables.into_iter().filter(|v| wanted.is_empty() || wanted.contains(&v.0));
    if nargout > 0 {
        let mut s = StructValue::default();
        for (n, v) in chosen {
            s.set(&n, v);
        }
        return one(MValue::Struct(Box::new(s)));
    }
    for (n, v) in chosen {
        it.set_var(&n, v);
    }
    Ok(Vec::new())
}

fn save(it: &mut Interp, args: &[MValue]) -> Outputs {
    let mut name = text_arg(args, 0)?;
    if !name.to_ascii_lowercase().ends_with(".mat") {
        name.push_str(".mat");
    }
    let wanted: Vec<String> = args[1..].iter().map(MValue::to_text).collect::<Result<_, _>>()?;
    let wanted: Vec<String> = wanted.into_iter().filter(|w| !w.starts_with('-')).collect();
    let variables: Vec<(String, MValue)> = if wanted.is_empty() {
        it.variables().into_iter().filter(|v| !v.0.ends_with("__") && !matches!(v.1, MValue::Func(_) | MValue::Map(_))).collect()
    } else {
        wanted
            .iter()
            .map(|w| it.get_var(w).cloned().map(|v| (w.clone(), v)).ok_or_else(|| format!("save: there is no variable '{w}'")))
            .collect::<Result<_, _>>()?
    };
    write_file(it, &name, &matfile::write(&variables)?)?;
    Ok(Vec::new())
}

// ---- plotting ----------------------------------------------------------------------------------

/// Series for one (x, y) pair; a matrix y gives one series per column.
fn pair(x: Option<&Matrix>, y: &Matrix) -> Result<Vec<Series>, String> {
    if y.is_complex() || x.is_some_and(Matrix::is_complex) {
        return Err("plot real and imaginary parts separately".into());
    }
    let (points, count) = if y.rows == 1 || y.cols == 1 { (y.len(), 1) } else { (y.rows, y.cols) };
    if count > 20 {
        return Err("a plot may have at most 20 series".into());
    }
    let column = |c: usize| y.re[c * points..(c + 1) * points].to_vec();
    if let Some(x) = x.filter(|x| count > 1 && (x.rows, x.cols) == (y.rows, y.cols)) {
        // a column of x for each column of y
        return Ok((0..count).map(|c| Series::new(x.re[c * points..(c + 1) * points].to_vec(), column(c))).collect());
    }
    let xs: Vec<f64> = match x {
        Some(x) => {
            if x.len() != points {
                return Err(format!("plot: x has {} points and y has {points}", x.len()));
            }
            x.re.clone()
        }
        None => (1..=points).map(|i| i as f64).collect(),
    };
    Ok((0..count).map(|c| Series::new(xs.clone(), column(c))).collect())
}

/// How `'r--o'` draws a line, and its colour.
fn line_spec(s: &str) -> (Mark, Option<u32>) {
    let line = s.contains(['-', ':']);
    let marker = s.contains(['o', '+', '*', 'x', 's', 'd', '^', 'v', '<', '>', 'p', 'h', '|', '_']) || s.replace("-.", "").contains('.');
    let mark = match (line, marker) {
        (false, true) => Mark::Points,
        (true, true) => Mark::Both,
        _ => Mark::Line,
    };
    (mark, s.chars().find_map(color_of))
}

fn color_of(c: char) -> Option<u32> {
    Some(match c {
        'r' => 0xFF0000,
        'g' => 0x00A000,
        'b' => 0x0000FF,
        'c' => 0x00B7C3,
        'm' => 0xC000C0,
        'y' => 0xE0B000,
        'k' => 0x202020,
        'w' => 0xFFFFFF,
        _ => return None,
    })
}

fn is_line_spec(s: &str) -> bool {
    !s.is_empty() && s.len() <= 4 && s.chars().all(|c| "-:.o+*xsd^v<>ph|_rgbcmykw".contains(c))
}

fn plot(it: &mut Interp, args: &[MValue], name: &str) -> Outputs {
    let scatter = matches!(name, "scatter" | "stem");
    let usual = if scatter { Mark::Points } else { Mark::Line };
    let mut series: Vec<Series> = Vec::new();
    // the lines a specification behind them applies to
    let mut last = 0;
    let mut i = 0;
    while i < args.len() {
        if args[i].is_text() {
            let s = args[i].to_text()?;
            if is_line_spec(&s) {
                let (mark, color) = line_spec(&s);
                for line in &mut series[last..] {
                    line.mark = if scatter { usual } else { mark };
                    line.color = color;
                }
                i += 1;
                continue;
            }
            // 'Name', value options, for all lines
            let value = args.get(i + 1).filter(|v| v.is_text()).map(MValue::to_text).transpose()?.unwrap_or_default();
            match s.to_ascii_lowercase().as_str() {
                "displayname" => series.iter_mut().for_each(|l| l.name = value.clone()),
                "marker" if value != "none" => series.iter_mut().filter(|l| l.mark == Mark::Line).for_each(|l| l.mark = Mark::Both),
                "linestyle" if value == "none" => series.iter_mut().for_each(|l| l.mark = Mark::Points),
                "color" => {
                    let color = match args.get(i + 1) {
                        Some(MValue::Num(m)) if m.len() == 3 && value.is_empty() => {
                            let part = |k: usize| (m.re[k].clamp(0.0, 1.0) * 255.0).round() as u32;
                            Some(part(0) << 16 | part(1) << 8 | part(2))
                        }
                        _ => color_of(if value == "black" { 'k' } else { value.chars().next().unwrap_or(' ') }),
                    };
                    series.iter_mut().for_each(|l| l.color = color);
                }
                _ => {}
            }
            i += 2;
            continue;
        }
        last = series.len();
        let first = matrix(args, i)?;
        let next_is_data = args.get(i + 1).is_some_and(|a| !a.is_text());
        if scatter {
            // scatter(x, y, size, color): only x and y are used
            series.extend(pair(Some(first), matrix(args, i + 1)?)?);
            i = args[i..].iter().position(MValue::is_text).map_or(args.len(), |k| i + k);
        } else if next_is_data {
            series.extend(pair(Some(first), matrix(args, i + 1)?)?);
            i += 2;
        } else {
            series.extend(pair(None, first)?);
            i += 1;
        }
        series[last..].iter_mut().for_each(|l| l.mark = usual);
    }
    if series.is_empty() {
        return Err("plot needs data".into());
    }
    if name == "stairs" {
        // every value holds until the next x
        for l in &mut series {
            let n = l.x.len();
            l.x = (0..(2 * n).saturating_sub(1)).map(|k| l.x[k.div_ceil(2)]).collect();
            l.y = (0..(2 * n).saturating_sub(1)).map(|k| l.y[k / 2]).collect();
        }
    }
    it.host.plot(ChartKind::ScatterLine, series, Vec::new())?;
    Ok(Vec::new())
}

fn labels(v: &MValue) -> Result<Vec<String>, String> {
    match v {
        MValue::Cell(c) => c.data.iter().map(MValue::to_text).collect(),
        MValue::Num(m) if m.class == Class::Char => Ok(vec![m.text()]),
        MValue::Num(m) => Ok(m.re.iter().map(|&x| format::num2str(x)).collect()),
        other => Err(format!("cannot use a {} as labels", other.class_name())),
    }
}

fn bar(it: &mut Interp, args: &[MValue], kind: ChartKind) -> Outputs {
    let data_args: Vec<&MValue> = args.iter().take_while(|a| !(a.is_char() && a.to_text().is_ok_and(|s| is_line_spec(&s) || s.len() > 4))).collect();
    let (categories, y) = match data_args.len() {
        0 => return Err("bar needs data".into()),
        1 => (Vec::new(), data_args[0].num()?),
        _ => (labels(data_args[0])?, data_args[1].num()?),
    };
    let series = pair(None, y)?;
    let points = series.first().map_or(0, |s| s.y.len());
    if !categories.is_empty() && categories.len() != points {
        return Err("bar: one label per value is needed".into());
    }
    let categories = if categories.is_empty() { (1..=points).map(|i| i.to_string()).collect() } else { categories };
    it.host.plot(kind, series, categories)?;
    Ok(Vec::new())
}

fn histogram(it: &mut Interp, args: &[MValue], nargout: usize, name: &str) -> Outputs {
    let x: Vec<f64> = reals(args, 0)?.into_iter().filter(|v| v.is_finite()).collect();
    let edges = match args.get(1) {
        Some(a) if !a.is_char() && a.numel() > 1 => reals(args, 1)?,
        Some(a) if !a.is_char() => data::bin_edges(&x, a.to_count()?.max(1)),
        _ => data::bin_edges(&x, if name == "hist" { 10 } else { data::default_bins(x.len()) }),
    };
    if edges.len() < 2 || edges.windows(2).any(|w| w[1] <= w[0]) {
        return Err("bin edges must increase".into());
    }
    let counts = data::count_bins(&x, &edges);
    let centers: Vec<f64> = edges.windows(2).map(|w| (w[0] + w[1]) / 2.0).collect();
    if name == "hist" && nargout > 0 {
        let mut out = vec![MValue::Num(Matrix::row(counts))];
        if nargout > 1 {
            out.push(Matrix::row(centers).into());
        }
        return Ok(out);
    }
    let categories = centers.iter().map(|&c| format::fmt_g(c, 4)).collect();
    it.host.plot(ChartKind::Column, vec![Series { name: "count".into(), ..Series::new(centers, counts) }], categories)?;
    Ok(Vec::new())
}

fn pie(it: &mut Interp, args: &[MValue]) -> Outputs {
    let y = matrix(args, 0)?;
    let series = pair(None, &Matrix::column(y.re.clone()))?;
    let categories = match args.get(1) {
        Some(a) => labels(a)?,
        None => (1..=y.len()).map(|i| i.to_string()).collect(),
    };
    if categories.len() != y.len() {
        return Err("pie: one label per value is needed".into());
    }
    it.host.plot(ChartKind::Pie, series, categories)?;
    Ok(Vec::new())
}

pub fn call(it: &mut Interp, name: &str, args: &[MValue], nargout: usize) -> Handled {
    Some(match name {
        // ---- sheets and files ----
        "xlsread" => named_options(args).and_then(|a| read_table(it, &a)).and_then(|b| one(read_matrix(&b))),
        "readmatrix" | "csvread" | "dlmread" => read_table(it, args).and_then(|b| one(read_matrix(&b))),
        "readcell" => read_table(it, args).map(|b| vec![read_cell(&b)]),
        "readtable" => read_table(it, args).map(|mut b| {
            add_schema_header(it, args, &mut b);
            vec![read_columns(&b)]
        }),
        "writematrix" | "writecell" | "writetable" => write_table(it, args),
        "csvwrite" => (|| {
            let target = text_arg(args, 0)?;
            write_table(it, &[arg(args, 1)?.clone(), MValue::string(&target)])
        })(),
        "load" => load(it, args, nargout),
        "save" => save(it, args),

        // ---- figures ----
        "figure" => {
            it.host.new_figure();
            if nargout > 0 {
                one(Matrix::scalar(1.0))
            } else {
                Ok(Vec::new())
            }
        }
        "plot" | "scatter" | "stairs" | "stem" => plot(it, args, name),
        "bar" => bar(it, args, ChartKind::Column),
        "barh" => bar(it, args, ChartKind::Bar),
        "area" => bar(it, args, ChartKind::Area),
        "histogram" | "hist" => histogram(it, args, nargout, name),
        "pie" => pie(it, args),
        "title" => text_arg(args, 0).map(|t| {
            it.host.figure().title = t;
            Vec::new()
        }),
        "xlabel" => text_arg(args, 0).map(|t| {
            it.host.figure().xlabel = t;
            Vec::new()
        }),
        "ylabel" => text_arg(args, 0).map(|t| {
            it.host.figure().ylabel = t;
            Vec::new()
        }),
        "legend" => (|| {
            let mut names = Vec::new();
            for a in args {
                names.extend(labels(a)?);
            }
            for (s, n) in it.host.figure().series.iter_mut().zip(names) {
                s.name = n;
            }
            Ok(Vec::new())
        })(),
        "hold" => (|| {
            let mode = args.first().map(MValue::to_text).transpose()?;
            it.host.hold(mode.as_deref());
            Ok(Vec::new())
        })(),
        // appearance settings with no counterpart on a sheet chart
        "grid" | "axis" | "xlim" | "ylim" | "xticks" | "yticks" | "set" | "gca" | "gcf" | "box" | "colorbar" | "subplot" | "view" => {
            if name == "subplot" {
                it.host.close_figures();
            }
            Ok(Vec::new())
        }
        "semilogy" | "semilogx" | "loglog" | "surf" | "mesh" | "contour" | "plot3" | "imagesc" => {
            Err(format!("'{name}' is not supported: sheet charts have linear 2-D axes"))
        }
        _ => return None,
    })
}
