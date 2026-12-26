//! What-if data tables: `DATATABLE` calculates formulas once for every value of a row and a column
//! put into input cells. It is Excel's `{=TABLE(B1,B2)}`, written so that it says what it reads.

use crate::formula::eval::{Evaluator, Rect, R};
use crate::formula::parser::Expr;
use crate::value::{Array, CellCoord, ErrorCode, Value};
use crate::workbook::{Area, FormulaMap, Node, Workbook};
use std::collections::HashMap;

/// Results of one table; more would take minutes.
const MAX_RESULTS: u64 = 200_000;

/// The areas of a data table: the formulas, and values with the cell they are put into.
pub struct DataTable {
    pub formulas: Rect,
    pub row: Option<(Rect, Rect)>,
    pub column: Option<(Rect, Rect)>,
}

/// `DATATABLE(formulas, row_values, row_input, [column_values], [column_input])`
pub(crate) fn call(ev: &mut Evaluator, a: &[Expr]) -> R {
    let mut area = |i: usize| match a.get(i) {
        None | Some(Expr::Missing) => Ok(None),
        Some(e) => ev.as_ref(e).ok_or(ErrorCode::Value)?.map(Some),
    };
    let formulas = area(0)?.ok_or(ErrorCode::Value)?;
    let mut pair = |i: usize, across: bool| match (area(i)?, area(i + 1)?) {
        (None, None) => Ok(None),
        (Some(v), Some(c)) if c.rows() == 1 && c.cols() == 1 && if across { v.rows() == 1 } else { v.cols() == 1 } => Ok(Some((v, c))),
        _ => Err(ErrorCode::Value),
    };
    let t = DataTable { formulas, row: pair(1, true)?, column: pair(3, false)? };
    let fits = match (&t.row, &t.column) {
        (Some(_), Some(_)) => t.formulas.rows() == 1 && t.formulas.cols() == 1,
        // the formulas stand beside the row of values, or above the column of them
        (Some(_), None) => t.formulas.cols() == 1,
        (None, Some(_)) => t.formulas.rows() == 1,
        (None, None) => false,
    };
    if !fits {
        return Err(ErrorCode::Value);
    }
    ev.host.data_table(&t)
}

/// A formula, or an area that several of them read.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Step {
    Cell(Node),
    Area(Area),
}

fn holds((s, r0, c0, r1, c1): Area, (si, at): Node) -> bool {
    s == si && (r0..=r1).contains(&at.row) && (c0..=c1).contains(&at.col)
}

