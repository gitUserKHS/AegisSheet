//! Formula X-Ray: the dependency graph around one cell (precedents, dependents, the reference
//! cycle through it, the last recalculation time of every formula) and a step-by-step
//! evaluation trace of a formula. Ported from the C++ `DependencyGraph::inspect_node`,
//! `lineage` and `FormulaVM::evaluate_with_trace`.

use crate::formula::eval::Evaluator;
use crate::formula::parser::{BinOp, Expr, RefExpr};
use crate::history::{key_label, CellKey};
use crate::value::{col_name, CellCoord, Value};
use crate::workbook::Workbook;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

/// provider -> consumer; `range` names the range argument the edge comes through
#[derive(Clone, Debug, PartialEq)]
pub struct DagEdge {
    pub from: CellKey,
    pub to: CellKey,
    pub range: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DagInspection {
    pub center: CellKey,
    pub nodes: Vec<CellKey>,
    pub edges: Vec<DagEdge>,
    pub has_cycle: bool,
    pub cycle_path: Vec<CellKey>,
}

impl DagInspection {
    /// Graphviz DOT text (the center is highlighted).
    pub fn to_dot(&self) -> String {
        let mut out = String::from("digraph AegisDAG {\n  rankdir=LR;\n");
        for n in &self.nodes {
            if *n == self.center {
                out += &format!("  \"{}\" [style=filled, fillcolor=\"#2563eb\", fontcolor=white];\n", key_label(n));
            } else {
                out += &format!("  \"{}\";\n", key_label(n));
            }
        }
        for e in &self.edges {
            out += &format!("  \"{}\" -> \"{}\"", key_label(&e.from), key_label(&e.to));
            if let Some(r) = &e.range {
                out += &format!(" [label=\"{r}\"]");
            }
            out += ";\n";
        }
        out + "}\n"
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LineageNode {
    /// the cell, or the top-left cell of a range precedent
    pub key: CellKey,
    /// 1 = direct precedent / dependent
    pub depth: usize,
    /// bottom-right cell when the node is a range argument
    pub range_end: Option<CellCoord>,
    /// `Sheet!B2` or `Sheet!A1:C10`
    pub label: String,
    pub has_formula: bool,
    /// last recalculation time in microseconds
    pub eval_us: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FormulaLineage {
    pub center: CellKey,
    pub center_has_formula: bool,
    pub center_eval_us: Option<f64>,
    /// breadth-first (nearest first)
    pub precedents: Vec<LineageNode>,
    pub dependents: Vec<LineageNode>,
    pub edges: Vec<DagEdge>,
    /// the center itself lies on a reference cycle
    pub in_cycle: bool,
    /// closed path (first == last): through the center, else a cycle downstream of it
    pub cycle_path: Vec<CellKey>,
    /// the node budget was reached
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TraceStep {
    pub pc: usize,
    pub opcode: String,
    pub detail: String,
    /// the value this step produced
    pub stack_top: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FormulaDebug {
    pub value: Value,
    pub trace: Vec<TraceStep>,
    /// the trace stopped at `MAX_TRACE_STEPS`
    pub truncated: bool,
}

pub const MAX_TRACE_STEPS: usize = 2000;

type Node = (usize, CellCoord);
type Rect = (usize, u64, u32, u64, u32);

/// The formula graph of a workbook as of its last recalculation.
struct Graph<'w> {
    wb: &'w Workbook,
    formulas: Vec<Node>,
    index: HashMap<Node, usize>,
    inputs: Vec<Vec<Rect>>,
    /// per sheet: column -> sorted rows of formula cells
    by_col: Vec<BTreeMap<u32, Vec<u64>>>,
    /// provider formula -> consumer formulas
    succ: Vec<Vec<usize>>,
}

impl<'w> Graph<'w> {
    fn new(wb: &'w Workbook) -> Graph<'w> {
        let formulas: Vec<Node> =
            wb.sheets.iter().enumerate().flat_map(|(si, s)| s.cells.iter().filter(|(_, c)| c.formula.is_some()).map(move |(at, _)| (si, *at))).collect();
        let index: HashMap<Node, usize> = formulas.iter().enumerate().map(|(i, n)| (*n, i)).collect();
        let mut by_col: Vec<BTreeMap<u32, Vec<u64>>> = vec![BTreeMap::new(); wb.sheets.len()];
        for &(si, at) in &formulas {
            by_col[si].entry(at.col).or_default().push(at.row);
        }
        by_col.iter_mut().flat_map(|m| m.values_mut()).for_each(|rows| rows.sort_unstable());
        let inputs: Vec<Vec<Rect>> = formulas.iter().map(|&(si, at)| wb.formula_inputs(si, at)).collect();
        let mut g = Graph { wb, formulas, index, inputs, by_col, succ: Vec::new() };
        let mut succ = vec![Vec::new(); g.formulas.len()];
        for i in 0..g.formulas.len() {
            let mut providers: Vec<usize> = g.inputs[i].iter().flat_map(|r| g.formulas_in(*r)).filter_map(|n| g.index.get(&n).copied()).collect();
            providers.sort_unstable();
            providers.dedup();
            for p in providers {
                succ[p].push(i);
            }
        }
        g.succ = succ;
        g
    }

    fn key(&self, n: Node) -> CellKey {
        (self.wb.sheets[n.0].name.clone(), n.1)
    }

    fn is_formula(&self, n: Node) -> bool {
        self.index.contains_key(&n)
    }

    fn eval_us(&self, n: Node) -> Option<f64> {
        self.wb.eval_us.get(&n).copied()
    }

    /// Formula cells inside a rectangle, plus spill anchors whose spill overlaps it.
    fn formulas_in(&self, (rs, r0, c0, r1, c1): Rect) -> Vec<Node> {
        let mut out = Vec::new();
        for (col, rows) in self.by_col[rs].range(c0..=c1) {
            let lo = rows.partition_point(|r| *r < r0);
            out.extend(rows[lo..].iter().take_while(|r| **r <= r1).map(|r| (rs, CellCoord::new(*r, *col))));
        }
        for (at, c) in &self.wb.sheets[rs].cells {
            if let Some(a) = &c.spill {
                let (h, w) = (a.rows as u64, a.cols as u32);
                if at.row <= r1 && at.row + h > r0 && at.col <= c1 && at.col + w > c0 && !out.contains(&(rs, *at)) {
                    out.push((rs, *at));
                }
            }
        }
        out
    }

    fn rect_label(&self, (rs, r0, c0, r1, c1): Rect) -> String {
        let sheet = &self.wb.sheets[rs].name;
        if r1 == u64::MAX {
            format!("{sheet}!{}:{}", col_name(c0), col_name(c1))
        } else {
            format!("{sheet}!{}:{}", CellCoord::new(r0, c0).to_a1(), CellCoord::new(r1, c1).to_a1())
        }
    }

    /// Formulas that read the cell (or, for a spilling formula, any cell of its spill).
    fn direct_dependents(&self, n: Node) -> Vec<Node> {
        if let Some(&i) = self.index.get(&n) {
            return self.succ[i].iter().map(|&j| self.formulas[j]).collect();
        }
        let (si, at) = n;
        let mut out: Vec<Node> = (0..self.formulas.len())
            .filter(|&i| self.inputs[i].iter().any(|&(rs, r0, c0, r1, c1)| rs == si && r0 <= at.row && at.row <= r1 && c0 <= at.col && at.col <= c1))
            .map(|i| self.formulas[i])
            .collect();
        out.sort();
        out
    }

    /// A closed path from formula `i` back to itself, if `i` lies on a cycle.
    fn cycle_through(&self, i: usize) -> Vec<usize> {
        let mut prev: HashMap<usize, usize> = HashMap::new();
        let mut q = VecDeque::from([i]);
        let mut seen = HashSet::from([i]);
        while let Some(cur) = q.pop_front() {
            for &nx in &self.succ[cur] {
                if nx == i {
                    let mut path = vec![i, cur];
                    let mut at = cur;
                    while at != i {
                        at = prev[&at];
                        path.push(at);
                    }
                    path.reverse();
                    return path;
                }
                if seen.insert(nx) {
                    prev.insert(nx, cur);
                    q.push_back(nx);
                }
            }
        }
        Vec::new()
    }

    /// The cycle through `n`, else the first cycle downstream of it.
    fn cycle_from(&self, n: Node) -> (bool, Vec<CellKey>) {
        let to_keys = |p: Vec<usize>| p.into_iter().map(|j| self.key(self.formulas[j])).collect::<Vec<_>>();
        let start: Vec<usize> = match self.index.get(&n) {
            Some(&i) => {
                let p = self.cycle_through(i);
                if !p.is_empty() {
                    return (true, to_keys(p));
                }
                vec![i]
            }
            None => self.direct_dependents(n).iter().filter_map(|d| self.index.get(d).copied()).collect(),
        };
        // reachable formulas, in breadth-first order
        let mut seen: HashSet<usize> = start.iter().copied().collect();
        let mut q: VecDeque<usize> = start.into_iter().collect();
        while let Some(cur) = q.pop_front() {
            if self.wb.sheets[self.formulas[cur].0].cells.get(&self.formulas[cur].1).is_some_and(|c| c.value.error() == Some(crate::ErrorCode::Cycle)) {
                let p = self.cycle_through(cur);
                if !p.is_empty() {
                    return (false, to_keys(p));
                }
            }
            for &nx in &self.succ[cur] {
                if seen.insert(nx) {
                    q.push_back(nx);
                }
            }
        }
        (false, Vec::new())
    }
}

impl Workbook {
    /// Precedents and dependents of a cell up to `max_depth` levels each way.
    pub fn inspect_dag(&self, sheet: &str, at: CellCoord, max_depth: usize) -> Option<DagInspection> {
        let si = self.sheet_index(sheet)?;
        let g = Graph::new(self);
        let center = (si, at);
        let mut insp = DagInspection { center: g.key(center), ..Default::default() };
        let mut nodes: BTreeSet<CellKey> = BTreeSet::from([g.key(center)]);
        // upstream
        let mut seen = HashSet::from([center]);
        let mut q = VecDeque::from([(center, 0usize)]);
        while let Some((cur, depth)) = q.pop_front() {
            let Some(&i) = g.index.get(&cur) else { continue };
            if depth >= max_depth {
                continue;
            }
            for &r in &g.inputs[i] {
                let (rs, r0, c0, r1, c1) = r;
                let p = (rs, CellCoord::new(r0, c0));
                nodes.insert(g.key(p));
                if r0 == r1 && c0 == c1 {
                    insp.edges.push(DagEdge { from: g.key(p), to: g.key(cur), range: None });
                    if seen.insert(p) {
                        q.push_back((p, depth + 1));
                    }
                } else {
                    insp.edges.push(DagEdge { from: g.key(p), to: g.key(cur), range: Some(g.rect_label(r)) });
                }
            }
        }
        // downstream
        let mut seen = HashSet::from([center]);
        let mut q = VecDeque::from([(center, 0usize)]);
        while let Some((cur, depth)) = q.pop_front() {
            if depth >= max_depth {
                continue;
            }
            for d in g.direct_dependents(cur) {
                nodes.insert(g.key(d));
                insp.edges.push(DagEdge { from: g.key(cur), to: g.key(d), range: None });
                if seen.insert(d) {
                    q.push_back((d, depth + 1));
                }
            }
        }
        insp.nodes = nodes.into_iter().collect();
        let (in_cycle, path) = g.cycle_from(center);
        insp.has_cycle = in_cycle || !path.is_empty();
        insp.cycle_path = path;
        Some(insp)
    }

    /// Formula X-Ray: precedent and dependent trees with range arguments expanded to the
    /// formulas inside them, timings and the cycle path (`max_nodes` caps both trees).
    pub fn formula_lineage(&self, sheet: &str, at: CellCoord, max_depth: usize, max_nodes: usize) -> Option<FormulaLineage> {
        let si = self.sheet_index(sheet)?;
        let (max_depth, max_nodes) = (max_depth.clamp(1, 64), max_nodes.clamp(1, 20_000));
        let g = Graph::new(self);
        let center = (si, at);
        let mut out =
            FormulaLineage { center: g.key(center), center_has_formula: g.is_formula(center), center_eval_us: g.eval_us(center), ..Default::default() };
        let node = |n: Node, depth: usize| LineageNode {
            key: g.key(n),
            depth,
            range_end: None,
            label: key_label(&g.key(n)),
            has_formula: g.is_formula(n),
            eval_us: g.eval_us(n),
        };

        // precedents
        let mut seen = HashSet::from([center]);
        let mut seen_ranges: HashSet<String> = HashSet::new();
        let mut q = VecDeque::from([(center, 0usize)]);
        while let Some((cur, depth)) = q.pop_front() {
            let Some(&i) = g.index.get(&cur) else { continue };
            if depth >= max_depth {
                continue;
            }
            let child = depth + 1;
            let mut add = |out: &mut FormulaLineage, p: Node, via: Option<String>, q: &mut VecDeque<(Node, usize)>| {
                out.edges.push(DagEdge { from: g.key(p), to: g.key(cur), range: via });
                if seen.contains(&p) {
                    return;
                }
                if out.precedents.len() + out.dependents.len() >= max_nodes {
                    out.truncated = true;
                    return;
                }
                seen.insert(p);
                out.precedents.push(node(p, child));
                if g.is_formula(p) {
                    q.push_back((p, child));
                }
            };
            for &r in &g.inputs[i] {
                let (rs, r0, c0, r1, c1) = r;
                if r0 == r1 && c0 == c1 {
                    let p = (rs, CellCoord::new(r0, c0));
                    add(&mut out, p, None, &mut q);
                    // a cell inside another formula's spill depends on that formula
                    if let Some(anchor) = self.sheets[rs].ghosts.get(&p.1) {
                        add(&mut out, (rs, *anchor), None, &mut q);
                    }
                    continue;
                }
                let label = g.rect_label(r);
                let rep = (rs, CellCoord::new(r0, c0));
                out.edges.push(DagEdge { from: g.key(rep), to: g.key(cur), range: Some(label.clone()) });
                if !seen_ranges.contains(&label) {
                    if out.precedents.len() + out.dependents.len() < max_nodes {
                        seen_ranges.insert(label.clone());
                        let end = if r1 == u64::MAX { CellCoord::new(self.sheets[rs].used_size().0.saturating_sub(1), c1) } else { CellCoord::new(r1, c1) };
                        out.precedents.push(LineageNode {
                            key: g.key(rep),
                            depth: child,
                            range_end: Some(end),
                            label: label.clone(),
                            has_formula: false,
                            eval_us: None,
                        });
                    } else {
                        out.truncated = true;
                    }
                }
                for p in g.formulas_in(r) {
                    if out.truncated {
                        break;
                    }
                    add(&mut out, p, Some(label.clone()), &mut q);
                }
            }
        }

        // dependents
        let mut seen = HashSet::from([center]);
        let mut q = VecDeque::from([(center, 0usize)]);
        while let Some((cur, depth)) = q.pop_front() {
            if depth >= max_depth {
                continue;
            }
            for d in g.direct_dependents(cur) {
                out.edges.push(DagEdge { from: g.key(cur), to: g.key(d), range: None });
                if seen.contains(&d) {
                    continue;
                }
                if out.precedents.len() + out.dependents.len() >= max_nodes {
                    out.truncated = true;
                    continue;
                }
                seen.insert(d);
                out.dependents.push(node(d, depth + 1));
                q.push_back((d, depth + 1));
            }
        }
        let (in_cycle, path) = g.cycle_from(center);
        out.in_cycle = in_cycle;
        out.cycle_path = path;
        Some(out)
    }

    /// What a formula typed on `sheet` would read: (sheet name, first column, last column) of
    /// every reference (defined names expanded), plus the functions it and those names call.
    /// `None` when the text does not parse.
    pub fn formula_footprint(&self, sheet: &str, text: &str) -> Option<(Vec<(String, u32, u32)>, Vec<String>)> {
        let expr = crate::formula::parse_formula(text).ok()?;
        let si = self.sheet_index(sheet).unwrap_or(0);
        let mut rects = Vec::new();
        let mut spills = Vec::new();
        let mut reads = Vec::new();
        let mut names = Vec::new();
        // references to sheets that do not exist are reported by name
        expr.visit_refs(&mut |r, _| {
            if let Some(n) = &r.sheet {
                let known = |n: &str| self.sheet_index(n).is_some();
                if !r.sheet_span().map_or_else(|| known(n), |(a, b)| known(a) && known(b)) {
                    let end = r.end.map_or(r.start.col, |e| e.col);
                    reads.push((n.clone(), r.start.col.min(end), r.start.col.max(end)));
                }
            }
        });
        if !self.sheets.is_empty() {
            self.collect_refs(&expr, si, None, &mut rects, &mut spills, &mut names);
        }
        let name = |i: usize| self.sheets[i].name.clone();
        reads.extend(rects.into_iter().map(|(rs, _, c0, _, c1)| (name(rs), c0, c1)));
        reads.extend(spills.into_iter().map(|(rs, a)| (name(rs), a.col, u32::MAX)));
        let mut calls = Vec::new();
        expr.visit_calls(&mut |c| calls.push(c.to_string()));
        let named: Vec<Expr> = names.iter().filter_map(|n| crate::formula::parser::parse_name_formula(&self.names.get(n)?.formula).ok()).collect();
        for e in &named {
            e.visit_calls(&mut |c| calls.push(c.to_string()));
        }
        // GETPIVOTDATA names a cell of the pivot table and reads the source of the table
        for e in std::iter::once(&expr).chain(&named) {
            e.visit(&mut |e| {
                let Expr::Call(n, args) = e else { return };
                if !n.eq_ignore_ascii_case("GETPIVOTDATA") {
                    return;
                }
                let Some(Expr::Ref(r)) = args.get(1) else {
                    calls.push("INDIRECT".into());
                    return;
                };
                let on = r.sheet.as_deref().unwrap_or(sheet);
                let at = CellCoord::new(r.start.row, r.start.col);
                if let Some(p) = crate::formula::eval::Host::pivot_table(self, on, at) {
                    reads.push((p.source_sheet, p.source.c0, p.source.c1));
                }
            });
        }
        // `DB.SUM("Orders", ...)` reads a sheet too. It refuses encrypted columns itself, so no column
        // is listed. A table name that is calculated can be any sheet, like an INDIRECT address.
        let (mut every, mut tables) = (false, Vec::new());
        self.collect_tables(&expr, &mut every, &mut tables, &mut Vec::new());
        reads.extend(tables.into_iter().map(|t| (name(t), u32::MAX, u32::MAX)));
        if every {
            calls.push("INDIRECT".into());
        }
        Some((reads, calls))
    }

    /// The slowest `fraction` of formulas in the last recalculation (at least one), slowest first.
    pub fn slowest_formulas(&self, fraction: f64) -> Vec<(CellKey, f64)> {
        let mut all: Vec<(CellKey, f64)> =
            self.eval_us.iter().filter(|((si, _), _)| *si < self.sheets.len()).map(|((si, at), us)| ((self.sheets[*si].name.clone(), *at), *us)).collect();
        if all.is_empty() {
            return all;
        }
        let keep = ((all.len() as f64 * fraction.clamp(0.0, 1.0)).ceil() as usize).clamp(1, all.len());
        all.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        all.truncate(keep);
        all
    }

    /// Formula count and precedent edge count of the whole graph (for schema summaries).
    pub fn dag_stats(&self) -> (usize, usize) {
        let g = Graph::new(self);
        (g.formulas.len(), g.inputs.iter().map(Vec::len).sum())
    }

    /// Evaluates a formula cell step by step: every sub-expression in evaluation order with the
    /// value it produced. A cell without a formula gives its value and an empty trace.
    pub fn debug_formula(&self, sheet: &str, at: CellCoord) -> Option<FormulaDebug> {
        let s = self.sheet(sheet)?;
        let Some(expr) = s.cell(at).and_then(|c| c.formula.clone()) else {
            return Some(FormulaDebug { value: s.value(at), trace: Vec::new(), truncated: false });
        };
        let name = s.name.clone();
        let mut ev = Evaluator::new(self, &name, Some(at));
        let mut trace = Vec::new();
        let mut truncated = false;
        let value = trace_expr(&mut ev, &expr, &mut trace, &mut truncated);
        Some(FormulaDebug { value, trace, truncated })
    }
}

fn show(v: &Value) -> String {
    match v {
        Value::Array(a) => format!("{{{}x{} array}}", a.rows, a.cols),
        v => v.display(),
    }
}

fn ref_label(r: &RefExpr) -> String {
    let sheet = r.sheet.as_ref().map(|s| format!("{s}!")).unwrap_or_default();
    if r.whole_col {
        let end = r.end.map_or(r.start.col, |e| e.col);
        return format!("{sheet}{}:{}", col_name(r.start.col), col_name(end));
    }
    let a = CellCoord::new(r.start.row, r.start.col).to_a1();
    match r.end {
        Some(e) => format!("{sheet}{a}:{}", CellCoord::new(e.row, e.col).to_a1()),
        None => format!("{sheet}{a}"),
    }
}

/// Post-order walk: children first, then the node itself. LET and LAMBDA bodies are one step
/// (their variables exist only inside the call).
fn trace_expr(ev: &mut Evaluator, e: &Expr, out: &mut Vec<TraceStep>, truncated: &mut bool) -> Value {
    let descend = !matches!(e, Expr::Call(n, _) if n == "LET" || n == "LAMBDA");
    if descend && out.len() < MAX_TRACE_STEPS {
        match e {
            Expr::Neg(a) | Expr::Percent(a) => {
                trace_expr(ev, a, out, truncated);
            }
            Expr::Bin(_, a, b) => {
                trace_expr(ev, a, out, truncated);
                trace_expr(ev, b, out, truncated);
            }
            Expr::Call(_, args) => args.iter().for_each(|a| {
                trace_expr(ev, a, out, truncated);
            }),
            Expr::Array(rows) => rows.iter().flatten().for_each(|a| {
                trace_expr(ev, a, out, truncated);
            }),
            _ => {}
        }
    }
    let v = ev.eval(e);
    if out.len() >= MAX_TRACE_STEPS {
        *truncated = true;
        return v;
    }
    // several areas are not one value
    let areas = ev.areas(e).map(|a| a.map_or_else(|c| show(&Value::Error(c)), |a| format!("{{{} areas}}", a.len())));
    let (opcode, detail) = match e {
        Expr::Lit(x) => ("PushConst".to_string(), show(x)),
        Expr::Missing => ("PushMissing".into(), String::new()),
        Expr::Ref(r) if r.is_range() => ("LoadRange".into(), ref_label(r)),
        Expr::Ref(r) => ("LoadCell".into(), ref_label(r)),
        Expr::Spill(r) => ("LoadSpill".into(), format!("{}#", ref_label(r))),
        Expr::Name(n) => ("LoadName".into(), n.clone()),
        Expr::Struct(s) => (if s.at { "LoadRangeAt" } else { "LoadRange" }.into(), crate::formula::rewrite::struct_text(s)),
        Expr::Neg(_) => ("Neg".into(), String::new()),
        Expr::Percent(_) => ("Percent".into(), String::new()),
        Expr::Bin(op, _, _) => {
            let (name, sym) = match op {
                BinOp::Add => ("Add", "+"),
                BinOp::Sub => ("Sub", "-"),
                BinOp::Mul => ("Mul", "*"),
                BinOp::Div => ("Div", "/"),
                BinOp::Pow => ("Pow", "^"),
                BinOp::Concat => ("Concat", "&"),
                BinOp::Eq => ("Eq", "="),
                BinOp::Ne => ("Ne", "<>"),
                BinOp::Lt => ("Lt", "<"),
                BinOp::Le => ("Le", "<="),
                BinOp::Gt => ("Gt", ">"),
                BinOp::Ge => ("Ge", ">="),
            };
            (name.into(), sym.into())
        }
        Expr::Call(n, args) if n == "WASM" || n.starts_with("WASM.") => ("CallWasm".into(), format!("{n}/{} -> {}", args.len(), show(&v))),
        Expr::Call(n, args) if n == crate::formula::parser::UNION => ("MakeAreas".into(), args.len().to_string()),
        Expr::Call(n, args) => ("Call".into(), format!("{n}/{}", args.len())),
        Expr::Array(rows) => ("MakeArray".into(), format!("{}x{}", rows.len(), rows.first().map_or(0, Vec::len))),
    };
    out.push(TraceStep { pc: out.len(), opcode, detail, stack_top: areas.unwrap_or_else(|| show(&v)) });
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn book(cells: &[(&str, &str)]) -> Workbook {
        let mut wb = Workbook::new();
        for (a, t) in cells {
            wb.set_a1("Sheet1", a, t).unwrap();
        }
        wb.recalc();
        wb
    }

    fn c(a1: &str) -> CellCoord {
        CellCoord::from_a1(a1).unwrap()
    }

    #[test]
    fn dag_and_lineage() {
        let wb = book(&[("A1", "1"), ("A2", "2"), ("A3", "=A1*10"), ("B1", "=SUM(A1:A3)"), ("C1", "=B1+A1"), ("D1", "=C1*2")]);
        let insp = wb.inspect_dag("Sheet1", c("C1"), 3).unwrap();
        let labels: Vec<String> = insp.nodes.iter().map(key_label).collect();
        assert_eq!(labels, ["Sheet1!A1", "Sheet1!B1", "Sheet1!C1", "Sheet1!D1"]);
        assert!(insp.edges.iter().any(|e| e.range.as_deref() == Some("Sheet1!A1:A3")));
        assert!(!insp.has_cycle);
        assert!(insp.to_dot().contains("\"Sheet1!C1\" [style=filled"));

        let l = wb.formula_lineage("Sheet1", c("C1"), 6, 100).unwrap();
        let pre: Vec<(&str, usize)> = l.precedents.iter().map(|n| (n.label.as_str(), n.depth)).collect();
        assert_eq!(pre, [("Sheet1!B1", 1), ("Sheet1!A1", 1), ("Sheet1!A1:A3", 2), ("Sheet1!A3", 2)]);
        assert_eq!(l.dependents.iter().map(|n| n.label.as_str()).collect::<Vec<_>>(), ["Sheet1!D1"]);
        assert!(l.center_has_formula && l.center_eval_us.is_some() && !l.truncated);
        let tiny = wb.formula_lineage("Sheet1", c("C1"), 6, 2).unwrap();
        assert!(tiny.truncated && tiny.precedents.len() + tiny.dependents.len() == 2);
        // a plain value cell: its readers
        let a1 = wb.formula_lineage("Sheet1", c("A1"), 1, 100).unwrap();
        assert_eq!(a1.dependents.iter().map(|n| n.label.as_str()).collect::<Vec<_>>(), ["Sheet1!B1", "Sheet1!C1", "Sheet1!A3"]);
        assert_eq!(wb.dag_stats(), (4, 5));
    }

    #[test]
    fn cycles_are_reported() {
        let wb = book(&[("A1", "=C1+1"), ("B1", "=A1"), ("C1", "=B1"), ("D1", "=C1"), ("E1", "5"), ("F1", "=E1+D1")]);
        let l = wb.formula_lineage("Sheet1", c("B1"), 6, 100).unwrap();
        assert!(l.in_cycle);
        assert_eq!(l.cycle_path.iter().map(key_label).collect::<Vec<_>>(), ["Sheet1!B1", "Sheet1!C1", "Sheet1!A1", "Sheet1!B1"]);
        // E1 is not on the cycle; nothing downstream of it is either (F1 waits on one)
        let e = wb.inspect_dag("Sheet1", c("E1"), 3).unwrap();
        assert!(!e.has_cycle);
        let d = wb.formula_lineage("Sheet1", c("D1"), 6, 100).unwrap();
        assert!(!d.in_cycle && d.precedents.iter().any(|n| n.label == "Sheet1!C1"));
    }

    #[test]
    fn debug_trace() {
        let wb = book(&[("A1", "4"), ("B1", "=SUM(A1, 2) * -A1"), ("C1", "=LET(x, A1, x + 1)"), ("D1", "7")]);
        let d = wb.debug_formula("Sheet1", c("B1")).unwrap();
        assert_eq!(d.value.display(), "-24");
        let ops: Vec<(&str, &str, &str)> = d.trace.iter().map(|s| (s.opcode.as_str(), s.detail.as_str(), s.stack_top.as_str())).collect();
        assert_eq!(
            ops,
            [("LoadCell", "A1", "4"), ("PushConst", "2", "2"), ("Call", "SUM/2", "6"), ("LoadCell", "A1", "4"), ("Neg", "", "-4"), ("Mul", "*", "-24")]
        );
        assert_eq!(d.trace.last().unwrap().pc, 5);
        let l = wb.debug_formula("Sheet1", c("C1")).unwrap();
        assert_eq!((l.value.display(), l.trace.len()), ("5".to_string(), 1));
        let v = wb.debug_formula("Sheet1", c("D1")).unwrap();
        assert!(v.trace.is_empty() && v.value.display() == "7");
    }
}
