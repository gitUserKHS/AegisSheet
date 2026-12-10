//! Workbook: sheets of sparse cells, defined names, dependency-ordered recalculation with cycle
//! detection, and dynamic-array spills.
//!
//! Recalculation builds a dependency graph between formula cells from their references (ranges,
//! whole columns, spill references `A1#` and defined names), orders it topologically (Kahn) and
//! evaluates each formula once. Cells left in a cycle show `#CYCLE!`. Spill ranges are only
//! known after evaluation, so the pass repeats until the spill layout is stable.

use crate::formula::eval::{Evaluator, Host};
use crate::formula::parser::{parse_formula, Expr, RefExpr};
use crate::unit::Unit;
use crate::value::{col_name, parse_typed, Array, CellCoord, ErrorCode, StrongType, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;

/// Largest spill a formula may produce.
pub const MAX_SPILL_CELLS: u64 = 4_000_000;
const MAX_PASSES: usize = 8;

#[derive(Clone, Debug)]
pub struct Cell {
    /// Text as typed (`=...` for formulas)
    pub input: String,
    pub value: Value,
    pub formula: Option<Arc<Expr>>,
    /// Array result of a formula that spilled (anchored at this cell)
    pub spill: Option<Arc<Array>>,
}

/// AES-256-GCM ciphertext of one cell (12-byte nonce, 16-byte tag).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct EncryptedBlob {
    pub nonce: Vec<u8>,
    pub ct: Vec<u8>,
    pub tag: Vec<u8>,
}

/// What an encrypted cell shows while its key is locked.
pub const LOCKED_TEXT: &str = "****";

/// Per-column schema: name, strict type, unit and encryption identity.
#[derive(Clone, Debug)]
pub struct ColumnSchema {
    pub name: String,
    pub ty: StrongType,
    pub unit: Option<Unit>,
    pub encrypted: bool,
    pub key_id: String,
    /// Encryption identity bound into the AAD (empty = legacy v1 AAD)
    pub enc_uid: String,
    pub width_px: u32,
    /// Fields this engine does not model yet (data contracts ...) as raw JSON, kept for round-trips
    pub extra: Vec<(String, String)>,
}

impl ColumnSchema {
    /// Default schema of column `idx`: its letter as name, Any type, 110 px.
    pub fn new(idx: u32) -> ColumnSchema {
        ColumnSchema {
            name: col_name(idx),
            ty: StrongType::Any,
            unit: None,
            encrypted: false,
            key_id: String::new(),
            enc_uid: String::new(),
            width_px: 110,
            extra: Vec::new(),
        }
    }
}

/// A workbook-level defined name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefinedName {
    /// Name as written (lookups ignore case)
    pub name: String,
    /// Formula without the leading `=`
    pub formula: String,
    pub comment: String,
}

#[derive(Clone, Debug, Default)]
pub struct Sheet {
    pub name: String,
    pub(crate) cells: BTreeMap<CellCoord, Cell>,
    /// Cells covered by a spill -> anchor
    pub(crate) ghosts: HashMap<CellCoord, CellCoord>,
    /// Column schemas (columns past the end use `ColumnSchema::new`)
    pub columns: Vec<ColumnSchema>,
    pub frozen_rows: u64,
    pub frozen_cols: u32,
    /// Sheet data this engine does not model yet (styles, charts ...) as raw JSON, kept for round-trips
    pub extras: Vec<(String, String)>,
    /// Ciphertexts of encrypted cells
    pub(crate) blobs: BTreeMap<CellCoord, EncryptedBlob>,
    /// Styles, merges, notes, conditional formats, filter, charts ...
    pub look: crate::present::Look,
}

impl Sheet {
    pub fn new(name: &str) -> Sheet {
        Sheet { name: name.to_string(), ..Default::default() }
    }

    /// Schema of a column (None past the defined columns).
    pub fn column(&self, col: u32) -> Option<&ColumnSchema> {
        self.columns.get(col as usize)
    }

    /// Mutable schema of a column, defining default columns up to it.
    pub fn column_mut(&mut self, col: u32) -> &mut ColumnSchema {
        while self.columns.len() <= col as usize {
            let idx = self.columns.len() as u32;
            self.columns.push(ColumnSchema::new(idx));
        }
        &mut self.columns[col as usize]
    }

    /// True when the cell's column is encrypted.
    pub fn is_encrypted(&self, col: u32) -> bool {
        self.column(col).is_some_and(|c| c.encrypted)
    }

    pub fn blob(&self, at: CellCoord) -> Option<&EncryptedBlob> {
        self.blobs.get(&at)
    }

    pub fn blobs(&self) -> impl Iterator<Item = (&CellCoord, &EncryptedBlob)> {
        self.blobs.iter()
    }

    /// Stores ciphertext for a cell; `None` removes it.
    pub fn set_blob(&mut self, at: CellCoord, blob: Option<EncryptedBlob>) {
        match blob {
            Some(b) => self.blobs.insert(at, b),
            None => self.blobs.remove(&at),
        };
    }

    /// Stores a literal cell exactly as given (loaders and the key store use this; it does not
    /// check types or encryption).
    pub fn put_value(&mut self, at: CellCoord, input: String, value: Value) {
        self.cells.insert(at, Cell { input, value, formula: None, spill: None });
    }

