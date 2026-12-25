//! Smart Outline (runs of equal values in one column folded into one summary row each) and the
//! live KPI summary of a selection or a column. Ported from the C++ `ScientificProfiler`
//! (`build_smart_outline`, `compute_kpi_summary`). Encrypted columns are never read.

use crate::decimal::Decimal128;
use crate::profile::ColumnProfile;
use crate::value::{col_name, CellCoord, StrongType};
use crate::workbook::Workbook;

/// One run of equal values in the grouping column.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OutlineGroup {
    pub start: u64,
    /// inclusive
    pub end: u64,
    pub label: String,
    pub collapsed: bool,
    /// numbers in the summarized column
    pub numeric: u64,
    /// exact sum when every number fits a Decimal128
    pub sum: Option<Decimal128>,
    pub avg: f64,
}

impl OutlineGroup {
    pub fn count(&self) -> u64 {
        self.end - self.start + 1
    }

    /// `[서울]  3건 · 합계 280 · 평균 93.33`
    pub fn summary(&self) -> String {
        let mut s = format!("[{}]  {}건", self.label, self.count());
        if self.numeric > 0 {
            if let Some(sum) = &self.sum {
                s.push_str(&format!(" · 합계 {sum}"));
            }
            s.push_str(&format!(" · 평균 {}", crate::value::format_roundtrip((self.avg * 100.0).round() / 100.0)));
        }
        s
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SmartOutline {
    pub sheet: String,
    pub group_col: u32,
    /// the numeric column summarized in the group rows
    pub value_col: Option<u32>,
    pub header_rows: u64,
    pub groups: Vec<OutlineGroup>,
}

fn is_number_type(t: StrongType) -> bool {
    matches!(t, StrongType::Decimal128 | StrongType::Double | StrongType::Int64)
}

impl SmartOutline {
    /// Groups the rows below `header_rows` by runs of equal display text in `group_col`.
    pub fn build(wb: &Workbook, sheet: &str, group_col: u32, header_rows: u64) -> Result<SmartOutline, String> {
        let sh = wb.sheet(sheet).ok_or_else(|| format!("Sheet not found: {sheet}"))?;
        if sh.is_encrypted(group_col) {
            return Err("암호화된 열로는 묶을 수 없습니다".into());
        }
        let (rows, cols) = sh.used_size();
        if rows <= header_rows {
            return Err("머리글 아래에 데이터가 없습니다".into());
        }
        let value_col = (0..cols.max(sh.columns.len() as u32)).find(|&c| {
            if c == group_col || sh.is_encrypted(c) {
                return false;
            }
            match sh.column(c).map(|s| s.ty) {
                Some(t) if is_number_type(t) => true,
                _ => sh.value(CellCoord::new(header_rows, c)).is_numeric(),
            }
        });
        let label = |r: u64| sh.value(CellCoord::new(r, group_col)).display();
        let mut groups = Vec::new();
        let mut r = header_rows;
        while r < rows {
            let text = label(r);
            let mut g = OutlineGroup {
                start: r,
                label: if text.is_empty() { "(빈 값)".into() } else { text.clone() },
                sum: Some(Decimal128::default()),
                ..Default::default()
            };
            let mut total = 0.0;
            while r < rows && label(r) == text {
                if let Some(vc) = value_col {
                    let v = sh.value(CellCoord::new(r, vc));
                    if v.is_numeric() {
                        let d = v.as_f64().unwrap_or(0.0);
                        total += d;
                        g.numeric += 1;
                        g.sum = match (g.sum, v.as_decimal().or_else(|| Decimal128::from_f64(d))) {
                            (Some(s), Some(x)) => s.checked_add(&x),
                            _ => None,
                        };
                    }
                }
                r += 1;
            }
            g.end = r - 1;
            if g.numeric > 0 {
                g.avg = total / g.numeric as f64;
            } else {
                g.sum = None;
            }
            groups.push(g);
        }
        Ok(SmartOutline { sheet: sh.name.clone(), group_col, value_col, header_rows, groups })
    }

    /// Rebuilt from the sheet as it is now; groups that still start on the same row with the
    /// same label stay folded.
    pub fn rebuilt(&self, wb: &Workbook) -> Option<SmartOutline> {
        let mut n = SmartOutline::build(wb, &self.sheet, self.group_col, self.header_rows).ok()?;
        for g in &mut n.groups {
            g.collapsed = self.groups.iter().any(|o| o.collapsed && o.start == g.start && o.label == g.label);
        }
        Some(n)
    }

    fn group_of(&self, r: u64) -> Option<usize> {
        let i = self.groups.partition_point(|g| g.end < r);
        self.groups.get(i).filter(|g| g.start <= r).map(|_| i)
    }

    /// Rows a folded group hides (all but its first, which shows the summary).
    pub fn hides(&self, r: u64) -> bool {
        self.group_of(r).is_some_and(|i| self.groups[i].collapsed && r > self.groups[i].start)
    }

    /// The group whose first row is `r`.
    pub fn group_at(&self, r: u64) -> Option<&OutlineGroup> {
        self.group_of(r).map(|i| &self.groups[i]).filter(|g| g.start == r)
    }

    /// Folds or unfolds the group starting at `r`; false when no group starts there.
    pub fn toggle(&mut self, r: u64) -> bool {
        match self.group_of(r) {
            Some(i) if self.groups[i].start == r => {
                self.groups[i].collapsed = !self.groups[i].collapsed;
                true
            }
            _ => false,
        }
    }

    pub fn set_all(&mut self, collapsed: bool) {
        self.groups.iter_mut().for_each(|g| g.collapsed = collapsed);
    }
}

/// Live KPI bar numbers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Kpi {
    /// `열 B · 매출` or `B2:C9`
    pub scope: String,
    pub rows: u64,
    pub numeric: u64,
    pub missing: u64,
    pub outliers: u64,
    pub sum: Option<String>,
    pub median: Option<f64>,
    pub unit: String,
    /// the scope touches an encrypted column: only the row count is shown
    pub redacted: bool,
}

/// KPI of the selection `r0..=r1, c0..=c1`; a single cell means its whole column. `hidden`
/// tells which rows a filter or an outline hides (they are left out).
pub fn kpi(
    wb: &Workbook,
    sheet: &str,
    (r0, c0, r1, c1): (u64, u32, u64, u32),
    (rows, cols): (u64, u32),
    hidden: &dyn Fn(u64) -> bool,
    profile: &dyn Fn(u32) -> ColumnProfile,
) -> Kpi {
    let Some(sh) = wb.sheet(sheet) else { return Kpi::default() };
    let single = r0 == r1 && c0 == c1;
    let mut k = Kpi::default();
    if single {
        let name = sh.column(c0).map(|s| s.name.clone()).filter(|n| !n.is_empty() && *n != col_name(c0));
        k.scope = match name {
            Some(n) => format!("열 {} · {n}", col_name(c0)),
            None => format!("열 {}", col_name(c0)),
        };
        k.unit = sh.column(c0).and_then(|s| s.unit.as_ref()).map(|u| u.to_string()).unwrap_or_default();
    } else {
        k.scope = format!("{}:{}", CellCoord::new(r0, c0).to_a1(), CellCoord::new(r1, c1).to_a1());
    }
    let (r0, r1) = if single { (0, rows.saturating_sub(1)) } else { (r0, r1.min(rows.saturating_sub(1))) };
    let c1 = c1.min(cols.saturating_sub(1).max(c0));
    if rows == 0 || r1 < r0 {
        return k;
    }
    if (c0..=c1).any(|c| sh.is_encrypted(c)) {
        k.redacted = true;
        k.rows = (r0..=r1).filter(|r| !hidden(*r)).count() as u64;
        return k;
    }
    let profiles: Vec<_> = (c0..=c1).map(profile).collect();
    let mut nums = Vec::new();
    let mut sum = Some(Decimal128::default());
    let mut cells = 0u64;
    for r in (r0..=r1).filter(|r| !hidden(*r)) {
        k.rows += 1;
        for (i, c) in (c0..=c1).enumerate() {
            cells += 1;
            let v = sh.value(CellCoord::new(r, c));
            if v.is_numeric() {
                let d = v.as_f64().unwrap_or(0.0);
                nums.push(d);
                sum = match (sum, v.as_decimal().or_else(|| Decimal128::from_f64(d))) {
                    (Some(s), Some(x)) => s.checked_add(&x),
                    _ => None,
                };
                if profiles[i].is_outlier(d) {
                    k.outliers += 1;
                }
            } else if v.is_empty() {
                k.missing += 1;
            }
        }
        if cells > 5_000_000 {
            break;
        }
    }
    k.numeric = nums.len() as u64;
    if !nums.is_empty() {
        let total: f64 = nums.iter().sum();
        k.sum = Some(sum.map_or_else(|| crate::value::format_roundtrip(total), |s| s.to_string()));
        nums.sort_by(f64::total_cmp);
        let n = nums.len();
        k.median = Some(if n % 2 == 1 { nums[n / 2] } else { (nums[n / 2 - 1] + nums[n / 2]) / 2.0 });
    }
    k
}

#[cfg(test)]
mod tests {
    use super::*;

