//! The right-hand inspector panel (formula graph and trace, cell history, AI drafts, SQL, audit
//! log), the live KPI bar, the PII banner after an import, the statistics profile header with
//! outlier highlights, the Smart Outline buttons and summary rows, and the Formula X-Ray
//! arrows with bottleneck cells. Ported from the 1.x app's screen.

use super::extra;
use super::gfx::{Font, Gfx, TextSpec};
use super::{post_command, App, Drag, Lay, COL_HDR_H, STATUS_H};
use aegis_core::history::{key_label, CellKey};
use aegis_core::lineage::FormulaLineage;
use aegis_core::outline::Kpi;
use aegis_core::profile::{ColumnProfile, Records};
use aegis_core::sql::SqlResult;
use aegis_core::CellCoord;
use std::cell::{Ref, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};

pub const KPI_H: f32 = 32.0;
pub const BANNER_H: f32 = 34.0;
pub const PROFILE_HDR_H: f32 = 64.0;
const PANEL_TAB_H: f32 = 36.0;
const LINE_H: f32 = 19.0;
const BLUE: u32 = 0x2563EB;
const GREEN: u32 = 0x16A34A;
const AMBER: u32 = 0xD97706;
const PURPLE: u32 = 0x7C3AED;

pub const ID_INSPECTOR: usize = 840;
pub const ID_PROFILE_MODE: usize = 841;
pub const ID_KPI_BAR: usize = 842;
pub const ID_XRAY_ARROWS: usize = 843;
pub const ID_OUTLINE_BY: usize = 844;
pub const ID_OUTLINE_COLLAPSE: usize = 845;
pub const ID_OUTLINE_EXPAND: usize = 846;
pub const ID_OUTLINE_OFF: usize = 847;
pub const ID_INSP_SQL_RUN: usize = 853;
pub const ID_INSP_SQL_SHEET: usize = 854;
pub const ID_INSP_ROLLBACK: usize = 855;
pub const ID_INSP_APPROVE: usize = 856;
pub const ID_INSP_APPROVE_ALL: usize = 857;
pub const ID_INSP_REJECT: usize = 858;
pub const ID_PII_ENCRYPT: usize = 859;
pub const ID_PII_DISMISS: usize = 860;
pub const ID_INSP_GOTO: usize = 861;
pub const ID_INSP_UNFOCUS: usize = 862;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Tab {
    #[default]
    Dag,
    History,
    Drafts,
    Sql,
    Audit,
}

const TABS: [(Tab, &str); 5] = [(Tab::Dag, "수식 그래프"), (Tab::History, "변경 기록"), (Tab::Drafts, "AI 제안"), (Tab::Sql, "SQL"), (Tab::Audit, "감사 로그")];

/// Something clickable drawn on the last paint.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hit {
    Tab(Tab),
    Cmd(usize),
    Divider,
    Outline(u64),
    HistRow(usize),
    DraftRow(usize),
    Suggest(usize),
    OptionTag,
    /// a precedent or dependent in the formula graph (index into the drawn nodes)
    DagNode(usize),
    /// a tab of the ribbon
    Ribbon(super::ribbon::Tab),
    /// a part of the open list
    Pop(super::pop::Part),
    /// the surface of something that covers the sheet
    Shield,
    /// the name box and the formula bar
    Name,
    Bar,
    SheetTab(usize),
    /// the filter button in a column header
    Filter(u32),
    Scroll {
        vertical: bool,
    },
}

/// The precedent or dependent picked in the formula graph: highlighted on the sheet and
/// previewed in the panel while the active cell stays `from`.
#[derive(Clone, Debug, PartialEq)]
pub struct Focus {
    pub key: CellKey,
    pub from: CellKey,
    pub upstream: bool,
}

/// A column the PII scan flagged after an import.
#[derive(Clone, Debug, PartialEq)]
pub struct PiiCol {
    pub sheet: String,
    pub col: u32,
    pub name: String,
    pub kind: String,
}

type XrayCache = ((u64, String, CellCoord), FormulaLineage, Vec<(CellKey, f64)>);
/// What the formula tab shows about a cell.
struct DagData {
    /// revisions of the view and of the workbook, sheet and cell
    key: (u64, u64, usize, CellCoord),
    /// the cells it reads and the ones that read it
    up: Vec<CellKey>,
    down: Vec<CellKey>,
    has_cycle: bool,
    dbg: aegis_core::lineage::FormulaDebug,
}

type KpiCache = ((u64, String, (u64, u32, u64, u32)), Kpi);

#[derive(Default)]
pub struct Ui {
    pub inspector: bool,
    pub tab: Tab,
    /// share of the window the grid keeps while the inspector is open
    pub ratio: f32,
    pub scroll: std::cell::Cell<f32>,
    pub scroll_max: std::cell::Cell<f32>,
    pub profile: bool,
    pub kpi: bool,
    pub xray: bool,
    pub pii: Option<Vec<PiiCol>>,
    pub hist_sel: usize,
    pub draft_sel: usize,
    pub sql: Option<(String, Result<SqlResult, String>)>,
    pub hits: RefCell<Vec<([f32; 4], Hit)>>,
    pub focus: Option<Focus>,
    /// the graph nodes of the last paint: cell and whether it is a precedent
    dag_keys: RefCell<Vec<(CellKey, bool)>>,
    profiles: RefCell<(u64, String, Records, HashMap<u32, ColumnProfile>)>,
    kpi_cache: RefCell<Option<KpiCache>>,
    xray_cache: RefCell<Option<XrayCache>>,
    dag: RefCell<Option<DagData>>,
    pub(super) xray_summary: RefCell<Vec<String>>,
}

impl Ui {
    pub fn new(inspector: bool, ratio: f32, kpi: bool) -> Ui {
        Ui { inspector, ratio: if ratio > 0.0 { ratio } else { 0.66 }, kpi, ..Default::default() }
    }

    pub(super) fn hit(&self, x0: f32, y0: f32, x1: f32, y1: f32, h: Hit) {
        self.hits.borrow_mut().push(([x0, y0, x1, y1], h));
    }

    /// What the last paint drew under the point (the topmost first), with its box.
    pub fn hit_box_at(&self, x: f32, y: f32) -> Option<([f32; 4], Hit)> {
        self.hits.borrow().iter().rev().find(|(r, _)| x >= r[0] && x < r[2] && y >= r[1] && y < r[3]).copied()
    }

    pub fn hit_at(&self, x: f32, y: f32) -> Option<Hit> {
        self.hit_box_at(x, y).map(|h| h.1)
    }
}

/// The PII columns of every sheet (at most 12).
pub fn scan_pii(wb: &aegis_core::Workbook) -> Vec<PiiCol> {
    let mut out = Vec::new();
    for sh in wb.sheets() {
        for f in aegis_security::pii::scan_sheet(wb, &sh.name, &aegis_security::pii::ScanOptions::default()) {
            if out.len() < 12 && !sh.is_encrypted(f.col) {
                out.push(PiiCol { sheet: f.sheet.clone(), col: f.col, name: f.col_name.clone(), kind: f.dominant.name_ko().to_string() });
            }
        }
    }
    out
}