    /// Stores a formula; text that does not parse is kept as written and shows `#NAME?`.
    /// Returns false for such a formula.
    pub fn put_formula(&mut self, at: CellCoord, text: &str) -> bool {
        self.put_formula_cached(at, text, Value::err(ErrorCode::Name))
    }

    /// `put_formula`, showing `cached` (e.g. Excel's last result) when the text does not parse.
    pub fn put_formula_cached(&mut self, at: CellCoord, text: &str, cached: Value) -> bool {
        let text = if text.starts_with('=') { text.to_string() } else { format!("={text}") };
        match parse_formula(&text) {
            Ok(expr) => {
                self.cells.insert(at, Cell { input: text, value: Value::Empty, formula: Some(Arc::new(expr)), spill: None });
                true
            }
            Err(_) => {
                self.cells.insert(at, Cell { input: text, value: cached, formula: None, spill: None });
                false
            }
        }
    }

    /// Removes a cell (and its ciphertext).
    pub fn remove(&mut self, at: CellCoord) {
        self.cells.remove(&at);
        self.blobs.remove(&at);
    }

    pub fn cell(&self, at: CellCoord) -> Option<&Cell> {
        self.cells.get(&at)
    }

    pub fn cells(&self) -> impl Iterator<Item = (&CellCoord, &Cell)> {
        self.cells.iter()
    }

    /// Displayed value at a coordinate (inputs, formula results and spilled values).
    pub fn value(&self, at: CellCoord) -> Value {
        if let Some(c) = self.cells.get(&at) {
            return match &c.spill {
                Some(arr) => arr.at(0, 0).clone(),
                None => c.value.clone(),
            };
        }
        if let Some(anchor) = self.ghosts.get(&at) {
            if let Some(arr) = self.cells.get(anchor).and_then(|c| c.spill.as_ref()) {
                return arr.at((at.row - anchor.row) as usize, (at.col - anchor.col) as usize).clone();
            }
        }
        Value::Empty
    }

