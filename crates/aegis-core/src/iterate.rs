//! Iterative calculation: formulas that depend on their own result (interest on an average balance,
//! the friction factor of Colebrook) are calculated again and again until they settle, as with
//! Excel's "enable iterative calculation". Without that setting they show `#CYCLE!`.
//!
//! The setting lives in the workbook's `extras`, which every version of the program keeps.

use crate::json::Json;
use crate::value::{ErrorCode, Value};
use crate::workbook::{Area, Node, Workbook, LOCKED_TEXT};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

const KEY: &str = "iterative_calculation";
pub const MAX_COUNT: u32 = 32_767;

/// Excel's settings of the same names.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Iteration {
    pub on: bool,
    /// how often a circle is calculated at most
    pub count: u32,
    /// a circle is done when no result changes by as much as this
    pub delta: f64,
}

impl Default for Iteration {
    fn default() -> Iteration {
        Iteration { on: false, count: 100, delta: 0.001 }
    }
}

impl Iteration {
    /// `100, 0.001`: the count and the change; one alone keeps the other of `old`. Nothing turns it off.
    pub fn parse(text: &str, old: Iteration) -> Result<Iteration, String> {
        let mut it = Iteration { on: true, ..old };
        let mut parts = text.split([',', ';']).map(str::trim);
        let count = parts.next().unwrap_or("");
        let delta = parts.next().unwrap_or("");
        if parts.next().is_some() {
            return Err(format!("'{text}': 최대 횟수와 변화 한도 두 값만 적어 주세요"));
        }
        if count.is_empty() && delta.is_empty() {
            return Ok(Iteration { on: false, ..old });
        }
        if !count.is_empty() {
            it.count = count.parse().ok().filter(|n| (1..=MAX_COUNT).contains(n)).ok_or_else(|| format!("'{count}': 횟수는 1~{MAX_COUNT}의 정수입니다"))?;
        }
        if !delta.is_empty() {
            it.delta = delta.parse().ok().filter(|d: &f64| *d >= 0.0 && d.is_finite()).ok_or_else(|| format!("'{delta}': 변화 한도는 0 이상의 숫자입니다"))?;
        }
        Ok(it)
    }
}

/// Formulas that wait on a circle: one of them, or all that depend on each other.
pub(crate) struct Group {
    pub nodes: Vec<Node>,
    pub circular: bool,
}

impl Workbook {
    pub fn iteration(&self) -> Iteration {
        let usual = Iteration::default();
        let Some(o) = self.extras.iter().find(|(k, _)| k == KEY).and_then(|(_, v)| Json::parse(v).ok()) else { return usual };
        Iteration {
            on: o.get("on").and_then(Json::as_bool).unwrap_or(false),
            count: o.get("count").and_then(Json::as_i64).map_or(usual.count, |n| n.clamp(1, i64::from(MAX_COUNT)) as u32),
            delta: o.get("delta").and_then(Json::as_f64).filter(|d| *d >= 0.0 && d.is_finite()).unwrap_or(usual.delta),
        }
    }

    /// Changes the setting; `recalc` applies it.
    pub fn set_iteration(&mut self, it: Iteration) {
        self.extras.retain(|(k, _)| k != KEY);
        if it != Iteration::default() {
            let mut o = Json::obj();
            o.set("on", Json::Bool(it.on));
            o.set("count", Json::Int(i64::from(it.count.clamp(1, MAX_COUNT))));
            o.set("delta", Json::Num(if it.delta.is_finite() { it.delta.max(0.0) } else { 0.001 }));
            self.extras.push((KEY.into(), o.dump()));
        }
        self.dirty = true;
    }

    /// Lets the next recalculation go through the circles again although nothing they read has
    /// changed (F9): `=A1+1` counts on.
    pub fn restart_iterations(&mut self) {
        self.settled.clear();
        for s in &mut self.sheets {
            s.cells.values_mut().filter(|c| c.missing_functions.is_empty()).for_each(|c| c.cached_preserved = false);
        }
    }

    /// What a circle reads from outside and its formulas, to 12 digits: a file of another program
    /// may differ in the last ones.
    pub(crate) fn circle_inputs(&self, nodes: &[Node]) -> u64 {
        let inside: HashSet<Node> = nodes.iter().copied().collect();
        let mut seen: HashSet<Area> = HashSet::new();
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for &(si, at) in nodes {
            self.sheets[si].cells.get(&at).map(|c| c.input.as_str()).hash(&mut h);
            for area in self.formula_inputs(si, at) {
                if !seen.insert(area) {
                    continue;
                }
                let (rs, r0, c0, r1, c1) = area;
                self.sheets[rs].for_values_in(r0, c0, r1, c1, &mut |p, v| {
                    if !inside.contains(&(rs, p)) {
                        (rs, p.row, p.col).hash(&mut h);
                        match v {
                            Value::Int(..) | Value::Double(..) | Value::Decimal(..) => format!("{:.11e}", v.as_f64().unwrap_or(0.0)).hash(&mut h),
                            v => v.storage_string().hash(&mut h),
                        }
                    }
                });
            }
        }
        h.finish()
    }

