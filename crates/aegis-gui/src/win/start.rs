//! The start screen: new documents, samples and the files opened lately. It lies over an empty
//! sheet when the app starts without a file; typing, Esc or any command on the sheet closes it.

use super::extra::{ID_SAMPLE_DEMO, ID_WASM_LOAD};
use super::gfx::{Font, TextSpec};
use super::inspect::{bold, Hit};
use super::menus::*;
use super::packages_ui::{ID_BI_TEMPLATE, ID_DB_TEMPLATE, ID_PKG_MANAGE};
use super::ribbon::STRIP_H;
use super::{post_command, App, Lay, STATUS_H};
use std::path::Path;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

pub const ID_START_ON_OPEN: usize = 790;

/// A document to begin with: (command, icon, name, what it is).
const CARDS: [(usize, u32, &str, &str); 6] = [
    (ID_NEW, 0xE710, "새 통합 문서", "빈 시트에서 시작"),
    (ID_OPEN, 0xE8E5, "열기", "aegis, xlsx, csv, accdb, sqlite"),
    (ID_SAMPLE_DEMO, 0xE82D, "기능 데모", "단위, 정밀 계산, 시나리오"),
    (ID_STEM, 0xE8EF, "STEM 모델", "미분 방정식과 그래프"),
    (ID_DB_TEMPLATE, 0xE81E, "데이터베이스", "고객과 주문, SQL로 조회"),
    (ID_BI_TEMPLATE, 0xF0E2, "BI 대시보드", "KPI 카드와 슬라이서"),
];

struct RecentFile {
    name: String,
    folder: String,
    /// when it was changed last, or that it is gone
    when: String,
}

pub struct Start {
    recent: Vec<RecentFile>,
    /// the entry chosen with the arrow keys
    sel: Option<usize>,
}

/// `2026-12-22 09:30` in local time.
fn local_time(t: std::time::SystemTime) -> String {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    // Windows counts 100 ns steps from 1601
    let Ok(d) = t.duration_since(std::time::UNIX_EPOCH) else { return String::new() };
    let ticks = (d.as_secs() + 11_644_473_600) * 10_000_000;
    let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut st) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        if FileTimeToSystemTime(&ft, &mut utc).is_err() || SystemTimeToTzSpecificLocalTime(None, &utc, &mut st).is_err() {
            return String::new();
        }
    }
    format!("{:04}-{:02}-{:02} {:02}:{:02}", st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute)
}

impl Start {
    pub fn new(recent: &[String], look_up: bool) -> Start {
        let recent = recent
            .iter()
            .map(|p| {
                let path = Path::new(p);
                let when = match path.metadata().and_then(|m| m.modified()) {
                    _ if !look_up => "2026-12-20 14:05".into(),
                    Ok(t) => local_time(t),
                    Err(_) => "파일 없음".into(),
                };
                RecentFile {
                    name: path.file_name().map_or_else(|| p.clone(), |n| n.to_string_lossy().into_owned()),
                    folder: path.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default(),
                    when,
                }
            })
            .collect();
        Start { recent, sel: None }
    }
}

/// Where the cards are: `columns` side by side in a block of this width.
fn card_box(i: usize, columns: usize, x: f32, y: f32, width: f32) -> [f32; 4] {
    let w = (width - (columns - 1) as f32 * 12.0) / columns as f32;
    let (cx, cy) = (x + (i % columns) as f32 * (w + 12.0), y + (i / columns) as f32 * 76.0);
    [cx, cy, cx + w, cy + 64.0]
}