impl Workbook {
    pub(crate) fn run_data_table(&self, t: &DataTable) -> R {
        let place = |r: &Rect| Ok::<Node, ErrorCode>((self.sheet_index(&r.sheet).ok_or(ErrorCode::Ref)?, CellCoord::new(r.r0, r.c0)));
        let count = |v: &Option<(Rect, Rect)>| v.as_ref().map_or(1, |(v, _)| v.rows() * u64::from(v.cols()));
        let across = |v: &(Rect, Rect)| (v.0.rows() == 1, v.0.clone());
        if count(&t.row) * count(&t.column) * t.formulas.rows() * u64::from(t.formulas.cols()) > MAX_RESULTS || self.nested > 1 {
            return Err(ErrorCode::Num);
        }
        let fs = self.sheet_index(&t.formulas.sheet).ok_or(ErrorCode::Ref)?;
        let formulas: Vec<Node> =
            (t.formulas.r0..=t.formulas.r1).flat_map(|r| (t.formulas.c0..=t.formulas.c1).map(move |c| (fs, CellCoord::new(r, c)))).collect();
        let inputs: Vec<Node> = [&t.row, &t.column].into_iter().flatten().map(|(_, c)| place(c)).collect::<Result<_, _>>()?;
        let steps = self.between(&formulas, &inputs);
        let round = steps.iter().any(|n| self.settled.contains_key(n));
        let it = self.iteration();
        // the values as they are now, before anything is put into the input cells
        let values = |v: &Option<(Rect, Rect)>| -> Vec<Value> {
            let Some((down, r)) = v.as_ref().map(across).map(|(row, r)| (!row, r)) else { return vec![Value::Empty] };
            let n = if down { r.rows() } else { u64::from(r.cols()) };
            let at = |i: u64| if down { CellCoord::new(r.r0 + i, r.c0) } else { CellCoord::new(r.r0, r.c0 + i as u32) };
            (0..n).map(|i| self.sheet(&r.sheet).map(|s| s.value(at(i))).unwrap_or_default()).collect()
        };
        let (across, down) = (values(&t.row), values(&t.column));
        let mut wb = self.scratch_copy();
        wb.nested = self.nested + 1;
        let mut results: Vec<Vec<Value>> = Vec::with_capacity(across.len() * down.len());
        for y in &down {
            for x in &across {
                let mut given = [t.row.as_ref().map(|_| x), t.column.as_ref().map(|_| y)].into_iter().flatten();
                for (&(si, at), v) in inputs.iter().zip(&mut given) {
                    wb.sheets[si].put_value(at, v.storage_string(), v.clone());
                }
                for _ in 0..if round { it.count } else { 1 } {
                    let mut settled = true;
                    for &(si, at) in &steps {
                        let before = wb.sheets[si].value(at);
                        wb.calculate((si, at));
                        let after = wb.sheets[si].value(at);
                        settled &= match (before.as_f64(), after.as_f64()) {
                            (Some(a), Some(b)) => (a - b).abs() < it.delta,
                            _ => before == after,
                        };
                    }
                    if settled {
                        break;
                    }
                }
                results.push(formulas.iter().map(|&(si, at)| wb.sheets[si].value(at)).collect());
            }
        }
        // one value each for two inputs; for one, a line of formulas and one of values
        let (rows, cols) = match (&t.row, &t.column) {
            (Some(_), None) => (formulas.len(), across.len()),
            (None, _) => (down.len(), formulas.len()),
            _ => (down.len(), across.len()),
        };
        let at = |r: usize, c: usize| match (&t.row, &t.column) {
            (Some(_), None) => results[c][r].clone(),
            (None, _) => results[r][c].clone(),
            _ => results[r * across.len() + c][0].clone(),
        };
        let data = (0..rows).flat_map(|r| (0..cols).map(move |c| (r, c))).map(|(r, c)| at(r, c)).collect();
        Ok(Value::array(Array::new(rows, cols, data)))
    }