    /// Notes the circles of a file whose saved results still belong to what they read, before
    /// anything is calculated.
    pub(crate) fn note_saved_circles(&mut self, groups: &[Group]) {
        for g in groups.iter().filter(|g| g.circular) {
            let saved = g.nodes.iter().all(|&(si, at)| self.sheets[si].cells.get(&at).is_some_and(|c| c.cached_preserved));
            if saved && !self.settled.contains_key(&g.nodes[0]) {
                let inputs = self.circle_inputs(&g.nodes);
                self.settled.insert(g.nodes[0], inputs);
            }
        }
    }

    /// Calculates a circle until it settles; nothing happens when it has with the same inputs.
    pub(crate) fn iterate(&mut self, g: &Group, it: Iteration, calculate: &mut dyn FnMut(&mut Workbook, Node)) {
        let first = g.nodes[0];
        let inputs = self.circle_inputs(&g.nodes);
        if self.settled.get(&first) == Some(&inputs) {
            return;
        }
        // an error would go round for ever
        for &(si, at) in &g.nodes {
            if let Some(c) = self.sheets[si].cells.get_mut(&at) {
                if matches!(&c.value, Value::Error(_)) || matches!(&c.value, Value::Text(t) if &**t == LOCKED_TEXT) {
                    c.value = Value::Empty;
                }
            }
        }
        for _ in 0..it.count {
            let mut settled = true;
            for &(si, at) in &g.nodes {
                let shown = |wb: &Workbook| wb.sheets[si].cells.get(&at).map(|c| c.value.clone()).unwrap_or_default();
                let before = shown(self);
                calculate(self, (si, at));
                let after = shown(self);
                settled &= match (before.as_f64(), after.as_f64()) {
                    (Some(a), Some(b)) => a == b || (a - b).abs() < it.delta,
                    _ => before == after,
                };
            }
            if settled {
                break;
            }
        }
        // computed references may read other cells next time
        if g.nodes.iter().all(|n| self.dynamic_refs.get(n).is_none_or(Vec::is_empty)) {
            self.settled.insert(first, inputs);
        }
    }
}

/// The groups of the nodes left over by a topological sort (`waiting`), each after those it reads.
/// `succ` holds who reads whom; indexes from `nodes` on are areas shared by several readers.
pub(crate) fn groups(nodes: &[Node], succ: &[Vec<usize>], waiting: &dyn Fn(usize) -> bool) -> Vec<Group> {
    const NEW: usize = usize::MAX;
    let n = succ.len();
    let (mut found, mut low, mut on_stack) = (vec![NEW; n], vec![0usize; n], vec![false; n]);
    let (mut stack, mut count) = (Vec::new(), 0);
    // members of each strongly connected part, the readers before what they read
    let mut parts: Vec<Vec<usize>> = Vec::new();
    for root in (0..n).filter(|&i| waiting(i)) {
        if found[root] != NEW {
            continue;
        }
        let mut path = vec![(root, 0usize)];
        while let Some(&mut (i, ref mut next)) = path.last_mut() {
            if *next == 0 {
                (found[i], low[i]) = (count, count);
                count += 1;
                stack.push(i);
                on_stack[i] = true;
            }
            match succ[i].get(*next) {
                Some(&k) => {
                    *next += 1;
                    if !waiting(k) {
                    } else if found[k] == NEW {
                        path.push((k, 0));
                    } else if on_stack[k] {
                        low[i] = low[i].min(found[k]);
                    }
                    // the first visit is over even when it had nothing to follow
                    continue;
                }
                None => {
                    path.pop();
                    if let Some(&(up, _)) = path.last() {
                        low[up] = low[up].min(low[i]);
                    }
                    if low[i] == found[i] {
                        let from = stack.iter().rposition(|&k| k == i).unwrap_or(0);
                        let part = stack.split_off(from);
                        part.iter().for_each(|&k| on_stack[k] = false);
                        parts.push(part);
                    }
                }
            }
        }
    }
    parts
        .into_iter()
        .rev()
        .filter_map(|part| {
            let circular = part.len() > 1 || succ[part[0]].contains(&part[0]);
            let list = if circular { along(&part, succ) } else { part };
            let nodes: Vec<Node> = list.into_iter().filter_map(|i| nodes.get(i).copied()).collect();
            (!nodes.is_empty()).then_some(Group { nodes, circular })
        })
        .collect()
}

/// The members of a circle, each after what it reads as far as that is possible, from the first
/// cell of the sheet on.
fn along(part: &[usize], succ: &[Vec<usize>]) -> Vec<usize> {
    let inside: HashMap<usize, usize> = part.iter().enumerate().map(|(k, &i)| (i, k)).collect();
    let mut seen = vec![false; part.len()];
    let mut out = Vec::with_capacity(part.len());
    let mut path = vec![(part.iter().copied().min().unwrap_or(0), 0usize)];
    seen[inside[&path[0].0]] = true;
    while let Some(&mut (i, ref mut next)) = path.last_mut() {
        match succ[i].get(*next) {
            Some(k) => {
                *next += 1;
                if let Some(&p) = inside.get(k).filter(|p| !seen[**p]) {
                    seen[p] = true;
                    path.push((*k, 0));
                }
            }
            None => {
                out.push(i);
                path.pop();
            }
        }
    }
    out.reverse();
    out
}

