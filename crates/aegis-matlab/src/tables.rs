//! Tables: columns of any kind with names. `T(rows, vars)` is a smaller table, `T{rows, vars}` its
//! contents and `T.name` one column.

use crate::builtins::data::{self, Key};
use crate::builtins::{arg, matrix, one, text_arg, Handled, Outputs};
use crate::format;
use crate::index::{self, index_value, Index};
use crate::interp::{self, Interp};
use crate::nd;
use crate::strings;
use crate::value::{CellArray, Class, MValue, Matrix, StructArray, StructValue};

pub fn value(mut t: StructValue) -> MValue {
    t.table = true;
    MValue::Struct(Box::new(t))
}

pub fn is_table(v: &MValue) -> bool {
    matches!(v, MValue::Struct(s) if s.table)
}

pub fn names_of(v: &MValue) -> Result<Vec<String>, String> {
    match strings::to_list(v) {
        MValue::Cell(c) => c.data.iter().map(MValue::to_text).collect(),
        other => Ok(vec![other.to_text()?]),
    }
}

fn name_cells(names: &[String]) -> MValue {
    MValue::Cell(CellArray::row(names.iter().map(|n| MValue::string(n)).collect()))
}

/// Positional arguments and the text after the option `name`.
pub fn split_names<'a>(args: &'a [MValue], name: &str) -> Result<(&'a [MValue], Option<Vec<String>>), String> {
    for i in 0..args.len().saturating_sub(1) {
        if args[i].is_text() && args[i].to_text()? == name {
            return Ok((&args[..i], Some(names_of(&args[i + 1])?)));
        }
    }
    Ok((args, None))
}

fn build(names: &[String], columns: Vec<MValue>, what: &str) -> Result<StructValue, String> {
    if names.len() != columns.len() {
        return Err(format!("{what}: {} names for {} columns", names.len(), columns.len()));
    }
    let mut t = StructValue { table: true, ..StructValue::default() };
    for (name, column) in names.iter().zip(columns) {
        if t.get(name).is_some() {
            return Err(format!("{what}: the name '{name}' is used twice"));
        }
        t.set(name, column);
    }
    check(&t, what)?;
    Ok(t)
}

/// Every column needs the same number of rows.
fn check(t: &StructValue, what: &str) -> Result<(), String> {
    let height = |v: &MValue| if v.is_char() { 1 } else { v.dims().0 };
    match t.fields.iter().find(|f| height(&f.1) != t.height()) {
        Some(f) => {
            Err(format!("{what}: the column '{}' has {} rows and the first one {}; every column needs the same number of rows", f.0, height(&f.1), t.height()))
        }
        None => Ok(()),
    }
}

pub fn the_table(args: &[MValue], i: usize) -> Result<&StructValue, String> {
    match arg(args, i)? {
        MValue::Struct(s) => Ok(s),
        other => Err(format!("a table is needed, not a {}", other.class_name())),
    }
}

fn rows_index(rows: &[usize]) -> Index {
    Index::List { pos: rows.to_vec(), rows: rows.len(), cols: 1, mask: false }
}

pub fn pick(v: &MValue, rows: &[usize]) -> Result<MValue, String> {
    index_value(v, &[rows_index(rows), Index::All])
}

pub fn pick_rows(t: &StructValue, rows: &[usize]) -> Result<StructValue, String> {
    let fields = t.fields.iter().map(|(n, v)| Ok((n.clone(), pick(v, rows)?))).collect::<Result<_, String>>()?;
    Ok(StructValue { fields, table: true })
}

/// Which variables a subscript means: names, numbers, true and false, or all of them.
pub fn variables(names: &[String], v: &MValue) -> Result<Vec<usize>, String> {
    let texts = matches!(v, MValue::Str(_)) || v.is_text() || matches!(v, MValue::Cell(c) if c.data.iter().all(MValue::is_text));
    if texts && !v.to_text().is_ok_and(|t| t == ":") {
        return names_of(v)?
            .iter()
            .map(|n| names.iter().position(|x| x == n).ok_or_else(|| format!("the table has no variable '{n}' (it has {})", names.join(", "))))
            .collect();
    }
    if texts {
        return Ok((0..names.len()).collect());
    }
    let pos = Index::from_value(v)?.positions(names.len());
    match pos.iter().find(|&&p| p >= names.len()) {
        Some(p) => Err(format!("the table has {} variables, not {}", names.len(), p + 1)),
        None => Ok(pos),
    }
}