    /// The formulas on the way from the input cells to the formulas of the table, in the order they
    /// are calculated in.
    fn between(&self, formulas: &[Node], inputs: &[Node]) -> Vec<Node> {
        let all: Vec<Node> =
            self.sheets.iter().enumerate().flat_map(|(si, s)| s.cells.iter().filter(|(_, c)| c.formula.is_some()).map(move |(at, _)| (si, *at))).collect();
        let map = FormulaMap::new(&self.sheets, &all);
        let is_formula = |(si, at): Node| self.sheets[si].cells.get(&at).is_some_and(|c| c.formula.is_some());
        let reads = |s: Step| -> Vec<Step> {
            match s {
                // a value stands in the input cell
                Step::Cell(n) if inputs.contains(&n) => Vec::new(),
                Step::Cell((si, at)) => self.formula_inputs(si, at).into_iter().map(Step::Area).collect(),
                Step::Area(a) => {
                    let mut out = Vec::new();
                    map.read_by(a, &mut |n| out.push(Step::Cell(n)));
                    out
                }
            }
        };
        // whether what the step reads has an input in it, once all of that is known
        let mut touched: HashMap<Step, bool> = HashMap::new();
        let mut order: Vec<(Step, Vec<Step>)> = Vec::new();
        let mut path: Vec<(Step, Vec<Step>, usize)> = Vec::new();
        for &f in formulas.iter().filter(|f| is_formula(**f)) {
            if touched.insert(Step::Cell(f), false).is_none() {
                path.push((Step::Cell(f), reads(Step::Cell(f)), 0));
            }
            while let Some((s, list, next)) = path.last_mut() {
                match list.get(*next).copied() {
                    Some(k) => {
                        *next += 1;
                        if let std::collections::hash_map::Entry::Vacant(e) = touched.entry(k) {
                            e.insert(false);
                            path.push((k, reads(k), 0));
                        }
                    }
                    None => {
                        let s = *s;
                        let list = path.pop().map(|p| p.1).unwrap_or_default();
                        order.push((s, list));
                    }
                }
            }
        }
        // a circle needs another round
        loop {
            let mut grew = false;
            for (s, list) in &order {
                let hit = |a: &Area| inputs.iter().any(|n| holds(*a, *n));
                if !touched[s] && (matches!(s, Step::Area(a) if hit(a)) || list.iter().any(|k| touched[k])) {
                    touched.insert(*s, true);
                    grew = true;
                }
            }
            if !grew {
                break;
            }
        }
        let on_the_way = |s: &Step| match s {
            Step::Cell(n) if touched[s] && !inputs.contains(n) => Some(*n),
            _ => None,
        };
        order.iter().filter_map(|(s, _)| on_the_way(s)).collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::value::ErrorCode;
    use crate::Workbook;

    fn book(cells: &[(&str, &str)]) -> Workbook {
        let mut wb = Workbook::new();
        for (a, v) in cells {
            wb.set_a1("Sheet1", a, v).unwrap();
        }
        wb.recalc();
        wb
    }

    fn row(wb: &Workbook, cells: &[&str]) -> Vec<f64> {
        cells.iter().map(|a| wb.value_a1("Sheet1", a).as_f64().unwrap_or(f64::NAN)).collect()
    }

    #[test]
    fn two_inputs() {
        // A1 * B1 + 1 through two cells and a sum, for 1, 2, 3 across and 10, 20 down
        let mut wb = book(&[
            ("A1", "5"),
            ("B1", "7"),
            ("A2", "=A1*B1"),
            ("A3", "1"),
            ("D4", "=SUM(A2:A3)"),
            ("E4", "1"),
            ("F4", "2"),
            ("G4", "=F4+1"),
            ("D5", "10"),
            ("D6", "20"),
            ("E5", "=DATATABLE(D4,E4:G4,A1,D5:D6,B1)"),
            ("H1", "=SUM(E5:G6)"),
        ]);
        assert_eq!(row(&wb, &["E5", "F5", "G5", "E6", "F6", "G6"]), [11.0, 21.0, 31.0, 21.0, 41.0, 61.0]);
        assert_eq!(row(&wb, &["D4", "A1", "H1"]), [36.0, 5.0, 186.0]);
        wb.set_a1("Sheet1", "A3", "0").unwrap();
        wb.recalc();
        assert_eq!(row(&wb, &["E5", "G6"]), [10.0, 60.0]);
    }

    #[test]
    fn one_input() {
        let wb = book(&[
            ("A1", "5"),
            ("B2", "=A1^2"),
            ("C2", "=A1+1"),
            ("A3", "1"),
            ("A4", "2"),
            ("B3", "=DATATABLE(B2:C2,,,A3:A4,A1)"),
            ("F1", "3"),
            ("G1", "4"),
            ("E2", "=A1*10"),
            ("F2", "=DATATABLE(E2,F1:G1,A1)"),
            ("A9", "=DATATABLE(B2:C2,F1:G1,A1)"),
            ("A8", "=DATATABLE(B2)"),
        ]);
        assert_eq!(row(&wb, &["B3", "C3", "B4", "C4"]), [1.0, 2.0, 4.0, 3.0]);
        assert_eq!(row(&wb, &["F2", "G2"]), [30.0, 40.0]);
        for a in ["A8", "A9"] {
            assert_eq!(wb.value_a1("Sheet1", a).error(), Some(ErrorCode::Value));
        }
    }

    #[test]
    fn over_a_circle() {
        let mut wb = book(&[("A1", "4"), ("B1", "=(B1+A1/IF(B1=0,1,B1))/2"), ("C3", "=B1*1"), ("B4", "9"), ("B5", "16"), ("C4", "=DATATABLE(C3,,,B4:B5,A1)")]);
        wb.set_iteration(crate::iterate::Iteration { on: true, count: 100, delta: 1e-9 });
        wb.recalc();
        let got = row(&wb, &["C3", "C4", "C5"]);
        assert!(got.iter().zip([2.0, 3.0, 4.0]).all(|(a, b)| (a - b).abs() < 1e-7), "{got:?}");
    }
}