fn fmt_num(x: f64) -> String {
    if !x.is_finite() {
        return x.to_string();
    }
    let r = (x * 100.0).round() / 100.0;
    let s = aegis_core::value::format_roundtrip(r);
    group_digits(&s)
}

/// `1234567.5` -> `1,234,567.5`
pub fn group_digits(s: &str) -> String {
    let (sign, rest) = s.strip_prefix('-').map_or(("", s), |r| ("-", r));
    let (int, frac) = rest.split_once('.').map_or((rest, None), |(a, b)| (a, Some(b)));
    if !int.chars().all(|c| c.is_ascii_digit()) {
        return s.to_string();
    }
    let mut out = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    match frac {
        Some(f) => format!("{sign}{out}.{f}"),
        None => format!("{sign}{out}"),
    }
}

/// Bold text, left-aligned (the UiBold format is centred).
pub fn bold(g: &Gfx, text: &str, x0: f32, y0: f32, x1: f32, y1: f32, rgb: u32) {
    let spec = TextSpec { family: "Segoe UI", size: 12.0, bold: true, italic: false, underline: false, align: 0, wrap: false };
    g.styled_text(text, &spec, x0, y0, x1, y1, rgb);
}

fn fmt_us(us: f64) -> String {
    if us < 10.0 {
        format!("{us:.2}µs")
    } else if us < 1000.0 {
        format!("{us:.1}µs")
    } else {
        format!("{:.1}ms", us / 1000.0)
    }
}

impl App {
    /// The profile of a column of the active sheet, cached until the next edit.
    pub(super) fn column_profile(&self, col: u32) -> Option<ColumnProfile> {
        let v = &self.view;
        let mut c = self.ui.profiles.borrow_mut();
        if c.0 != v.rev || c.1 != v.sheet().name {
            *c = (v.rev, v.sheet().name.clone(), Records::of(v.sheet()), HashMap::new());
        }
        let (rows, cols) = v.used_size();
        if rows == 0 || col >= cols.max(v.sheet().columns.len() as u32) {
            return None;
        }
        let (_, _, records, kept) = &mut *c;
        Some(kept.entry(col).or_insert_with(|| records.profile(v.sheet(), col)).clone())
    }

    fn kpi_now(&self) -> Kpi {
        let v = &self.view;
        let s = v.selection();
        let key = (v.rev, v.sheet().name.clone(), if s.cell_count() == 1 { (0, s.c0, 0, s.c0) } else { (s.r0, s.c0, s.r1, s.c1) });
        if let Some((k, kpi)) = self.ui.kpi_cache.borrow().as_ref() {
            if *k == key {
                return kpi.clone();
            }
        }
        let k = aegis_core::outline::kpi(
            &v.wb,
            &v.sheet().name,
            (s.r0, s.c0, s.r1.min(s.r0 + 2_000_000), s.c1.min(s.c0 + 200)),
            v.used_size(),
            &|r| v.row_hidden(r),
            &|c| self.column_profile(c).unwrap_or_default(),
        );
        *self.ui.kpi_cache.borrow_mut() = Some((key, k.clone()));
        k
    }

    // ---- KPI bar and banner ----------------------------------------------------------------

    pub(super) fn paint_kpi(&self, l: &Lay) {
        if !self.ui.kpi {
            return;
        }
        let (g, p) = (&self.gfx, self.pal);
        let (y0, y1) = (l.kpi_y, l.kpi_y + KPI_H);
        g.fill(0.0, y0, l.w, y1, p.header, 1.0);
        g.line(0.0, y1 - 0.5, l.w, y1 - 0.5, p.strong, 1.0);
        let k = self.kpi_now();
        let mut chips: Vec<(String, String, u32)> = vec![(String::new(), k.scope.clone(), p.sel_border)];
        chips.push(("행".into(), group_digits(&k.rows.to_string()), p.text));
        if k.redacted {
            chips.push((String::new(), "암호화된 열: 통계를 숨겼습니다".into(), AMBER));
        } else {
            if let Some(sum) = &k.sum {
                let unit = if k.unit.is_empty() { String::new() } else { format!(" {}", k.unit) };
                chips.push(("합계".into(), format!("{}{unit}", group_digits(sum)), p.text));
            }
            if let Some(m) = k.median {
                chips.push(("중앙값".into(), fmt_num(m), p.text));
            }
            chips.push(("숫자".into(), group_digits(&k.numeric.to_string()), p.text));
            chips.push(("결측".into(), group_digits(&k.missing.to_string()), if k.missing > 0 { AMBER } else { p.muted }));
            chips.push(("이상치".into(), group_digits(&k.outliers.to_string()), if k.outliers > 0 { p.red } else { p.muted }));
        }
        if let Some(o) = self.view.outline_here() {
            chips.push(("그룹".into(), o.groups.len().to_string(), p.sel_border));
        }
        let mut x = 8.0;
        for (label, value, color) in chips {
            let lw = if label.is_empty() { 0.0 } else { g.measure(&label, Font::Ui) + 5.0 };
            let vw = g.measure(&value, Font::UiBold) + 6.0;
            if x + lw + vw + 14.0 > l.w {
                break;
            }
            if label.is_empty() {
                g.rounded([x, y0 + 5.0, x + lw + vw + 12.0, y1 - 5.0], 5.0, p.header_sel);
            } else {
                g.line(x - 3.5, y0 + 9.0, x - 3.5, y1 - 9.0, p.strong, 1.0);
            }
            if !label.is_empty() {
                g.text(&label, Font::Ui, x + 6.0, y0, x + 6.0 + lw, y1, p.muted);
            }
            g.text(&value, Font::UiBold, x + 6.0 + lw, y0, x + 6.0 + lw + vw, y1, color);
            x += lw + vw + 18.0;
        }
    }

    pub(super) fn paint_banner(&self, l: &Lay) {
        let Some(cols) = &self.ui.pii else { return };
        let g = &self.gfx;
        let (y0, y1) = (l.banner_y, l.banner_y + BANNER_H);
        let bg = if self.settings.dark { 0x3B2A14 } else { 0xFEF3C7 };
        let fg = if self.settings.dark { 0xFBBF24 } else { 0x92400E };
        g.fill(0.0, y0, l.w, y1, bg, 1.0);
        g.line(0.0, y1 - 0.5, l.w, y1 - 0.5, AMBER, 1.0);
        let shown: Vec<String> = cols.iter().take(3).map(|c| format!("{}!{} {} ({})", c.sheet, aegis_core::value::col_name(c.col), c.name, c.kind)).collect();
        let mut text = format!("⚠ 개인정보로 보이는 열: {}", shown.join(", "));
        if cols.len() > 3 {
            text.push_str(&format!(" 외 {}열", cols.len() - 3));
        }
        let compact = l.w < 610.0;
        if compact {
            text = format!("⚠ 개인정보 의심 {}열", cols.len());
        }
        let buttons = [(ID_PII_ENCRYPT, "첫 열 암호화"), (extra::ID_PII, if compact { "보고서" } else { "검사 보고서" }), (ID_PII_DISMISS, "닫기")];
        let mut bx = l.w - 10.0;
        for (id, label) in buttons.iter().rev() {
            let w = g.measure(label, Font::UiCenter) + if compact { 14.0 } else { 22.0 };
            bx -= w;
            self.button(bx, y0 + 5.0, w, y1 - y0 - 10.0, label, *id == ID_PII_ENCRYPT);
            self.ui.hit(bx, y0 + 5.0, bx + w, y1 - 5.0, Hit::Cmd(*id));
            bx -= 6.0;
        }
        g.text(&text, Font::Ui, 12.0, y0, bx - 8.0, y1, fg);
    }