/// The rows and variables of `T(rows, vars)`.
pub struct Part {
    pub rows: Index,
    pub vars: Vec<usize>,
}

/// `T(rows, vars)`
pub fn get(t: &StructValue, part: &Part) -> Result<StructValue, String> {
    let height = t.height();
    let rows = part.rows.positions(height);
    if let Some(&r) = rows.iter().find(|&&r| r >= height) {
        return Err(format!("the table has {height} rows, not {}", r + 1));
    }
    let mut out = StructValue { table: true, ..StructValue::default() };
    for &c in &part.vars {
        let (name, v) = &t.fields[c];
        if out.get(name).is_some() {
            return Err(format!("the variable '{name}' is named twice"));
        }
        out.set(name, pick(v, &rows)?);
    }
    Ok(out)
}

/// `T{rows, vars}`: the contents side by side
pub fn contents(t: &StructValue, part: &Part) -> Result<MValue, String> {
    let picked = get(t, part)?;
    let cells = picked.fields.iter().filter(|f| matches!(f.1, MValue::Cell(_))).count();
    if cells > 0 && cells < picked.fields.len() {
        return Err("T{...} needs variables of one kind; T(...) gives a table with any".into());
    }
    interp::join(picked.fields.into_iter().map(|f| f.1).collect(), false)
}

fn store(column: &mut MValue, name: &str, rows: &Index, v: &MValue) -> Result<(), String> {
    let text = |v: &MValue| v.is_char() || matches!(v, MValue::Str(_));
    let list;
    let v = match (&*column, v) {
        // one line of text is one element of a cell column
        (MValue::Cell(_), v) if text(v) => {
            list = match strings::to_list(v) {
                c @ MValue::Cell(_) => c,
                other => MValue::Cell(CellArray::row(vec![other])),
            };
            &list
        }
        (MValue::Num(m), v) if m.class != Class::Char && !m.is_empty() && text(v) => {
            return Err(format!("the variable '{name}' holds {} values, not text", column.class_name()));
        }
        (MValue::Num(_) | MValue::Str(_), MValue::Cell(c)) if c.data.len() == 1 => &c.data[0],
        _ => v,
    };
    index::assign_value(column, &[rows.clone(), Index::All], v).map_err(|e| format!("variable '{name}': {e}"))
}

/// `T(rows, vars) = value` and, with `brace`, `T{rows, vars} = value`
pub fn set(t: &mut StructValue, part: &Part, value: &MValue, brace: bool) -> Result<(), String> {
    let rows = part.rows.positions(t.height()).len();
    let wide = part.vars.len();
    let (vr, vc) = value.dims();
    let whole = (vr, vc) == (rows, wide);
    let mut work = t.clone();
    for (k, &c) in part.vars.iter().enumerate() {
        let (name, column) = &mut work.fields[c];
        let one = Index::List { pos: vec![k], rows: 1, cols: 1, mask: false };
        let piece = match value {
            MValue::Struct(s) if s.table => {
                if s.fields.len() != wide || s.height() != rows {
                    return Err(format!("a {}x{} table does not fit into {rows} rows and {wide} variables", s.height(), s.fields.len()));
                }
                s.fields[k].1.clone()
            }
            MValue::Cell(_) if whole => {
                let v = index_value(value, &[Index::All, one])?;
                match (&*column, &v) {
                    // {'Lee', 30}: the number goes into a column of numbers
                    (MValue::Cell(_), _) => v,
                    (_, MValue::Cell(items)) => interp::join(items.data.clone(), true)?,
                    _ => v,
                }
            }
            _ if !brace => return Err("T(rows, vars) = ... needs a table or a cell array of the same size; use T{rows, vars} = ... for values".into()),
            v if v.is_text() || v.numel() == 1 => v.clone(),
            v if whole => index_value(v, &[Index::All, one])?,
            v => return Err(format!("a {} value does not fit into {rows} rows and {wide} variables", v.size_text())),
        };
        store(column, name, &part.rows, &piece)?;
    }
    // a new row is empty in the variables that were not given
    let height = work.fields.iter().map(|f| f.1.dims().0).max().unwrap_or(0);
    for (_, v) in &mut work.fields {
        let (r, c) = v.dims();
        if r < height {
            let pos: Vec<usize> = (0..c).flat_map(|k| (0..height).map(move |i| if i < r { k * r + i } else { nd::NONE })).collect();
            *v = nd::gather(v, &pos, vec![height, c])?;
        }
    }
    *t = work;
    Ok(())
}