/// Whether a value is the mark of a circle that is not calculated.
pub fn is_cycle(v: &Value) -> bool {
    v.error() == Some(ErrorCode::Cycle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::CellCoord;

    fn set(wb: &mut Workbook, cells: &[(&str, &str)]) {
        for (a, v) in cells {
            wb.set_a1("Sheet1", a, v).unwrap();
        }
        wb.recalc();
    }

    fn value(wb: &Workbook, a: &str) -> f64 {
        wb.value_a1("Sheet1", a).as_f64().unwrap_or(f64::NAN)
    }

    /// Interest on the average balance, with a cell before and one after the circle.
    fn loan() -> Workbook {
        let mut wb = Workbook::new();
        let cells = [("A1", "1000"), ("A2", "=A1*1"), ("B1", "=(A2+B3)/2*0.1"), ("B2", "=100-B1"), ("B3", "=A2-B2"), ("C1", "=B1*2"), ("C2", "=C1+1")];
        set(&mut wb, &cells);
        wb
    }

    #[test]
    fn circles_settle_and_follow_their_inputs() {
        let mut wb = loan();
        assert!(["B1", "B2", "B3", "C1", "C2"].iter().all(|a| is_cycle(&wb.value_a1("Sheet1", a))));
        wb.set_iteration(Iteration { on: true, count: 100, delta: 1e-9 });
        wb.recalc();
        // B1 = (A + A - 100 + B1) / 20
        let interest = |a: f64| (2.0 * a - 100.0) / 19.0;
        assert!((value(&wb, "B1") - interest(1000.0)).abs() < 1e-8);
        assert!((value(&wb, "C2") - 2.0 * interest(1000.0) - 1.0).abs() < 1e-8);
        set(&mut wb, &[("A1", "2000")]);
        assert!((value(&wb, "B1") - interest(2000.0)).abs() < 1e-8);
        // an error leaves with its cause
        set(&mut wb, &[("A1", "=1/0")]);
        assert_eq!(wb.value_a1("Sheet1", "B1").error(), Some(ErrorCode::DivZero));
        set(&mut wb, &[("A1", "3000")]);
        assert!((value(&wb, "B1") - interest(3000.0)).abs() < 1e-8);
        wb.set_iteration(Iteration::default());
        wb.recalc();
        assert!(is_cycle(&wb.value_a1("Sheet1", "B1")));
    }

    #[test]
    fn a_counter_moves_only_when_asked() {
        let mut wb = Workbook::new();
        wb.set_iteration(Iteration { on: true, count: 1, delta: 0.001 });
        set(&mut wb, &[("A1", "=A1+B1"), ("B1", "5"), ("C1", "=A1*10")]);
        assert_eq!((value(&wb, "A1"), value(&wb, "C1")), (5.0, 50.0));
        set(&mut wb, &[("D1", "7")]);
        assert_eq!(value(&wb, "A1"), 5.0);
        set(&mut wb, &[("B1", "2")]);
        assert_eq!(value(&wb, "A1"), 7.0);
        wb.restart_iterations();
        wb.recalc();
        assert_eq!((value(&wb, "A1"), value(&wb, "C1")), (9.0, 90.0));
    }

    #[test]
    fn saved_results_of_a_file_stay_until_an_input_changes() {
        let mut wb = Workbook::new();
        wb.set_iteration(Iteration { on: true, count: 50, delta: 1e-10 });
        let at = |a: &str| CellCoord::from_a1(a).unwrap();
        let sh = wb.sheet_mut("Sheet1").unwrap();
        sh.put_value(at("A1"), "4".into(), Value::int(4));
        // not the exact root, which shows that it was kept
        sh.put_formula_cached(at("B1"), "=(B1+A1/B1)/2", Value::num(2.5));
        wb.recalc();
        assert_eq!(value(&wb, "B1"), 2.5);
        set(&mut wb, &[("A1", "9")]);
        assert!((value(&wb, "B1") - 3.0).abs() < 1e-9);
    }

    #[test]
    fn long_circles_need_few_rounds() {
        // written from the bottom up: each cell reads the one below it
        let mut wb = Workbook::new();
        wb.set_iteration(Iteration { on: true, count: 60, delta: 1e-9 });
        let mut cells: Vec<(String, String)> = (1..200).map(|r| (format!("A{r}"), format!("=A{}+1", r + 1))).collect();
        cells.push(("A200".into(), "=A1*0.5".into()));
        cells.push(("B1".into(), "=SUM(A1:A200)*0+A1".into()));
        for (a, f) in &cells {
            wb.set_a1("Sheet1", a, f).unwrap();
        }
        wb.recalc();
        assert!((value(&wb, "A1") - 398.0).abs() < 1e-6, "{}", value(&wb, "A1"));
        assert_eq!(value(&wb, "B1"), value(&wb, "A1"));
    }
}