    fn button(&self, x: f32, y: f32, w: f32, h: f32, label: &str, primary: bool) {
        let (g, p) = (&self.gfx, self.pal);
        if primary {
            g.rounded([x, y, x + w, y + h], 5.0, p.accent);
            g.text(label, Font::UiCenter, x, y, x + w, y + h, p.on_accent);
        } else {
            g.rounded([x, y, x + w, y + h], 5.0, p.strong);
            g.rounded([x + 1.0, y + 1.0, x + w - 1.0, y + h - 1.0], 4.0, p.bg);
            g.text(label, Font::UiCenter, x, y, x + w, y + h, p.text);
        }
    }

    // ---- profile header, outliers, outline ---------------------------------------------------

    /// Missing-value bar and histogram under a column letter (statistics profile mode).
    pub(super) fn paint_profile_header(&self, l: &Lay, c: u32, x0: f32, w: f32) {
        if !self.ui.profile {
            return;
        }
        let (g, p) = (&self.gfx, self.pal);
        let Some(cp) = self.column_profile(c).filter(|cp| cp.encrypted || cp.missing_pct < 100.0) else { return };
        let (il, ir) = (x0 + 6.0, x0 + w - 6.0);
        let iw = (ir - il).max(8.0);
        let top = l.top + COL_HDR_H;
        if cp.encrypted {
            g.fill(il, top + 4.0, ir, top + 24.0, if self.settings.dark { 0x3B2A14 } else { 0xFEF3C7 }, 1.0);
            g.text("암호화 (****)", Font::UiCenter, il, top + 4.0, ir, top + 24.0, AMBER);
            return;
        }
        let fill = (1.0 - cp.missing_pct as f32 / 100.0).clamp(0.0, 1.0);
        g.fill(il, top + 1.0, ir, top + 5.0, p.red, 0.8);
        g.fill(il, top + 1.0, il + iw * fill, top + 5.0, GREEN, 1.0);
        let max = cp.histogram.iter().copied().max().unwrap_or(0);
        let (hy0, hy1) = (top + 8.0, l.cells_y - 4.0);
        if max > 0 && cp.has_numeric_stats {
            let bw = iw / 16.0;
            for (i, &b) in cp.histogram.iter().enumerate() {
                let bh = (hy1 - hy0) * b as f32 / max as f32;
                if bh > 0.5 {
                    let bx = il + i as f32 * bw;
                    g.fill(bx, hy1 - bh, (bx + bw - 1.0).max(bx + 1.0), hy1, p.sel_border, 0.85);
                }
            }
        } else {
            let sub = format!("고유 {} · 결측 {:.0}%", cp.distinct, cp.missing_pct);
            g.text(&sub, Font::UiCenter, il, hy0, ir, hy1, p.muted);
        }
    }

    /// Red marks on outliers in the visible cells (statistics profile mode).
    pub(super) fn paint_outliers(&self, l: &Lay, rows: &[(u64, f32, f32)], cols: &[(u32, f32, f32)]) {
        if !self.ui.profile {
            return;
        }
        let g = &self.gfx;
        for &(c, x, w) in cols {
            let Some(cp) = self.column_profile(c) else { continue };
            if !cp.has_numeric_stats || cp.encrypted {
                continue;
            }
            for &(r, y, h) in rows {
                let v = self.view.sheet().value(CellCoord::new(r, c));
                if v.is_numeric() && v.as_f64().is_some_and(|d| cp.is_outlier(d)) {
                    let (x0, y0) = (l.cells_x + x, l.cells_y + y);
                    g.fill(x0, y0, x0 + w, y0 + h, self.pal.red, 0.14);
                    g.frame(x0 + 1.0, y0 + 1.0, x0 + w - 1.0, y0 + h - 1.0, self.pal.red, 1.2);
                }
            }
        }
    }

    /// The ▼/▶ buttons in the row headers, or (`band`) the summary over the cells of folded groups.
    pub(super) fn paint_outline(&self, l: &Lay, rows: &[(u64, f32, f32)], band: bool) {
        let Some(o) = self.view.outline_here() else { return };
        let (g, p) = (&self.gfx, self.pal);
        for &(r, y, h) in rows {
            let Some(grp) = o.group_at(r) else { continue };
            let y0 = l.cells_y + y;
            if band {
                if grp.collapsed {
                    let x1 = l.cells_x + l.cells_w;
                    g.fill(l.cells_x, y0, x1, y0 + h, p.header_sel, 1.0);
                    bold(g, &grp.summary(), l.cells_x + 10.0, y0, x1 - 8.0, y0 + h, p.text);
                    g.line(l.cells_x, y0 + h - 0.5, x1, y0 + h - 0.5, p.strong, 1.0);
                }
                continue;
            }
            let (cy, hit) = (y0 + h / 2.0, Hit::Outline(r));
            let (bx0, by0, bx1, by1) = (3.0, (cy - 9.0).max(y0 + 1.0), 21.0, (cy + 9.0).min(y0 + h - 1.0));
            let b = [bx0, by0, bx1, by1];
            if grp.collapsed {
                g.rounded(b, 4.0, p.accent);
            } else if self.hover == Some(hit) {
                g.rounded(b, 4.0, p.hover);
            }
            // chevrons: right when folded, down when open
            g.icon(if grp.collapsed { 0xE76C } else { 0xE70D }, b, 8.0, if grp.collapsed { p.on_accent } else { p.muted });
            self.ui.hit(bx0, by0, bx1, by1, Hit::Outline(r));
        }
    }

    // ---- formula X-Ray -------------------------------------------------------------------------