/// `T(rows, :) = []` and `T(:, vars) = []`
pub fn delete(t: &mut StructValue, part: &Part) -> Result<(), String> {
    let height = t.height();
    let rows = part.rows.positions(height);
    if (0..height).all(|r| rows.contains(&r)) && !(part.vars.len() == t.fields.len() && matches!(part.rows, Index::List { .. })) {
        let mut k = 0;
        t.fields.retain(|_| {
            k += 1;
            !part.vars.contains(&(k - 1))
        });
        return Ok(());
    }
    if part.vars.len() != t.fields.len() {
        return Err("only whole rows or whole variables of a table can be deleted".into());
    }
    if let Some(&r) = rows.iter().find(|&&r| r >= height) {
        return Err(format!("the table has {height} rows, not {}", r + 1));
    }
    let keep: Vec<usize> = (0..height).filter(|r| !rows.contains(r)).collect();
    *t = pick_rows(t, &keep)?;
    Ok(())
}

/// `T.name = column`
pub fn set_column(t: &mut StructValue, name: &str, v: MValue) -> Result<(), String> {
    let rows = if v.is_char() { 1 } else { v.dims().0 };
    if !t.fields.is_empty() && !(t.fields.len() == 1 && t.get(name).is_some()) && rows != t.height() {
        return Err(format!("the table has {} rows, so '{name}' cannot have {rows}", t.height()));
    }
    t.set(name, v);
    Ok(())
}

pub fn properties(t: &StructValue) -> MValue {
    let mut p = StructValue::default();
    p.set("VariableNames", name_cells(&t.names()));
    MValue::Struct(Box::new(p))
}

pub fn set_properties(t: &mut StructValue, p: &MValue) -> Result<(), String> {
    let MValue::Struct(p) = p else { return Err("the properties of a table are a struct".into()) };
    if let Some(f) = p.fields.iter().find(|f| f.0 != "VariableNames") {
        return Err(format!("the table property '{}' is not supported (VariableNames)", f.0));
    }
    rename(t, &names_of(p.get("VariableNames").ok_or("VariableNames is missing")?)?)
}

fn rename(t: &mut StructValue, names: &[String]) -> Result<(), String> {
    if names.len() != t.fields.len() {
        return Err(format!("{} names for {} variables", names.len(), t.fields.len()));
    }
    if let Some(k) = (1..names.len()).find(|&k| names[..k].contains(&names[k])) {
        return Err(format!("the name '{}' is used twice", names[k]));
    }
    t.fields.iter_mut().zip(names).for_each(|(f, n)| f.0.clone_from(n));
    Ok(())
}