    /// (rows, cols) of the used area including spills.
    pub fn used_size(&self) -> (u64, u32) {
        let mut rows = 0;
        let mut cols = 0;
        for (at, c) in &self.cells {
            let (h, w) = c.spill.as_ref().map_or((1, 1), |a| (a.rows as u64, a.cols as u32));
            rows = rows.max(at.row + h);
            cols = cols.max(at.col + w);
        }
        (rows, cols)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Workbook {
    pub(crate) sheets: Vec<Sheet>,
    /// UPPERCASE name -> definition
    pub(crate) names: BTreeMap<String, DefinedName>,
    pub(crate) dirty: bool,
    /// Key ids whose encrypted columns are open for editing
    pub(crate) unlocked: HashSet<String>,
    /// Workbook data this engine does not model yet (VBA, WASM modules ...) as raw JSON
    pub extras: Vec<(String, String)>,
    /// Edit history, AI drafts awaiting review and scenario branches
    pub history: crate::history::History,
    /// Sandboxed WASM modules and the UDFs formulas call
    pub wasm: crate::wasm::WasmSandbox,
    /// Microseconds each formula took in the last recalculation (Formula X-Ray bottlenecks)
    pub(crate) eval_us: HashMap<(usize, CellCoord), f64>,
    /// Exchange rates `CONVERT_FX` uses
    pub fx: crate::fx::FxTable,
}

/// Formula node identity in the dependency graph.
type Node = (usize, CellCoord);

impl Workbook {
    pub fn new() -> Workbook {
        let mut wb = Workbook::default();
        wb.add_sheet("Sheet1").ok();
        wb
    }

    pub fn empty() -> Workbook {
        Workbook::default()
    }

    pub fn sheets(&self) -> &[Sheet] {
        &self.sheets
    }

    pub fn sheet(&self, name: &str) -> Option<&Sheet> {
        self.sheet_index(name).map(|i| &self.sheets[i])
    }

    pub fn sheet_mut(&mut self, name: &str) -> Option<&mut Sheet> {
        let i = self.sheet_index(name)?;
        self.dirty = true;
        Some(&mut self.sheets[i])
    }

    pub fn sheets_mut(&mut self) -> &mut [Sheet] {
        self.dirty = true;
        &mut self.sheets
    }

    /// Defined names in name order.
    pub fn names(&self) -> impl Iterator<Item = &DefinedName> {
        self.names.values()
    }

    /// Marks the columns encrypted with `key_id` as editable (the key store calls this).
    pub fn set_key_unlocked(&mut self, key_id: &str, unlocked: bool) {
        if unlocked {
            self.unlocked.insert(key_id.to_string());
        } else {
            self.unlocked.remove(key_id);
        }
    }

    pub fn is_key_unlocked(&self, key_id: &str) -> bool {
        self.unlocked.contains(key_id)
    }

    pub fn sheet_index(&self, name: &str) -> Option<usize> {
        self.sheets.iter().position(|s| s.name.eq_ignore_ascii_case(name) || s.name == name)
    }

    /// Empties the sheet `name` (keeping its position) or adds it; used by imports that replace a sheet.
    pub fn replace_sheet(&mut self, name: &str) -> Result<usize, String> {
        match self.sheet_index(name) {
            Some(i) => {
                let n = self.sheets[i].name.clone();
                self.sheets[i] = Sheet::new(&n);
                self.dirty = true;
                Ok(i)
            }
            None => self.add_sheet(name),
        }
    }

    /// Adds a sheet built elsewhere (an imported workbook): a sheet of the same name is
    /// replaced when `replace` is set, else the new one is renamed `Name (2)`. Returns its name.
    pub fn adopt_sheet(&mut self, mut sheet: Sheet, replace: bool) -> String {
        if let Some(i) = self.sheet_index(&sheet.name) {
            if replace {
                sheet.name = self.sheets[i].name.clone();
                let name = sheet.name.clone();
                self.sheets[i] = sheet;
                self.dirty = true;
                return name;
            }
            let base: String = sheet.name.chars().take(26).collect();
            let mut n = 2;
            while self.sheet_index(&format!("{base} ({n})")).is_some() {
                n += 1;
            }
            sheet.name = format!("{base} ({n})");
        }
        let name = sheet.name.clone();
        self.sheets.push(sheet);
        self.dirty = true;
        name
    }

    /// Takes the sheets out of a workbook (to adopt them into another).
    pub fn into_sheets(self) -> Vec<Sheet> {
        self.sheets
    }

    pub fn add_sheet(&mut self, name: &str) -> Result<usize, String> {
        let n = name.trim();
        if n.is_empty() || n.len() > 31 || n.contains(['[', ']', ':', '*', '?', '/', '\\']) {
            return Err(format!("invalid sheet name '{n}'"));
        }
        if self.sheet_index(n).is_some() {
            return Err(format!("sheet '{n}' already exists"));
        }
        self.sheets.push(Sheet::new(n));
        Ok(self.sheets.len() - 1)
    }

    /// Defines (or with empty text removes) a workbook-level name such as `rate` = `0.05`.
    pub fn define_name(&mut self, name: &str, formula: &str) -> Result<(), String> {
        self.define_name_with_comment(name, formula, "")
    }

    /// `define_name` with a comment.
    pub fn define_name_with_comment(&mut self, name: &str, formula: &str, comment: &str) -> Result<(), String> {
        let up = name.trim().to_uppercase();
        let ok = up.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_') && up.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.');
        if !ok || CellCoord::from_a1(&up).is_some() {
            return Err(format!("invalid name '{name}'"));
        }
        if formula.trim().is_empty() {
            self.names.remove(&up);
        } else {
            parse_formula(formula).map_err(|e| e.to_string())?;
            let def = DefinedName { name: name.trim().to_string(), formula: formula.trim().trim_start_matches('=').to_string(), comment: comment.to_string() };
            self.names.insert(up, def);
        }
        self.dirty = true;
        Ok(())
    }

    /// Stores a defined name from a file without checking its formula (one this engine cannot
    /// parse is kept and written back; using it gives `#NAME?`).
    pub fn load_name(&mut self, name: &str, formula: &str, comment: &str) -> Result<(), String> {
        let up = name.trim().to_uppercase();
        if up.is_empty() || formula.trim().is_empty() {
            return Err(format!("invalid name '{name}'"));
        }
        let def = DefinedName { name: name.trim().to_string(), formula: formula.trim().trim_start_matches('=').to_string(), comment: comment.to_string() };
        self.names.insert(up, def);
        Ok(())
    }

    /// Sets a cell from typed text: `=formula`, a literal (strictly typed by its column) or
    /// `'text`. An invalid formula or a value that does not fit the column type is rejected and
    /// the cell is left unchanged. Encrypted columns accept values only while their key is unlocked.
    pub fn set(&mut self, sheet: &str, at: CellCoord, text: &str) -> Result<(), String> {
        let si = self.sheet_index(sheet).ok_or_else(|| format!("no sheet '{sheet}'"))?;
        let s = &mut self.sheets[si];
        let schema = s.column(at.col).cloned();
        if let Some(cs) = schema.as_ref().filter(|c| c.encrypted) {
            if !self.unlocked.contains(&cs.key_id) {
                return Err(format!("column '{}' is encrypted and locked", cs.name));
            }
            if text.starts_with('=') && text.len() > 1 {
                return Err(format!("column '{}' is encrypted: formulas cannot be stored in it", cs.name));
            }
        }
        self.dirty = true;
        if text.is_empty() {
            s.remove(at);
            return Ok(());
        }
        let cell = if text.starts_with('=') && text.len() > 1 {
            let expr = parse_formula(text).map_err(|e| format!("{}: {e}", at.to_a1()))?;
            Cell { input: text.to_string(), value: Value::Empty, formula: Some(Arc::new(expr)), spill: None }
        } else {
            let (ty, unit) = schema.as_ref().map_or((StrongType::Any, None), |c| (c.ty, c.unit.as_ref()));
            let value = match parse_typed(text, ty, unit) {
                Ok(v) => v,
                Err(e) if ty != StrongType::Any => return Err(format!("{}: {e}", at.to_a1())),
                Err(_) => Value::text(text),
            };
            Cell { input: text.to_string(), value, formula: None, spill: None }
        };
        s.cells.insert(at, cell);
        // new plaintext in an encrypted column is encrypted again on save
        s.blobs.remove(&at);
        Ok(())
    }

    /// `set` with an A1 address.
    pub fn set_a1(&mut self, sheet: &str, a1: &str, text: &str) -> Result<(), String> {
        let at = CellCoord::from_a1(a1).ok_or_else(|| format!("bad cell address '{a1}'"))?;
        self.set(sheet, at, text)
    }

    pub fn value(&self, sheet: &str, at: CellCoord) -> Value {
        self.sheet(sheet).map_or(Value::err(ErrorCode::Ref), |s| s.value(at))
    }

    pub fn value_a1(&self, sheet: &str, a1: &str) -> Value {
        CellCoord::from_a1(a1).map_or(Value::err(ErrorCode::Ref), |at| self.value(sheet, at))
    }

    pub fn input(&self, sheet: &str, at: CellCoord) -> Option<&str> {
        self.sheet(sheet).and_then(|s| s.cell(at)).map(|c| c.input.as_str())
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Evaluates a formula against the workbook without storing it.
    pub fn evaluate(&self, sheet: &str, formula: &str) -> Result<Value, String> {
        let expr = parse_formula(formula).map_err(|e| e.to_string())?;
        let mut ev = Evaluator::new(self, sheet, None);
        Ok(ev.eval(&expr))
    }

    // ---- recalculation -----------------------------------------------------------------------

    /// Recalculates every formula. Returns the number of formula evaluations.
    pub fn recalc(&mut self) -> usize {
        let nodes: Vec<Node> =
            self.sheets.iter().enumerate().flat_map(|(si, s)| s.cells.iter().filter(|(_, c)| c.formula.is_some()).map(move |(at, _)| (si, *at))).collect();
        let mut evaluations = 0;
        self.eval_us.clear();
        let mut layout = self.spill_layout();
        for _ in 0..MAX_PASSES {
            let (order, cyclic) = self.order(&nodes);
            // clear previous results
            for s in &mut self.sheets {
                s.ghosts.clear();
                for c in s.cells.values_mut() {
                    c.spill = None;
                }
            }
            for &(si, at) in &cyclic {
                if let Some(c) = self.sheets[si].cells.get_mut(&at) {
                    c.value = Value::err(ErrorCode::Cycle);
                }
            }
            for &(si, at) in &order {
                let Some(expr) = self.sheets[si].cells.get(&at).and_then(|c| c.formula.clone()) else { continue };
                let name = self.sheets[si].name.clone();
                let started = std::time::Instant::now();
                let v = {
                    let mut ev = Evaluator::new(&*self, &name, Some(at));
                    ev.eval(&expr)
                };
                self.eval_us.insert((si, at), started.elapsed().as_secs_f64() * 1e6);
                evaluations += 1;
                self.store(si, at, v);
            }
            let next = self.spill_layout();
            if next == layout {
                break;
            }
            layout = next;
        }
        self.dirty = false;
        evaluations
    }

    fn spill_layout(&self) -> Vec<(usize, CellCoord, usize, usize)> {
        let mut out = Vec::new();
        for (si, s) in self.sheets.iter().enumerate() {
            for (at, c) in &s.cells {
                if let Some(a) = &c.spill {
                    out.push((si, *at, a.rows, a.cols));
                }
            }
        }
        out
    }

    fn store(&mut self, si: usize, at: CellCoord, v: Value) {
        let s = &mut self.sheets[si];
        let arr = match v {
            Value::Array(arr) if arr.rows * arr.cols > 1 => arr,
            Value::Array(arr) => {
                let v = arr.data.first().cloned().unwrap_or(Value::Empty);
                if let Some(c) = s.cells.get_mut(&at) {
                    c.value = spill_scalar(v);
                }
                return;
            }
            v => {
                if let Some(c) = s.cells.get_mut(&at) {
                    c.value = v;
                }
                return;
            }
        };
        let (rows, cols) = (arr.rows as u64, arr.cols as u32);
        let fits = rows * cols as u64 <= MAX_SPILL_CELLS && at.row.checked_add(rows).is_some() && at.col + cols <= 16_384;
        let mut blocked = !fits;
        if !blocked {
            'scan: for r in at.row..at.row + rows {
                for c in at.col..at.col + cols {
                    let p = CellCoord::new(r, c);
                    if p == at {
                        continue;
                    }
                    if s.cells.contains_key(&p) || s.ghosts.contains_key(&p) {
                        blocked = true;
                        break 'scan;
                    }
                }
            }
        }
        if blocked {
            if let Some(c) = s.cells.get_mut(&at) {
                c.value = Value::err(ErrorCode::Spill);
            }
            return;
        }
        for r in at.row..at.row + rows {
            for c in at.col..at.col + cols {
                let p = CellCoord::new(r, c);
                if p != at {
                    s.ghosts.insert(p, at);
                }
            }
        }
        if let Some(c) = s.cells.get_mut(&at) {
            c.value = spill_scalar(arr.at(0, 0).clone());
            c.spill = Some(arr);
        }
    }

    /// Topological order of formula cells, plus the cells that are part of (or wait on) a cycle.
    fn order(&self, nodes: &[Node]) -> (Vec<Node>, Vec<Node>) {
        let index: HashMap<Node, usize> = nodes.iter().enumerate().map(|(i, n)| (*n, i)).collect();
        // per sheet: col -> sorted rows of formula cells
        let mut by_col: Vec<BTreeMap<u32, Vec<u64>>> = vec![BTreeMap::new(); self.sheets.len()];
        for &(si, at) in nodes {
            by_col[si].entry(at.col).or_default().push(at.row);
        }
        for m in &mut by_col {
            for rows in m.values_mut() {
                rows.sort_unstable();
            }
        }
        // spill anchors from the previous pass: sheet -> (anchor, rows, cols)
        let anchors: Vec<Vec<(CellCoord, u64, u32)>> =
            self.sheets.iter().map(|s| s.cells.iter().filter_map(|(at, c)| c.spill.as_ref().map(|a| (*at, a.rows as u64, a.cols as u32))).collect()).collect();
        let mut succ: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
        let mut indeg = vec![0usize; nodes.len()];
        for (i, &(si, at)) in nodes.iter().enumerate() {
            let Some(expr) = self.sheets[si].cells.get(&at).and_then(|c| c.formula.clone()) else { continue };
            let mut deps: Vec<usize> = Vec::new();
            let mut rects: Vec<(usize, u64, u32, u64, u32)> = Vec::new();
            let mut spills: Vec<(usize, CellCoord)> = Vec::new();
            self.collect_refs(&expr, si, &mut rects, &mut spills, &mut Vec::new());
            for (rs, r0, c0, r1, c1) in rects {
                for (col, rows) in by_col[rs].range(c0..=c1) {
                    let lo = rows.partition_point(|r| *r < r0);
                    for &row in rows[lo..].iter().take_while(|r| **r <= r1) {
                        if let Some(&j) = index.get(&(rs, CellCoord::new(row, *col))) {
                            deps.push(j);
                        }
                    }
                }
                for &(a, h, w) in &anchors[rs] {
                    let intersects = a.row <= r1 && a.row + h > r0 && a.col <= c1 && a.col + w > c0;
                    if intersects {
                        if let Some(&j) = index.get(&(rs, a)) {
                            deps.push(j);
                        }
                    }
                }
            }
            for (rs, a) in spills {
                if let Some(&j) = index.get(&(rs, a)) {
                    deps.push(j);
                }
            }
            deps.sort_unstable();
            deps.dedup();
            for j in deps {
                succ[j].push(i);
                indeg[i] += 1;
            }
        }
        let mut queue: VecDeque<usize> = (0..nodes.len()).filter(|&i| indeg[i] == 0).collect();
        let mut order = Vec::with_capacity(nodes.len());
        while let Some(i) = queue.pop_front() {
            order.push(nodes[i]);
            for &k in &succ[i] {
                indeg[k] -= 1;
                if indeg[k] == 0 {
                    queue.push_back(k);
                }
            }
        }
        let cyclic = (0..nodes.len()).filter(|&i| indeg[i] > 0).map(|i| nodes[i]).collect();
        (order, cyclic)
    }

    #[allow(clippy::type_complexity)]
    /// Areas a formula cell reads, as (sheet index, r0, c0, r1, c1); `A1#` covers its current spill.
    pub(crate) fn formula_inputs(&self, si: usize, at: CellCoord) -> Vec<(usize, u64, u32, u64, u32)> {
        let Some(expr) = self.sheets.get(si).and_then(|s| s.cells.get(&at)).and_then(|c| c.formula.clone()) else { return Vec::new() };
        let mut rects = Vec::new();
        let mut spills = Vec::new();
        self.collect_refs(&expr, si, &mut rects, &mut spills, &mut Vec::new());
        for (rs, a) in spills {
            let (h, w) = self.sheets[rs].cells.get(&a).and_then(|c| c.spill.as_ref()).map_or((1, 1), |arr| (arr.rows as u64, arr.cols as u32));
            rects.push((rs, a.row, a.col, a.row + h - 1, a.col + w - 1));
        }
        rects
    }

    pub(crate) fn collect_refs(
        &self,
        expr: &Expr,
        si: usize,
        rects: &mut Vec<(usize, u64, u32, u64, u32)>,
        spills: &mut Vec<(usize, CellCoord)>,
        names_seen: &mut Vec<String>,
    ) {
        let sheet_of = |r: &RefExpr| -> Option<usize> {
            match &r.sheet {
                Some(n) => self.sheet_index(n),
                None => Some(si),
            }
        };
        expr.visit_refs(&mut |r, spill| {
            let Some(rs) = sheet_of(r) else { return };
            if spill {
                spills.push((rs, CellCoord::new(r.start.row, r.start.col)));
                return;
            }
            let (mut r0, mut c0) = (r.start.row, r.start.col);
            let (mut r1, mut c1) = r.end.map_or((r0, c0), |e| (e.row, e.col));
            if r.whole_col {
                r0 = 0;
                r1 = u64::MAX;
            }
            if r1 < r0 {
                std::mem::swap(&mut r0, &mut r1);
            }
            if c1 < c0 {
                std::mem::swap(&mut c0, &mut c1);
            }
            rects.push((rs, r0, c0, r1, c1));
        });
        expr.visit(&mut |e| {
            if let Expr::Struct(s) = e {
                let rs = match &s.table {
                    Some(t) => self.sheet_index(t),
                    None => Some(si),
                };
                if let Some(rs) = rs {
                    if let Some(c) = self.column_index(&self.sheets[rs].name, &s.column) {
                        rects.push((rs, 0, c, u64::MAX, c));
                    }
                }
            }
        });
        let mut names = Vec::new();
        expr.visit_names(&mut |n| names.push(n.to_uppercase()));
        for n in names {
            if names_seen.contains(&n) || names_seen.len() > 32 {
                continue;
            }
            if let Some(def) = self.names.get(&n) {
                if let Ok(e) = parse_formula(&def.formula) {
                    names_seen.push(n);
                    self.collect_refs(&e, si, rects, spills, names_seen);
                }
            }
        }
    }

    // ---- export ----------------------------------------------------------------------------

    /// The used area of a sheet as rows of displayed text.
    pub fn grid(&self, sheet: &str) -> Vec<Vec<String>> {
        let Some(s) = self.sheet(sheet) else { return Vec::new() };
        let (rows, cols) = s.used_size();
        (0..rows).map(|r| (0..cols).map(|c| s.value(CellCoord::new(r, c)).display()).collect()).collect()
    }

    /// CSV (RFC 4180) of a sheet's displayed values.
    pub fn to_csv(&self, sheet: &str) -> String {
        let mut out = String::new();
        for row in self.grid(sheet) {
            let line: Vec<String> =
                row.iter().map(|v| if v.contains([',', '"', '\n', '\r']) { format!("\"{}\"", v.replace('"', "\"\"")) } else { v.clone() }).collect();
            out.push_str(&line.join(","));
            out.push('\n');
        }
        out
    }

    // ---- templates -------------------------------------------------------------------------

    /// The four-sheet STEM model template: 01_Control (parameters), 02_Formula (equations),
    /// 03_Data_Buffer (simulation output) and 04_Dashboard (analysis). The example is the
    /// Lotka–Volterra predator–prey system; edit the control values and recalculate.
    pub fn stem_template() -> Workbook {
        let mut wb = Workbook::empty();
        for s in ["01_Control", "02_Formula", "03_Data_Buffer", "04_Dashboard"] {
            wb.add_sheet(s).expect("template sheet");
        }
        let c = "01_Control";
        let rows: &[(&str, &str, &str)] = &[
            ("A1", "parameter", ""),
            ("A2", "alpha", "1.1"),
            ("A3", "beta", "0.4"),
            ("A4", "delta", "0.1"),
            ("A5", "gamma", "0.4"),
            ("A6", "initial", ""),
            ("A7", "x", "10"),
            ("A8", "y", "10"),
            ("A9", "t_end", "50"),
            ("A10", "dt", "0.05"),
            ("A11", "method", "RK45"),
        ];
        for (a1, label, val) in rows {
            wb.set_a1(c, a1, label).expect("template");
            if !val.is_empty() {
                let b = a1.replacen('A', "B", 1);
                wb.set_a1(c, &b, val).expect("template");
            }
        }
        wb.set_a1(c, "B1", "value").expect("template");
        wb.set_a1(c, "C1", "meaning").expect("template");
        for (a1, text) in [
            ("C2", "prey growth rate"),
            ("C3", "predation rate"),
            ("C4", "predator growth per prey eaten"),
            ("C5", "predator death rate"),
            ("C7", "initial prey"),
            ("C8", "initial predators"),
        ] {
            wb.set_a1(c, a1, text).expect("template");
        }
        let f = "02_Formula";
        wb.set_a1(f, "A1", "system").expect("template");
        wb.set_a1(f, "B1", "dx/dt = alpha*x - beta*x*y; dy/dt = delta*x*y - gamma*y").expect("template");
        wb.set_a1(f, "A2", "prey equilibrium").expect("template");
        wb.set_a1(f, "B2", "gamma/delta").expect("template");
        wb.set_a1(f, "A3", "predator equilibrium").expect("template");
        wb.set_a1(f, "B3", "alpha/beta").expect("template");
        wb.set_a1(
            "03_Data_Buffer",
            "A1",
            "=ODE.SOLVE('02_Formula'!B1, '01_Control'!A7:B8, '01_Control'!B9, '01_Control'!B10, '01_Control'!B11, '01_Control'!A2:B5)",
        )
        .expect("template");
        let d = "04_Dashboard";
        let dash: &[(&str, &str)] = &[
            ("A1", "peak prey"),
            ("B1", "=MAX('03_Data_Buffer'!B:B)"),
            ("A2", "peak predators"),
            ("B2", "=MAX('03_Data_Buffer'!C:C)"),
            ("A3", "mean prey"),
            ("B3", "=AVERAGE('03_Data_Buffer'!B:B)"),
            ("A4", "prey equilibrium"),
            ("B4", "=EQ.EVAL('02_Formula'!B2, '01_Control'!A2:B5)"),
            ("A5", "predator equilibrium"),
            ("B5", "=EQ.EVAL('02_Formula'!B3, '01_Control'!A2:B5)"),
            ("A7", "fixed point and stability"),
            ("A8", "=ODE.EQUILIBRIUM('02_Formula'!B1, B4:B5, '01_Control'!A2:B5)"),
            ("A13", "tornado: prey equilibrium (±10 %)"),
            ("A14", "=SENSITIVITY('02_Formula'!B2, '01_Control'!A2:B5, 0.1)"),
        ];
        for (a1, text) in dash {
            wb.set_a1(d, a1, text).expect("template");
        }
        wb.recalc();
        wb
    }
}

fn spill_scalar(v: Value) -> Value {
    match v {
        Value::Array(a) => a.data.first().cloned().unwrap_or(Value::Empty),
        v => v,
    }
}

impl Host for Workbook {
    fn cell(&self, sheet: &str, at: CellCoord) -> Value {
        match self.sheet(sheet) {
            Some(s) => s.value(at),
            None => Value::err(ErrorCode::Ref),
        }
    }