    fn xray_data(&self) -> Option<std::cell::Ref<'_, Option<XrayCache>>> {
        let v = &self.view;
        let key = (v.rev, v.sheet().name.clone(), v.cursor);
        let stale = self.ui.xray_cache.borrow().as_ref().is_none_or(|c| c.0 != key);
        if stale {
            let lin = v.wb.formula_lineage_in(&v.graph(), &key.1, key.2, 3, 300)?;
            // the slowest formulas are the same for every cell
            let kept = self.ui.xray_cache.borrow_mut().take().filter(|c| c.0 .0 == v.rev);
            let slow = kept.map_or_else(|| v.wb.slowest_formulas(0.05), |c| c.2);
            *self.ui.xray_cache.borrow_mut() = Some((key, lin, slow));
        }
        Some(self.ui.xray_cache.borrow())
    }

    /// Cell box anywhere on the sheet relative to the window (None far off screen).
    pub(super) fn any_cell_box(&self, l: &Lay, a: CellCoord, b: CellCoord) -> Option<(f32, f32, f32, f32)> {
        let v = &self.view;
        let b = CellCoord::new(b.row.min(a.row.max(v.top) + 400), b.col.min(a.col + 200));
        let x0 = l.cells_x + self.col_x(a.col);
        let x1 = l.cells_x + self.col_x(b.col) + v.col_w(b.col);
        let y0 = l.cells_y + self.row_y(a.row)?;
        let y1 = l.cells_y + self.row_y(b.row).unwrap_or(y0 - l.cells_y + l.cells_h + 40.0) + v.row_h(b.row).max(2.0);
        Some((x0, y0, x1, y1))
    }

    pub(super) fn paint_xray(&self, l: &Lay) {
        self.ui.xray_summary.borrow_mut().clear();
        if !self.ui.xray {
            return;
        }
        let Some(data) = self.xray_data() else { return };
        let Some((_, lin, slow)) = data.as_ref() else { return };
        let (g, p) = (&self.gfx, self.pal);
        let here = self.view.sheet().name.clone();
        let on_sheet = |k: &CellKey| k.0.eq_ignore_ascii_case(&here);
        let threshold = slow.last().map(|s| s.1);
        let (rows, cols) = (self.view.visible_rows(l.cells_h), self.view.visible_cols(l.cells_w));
        let shown = |at: CellCoord| rows.binary_search_by_key(&at.row, |r| r.0).is_ok() && cols.binary_search_by_key(&at.col, |c| c.0).is_ok();
        for (k, _) in slow.iter().filter(|(k, _)| shown(k.1) && on_sheet(k)) {
            if let Some((x0, y0, x1, y1)) = self.any_cell_box(l, k.1, k.1) {
                g.fill(x0, y0, x1, y1, p.red, 0.18);
                g.frame(x0 + 1.0, y0 + 1.0, x1 - 1.0, y1 - 1.0, p.red, 1.5);
            }
        }
        let mut upstream: HashSet<CellKey> = HashSet::from([lin.center.clone()]);
        for n in &lin.precedents {
            match n.range_end {
                None => {
                    upstream.insert(n.key.clone());
                }
                Some(end) if on_sheet(&n.key) => {
                    if let Some((x0, y0, x1, y1)) = self.any_cell_box(l, n.key.1, end) {
                        g.fill(x0, y0, x1, y1, BLUE, 0.07);
                        g.frame_dashed(x0 + 1.0, y0 + 1.0, x1 - 1.0, y1 - 1.0, BLUE, 1.5);
                    }
                }
                _ => {}
            }
        }
        let cyc: HashSet<(CellKey, CellKey)> = lin.cycle_path.windows(2).map(|w| (w[0].clone(), w[1].clone())).collect();
        let centre = |k: &CellKey| self.any_cell_box(l, k.1, k.1).map(|(x0, y0, x1, y1)| ((x0 + x1) / 2.0, (y0 + y1) / 2.0));
        let mut off_sheet = 0;
        let mut drawn = BTreeSet::new();
        for e in &lin.edges {
            if !drawn.insert((e.from.clone(), e.to.clone())) {
                continue;
            }
            if !on_sheet(&e.from) || !on_sheet(&e.to) {
                off_sheet += 1;
                continue;
            }
            let (Some(a), Some(b)) = (centre(&e.from), centre(&e.to)) else { continue };
            let is_cyc = cyc.contains(&(e.from.clone(), e.to.clone()));
            let color = if is_cyc {
                p.red
            } else if upstream.contains(&e.to) {
                BLUE
            } else {
                GREEN
            };
            arrow(g, a, b, color, if is_cyc { 2.4 } else { 1.6 });
        }
        if let Some((x0, y0, x1, y1)) = self.any_cell_box(l, lin.center.1, lin.center.1) {
            g.frame(x0 + 1.0, y0 + 1.0, x1 - 1.0, y1 - 1.0, PURPLE, 2.5);
        }
        // summary card
        let mut lines = vec![format!("수식 X-Ray · {}{}", lin.center.1.to_a1(), if lin.center_has_formula { "" } else { " (값 셀)" })];
        let mut l2 = format!("선행 {} · 후행 {}", lin.precedents.len(), lin.dependents.len());
        if let Some(us) = lin.center_eval_us {
            l2 = format!("재계산 {} · {l2}", fmt_us(us));
        }
        if off_sheet > 0 {
            l2.push_str(&format!(" · 다른 시트 {off_sheet}"));
        }
        lines.push(l2);
        if lin.cycle_path.is_empty() {
            lines.push("순환 참조 없음".into());
        } else {
            let mut path: Vec<String> = lin.cycle_path.iter().take(6).map(|k| k.1.to_a1()).collect();
            if lin.cycle_path.len() > 6 {
                path.push("…".into());
            }
            lines.push(format!("{}{}", if lin.in_cycle { "순환 참조: " } else { "후행 순환: " }, path.join(" → ")));
        }
        lines.push(match threshold {
            Some(t) => format!("병목(상위 5%) ≥ {} · 빨간 칸", fmt_us(t)),
            None => "아직 재계산 시간 기록 없음".into(),
        });
        lines.push("파랑: 선행 · 초록: 후행 · 점선: 범위".into());
        self.ui.xray_summary.replace(lines);
    }

    // ---- inspector panel -----------------------------------------------------------------------

    pub(super) fn paint_panel(&self, l: &Lay) {
        if l.panel_x >= l.w {
            return;
        }
        let (g, p) = (&self.gfx, self.pal);
        let (x0, y0, x1, y1) = (l.panel_x, l.top, l.w, l.h - STATUS_H);
        g.fill(x0, y0, x1, y1, p.panel, 1.0);
        g.line(x0 + 0.5, y0, x0 + 0.5, y1, p.strong, 1.0);
        self.ui.hit(x0 - 3.0, y0, x0 + 3.0, y1, Hit::Divider);
        // tabs
        let tw = (x1 - x0) / TABS.len() as f32;
        g.fill(x0 + 1.0, y0, x1, y0 + PANEL_TAB_H, p.header, 1.0);
        g.line(x0, y0 + PANEL_TAB_H - 0.5, x1, y0 + PANEL_TAB_H - 0.5, p.strong, 1.0);
        for (i, (tab, label)) in TABS.iter().enumerate() {
            let tx = x0 + i as f32 * tw;
            let on = self.ui.tab == *tab;
            if on {
                g.fill(tx + 1.0, y0, tx + tw, y0 + PANEL_TAB_H - 1.0, p.panel, 1.0);
                g.fill(tx + 6.0, y0 + PANEL_TAB_H - 3.0, tx + tw - 6.0, y0 + PANEL_TAB_H - 0.5, p.sel_border, 1.0);
            }
            g.text(
                if tw < 74.0 { ["수식", "기록", "AI 제안", "SQL", "감사"][i] } else { label },
                if on { Font::UiBold } else { Font::UiCenter },
                tx + 2.0,
                y0,
                tx + tw - 2.0,
                y0 + PANEL_TAB_H - 2.0,
                if on { p.sel_border } else { p.muted },
            );
            self.ui.hit(tx, y0, tx + tw, y0 + PANEL_TAB_H, Hit::Tab(*tab));
        }
        let body = (x0 + 10.0, y0 + PANEL_TAB_H + 8.0, x1 - 10.0, y1 - 6.0);
        let viewport = body.3 - body.1;
        if viewport <= 0.0 {
            return;
        }
        let start = self.ui.hits.borrow().len();
        let clip_top = body.1 - 4.0;
        g.push_clip(x0 + 1.0, clip_top, x1, y1);
        // Content can shrink when the selected cell, zoom or panel width changes.
        // Redraw once at the new end if the old scroll position is now past it.
        for _ in 0..2 {
            self.ui.hits.borrow_mut().truncate(start);
            g.fill(x0 + 1.0, clip_top, x1, y1, p.panel, 1.0);
            let scroll = self.ui.scroll.get();
            let mut w = Writer { app: self, x0: body.0, x1: body.2, y: body.1 - scroll, bottom: body.3 };
            match self.ui.tab {
                Tab::Dag => self.panel_dag(&mut w),
                Tab::History => self.panel_history(&mut w),
                Tab::Drafts => self.panel_drafts(&mut w),
                Tab::Sql => self.panel_sql(&mut w),
                Tab::Audit => self.panel_audit(&mut w),
            }
            let max = (w.y + scroll - body.3).max(0.0);
            self.ui.scroll_max.set(max);
            if scroll > max {
                self.ui.scroll.set(max);
                continue;
            }
            if max > 0.0 {
                let h = (viewport * viewport / (viewport + max)).max(18.0).min(viewport);
                let y = body.1 + (viewport - h) * scroll / max;
                g.rounded([x1 - 6.0, y, x1 - 2.0, y + h], 2.0, p.muted);
            }
            break;
        }
        // Off-screen action buttons must never intercept a click on a tab or banner.
        for (r, _) in &mut self.ui.hits.borrow_mut()[start..] {
            r[1] = r[1].max(clip_top);
            r[3] = r[3].min(y1);
        }
        g.pop_clip();
    }

    /// What the formula tab shows about the active cell, kept until the cell or the workbook changes.
    fn dag_data(&self) -> Option<Ref<'_, Option<DagData>>> {
        let v = &self.view;
        let key = (v.rev, v.wb.revision(), v.sheet, v.cursor);
        if self.ui.dag.borrow().as_ref().is_none_or(|d| d.key != key) {
            let sheet = &v.sheet().name;
            let insp = v.wb.inspect_dag_in(&v.graph(), sheet, v.cursor, 2)?;
            let beside = |up: bool| {
                let ends = insp.edges.iter().map(|e| if up { (&e.to, &e.from) } else { (&e.from, &e.to) });
                let mut keys: Vec<CellKey> = ends.filter(|e| *e.0 == insp.center).map(|e| e.1.clone()).collect();
                keys.sort();
                keys.dedup();
                keys
            };
            let dbg = v.wb.debug_formula(sheet, v.cursor)?;
            *self.ui.dag.borrow_mut() = Some(DagData { key, up: beside(true), down: beside(false), has_cycle: insp.has_cycle, dbg });
        }
        Some(self.ui.dag.borrow())
    }

    fn panel_dag(&self, w: &mut Writer) {
        let (g, p, v) = (&self.gfx, self.pal, &self.view);
        let sheet = v.sheet().name.clone();
        let at = v.cursor;
        w.title(&format!("수식 의존성 · {sheet}!{}", at.to_a1()));
        let Some(data) = self.dag_data() else { return };
        let Some(DagData { up, down, has_cycle, dbg, .. }) = data.as_ref() else { return };
        let more = |n: usize| if n > 4 { format!(" 외 {}", n - 4) } else { String::new() };
        let (bx0, bx1) = (w.x0, w.x1);
        let gh = up.len().max(down.len()).clamp(1, 4) as f32 * 36.0 + 34.0;
        let (gy0, gy1) = (w.y, w.y + gh);
        g.fill(bx0, gy0, bx1, gy1, p.bg, 1.0);
        g.frame(bx0 + 0.5, gy0 + 0.5, bx1 - 0.5, gy1 - 0.5, p.grid, 1.0);
        let (nw, nh) = (((bx1 - bx0) / 3.0 - 8.0).clamp(60.0, 120.0), 24.0);
        let (cx, cy) = ((bx0 + bx1) / 2.0, (gy0 + gy1 - 22.0) / 2.0);
        let focus = self.live_focus().map(|f| f.key.clone());
        let node = |x: f32, y: f32, label: &str, border: u32, on: bool| {
            let (x0, y0, x1, y1) = (x - nw / 2.0, y - nh / 2.0, x + nw / 2.0, y + nh / 2.0);
            if on {
                g.fill(x0 - 3.0, y0 - 3.0, x1 + 3.0, y1 + 3.0, border, 0.25);
            }
            g.fill(x0, y0, x1, y1, if on { p.header_sel } else { p.header }, 1.0);
            g.frame(x0, y0, x1, y1, border, if on { 3.0 } else { 1.5 });
            g.text(label, if on { Font::UiBold } else { Font::UiCenter }, x0 + 3.0, y0, x1 - 3.0, y1, p.text);
        };
        let short = |k: &CellKey| if k.0 == sheet { k.1.to_a1() } else { key_label(k) };
        let mut keys = self.ui.dag_keys.borrow_mut();
        keys.clear();
        for (i, k) in up.iter().take(4).enumerate() {
            let (nx, ny) = (bx0 + nw / 2.0 + 8.0, gy0 + 24.0 + i as f32 * 36.0);
            g.line(nx + nw / 2.0, ny, cx - nw / 2.0, cy, AMBER, 1.4);
            node(nx, ny, &short(k), AMBER, focus.as_ref() == Some(k));
            self.ui.hit(nx - nw / 2.0, ny - nh / 2.0, nx + nw / 2.0, ny + nh / 2.0, Hit::DagNode(keys.len()));
            keys.push((k.clone(), true));
        }
        for (i, k) in down.iter().take(4).enumerate() {
            let (nx, ny) = (bx1 - nw / 2.0 - 8.0, gy0 + 24.0 + i as f32 * 36.0);
            g.line(cx + nw / 2.0, cy, nx - nw / 2.0, ny, GREEN, 1.4);
            node(nx, ny, &short(k), GREEN, focus.as_ref() == Some(k));
            self.ui.hit(nx - nw / 2.0, ny - nh / 2.0, nx + nw / 2.0, ny + nh / 2.0, Hit::DagNode(keys.len()));
            keys.push((k.clone(), false));
        }
        drop(keys);
        node(cx, cy, &at.to_a1(), if *has_cycle { p.red } else { p.sel_border }, false);
        if !up.is_empty() || !down.is_empty() {
            g.text("셀을 누르면 강조·미리 보기, 두 번 누르면 이동", Font::UiRight, bx0, gy1 - 18.0, bx1 - 6.0, gy1 - 2.0, p.muted);
        }
        w.y = gy1 + 6.0;
        w.muted(&format!(
            "선행 {}{} (주황) · 후행 {}{} (초록){}",
            up.len().min(4),
            more(up.len()),
            down.len().min(4),
            more(down.len()),
            if *has_cycle { " · 순환 참조" } else { "" }
        ));
        w.gap();
        self.panel_preview(w);
        let summary = self.ui.xray_summary.borrow();
        if let Some((title, lines)) = summary.split_first() {
            w.title(title);
            for line in lines {
                w.muted(line);
            }
            w.gap();
        }
        w.line(&format!("계산 결과: {}", dbg.value.display()), p.text);
        if dbg.trace.is_empty() {
            w.muted("('='로 시작하는 수식 셀을 고르면 계산 과정을 단계별로 보여 줍니다)");
            return;
        }
        w.title("계산 단계");
        for s in dbg.trace.iter().take(300) {
            w.line(&format!("{:>3}  {} {}  →  {}", s.pc, s.opcode, s.detail, s.stack_top), p.text);
            if w.full() {
                break;
            }
        }
        if dbg.truncated {
            w.muted("(단계가 많아 일부만 보입니다)");
        }
    }

    fn panel_history(&self, w: &mut Writer) {
        let (p, v) = (self.pal, &self.view);
        let sheet = v.sheet().name.clone();
        let at = v.cursor;
        w.title(&format!("셀 변경 기록 · {sheet}!{}", at.to_a1()));
        let hist = v.wb.history.cell_history(&sheet, at);
        if hist.is_empty() {
            w.muted("이 셀의 변경 기록이 아직 없습니다.");
            w.gap();
            w.title("최근 통합 문서 변경");
            for c in v.wb.history.commits().iter().rev().take(25) {
                w.line(&format!("#{} {} {}: {}", c.id, short_time(&c.timestamp_utc), c.author, c.message), p.text);
            }
            return;
        }
        let sel = self.ui.hist_sel.min(hist.len() - 1);
        w.buttons(&[(ID_INSP_ROLLBACK, "고른 시점으로 되돌리기", true)]);
        w.muted("줄을 눌러 시점을 고릅니다 (되돌리기도 새 기록으로 남습니다)");
        for (i, c) in hist.iter().enumerate().rev().take(200) {
            let ch = c.changes.iter().find(|ch| ch.sheet == sheet && ch.at == at);
            let (b, a) = ch.map_or((String::new(), String::new()), |ch| (ch.before.raw_input.clone(), ch.after.raw_input.clone()));
            let text = format!(
                "#{} {} {} · {} → {}",
                c.id,
                short_time(&c.timestamp_utc),
                c.author,
                if b.is_empty() { "(빈 칸)" } else { &b },
                if a.is_empty() { "(빈 칸)" } else { &a }
            );
            w.row(&text, i == sel, Hit::HistRow(i));
        }
    }

    fn panel_drafts(&self, w: &mut Writer) {
        let (p, v) = (self.pal, &self.view);
        let names = crate::reports::pending_reviews(&v.wb);
        w.title("AI 제안 검토 (영향 미리 보기와 부분 승인)");
        if names.is_empty() {
            w.muted("기다리는 AI 초안이 없습니다.");
            w.muted("검토 > AI 에이전트 연결로 에이전트를 이 창에 붙일 수 있습니다.");
            return;
        }
        let sel = self.ui.draft_sel.min(names.len() - 1);
        for (i, n) in names.iter().enumerate() {
            let desc = v.wb.history.staging(n).map(|b| format!("{} · {}", b.author, b.description)).unwrap_or_default();
            w.row(&format!("{n}  {desc}"), i == sel, Hit::DraftRow(i));
        }
        w.gap();
        w.buttons(&[(ID_INSP_APPROVE, "셀 골라 승인...", true), (ID_INSP_APPROVE_ALL, "전체 승인", false), (ID_INSP_REJECT, "거절", false)]);
        let d = v.wb.diff_branch(&names[sel]);
        if !d.ok {
            w.line(&format!("미리 보기 실패: {}", d.error), p.red);
            return;
        }
        w.title(&format!("직접 바뀌는 셀 ({})", d.direct.len()));
        for e in d.direct.iter().take(200) {
            w.line(&format!("{}!{}: {} → {}", e.sheet, e.at.to_a1(), e.before.raw_input, e.after.raw_input), p.text);
        }
        w.title(&format!("따라서 바뀌는 수식 ({})", d.cascaded.len()));
        for e in d.cascaded.iter().take(200) {
            let delta = e.delta_display.clone().unwrap_or_default();
            w.line(&format!("{}!{}: {} → {} {delta}", e.sheet, e.at.to_a1(), e.before.value.display(), e.after.value.display()), GREEN);
        }
        if d.has_cycle {
            w.line("이 초안은 순환 참조를 만듭니다", p.red);
        }
    }

    fn panel_sql(&self, w: &mut Writer) {
        let p = self.pal;
        w.title("시트 SQL");
        w.buttons(&[(ID_INSP_SQL_RUN, "쿼리 실행...", true), (ID_INSP_SQL_SHEET, "결과를 새 시트로", false)]);
        match &self.ui.sql {
            None => w.muted("예: SELECT * FROM Sheet1 WHERE 매출 > 100 LIMIT 25"),
            Some((q, res)) => {
                w.line(q, p.accent);
                match res {
                    Err(e) => w.line(&format!("오류: {e}"), p.red),
                    Ok(r) => {
                        for line in crate::reports::sql_table(r, 200).lines() {
                            w.line(line, p.text);
                            if w.full() {
                                break;
                            }
                        }
                    }
                }
            }
        }
    }

    fn panel_audit(&self, w: &mut Writer) {
        let (p, v) = (self.pal, &self.view);
        let ok = v.wb.history.verify_chain();
        w.title(if ok { "감사 로그 SHA-256 체인: 검증됨" } else { "감사 로그: 변조 감지!" });
        let live = extra::live_running();
        w.muted(&if live { format!("AI 에이전트 파이프 열림: {}", extra::pipe_name()) } else { "AI 에이전트 파이프 닫힘".into() });
        w.buttons(&[
            (extra::ID_MCP_PIPE, if live { "에이전트 연결 끊기" } else { "AI 에이전트 연결" }, !live),
            (extra::ID_MCP_CONFIG, "MCP 설정 복사", false),
            (extra::ID_AUDIT_EXPORT, "내보내기...", false),
        ]);
        w.gap();
        for c in v.wb.history.commits().iter().rev().take(300) {
            let color = match c.actor_kind.as_str() {
                "AI" | "Agent" => PURPLE,
                _ => p.text,
            };
            w.line(&format!("#{} {} [{}] {}: {}", c.id, short_time(&c.timestamp_utc), c.actor_kind.as_str(), c.author, c.message), color);
            if w.full() {
                break;
            }
        }
    }
}