/// `[T1; T2]` by the names of the variables, `[T1, T2]` side by side
pub fn join(items: Vec<MValue>, down: bool) -> Result<MValue, String> {
    let names =
        items.iter().find_map(|v| if let MValue::Struct(s) = v { (s.table && !s.fields.is_empty()).then(|| s.names()) } else { None }).unwrap_or_default();
    let mut tables = Vec::with_capacity(items.len());
    for v in items {
        match v {
            // an empty table takes any row
            v if v.size() == [0, 0] => {}
            MValue::Struct(s) if s.table => tables.push(*s),
            // [T; {'Lee', 30}]
            MValue::Cell(c) if down && c.cols == names.len() => tables.push(from_cells(&c, &names, "joining tables")?),
            other => return Err(format!("a table and a {} cannot be joined", other.class_name())),
        }
    }
    let mut tables = tables.into_iter();
    let Some(mut all) = tables.next() else { return Ok(value(StructValue::default())) };
    if down {
        let rest: Vec<StructValue> = tables.collect();
        for t in &rest {
            if t.fields.len() != all.fields.len() || all.fields.iter().any(|f| t.get(&f.0).is_none()) {
                return Err(format!("the tables have different variables ({} and {})", all.names().join(", "), t.names().join(", ")));
            }
        }
        for (name, v) in &mut all.fields {
            let mut parts = vec![std::mem::take(v)];
            parts.extend(rest.iter().filter_map(|t| t.get(name).cloned()));
            // a column of cells stays one also when a part of it is text
            *v = interp::join(parts, true).map_err(|e| format!("variable '{name}': {e}"))?;
        }
    } else {
        for t in tables {
            for (name, v) in t.fields {
                if all.get(&name).is_some() {
                    return Err(format!("both tables have a variable '{name}'"));
                }
                all.set(&name, v);
            }
        }
        check(&all, "joining tables")?;
    }
    Ok(value(all))
}

fn missing_in(v: &MValue, r: usize) -> bool {
    match v {
        MValue::Num(m) => m.class != Class::Char && (0..m.cols).any(|c| m.at(r, c).is_nan()),
        MValue::Cell(a) => (0..a.cols).any(|c| a.data[c * a.rows + r].is_empty()),
        MValue::Str(s) => (0..s.cols).any(|c| s.data[c * s.rows + r].is_empty()),
        _ => false,
    }
}

/// A sort key per row and variable.
fn keys(t: &StructValue, vars: &[usize]) -> Result<Vec<Vec<Key>>, String> {
    vars.iter()
        .map(|&c| {
            let (name, v) = &t.fields[c];
            let k = data::keys_of(&strings::to_list(v)).map_err(|e| format!("variable '{name}': {e}"))?;
            if k.len() == t.height() {
                Ok(k)
            } else {
                Err(format!("the variable '{name}' has several columns"))
            }
        })
        .collect()
}