impl App {
    fn cards(&self) -> Vec<&'static (usize, u32, &'static str, &'static str)> {
        CARDS.iter().filter(|c| self.shows_command(c.0)).collect()
    }

    pub(super) fn paint_start(&self, l: &Lay) {
        let Some(start) = &self.start else { return };
        let (g, p) = (&self.gfx, self.pal);
        let (y0, y1) = (STRIP_H, l.h - STATUS_H);
        g.fill(0.0, y0, l.w, y1, p.panel, 1.0);
        self.ui.hit(0.0, y0, l.w, y1, Hit::Shield);
        g.push_clip(0.0, y0, l.w, y1);
        let width = (l.w - 48.0).min(860.0);
        let x = (l.w - width) / 2.0;
        let mut y = y0 + ((y1 - y0 - 560.0) * 0.35).clamp(18.0, 64.0);
        let title = TextSpec { family: "Segoe UI", size: 26.0, bold: true, italic: false, underline: false, align: 0, wrap: false };
        g.styled_text("AegisSheet", &title, x, y, x + 300.0, y + 38.0, p.text);
        self.push_button([x + width - 118.0, y + 6.0, x + width, y + 34.0], "빈 시트로 (Esc)", Hit::Cmd(ID_START), false);
        y += 56.0;
        bold(g, "시작", x, y, x + width, y + 20.0, p.muted);
        y += 28.0;
        let columns = if width >= 700.0 { 3 } else { 2 };
        let cards = self.cards();
        for (i, (id, icon, name, what)) in cards.iter().enumerate() {
            let b = card_box(i, columns, x, y, width);
            let hot = self.hover == Some(Hit::Cmd(*id)) || start.sel == Some(i);
            g.rounded(b, 8.0, p.bg);
            g.rounded_frame(b, 8.0, if hot { p.accent } else { p.strong }, if hot { 1.6 } else { 1.0 });
            g.rounded([b[0] + 12.0, b[1] + 12.0, b[0] + 52.0, b[1] + 52.0], 8.0, p.soft);
            g.icon(*icon, [b[0] + 12.0, b[1] + 12.0, b[0] + 52.0, b[1] + 52.0], 18.0, p.accent);
            bold(g, name, b[0] + 64.0, b[1] + 11.0, b[2] - 8.0, b[1] + 31.0, p.text);
            g.text(what, Font::Ui, b[0] + 64.0, b[1] + 31.0, b[2] - 8.0, b[1] + 51.0, p.muted);
            self.ui.hit(b[0], b[1], b[2], b[3], Hit::Cmd(*id));
        }
        y += cards.len().div_ceil(columns) as f32 * 76.0 + 14.0;
        bold(g, "최근 문서", x, y, x + width, y + 20.0, p.muted);
        y += 28.0;
        // the switch keeps its place at the bottom
        let end = y1 - 46.0;
        if start.recent.is_empty() {
            g.text("아직 연 문서가 없습니다. 파일을 이 창에 끌어다 놓아도 열립니다.", Font::Ui, x, y, x + width, y + 24.0, p.muted);
        }
        for (i, f) in start.recent.iter().enumerate() {
            if y + 40.0 > end {
                break;
            }
            let id = ID_RECENT_BASE + i;
            let row = [x - 8.0, y, x + width + 8.0, y + 40.0];
            let chosen = start.sel == Some(cards.len() + i);
            self.button_back(row, Hit::Cmd(id), chosen);
            g.icon(0xE7C3, [x, y, x + 26.0, y + 40.0], 15.0, p.accent);
            let side = if width >= 560.0 { 130.0 } else { 0.0 };
            g.text(&f.name, Font::Ui, x + 36.0, y + 3.0, x + width - side, y + 21.0, p.text);
            g.text(&f.folder, Font::Ui, x + 36.0, y + 19.0, x + width - side, y + 37.0, p.muted);
            if side > 0.0 {
                g.text(&f.when, Font::UiRight, x + width - side, y, x + width, y + 40.0, p.muted);
            }
            self.ui.hit(row[0], row[1], row[2], row[3], Hit::Cmd(id));
            y += 42.0;
        }
        let b = [x, y1 - 36.0, x + 250.0, y1 - 10.0];
        let on = self.settings.start_screen;
        let tick = [b[0], b[1] + 5.0, b[0] + 16.0, b[1] + 21.0];
        g.rounded(tick, 4.0, if on { p.accent } else { p.bg });
        if on {
            g.icon(0xE73E, tick, 10.0, p.on_accent);
        } else {
            g.rounded_frame(tick, 4.0, p.muted, 1.0);
        }
        g.text("시작할 때 이 화면 보이기", Font::Ui, b[0] + 24.0, b[1], b[2], b[3], p.text);
        self.ui.hit(b[0], b[1], b[2], b[3], Hit::Cmd(ID_START_ON_OPEN));
        g.pop_clip();
    }
}

/// Opens or closes the start screen.
pub fn toggle(a: &mut App) {
    a.start = match a.start.take() {
        Some(_) => None,
        None => Some(Start::new(&a.recent_files(), !a.smoke)),
    };
    a.place_editor();
    a.place_fields();
    a.invalidate();
}

/// Keys while the start screen shows; false for the keys that go to the sheet.
pub fn key(a: &mut App, vk: VIRTUAL_KEY) -> bool {
    let cards = a.cards();
    let Some(s) = a.start.as_mut() else { return false };
    let n = cards.len() + s.recent.len();
    let step = |s: &mut Start, by: i64| s.sel = Some(s.sel.map_or(if by > 0 { 0 } else { n - 1 }, |i| (i as i64 + by).rem_euclid(n as i64) as usize));
    match vk {
        VK_ESCAPE => toggle(a),
        VK_DOWN | VK_RIGHT => step(s, 1),
        VK_UP | VK_LEFT => step(s, -1),
        VK_RETURN => match s.sel {
            Some(i) => {
                let id = cards.get(i).map_or(ID_RECENT_BASE + i.saturating_sub(cards.len()), |c| c.0);
                post_command(a.hwnd, id);
            }
            None => toggle(a),
        },
        _ => return false,
    }
    a.invalidate();
    true
}

/// Commands that leave the start screen open: the rest work on the sheet under it. The ones that
/// open a document close it when the document is there.
pub fn keeps(id: usize) -> bool {
    matches!(
        id,
        ID_START
            | ID_START_ON_OPEN
            | ID_NEW
            | ID_OPEN
            | ID_SAMPLE_DEMO
            | ID_STEM
            | ID_DB_TEMPLATE
            | ID_BI_TEMPLATE
            | ID_DARK
            | ID_AUTO_UPDATE
            | ID_PALETTE
            | ID_FILE_MENU
            | ID_TABS_MENU
            | ID_CHECK_UPDATE
            | ID_ABOUT
            | ID_SETTINGS_PACKAGES
            | ID_PKG_MANAGE
            | ID_WASM_LOAD
            | super::extra::ID_HELP_FUNCS
            | super::extra::ID_HELP_KEYS
            | super::ID_STATUS_DETAILS
    ) || (ID_RECENT_BASE..ID_RECENT_BASE + 50).contains(&id)
        || (ID_MENU_BASE..ID_TAB_BASE).contains(&id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_fill_their_rows() {
        let last = card_box(5, 3, 10.0, 0.0, 860.0);
        assert!((last[2] - 870.0).abs() < 0.01 && last[1] == 76.0);
        assert!((0..5).all(|i| card_box(i, 2, 0.0, 0.0, 400.0)[2] <= 400.01));
    }

    #[test]
    fn times_are_local_and_readable() {
        let t = local_time(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000));
        assert!(t.starts_with("2023-11-1") && t.len() == 16, "{t}");
    }
}