impl App {
    /// The node picked in the formula graph, while the active cell is still the one it belongs to.
    pub(super) fn live_focus(&self) -> Option<&Focus> {
        let v = &self.view;
        self.ui.focus.as_ref().filter(|f| f.from.0 == v.sheet().name && f.from.1 == v.cursor)
    }

    /// Text of a cell on any sheet as the grid would show it (`****` when its key is locked).
    fn cell_texts(&self, k: &CellKey) -> (String, String) {
        let wb = &self.view.wb;
        let Some(sh) = wb.sheet(&k.0) else { return (String::new(), String::new()) };
        let locked = sh.column(k.1.col).filter(|c| c.encrypted).is_some_and(|cs| !wb.is_key_unlocked(&cs.key_id));
        if locked {
            return (aegis_core::LOCKED_TEXT.into(), aegis_core::LOCKED_TEXT.into());
        }
        let input = sh.cell(k.1).map(|c| c.input.clone()).unwrap_or_default();
        (sh.value(k.1).display(), input)
    }

    /// The picked cell's value, formula and the cells around it.
    fn panel_preview(&self, w: &mut Writer) {
        let Some(f) = self.live_focus().cloned() else { return };
        let (g, p) = (&self.gfx, self.pal);
        let color = if f.upstream { AMBER } else { GREEN };
        w.title(&format!("미리 보기 · {} ({})", key_label(&f.key), if f.upstream { "선행" } else { "후행" }));
        let (value, input) = self.cell_texts(&f.key);
        w.line(&format!("값: {}", if value.is_empty() { "(빈 칸)" } else { &value }), p.text);
        if input.starts_with('=') {
            w.line(&format!("수식: {input}"), p.accent);
        }
        let Some(sh) = self.view.wb.sheet(&f.key.0) else { return };
        // 5 x 5 cells around it, with letters and numbers
        let (cols, rows) = (5u32, 5u64);
        let c0 = f.key.1.col.saturating_sub(2).min(crate::model::MAX_COLS - cols);
        let r0 = f.key.1.row.saturating_sub(2).min(crate::model::MAX_ROWS - rows);
        let (hw, rh) = (34.0, 21.0);
        let cw = ((w.x1 - w.x0 - hw) / cols as f32).max(30.0);
        let (x0, y0) = (w.x0, w.y + 4.0);
        let x1 = x0 + hw + cw * cols as f32;
        let y1 = y0 + rh * (rows + 1) as f32;
        if w.visible(y1 - w.y) {
            g.fill(x0, y0, x1, y1, p.bg, 1.0);
            g.fill(x0, y0, x1, y0 + rh, p.header, 1.0);
            g.fill(x0, y0, x0 + hw, y1, p.header, 1.0);
            for i in 0..cols {
                let cx = x0 + hw + cw * i as f32;
                let c = c0 + i;
                g.text(&aegis_core::value::col_name(c), Font::UiCenter, cx, y0, cx + cw, y0 + rh, if c == f.key.1.col { color } else { p.muted });
                g.line(cx + 0.5, y0, cx + 0.5, y1, p.grid, 1.0);
            }
            for j in 0..rows {
                let ry = y0 + rh * (j + 1) as f32;
                let r = r0 + j;
                g.text(&(r + 1).to_string(), Font::UiCenter, x0, ry, x0 + hw, ry + rh, if r == f.key.1.row { color } else { p.muted });
                g.line(x0, ry + 0.5, x1, ry + 0.5, p.grid, 1.0);
                for i in 0..cols {
                    let at = CellCoord::new(r, c0 + i);
                    let cx = x0 + hw + cw * i as f32;
                    if at == f.key.1 {
                        g.fill(cx + 1.0, ry + 1.0, cx + cw, ry + rh, color, 0.22);
                    }
                    let (text, _) = self.cell_texts(&(sh.name.clone(), at));
                    let font = if sh.value(at).is_numeric() { Font::UiRight } else { Font::Ui };
                    g.text(&text, font, cx + 4.0, ry, cx + cw - 4.0, ry + rh, p.text);
                    if at == f.key.1 {
                        g.frame(cx + 1.0, ry + 1.0, cx + cw - 0.5, ry + rh - 0.5, color, 2.5);
                    }
                }
            }
            g.frame(x0 + 0.5, y0 + 0.5, x1 - 0.5, y1 - 0.5, p.strong, 1.0);
        }
        w.y = y1 + 10.0;
        w.buttons(&[(ID_INSP_GOTO, "이 셀로 이동", true), (ID_INSP_UNFOCUS, "강조 끄기", false)]);
        w.gap();
    }