    fn spill_extent(&self, sheet: &str, anchor: CellCoord) -> Option<(u64, u32)> {
        let s = self.sheet(sheet)?;
        let c = s.cell(anchor)?;
        match &c.spill {
            Some(a) => Some((a.rows as u64, a.cols as u32)),
            None if c.formula.is_some() => Some((1, 1)),
            None => None,
        }
    }

    fn used_rows(&self, sheet: &str) -> u64 {
        self.sheet(sheet).map_or(0, |s| s.used_size().0)
    }

    fn has_sheet(&self, sheet: &str) -> bool {
        self.sheet_index(sheet).is_some()
    }

    fn name_formula(&self, name: &str) -> Option<String> {
        self.names.get(&name.to_uppercase()).map(|d| d.formula.clone())
    }

    fn wasm_call(&self, module: &str, func: &str, args: &[Value]) -> Value {
        self.wasm.formula_call(module, func, args)
    }

    fn fx(&self) -> Option<&crate::fx::FxTable> {
        Some(&self.fx)
    }

    fn column_index(&self, sheet: &str, name: &str) -> Option<u32> {
        self.sheet(sheet)?.columns.iter().position(|c| c.name.eq_ignore_ascii_case(name.trim())).map(|i| i as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lambda_structured_refs_avg_and_fx() {
        let mut wb = book(&[
            ("A1", "Qty"),
            ("A2", "2"),
            ("A3", "3"),
            ("B2", "=[@Qty]*10"),
            ("B3", "=[@Qty]*10"),
            ("C1", "=SUM([Qty])"),
            ("C2", "=LAMBDA(x,y,x*y+1)(3,4)"),
            ("C3", "=LET(sq,LAMBDA(n,n*n),sq(5)+sq(2))"),
            ("C4", "=dbl(21)"),
            ("C5", "=AVG(A2:A3)"),
            ("C6", "=LAMBDA(x,x)"),
            ("D1", "=CONVERT_FX(2,\"USD\",\"KRW\")"),
            ("D2", "=CONVERT_FX(5,\"KRW\",\"KRW\")"),
            ("D3", "=CONVERT_FX(1,\"USD\",\"EUR\")"),
        ]);
        wb.sheet_mut("Sheet1").unwrap().column_mut(0).name = "Qty".into();
        wb.define_name("dbl", "=LAMBDA(_xlpm.v,_xlpm.v*2)").unwrap();
        wb.fx = crate::fx::FxTable::parse_text("2026-01-31 USD KRW 1350.25").unwrap();
        wb.recalc();
        assert_eq!(v(&wb, "B3"), "30");
        assert_eq!(v(&wb, "C1"), "5");
        assert_eq!(v(&wb, "C2"), "13");
        assert_eq!(v(&wb, "C3"), "29");
        assert_eq!(v(&wb, "C4"), "42");
        assert_eq!(v(&wb, "C5"), "2.5");
        assert_eq!(v(&wb, "C6"), "#CALC!");
        assert!(v(&wb, "D1").starts_with("2700.5"), "{}", v(&wb, "D1"));
        assert!(v(&wb, "D2").starts_with('5'));
        assert_eq!(v(&wb, "D3"), "#N/A");
        // the column total follows a changed input
        wb.set_a1("Sheet1", "A3", "10").unwrap();
        wb.recalc();
        assert_eq!(v(&wb, "C1"), "12");
    }

    fn book(cells: &[(&str, &str)]) -> Workbook {
        let mut wb = Workbook::new();
        for (a, t) in cells {
            wb.set_a1("Sheet1", a, t).unwrap();
        }
        wb.recalc();
        wb
    }

    fn v(wb: &Workbook, a1: &str) -> String {
        wb.value_a1("Sheet1", a1).display()
    }

    #[test]
    fn sums_keep_units() {
        let wb = book(&[("A1", "120 kg"), ("A2", "0.5 kg"), ("A3", "3 kg"), ("B1", "=SUM(A1:A3)"), ("B2", "=SUM(A1,A3)"), ("B3", "=SUM(A5:A9)")]);
        assert_eq!(v(&wb, "B1"), "123.5 kg");
        assert_eq!(v(&wb, "B2"), "123 kg");
        assert_eq!(v(&wb, "B3"), "0");
    }

    #[test]
    fn dependency_order_and_cycles() {
        // written in reverse dependency order
        let wb = book(&[("A1", "=A2*2"), ("A2", "=A3+1"), ("A3", "5"), ("B1", "=B2"), ("B2", "=B1"), ("C1", "=SUM(A1:A3)")]);
        assert_eq!(v(&wb, "A1"), "12");
        assert_eq!(v(&wb, "C1"), "23");
        assert_eq!(v(&wb, "B1"), "#CYCLE!");
        assert_eq!(v(&wb, "B2"), "#CYCLE!");
    }

    #[test]
    fn spills_and_spill_refs() {
        let wb = book(&[("A1", "=SEQUENCE(3)"), ("B1", "=SUM(A1#)"), ("C1", "=A2*10"), ("D1", "=SEQUENCE(2,2)"), ("E1", "x")]);
        assert_eq!(v(&wb, "A3"), "3");
        assert_eq!(v(&wb, "B1"), "6");
        assert_eq!(v(&wb, "C1"), "20");
        assert_eq!(v(&wb, "D1"), "#SPILL!");
    }

    #[test]
    fn whole_columns_names_and_exact_decimals() {
        let mut wb = book(&[("A1", "0.1"), ("A2", "0.2"), ("B1", "=SUM(A:A)"), ("B2", "=B1=0.3")]);
        assert_eq!(v(&wb, "B1"), "0.3");
        assert_eq!(v(&wb, "B2"), "TRUE");
        wb.define_name("rate", "=0.05").unwrap();
        wb.set_a1("Sheet1", "C1", "=1000*(1+rate)^2").unwrap();
        wb.recalc();
        assert_eq!(v(&wb, "C1"), "1102.5");
    }

    #[test]
    fn excel_function_sample() {
        let wb = book(&[
            ("A1", "서울"),
            ("A2", "부산"),
            ("A3", "서울"),
            ("B1", "10"),
            ("B2", "20"),
            ("B3", "30"),
            ("C1", "=SUMIF(A1:A3,\"서울\",B1:B3)"),
            ("C2", "=VLOOKUP(\"부산\",A1:B3,2,FALSE)"),
            ("C3", "=XLOOKUP(\"없음\",A1:A3,B1:B3,\"-\")"),
            ("C4", "=TEXT(1234.5,\"#,##0.00\")"),
            ("C5", "=IFERROR(1/0,\"div\")"),
            ("C6", "=ROUND(2.675,2)"),
            ("C7", "=DATE(2024,2,29)+1"),
            ("C8", "=COUNTIFS(A1:A3,\"서울\",B1:B3,\">15\")"),
            ("C9", "=LET(x,3,y,4,SQRT(x^2+y^2))"),
            ("C10", "=TEXTJOIN(\"-\",TRUE,UNIQUE(A1:A3))"),
            ("C11", "=PMT(0.05/12,360,300000)"),
        ]);
        assert_eq!(v(&wb, "C1"), "40");
        assert_eq!(v(&wb, "C2"), "20");
        assert_eq!(v(&wb, "C3"), "-");
        assert_eq!(v(&wb, "C4"), "1,234.50");
        assert_eq!(v(&wb, "C5"), "div");
        assert_eq!(v(&wb, "C6"), "2.68");
        assert_eq!(v(&wb, "C7"), "2024-03-01");
        assert_eq!(v(&wb, "C8"), "1");
        assert_eq!(v(&wb, "C9"), "5");
        assert_eq!(v(&wb, "C10"), "서울-부산");
        let pmt: f64 = v(&wb, "C11").parse().unwrap();
        assert!((pmt + 1610.46).abs() < 0.01, "{pmt}");
    }

    #[test]
    fn stem_functions_in_cells() {
        let wb = book(&[
            ("A1", "=MDETERM({4,3;6,3})"),
            ("A2", "=INDEX(LINSOLVE({2,1;1,3},{3;5}),2)"),
            ("A3", "=ROOT(\"x^2 - 2\", 1)"),
            ("A4", "=INTEGRATE(\"exp(-x^2)\", \"x\", \"-inf\", \"inf\")"),
            ("A5", "=BS.PRICE(\"call\",100,100,1,0.05,0.2)"),
            ("A6", "=INDEX(OPTIMIZE(\"(x-3)^2 + (y+1)^2\", \"x=0, y=0\"),1,2)"),
            ("A7", "=D.SYMBOLIC(\"x^3\", \"x\")"),
            ("A8", "=INDEX(ODE.FINAL(\"dy/dt = -k*y\", \"y=1\", 1, 0.01, \"RK4\", \"k=2\"),2,2)"),
            ("A9", "=INDEX(LP.SOLVE({3,5},{1,0;0,2;3,2},{\"<=\";\"<=\";\"<=\"},{4;12;18}),4,2)"),
            ("A10", "=EQ.EVAL(\"sqrt(a^2+b^2)\", \"a=3, b=4\")"),
        ]);
        let num = |a: &str| -> f64 { wb.value_a1("Sheet1", a).as_f64().unwrap_or(f64::NAN) };
        assert!((num("A1") + 6.0).abs() < 1e-9);
        assert!((num("A2") - 1.4).abs() < 1e-9);
        assert!((num("A3") - 2f64.sqrt()).abs() < 1e-10);
        assert!((num("A4") - std::f64::consts::PI.sqrt()).abs() < 1e-8);
        assert!((num("A5") - 10.4506).abs() < 1e-3);
        assert!((num("A6") - 3.0).abs() < 1e-4);
        assert_eq!(v(&wb, "A7"), "3*x^2");
        assert!((num("A8") - (-2f64).exp()).abs() < 1e-8);
        assert!((num("A9") - 36.0).abs() < 1e-9);
        assert_eq!(v(&wb, "A10"), "5");
    }

    #[test]
    fn stem_template_runs() {
        let wb = Workbook::stem_template();
        let data = wb.sheet("03_Data_Buffer").unwrap();
        assert_eq!(data.value(CellCoord::new(0, 0)).display(), "t");
        let (rows, cols) = data.used_size();
        assert!(rows > 500 && cols == 3, "{rows}x{cols}");
        let eq = wb.value_a1("04_Dashboard", "B4").as_f64().unwrap();
        assert!((eq - 4.0).abs() < 1e-12);
        assert_eq!(wb.value_a1("04_Dashboard", "B8").display(), "4");
        let peak = wb.value_a1("04_Dashboard", "B1").as_f64().unwrap();
        assert!(peak > 10.0 && peak < 100.0, "{peak}");
        // ±10 % on delta swings gamma/delta slightly more than ±10 % on gamma
        assert_eq!(wb.value_a1("04_Dashboard", "A15").display(), "delta");
        assert_eq!(wb.value_a1("04_Dashboard", "A16").display(), "gamma");
    }
}