fn sorted(t: &StructValue, args: &[MValue]) -> Result<(Vec<usize>, Vec<Vec<Key>>), String> {
    let names = t.names();
    let direction = |v: &MValue| v.is_text() && v.to_text().is_ok_and(|t| matches!(t.to_ascii_lowercase().as_str(), "ascend" | "descend"));
    let list = |v: &MValue| names_of(v).unwrap_or_default().iter().map(|d| d.eq_ignore_ascii_case("descend")).collect::<Vec<bool>>();
    let mut vars: Vec<usize> = (0..names.len()).collect();
    let mut down = vec![false; names.len()];
    if let Some(v) = args.first().filter(|v| !v.is_empty() && !direction(v)) {
        if let (MValue::Num(m), false) = (v, v.is_text()) {
            // a negative number sorts from the largest
            down = m.re.iter().map(|x| *x < 0.0).collect();
            vars = variables(&names, &Matrix::row(m.re.iter().map(|x| x.abs()).collect()).into())?;
        } else {
            vars = variables(&names, v)?;
            down = vec![false; vars.len()];
        }
    }
    if let Some(v) = args.iter().find(|v| direction(v)).or(args.get(1)) {
        let d = list(v);
        down = (0..vars.len()).map(|k| d.get(if d.len() == 1 { 0 } else { k }).copied().unwrap_or(false)).collect();
    }
    let keys = keys(t, &vars)?;
    let mut order: Vec<usize> = (0..t.height()).collect();
    order.sort_by(|&a, &b| {
        keys.iter()
            .zip(&down)
            .map(|(k, &down)| if down { data::order(&k[b], &k[a]) } else { data::order(&k[a], &k[b]) })
            .find(|o| o.is_ne())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    Ok((order, keys))
}

/// `innerjoin`, `outerjoin` (with its options `'Keys'`, `'Type'`, `'MergeKeys'`) and `join`
fn combine(name: &str, args: &[MValue]) -> Outputs {
    let (left, right) = (the_table(args, 0)?, the_table(args, 1)?);
    let (mut by, mut kind, mut merge) = (Vec::new(), "full".to_string(), name != "outerjoin");
    for pair in args[2..].chunks(2) {
        let v = pair.get(1).ok_or_else(|| format!("{name}: an option without its value"))?;
        match pair[0].to_text()?.as_str() {
            "Keys" => by = names_of(v)?,
            "Type" if name == "outerjoin" => kind = v.to_text()?.to_ascii_lowercase(),
            "MergeKeys" if name == "outerjoin" => merge = v.num()?.truthy(),
            other => return Err(format!("{name}: the option '{other}' is not supported (Keys, Type, MergeKeys)")),
        }
    }
    if by.is_empty() {
        by = left.names().into_iter().filter(|n| right.get(n).is_some()).collect();
    }
    if by.is_empty() {
        return Err(format!("{name}: the tables have no variable in common; name one with 'Keys'"));
    }
    let at = |t: &StructValue| {
        let cells = name_cells(&by);
        variables(&t.names(), &cells)
    };
    let (lk, rk) = (keys(left, &at(left)?)?, keys(right, &at(right)?)?);
    let mut lookup: std::collections::BTreeMap<Vec<Ordered>, Vec<usize>> = std::collections::BTreeMap::new();
    let key = |k: &[Vec<Key>], r: usize| k.iter().map(|c| Ordered(c[r].clone())).collect::<Vec<_>>();
    for r in 0..right.height() {
        lookup.entry(key(&rk, r)).or_default().push(r);
    }
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    for l in 0..left.height() {
        match lookup.get(&key(&lk, l)) {
            Some(found) => {
                if name == "join" && found.len() > 1 {
                    return Err("join: a key appears more than once in the second table; use innerjoin".into());
                }
                pairs.extend(found.iter().map(|&r| (l, r)));
            }
            None if name == "join" => return Err("join: a key of the first table is not in the second; use outerjoin".into()),
            None if name == "outerjoin" && kind != "right" => pairs.push((l, nd::NONE)),
            None => {}
        }
        nd::count(&[pairs.len(), left.fields.len() + right.fields.len()])?;
    }
    if name == "outerjoin" && kind != "left" {
        let used: std::collections::HashSet<usize> = pairs.iter().map(|p| p.1).collect();
        pairs.extend((0..right.height()).filter(|r| !used.contains(r)).map(|r| (nd::NONE, r)));
    }
    // sorted by the key, except that join keeps the rows as they are
    let row_key = |&(l, r): &(usize, usize)| if l == nd::NONE { key(&rk, r) } else { key(&lk, l) };
    if name != "join" {
        pairs.sort_by_cached_key(row_key);
    }
    let lay = |v: &MValue, rows: Vec<usize>| -> Result<MValue, String> {
        let (h, w) = v.dims();
        let n = rows.len();
        let pos: Vec<usize> = (0..w).flat_map(|c| rows.iter().map(move |&r| if r == nd::NONE { nd::NONE } else { c * h + r })).collect();
        // where the other table has no such row there is no number
        if let MValue::Num(m) = v {
            if m.class == Class::Double && rows.contains(&nd::NONE) {
                let re = pos.iter().map(|&p| if p == nd::NONE { f64::NAN } else { m.re[p] }).collect();
                return Ok(Matrix::new(n, w, re).into());
            }
        }
        if matches!(v, MValue::Cell(_)) && rows.contains(&nd::NONE) {
            let MValue::Cell(mut c) = nd::gather(v, &pos, vec![n, w])? else { return Err("internal: expected a cell".into()) };
            pos.iter().zip(&mut c.data).filter(|(p, _)| **p == nd::NONE).for_each(|(_, x)| *x = MValue::string(""));
            return Ok(MValue::Cell(c));
        }
        nd::gather(v, &pos, vec![n, w])
    };
    let lefts: Vec<usize> = pairs.iter().map(|p| p.0).collect();
    let rights: Vec<usize> = pairs.iter().map(|p| p.1).collect();
    let mut out = StructValue { table: true, ..StructValue::default() };
    let label = |n: &String, other: &StructValue, tag: &str| {
        let shared = other.get(n).is_some() && !(merge && by.contains(n));
        if shared {
            format!("{n}_{tag}")
        } else {
            n.clone()
        }
    };
    for (n, v) in &left.fields {
        let mut column = lay(v, lefts.clone())?;
        if merge && by.contains(n) {
            // the key comes from whichever table has the row
            let other = right.get(n).cloned().unwrap_or_default();
            let h = v.dims().0;
            let pos: Vec<usize> = pairs.iter().map(|&(l, r)| if l == nd::NONE { h + r } else { l }).collect();
            if lefts.contains(&nd::NONE) {
                column = nd::gather(&interp::join(vec![v.clone(), other], true)?, &pos, vec![pos.len(), 1])?;
            }
        }
        out.set(&label(n, right, "left"), column);
    }
    for (n, v) in &right.fields {
        if merge && by.contains(n) {
            continue;
        }
        out.set(&label(n, left, "right"), lay(v, rights.clone())?);
    }
    let mut results = vec![value(out)];
    for side in [lefts, rights] {
        results.push(Matrix::column(side.iter().map(|&r| if r == nd::NONE { 0.0 } else { (r + 1) as f64 }).collect()).into());
    }
    Ok(results)
}

struct Ordered(Key);

impl PartialEq for Ordered {
    fn eq(&self, other: &Ordered) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Ordered {}

impl PartialOrd for Ordered {
    fn partial_cmp(&self, other: &Ordered) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Ordered {
    fn cmp(&self, other: &Ordered) -> std::cmp::Ordering {
        data::order(&self.0, &other.0)
    }
}

/// Columns whose cells are single numbers become numbers, the others stay cells.
fn from_cells(c: &CellArray, names: &[String], what: &str) -> Result<StructValue, String> {
    let columns = (0..c.cols)
        .map(|k| {
            let items = &c.data[k * c.rows..(k + 1) * c.rows];
            let numbers = !items.is_empty() && items.iter().all(|x| matches!(x, MValue::Num(m) if m.is_scalar() && m.class != Class::Char));
            if numbers {
                interp::join(items.to_vec(), true)
            } else {
                Ok(MValue::Cell(CellArray { rows: c.rows, cols: 1, data: items.to_vec() }))
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    build(names, columns, what)
}

/// The rows of a table as cells.
fn to_cells(t: &StructValue) -> Result<CellArray, String> {
    let rows = t.height();
    let mut columns = Vec::new();
    for (_, v) in &t.fields {
        let wide = !matches!(v, MValue::Cell(_)) && v.dims().1 != 1 || v.is_char();
        for r in 0..rows {
            let x = if wide { pick(v, &[r])? } else { index_value(v, &[Index::List { pos: vec![r], rows: 1, cols: 1, mask: false }])? };
            columns.push(match x {
                MValue::Cell(c) if c.data.len() == 1 => c.data.into_iter().next().unwrap_or_default(),
                other => other,
            });
        }
    }
    Ok(CellArray { rows, cols: t.fields.len(), data: columns })
}

fn varfun(it: &mut Interp, args: &[MValue]) -> Outputs {
    let f = arg(args, 0)?.clone();
    let t = the_table(args, 1)?;
    let mut chosen: Option<Vec<usize>> = None;
    let mut output = "table".to_string();
    for pair in args[2..].chunks(2) {
        let v = pair.get(1).ok_or("varfun: an option without its value")?;
        match pair[0].to_text()?.as_str() {
            "InputVariables" => chosen = Some(variables(&t.names(), v)?),
            "OutputFormat" => output = v.to_text()?,
            other => return Err(format!("varfun: the option '{other}' is not supported (InputVariables, OutputFormat)")),
        }
    }
    let title = match &f {
        MValue::Func(crate::value::Func::Named(n)) => n.clone(),
        _ => "Fun".into(),
    };
    let mut names = Vec::new();
    let mut results = Vec::new();
    for c in chosen.unwrap_or_else(|| (0..t.fields.len()).collect()) {
        let (name, v) = &t.fields[c];
        names.push(format!("{title}_{name}"));
        results.push(it.apply(&f, vec![v.clone()]).map_err(|e| format!("varfun, variable '{name}': {e}"))?);
    }
    Ok(vec![match output.as_str() {
        "uniform" => interp::join(results, false)?,
        "cell" => MValue::Cell(CellArray::row(results)),
        _ => value(build(&names, results, "varfun")?),
    }])
}

pub fn call(it: &mut Interp, name: &str, args: &[MValue]) -> Handled {
    let is_table = matches!(args.first(), Some(MValue::Struct(s)) if s.table);
    Some(match name {
        "table" => (|| {
            let (columns, names) = split_names(args, "VariableNames")?;
            let names = names.unwrap_or_else(|| (1..=columns.len()).map(|i| format!("Var{i}")).collect());
            one(value(build(&names, columns.to_vec(), "table")?))
        })(),
        "istable" => arg(args, 0).map(|_| vec![MValue::boolean(is_table)]),
        "struct2table" => (|| match arg(args, 0)? {
            MValue::Struct(s) => {
                let t = StructValue { table: true, ..(**s).clone() };
                check(&t, "struct2table")?;
                one(value(t))
            }
            other => {
                let a = StructArray::of(other).ok_or_else(|| format!("a struct is needed, not a {}", other.class_name()))?;
                let rows = a.data.len();
                let data = (0..a.keys.len()).flat_map(|k| a.data.iter().map(move |row| row[k].clone())).collect();
                one(value(from_cells(&CellArray { rows, cols: a.keys.len(), data }, &a.keys, "struct2table")?))
            }
        })(),
        "table2struct" => (|| {
            let t = the_table(args, 0)?;
            if args.len() > 2 && text_arg(args, 1)?.eq_ignore_ascii_case("ToScalar") && args[2].num()?.truthy() {
                return one(MValue::Struct(Box::new(StructValue { table: false, ..t.clone() })));
            }
            let c = to_cells(t)?;
            let data = (0..c.rows).map(|r| (0..c.cols).map(|k| c.data[k * c.rows + r].clone()).collect()).collect();
            one(StructArray { rows: c.rows, cols: 1, keys: t.names(), data }.into_value())
        })(),
        "table2cell" => the_table(args, 0).and_then(to_cells).map(|c| vec![MValue::Cell(c)]),
        "cell2table" => (|| {
            let MValue::Cell(c) = arg(args, 0)? else { return Err("cell2table needs a cell array".into()) };
            let names = split_names(args, "VariableNames")?.1.unwrap_or_else(|| (1..=c.cols).map(|i| format!("Var{i}")).collect());
            one(value(from_cells(c, &names, "cell2table")?))
        })(),
        "array2table" => (|| {
            let m = matrix(args, 0)?;
            let names = split_names(args, "VariableNames")?.1.unwrap_or_else(|| (1..=m.cols).map(|i| format!("Var{i}")).collect());
            let columns = (0..m.cols)
                .map(|c| index_value(&args[0], &[Index::All, Index::List { pos: vec![c], rows: 1, cols: 1, mask: false }]))
                .collect::<Result<_, _>>()?;
            one(value(build(&names, columns, "array2table")?))
        })(),
        "table2array" => the_table(args, 0).and_then(|t| {
            if let Some(f) = t.fields.iter().find(|f| !matches!(f.1, MValue::Num(_))) {
                return Err(format!("table2array: the column '{}' is a {}", f.0, f.1.class_name()));
            }
            interp::join(t.fields.iter().map(|f| f.1.clone()).collect(), false).map(|v| vec![v])
        }),
        "head" | "tail" => (|| {
            let v = arg(args, 0)?;
            let n = args.get(1).map_or(Ok(8), MValue::to_count)?;
            let rows = v.dims().0;
            let list: Vec<usize> = if name == "head" { (0..n.min(rows)).collect() } else { (rows.saturating_sub(n)..rows).collect() };
            match v {
                MValue::Struct(t) if t.table => one(value(pick_rows(t, &list)?)),
                other => one(pick(other, &list)?),
            }
        })(),
        "innerjoin" | "outerjoin" => combine(name, args),
        "join" if is_table => combine(name, args),
        "varfun" => varfun(it, args),
        "sortrows" if is_table => (|| {
            let t = the_table(args, 0)?;
            let (order, _) = sorted(t, &args[1..])?;
            Ok(vec![value(pick_rows(t, &order)?), Matrix::column(order.iter().map(|&r| (r + 1) as f64).collect()).into()])
        })(),
        "unique" if is_table => (|| {
            let t = the_table(args, 0)?;
            let (order, keys) = sorted(t, &[])?;
            let differs = |a: usize, b: usize| keys.iter().any(|k| data::order(&k[a], &k[b]).is_ne());
            let kept: Vec<usize> = order.iter().enumerate().filter(|(i, &r)| *i == 0 || differs(order[i - 1], r)).map(|(_, &r)| r).collect();
            Ok(vec![value(pick_rows(t, &kept)?), Matrix::column(kept.iter().map(|&r| (r + 1) as f64).collect()).into()])
        })(),
        "ismissing" if is_table => (|| {
            let t = the_table(args, 0)?;
            let n = t.height();
            let re = t.fields.iter().flat_map(|f| (0..n).map(|r| f64::from(u8::from(missing_in(&f.1, r))))).collect();
            one(Matrix::new(n, t.fields.len(), re).into_logical())
        })(),
        "rmmissing" if is_table => (|| {
            let t = the_table(args, 0)?;
            let kept: Vec<usize> = (0..t.height()).filter(|&r| !t.fields.iter().any(|f| missing_in(&f.1, r))).collect();
            one(value(pick_rows(t, &kept)?))
        })(),
        "removevars" => (|| {
            let mut t = the_table(args, 0)?.clone();
            let gone = variables(&t.names(), arg(args, 1)?)?;
            let mut k = 0;
            t.fields.retain(|_| {
                k += 1;
                !gone.contains(&(k - 1))
            });
            one(value(t))
        })(),
        "renamevars" => (|| {
            let mut t = the_table(args, 0)?.clone();
            let mut names = t.names();
            let which = variables(&names, arg(args, 1)?)?;
            let new = names_of(arg(args, 2)?)?;
            if which.len() != new.len() {
                return Err(format!("renamevars: {} names for {} variables", new.len(), which.len()));
            }
            which.into_iter().zip(new).for_each(|(k, n)| names[k] = n);
            rename(&mut t, &names)?;
            one(value(t))
        })(),
        "addvars" => (|| {
            let mut t = the_table(args, 0)?.clone();
            let (new, names) = split_names(&args[1..], "NewVariableNames")?;
            let names = names.unwrap_or_else(|| (1..=new.len()).map(|i| format!("Var{}", t.fields.len() + i)).collect());
            if names.len() != new.len() {
                return Err(format!("addvars: {} names for {} variables", names.len(), new.len()));
            }
            for (n, v) in names.iter().zip(new) {
                if t.get(n).is_some() {
                    return Err(format!("addvars: the table already has a variable '{n}'"));
                }
                set_column(&mut t, n, v.clone())?;
            }
            one(value(t))
        })(),
        "height" => arg(args, 0).map(|v| vec![MValue::scalar(v.dims().0 as f64)]),
        "width" => arg(args, 0).map(|v| vec![MValue::scalar(v.dims().1 as f64)]),
        _ => return None,
    })
}

/// The rows as the command window shows them.
pub fn body(t: &StructValue, long: bool, max_rows: usize) -> String {
    let (height, shown) = (t.height(), t.height().min(max_rows));
    let mut out = format!("  {height}x{} table\n", t.fields.len());
    let mut columns: Vec<(bool, Vec<String>)> = Vec::new();
    for (name, v) in &t.fields {
        let numeric = matches!(v, MValue::Num(m) if m.class != Class::Char);
        let mut lines = vec![name.clone(), String::new()];
        lines.extend(format::rows(v, shown, long));
        let width = lines.iter().map(|l| format::width(l)).max().unwrap_or(0);
        lines[1] = "_".repeat(width);
        columns.push((numeric, lines));
    }
    for i in 0..shown + 2 {
        let mut line = String::new();
        for (numeric, lines) in &columns {
            let width = format::width(&lines[1]);
            let text = lines.get(i).map_or("", String::as_str);
            let gap = " ".repeat(width.saturating_sub(format::width(text)));
            line.push_str("    ");
            line.push_str(&if *numeric { format!("{gap}{text}") } else { format!("{text}{gap}") });
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    if shown < height {
        out.push_str(&format!("    ... {} more rows\n", height - shown));
    }
    out
}