    /// The picked graph node highlighted on the sheet, with an arrow to or from the active cell.
    pub(super) fn paint_focus(&self, l: &Lay) {
        let Some(f) = self.live_focus() else { return };
        if !f.key.0.eq_ignore_ascii_case(&self.view.sheet().name) {
            return;
        }
        let g = &self.gfx;
        let color = if f.upstream { AMBER } else { GREEN };
        let Some((x0, y0, x1, y1)) = self.any_cell_box(l, f.key.1, f.key.1) else { return };
        g.fill(x0, y0, x1, y1, color, 0.22);
        g.frame(x0 - 1.0, y0 - 1.0, x1 + 1.0, y1 + 1.0, color, 3.0);
        let label = format!("{} {}", if f.upstream { "선행" } else { "후행" }, f.key.1.to_a1());
        if l.panel_x == l.w || self.ui.tab != Tab::Dag {
            let tw = g.measure(&label, Font::UiBold) + 12.0;
            let ty = if y0 - 20.0 >= l.cells_y { y0 - 20.0 } else { y1 + 1.0 };
            g.fill(x0 - 1.0, ty, x0 - 1.0 + tw, ty + 19.0, color, 1.0);
            bold(g, &label, x0 + 5.0, ty, x0 + tw, ty + 19.0, 0xFFFFFF);
        }
        if let Some((a0, b0, a1, b1)) = self.any_cell_box(l, self.view.cursor, self.view.cursor) {
            let (here, there) = (((a0 + a1) / 2.0, (b0 + b1) / 2.0), ((x0 + x1) / 2.0, (y0 + y1) / 2.0));
            if f.upstream {
                arrow(g, there, here, color, 2.0);
            } else {
                arrow(g, here, there, color, 2.0);
            }
        }
    }
}