    fn book() -> Workbook {
        let mut wb = Workbook::new();
        let rows = [["지역", "매출"], ["서울", "10"], ["서울", "20"], ["부산", "5"], ["", "1"], ["", "2"], ["대구", "x"]];
        for (r, row) in rows.iter().enumerate() {
            for (c, v) in row.iter().enumerate() {
                if !v.is_empty() {
                    wb.set("Sheet1", CellCoord::new(r as u64, c as u32), v).unwrap();
                }
            }
        }
        wb.recalc();
        wb
    }

    #[test]
    fn outline_groups_runs_and_folds() {
        let wb = book();
        let mut o = SmartOutline::build(&wb, "Sheet1", 0, 1).unwrap();
        assert_eq!(o.value_col, Some(1));
        let labels: Vec<_> = o.groups.iter().map(|g| (g.label.as_str(), g.start, g.end)).collect();
        assert_eq!(labels, [("서울", 1, 2), ("부산", 3, 3), ("(빈 값)", 4, 5), ("대구", 6, 6)]);
        assert_eq!(o.groups[0].summary(), "[서울]  2건 · 합계 30 · 평균 15");
        assert_eq!(o.groups[3].summary(), "[대구]  1건");
        assert!(!o.hides(2));
        assert!(o.toggle(1));
        assert!(o.hides(2) && !o.hides(1) && !o.hides(3));
        assert!(!o.toggle(2), "only a group's first row toggles it");
        let again = o.rebuilt(&wb).unwrap();
        assert!(again.groups[0].collapsed && !again.groups[1].collapsed);
        o.set_all(true);
        assert!(o.hides(5) && !o.hides(4));
        assert_eq!(o.group_at(4).map(|g| g.count()), Some(2));
        assert!(SmartOutline::build(&wb, "Sheet1", 0, 9).is_err());
    }

    #[test]
    fn kpi_of_column_and_range() {
        let wb = book();
        let size = wb.sheet("Sheet1").unwrap().used_size();
        let profile = |c| crate::profile::profile_column(wb.sheet("Sheet1").unwrap(), c);
        let k = kpi(&wb, "Sheet1", (3, 1, 3, 1), size, &|_| false, &profile);
        assert_eq!(k.scope, "열 B");
        assert_eq!((k.rows, k.numeric, k.missing), (7, 5, 0));
        assert_eq!(k.sum.as_deref(), Some("38"));
        assert_eq!(k.median, Some(5.0));
        let k = kpi(&wb, "Sheet1", (1, 0, 3, 1), size, &|r| r == 2, &profile);
        assert_eq!(k.scope, "A2:B4");
        assert_eq!((k.rows, k.numeric, k.sum.as_deref()), (2, 2, Some("15")));
    }
}