/// The graph node drawn for a cell on the last paint.
pub(super) fn node_of(a: &App, key: &CellKey) -> Option<usize> {
    a.ui.dag_keys.borrow().iter().position(|(k, _)| k == key)
}

/// Picks node `i` of the formula graph: highlights it and brings it into view (or, `go`,
/// makes it the active cell, switching sheets when needed).
pub(super) fn pick_node(a: &mut App, i: usize, go: bool) {
    let Some((key, upstream)) = a.ui.dag_keys.borrow().get(i).cloned() else { return };
    let from = (a.view.sheet().name.clone(), a.view.cursor);
    a.ui.focus = Some(Focus { key, from, upstream });
    if go {
        goto_focus(a);
    } else {
        reveal_focus(a);
    }
}

/// Scrolls the grid so the picked cell shows, without moving the active cell.
fn reveal_focus(a: &mut App) {
    let Some(f) = a.live_focus().cloned() else { return };
    let (value, input) = a.cell_texts(&f.key);
    let what = if input.starts_with('=') { format!("{input} = {value}") } else { value };
    if !f.key.0.eq_ignore_ascii_case(&a.view.sheet().name) {
        a.say(format!("{}: {what} (다른 시트: 두 번 누르거나 '이 셀로 이동')", key_label(&f.key)), false);
        return;
    }
    let l = a.lay();
    let v = &mut a.view;
    let (fr, fc) = v.frozen();
    let at = f.key.1;
    if at.row >= fr && !v.visible_rows(l.cells_h).iter().rev().skip(1).any(|r| r.0 == at.row) {
        v.top = at.row.saturating_sub(2).max(fr);
    }
    if at.col >= fc && !v.visible_cols(l.cells_w).iter().rev().skip(1).any(|c| c.0 == at.col) {
        v.left = at.col.saturating_sub(1).max(fc);
    }
    a.say(format!("{}: {what}", key_label(&f.key)), false);
    a.refresh(false);
}

/// Makes the picked cell the active cell (its sheet first).
pub(super) fn goto_focus(a: &mut App) {
    let Some(f) = a.ui.focus.take() else { return };
    if let Some(i) = a.view.wb.sheet_index(&f.key.0) {
        a.view.select_sheet(i);
        a.view.set_cursor(f.key.1, false);
        a.chart_sel = None;
        a.say(format!("{}(으)로 이동했습니다", key_label(&f.key)), false);
        a.refresh(true);
    }
}

fn short_time(ts: &str) -> String {
    // 2026-12-10T09:30:12.123Z -> 12-10 09:30
    if ts.len() >= 16 {
        format!("{} {}", &ts[5..10], &ts[11..16])
    } else {
        ts.to_string()
    }
}

/// Draws an arrow from `a` to `b` with its head at `b`.
fn arrow(g: &Gfx, a: (f32, f32), b: (f32, f32), color: u32, width: f32) {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = (dx * dx + dy * dy).sqrt();
    if len < 4.0 {
        return;
    }
    let (ux, uy) = (dx / len, dy / len);
    let tip = (b.0 - ux * 4.0, b.1 - uy * 4.0);
    let base = (tip.0 - ux * 9.0, tip.1 - uy * 9.0);
    g.line(a.0, a.1, base.0, base.1, color, width);
    g.circle(a.0, a.1, 2.5, color);
    g.polygon(&[tip, (base.0 - uy * 4.5, base.1 + ux * 4.5), (base.0 + uy * 4.5, base.1 - ux * 4.5)], color, 1.0);
}

/// Lines of text down the inspector body.
struct Writer<'a> {
    app: &'a App,
    x0: f32,
    x1: f32,
    y: f32,
    bottom: f32,
}

impl Writer<'_> {
    fn full(&self) -> bool {
        self.y > self.bottom + 2000.0
    }

    fn visible(&self, h: f32) -> bool {
        self.y + h > self.bottom - 10_000.0 && self.y < self.bottom
    }

    fn line(&mut self, text: &str, color: u32) {
        self.y += self.app.gfx.paragraph(text, self.x0, self.y, self.x1 - self.x0, color);
    }

    fn muted(&mut self, text: &str) {
        self.line(text, self.app.pal.muted);
    }

    fn title(&mut self, text: &str) {
        self.y += 2.0;
        if self.visible(LINE_H) {
            bold(&self.app.gfx, text, self.x0, self.y, self.x1, self.y + LINE_H, self.app.pal.sel_border);
        }
        self.y += LINE_H + 2.0;
    }

    fn gap(&mut self) {
        self.y += 8.0;
    }

    fn row(&mut self, text: &str, selected: bool, hit: Hit) {
        let p = self.app.pal;
        let h = self.app.gfx.paragraph(text, self.x0, self.y + 1.0, self.x1 - self.x0, p.text) + 2.0;
        if selected {
            self.app.gfx.fill(self.x0 - 4.0, self.y, self.x1 + 4.0, self.y + h, p.sel, p.sel_alpha);
            self.app.gfx.fill(self.x0 - 4.0, self.y, self.x0 - 2.0, self.y + h, p.sel_border, 1.0);
        }
        self.app.ui.hit(self.x0 - 4.0, self.y, self.x1 + 4.0, self.y + h, hit);
        self.y += h;
    }

    fn buttons(&mut self, list: &[(usize, &str, bool)]) {
        let mut x = self.x0;
        for (id, label, primary) in list {
            let w = self.app.gfx.measure(label, Font::UiCenter) + 24.0;
            if x + w > self.x1 && x > self.x0 {
                x = self.x0;
                self.y += 32.0;
            }
            self.app.button(x, self.y, w, 26.0, label, *primary);
            self.app.ui.hit(x, self.y, x + w, self.y + 26.0, Hit::Cmd(*id));
            x += w + 8.0;
        }
        self.y += 34.0;
    }
}

// ---- input ------------------------------------------------------------------------------------

/// A click on something the last paint drew; true when it was handled.
pub(super) fn on_down(a: &mut App, x: f32, y: f32, double: bool) -> bool {
    let Some(hit) = a.ui.hit_at(x, y) else {
        // the panel swallows clicks on its background
        let l = a.lay();
        return a.ui.inspector && x >= l.panel_x && y >= l.top && y < l.h - STATUS_H;
    };
    match hit {
        Hit::Tab(t) => {
            a.ui.tab = t;
            a.ui.scroll.set(0.0);
        }
        Hit::Cmd(id) => post_command(a.hwnd, id),
        Hit::Divider => {
            a.drag = Drag::Panel;
            unsafe {
                windows::Win32::UI::Input::KeyboardAndMouse::SetCapture(a.hwnd);
            }
        }
        Hit::Outline(r) => {
            a.view.outline_toggle(r);
            a.refresh(false);
        }
        Hit::HistRow(i) => a.ui.hist_sel = i,
        Hit::DraftRow(i) => a.ui.draft_sel = i,
        Hit::Suggest(i) => {
            if let Some(s) = a.suggest.as_mut() {
                s.sel = i;
            }
            super::assist::accept(a);
        }
        Hit::OptionTag => post_command(a.hwnd, super::assist::ID_TAG_MENU),
        Hit::DagNode(i) => pick_node(a, i, double),
        // the window takes these before it asks here
        Hit::Ribbon(_) | Hit::Pop(_) | Hit::Shield | Hit::Name | Hit::Bar | Hit::SheetTab(_) | Hit::Filter(_) | Hit::Scroll { .. } => {}
    }
    a.invalidate();
    true
}

/// Mouse wheel over the inspector scrolls it; true when it was over the panel.
pub(super) fn on_wheel(a: &mut App, x: f32, y: f32, delta: i32) -> bool {
    let l = a.lay();
    if !(l.panel_x..l.w).contains(&x) || !(l.top..l.h - STATUS_H).contains(&y) {
        return false;
    }
    a.ui.scroll.set((a.ui.scroll.get() - delta as f32 / 120.0 * LINE_H * 3.0).clamp(0.0, a.ui.scroll_max.get()));
    a.invalidate();
    true
}

/// Dragging the divider between the grid and the panel.
pub(super) fn drag_divider(a: &mut App, x: f32) {
    let l = a.lay();
    a.ui.ratio = (x / l.w).clamp(0.30, 0.88);
    a.layout();
    a.invalidate();
}
