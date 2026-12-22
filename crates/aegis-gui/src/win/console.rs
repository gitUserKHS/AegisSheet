//! The command window of the `stata`, `matlab` and `db` packages: results on top, the script
//! below and a Run button. It stays open beside the sheet, and what a script changes is applied
//! as one undoable step. Scripts typed here have no access to files.

use super::form::{form, Field};
use super::sys::{pcwstr, set_window_text, wide, window_text, EM_SETSEL, WM_SETFONT};
use super::{with, App, Mode};
use aegis_core::changes::{ChangeSet, FileAccess, ScriptOutcome};
use aegis_core::value::{parse_input, Value};
use std::cell::Cell;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateFontW, DeleteObject, GetSysColorBrush, COLOR_BTNFACE, HFONT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, SetFocus, VK_CONTROL, VK_ESCAPE, VK_F5, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::*;

const ID_LANG: usize = 10;
const ID_RUN: usize = 11;
const ID_CLEAR: usize = 12;
const ID_RESET: usize = 13;
const ID_TO_SHEET: usize = 14;
const ID_OUTPUT: usize = 15;
const ID_CODE: usize = 16;
const CB_ADDSTRING: u32 = 0x0143;
const CB_GETCURSEL: u32 = 0x0147;
const CB_SETCURSEL: u32 = 0x014E;
const CBS_DROPDOWNLIST: u32 = 0x0003;
const CBN_SELCHANGE: usize = 1;
const BM_GETCHECK: u32 = 0x00F0;
const EM_SETLIMITTEXT: u32 = 0x00C5;
const EM_SCROLLCARET: u32 = 0x00B7;
/// Characters of results kept per language.
const LOG_LIMIT: usize = 200_000;
/// Rows of a query result printed in the window.
const SHOWN_ROWS: usize = 200;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Lang {
    #[default]
    Stata,
    Matlab,
    Sql,
}

impl Lang {
    const ALL: [Lang; 3] = [Lang::Stata, Lang::Matlab, Lang::Sql];

    fn index(self) -> usize {
        self as usize
    }

    fn title(self) -> &'static str {
        match self {
            Lang::Stata => "Stata",
            Lang::Matlab => "MATLAB",
            Lang::Sql => "SQL (Access)",
        }
    }

    fn intro(self) -> &'static str {
        match self {
            Lang::Stata => {
                "Stata 문법 명령 창입니다. 첫 명령은 지금 보는 시트를 읽습니다.\n\
                 예) summarize / regress y x1 x2, robust / scatter y x\n\
                 읽은 데이터는 메모리에 남습니다. 시트를 고쳤다면 use 시트이름, clear 로 다시 읽으세요."
            }
            Lang::Matlab => {
                "MATLAB 문법 명령 창입니다. 변수는 다음 실행에도 남습니다.\n\
                 예) A = readmatrix('Sheet1!A2:B10'); b = A \\ [1; 2]\n\
                 \x20   writematrix(A', 'Sheet1!E1') / plot(A(:,1), A(:,2))"
            }
            Lang::Sql => {
                "DB 표로 지정한 시트를 SQL로 다룹니다. 저장 쿼리는 이름만 입력해도 됩니다.\n\
                 SELECT, TRANSFORM … PIVOT, SELECT … INTO 새표\n\
                 INSERT / UPDATE / DELETE 는 바로 고치지 않고 초안을 만듭니다."
            }
        }
    }
}

/// What the command window keeps between runs. Another workbook starts it again.
#[derive(Default)]
pub struct Consoles {
    pub lang: Lang,
    stata: aegis_stata::Session,
    matlab: aegis_matlab::Session,
    code: [String; 3],
    log: [String; 3],
}

impl Consoles {
    /// Drops the data, variables and results, but keeps the typed scripts.
    pub fn forget(&mut self) {
        let code = std::mem::take(&mut self.code);
        *self = Consoles { lang: self.lang, code, ..Default::default() };
    }

    /// What the result box shows.
    pub fn shown(&self) -> String {
        let log = &self.log[self.lang.index()];
        if log.is_empty() {
            self.lang.intro().to_string()
        } else {
            log.clone()
        }
    }

    fn append(&mut self, lang: Lang, code: &str, result: &str) {
        let log = &mut self.log[lang.index()];
        for (i, line) in code.trim_end().lines().enumerate() {
            log.push_str(if i == 0 { ". " } else { "> " });
            log.push_str(line);
            log.push('\n');
        }
        if !result.trim().is_empty() {
            log.push_str(result.trim_end());
            log.push('\n');
        }
        log.push('\n');
        if log.len() > LOG_LIMIT {
            let mut cut = log.len() - LOG_LIMIT;
            while !log.is_char_boundary(cut) {
                cut += 1;
            }
            log.drain(..cut);
        }
    }
}

// ---- running ------------------------------------------------------------------------------------

/// Runs `code` against the workbook and adds the echo and the results to the window's log.
pub fn execute(a: &mut App, lang: Lang, code: &str, parameters: &[(String, Value)], to_sheet: bool) {
    if a.mode != Mode::Ready && !a.commit() {
        a.consoles.append(lang, code, "입력 중인 셀을 먼저 마치거나 Esc로 취소하세요.");
        return;
    }
    let sheet = a.view.sheet_name();
    let result = match lang {
        Lang::Stata => {
            let outcome = a.consoles.stata.run(code, Some(&a.view.wb), &sheet, FileAccess::None);
            finish(a, "Stata 명령", outcome)
        }
        Lang::Matlab => {
            let outcome = a.consoles.matlab.run(code, Some(&a.view.wb), &sheet, FileAccess::None);
            finish(a, "MATLAB 스크립트", outcome)
        }
        Lang::Sql => run_sql(a, code, parameters, to_sheet).unwrap_or_else(|e| format!("오류: {e}")),
    };
    a.consoles.append(lang, code, &result);
}

fn finish(a: &mut App, label: &str, outcome: ScriptOutcome) -> String {
    let mut text = outcome.output;
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    if let Some(e) = outcome.error {
        text.push_str(&format!("오류: {e}\n"));
        if !outcome.changes.is_empty() {
            text.push_str("오류가 있어 통합 문서는 바꾸지 않았습니다.\n");
        }
        return text;
    }
    match apply(a, label, &outcome.changes) {
        Ok(note) => text.push_str(&note),
        Err(e) => text.push_str(&format!("오류: 통합 문서에 반영하지 못했습니다: {e}")),
    }
    text
}

/// Applies a change set and shows the new graph or sheet.
fn apply(a: &mut App, label: &str, changes: &ChangeSet) -> Result<String, String> {
    if changes.is_empty() {
        return Ok(String::new());
    }
    let cells = a.view.apply_changes(label, changes)?;
    let created: Vec<&String> = changes.new_sheets.iter().chain(&changes.replaced_sheets).collect();
    let show = changes.charts.first().map(|c| &c.0).or_else(|| created.first().copied());
    if let Some(i) = show.and_then(|s| a.view.wb.sheet_index(s)) {
        a.view.select_sheet(i);
    }
    a.chart_sel = None;
    a.refresh(false);
    let mut note = format!("→ 통합 문서에 반영: 셀 {cells}개");
    if !created.is_empty() {
        note.push_str(&format!(", 시트 {}", created.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")));
    }
    if !changes.charts.is_empty() {
        note.push_str(&format!(", 차트 {}개", changes.charts.len()));
    }
    note.push_str(" (Ctrl+Z로 되돌리기)");
    Ok(note)
}

fn run_sql(a: &mut App, code: &str, parameters: &[(String, Value)], to_sheet: bool) -> Result<String, String> {
    let schema = aegis_db::load_schema(&a.view.wb);
    let sql = aegis_db::query::resolve_sql(&schema, code.trim()).to_string();
    match aegis_db::compat::statement_kind(&sql)?.as_str() {
        "INSERT" | "UPDATE" | "DELETE" => {
            let out = aegis_db::stage_sql_write_with(&mut a.view.wb, &sql, parameters, "user")?;
            a.view.touch();
            a.refresh(false);
            Ok(format!(
                "초안 '{}'을(를) 만들었습니다: {}행, {}셀. '검토 → AI 초안 검토'에서 승인하면 반영됩니다.",
                out.branch_name, out.affected_rows, out.staged_cells
            ))
        }
        "SELECT" if aegis_db::compat::make_table(&sql)?.is_some() => {
            let changes = aegis_db::make_table(&a.view.wb, &sql, parameters)?;
            apply(a, "SQL 새 표 만들기", &changes)
        }
        _ => {
            let result = aegis_db::run_query(&a.view.wb, &sql, parameters)?;
            let mut text = table_text(&result.to_table(), SHOWN_ROWS);
            text.push_str(&format!("({}행)\n", result.rows.len()));
            if to_sheet {
                let name = ChangeSet::default().unused_sheet_name(&a.view.wb, "Query");
                text.push_str(&apply(a, "SQL 결과 시트", &aegis_db::result_sheet(&name, &result))?);
            }
            Ok(text)
        }
    }
}

/// Columns a character takes in a fixed-width font.
fn char_width(c: char) -> usize {
    match u32::from(c) {
        0x1100..=0x115F | 0x2E80..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6 => 2,
        _ => 1,
    }
}

/// A header row and records as aligned text.
fn table_text(table: &[Vec<Value>], limit: usize) -> String {
    let rows: Vec<Vec<String>> = table.iter().take(limit + 1).map(|r| r.iter().map(|v| v.display().replace(['\r', '\n', '\t'], " ")).collect()).collect();
    let width = |s: &str| s.chars().map(char_width).sum::<usize>();
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> = (0..columns).map(|c| rows.iter().filter_map(|r| r.get(c)).map(|s| width(s)).max().unwrap_or(0).min(40)).collect();
    let mut out = String::new();
    for (i, row) in rows.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            let pad = widths[c].saturating_sub(width(cell));
            out.push_str(cell);
            out.push_str(&" ".repeat(pad + 2));
        }
        out.truncate(out.trim_end_matches(' ').len());
        out.push('\n');
        if i == 0 {
            out.push_str(&"-".repeat(widths.iter().map(|w| w + 2).sum::<usize>().saturating_sub(2).max(1)));
            out.push('\n');
        }
    }
    if table.len() > limit + 1 {
        out.push_str(&format!("… 처음 {limit}행만 표시합니다. '결과를 새 시트에'를 켜면 전부 볼 수 있습니다.\n"));
    }
    out
}

// ---- the window ---------------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Controls {
    window: HWND,
    owner: HWND,
    lang: HWND,
    run: HWND,
    clear: HWND,
    reset: HWND,
    to_sheet: HWND,
    output: HWND,
    code: HWND,
    mono: HFONT,
    scale: f32,
}

thread_local! {
    static WINDOW: Cell<Option<Controls>> = const { Cell::new(None) };
}

/// Edit boxes want CR LF line ends.
fn crlf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\n', "\r\n")
}

/// Puts the log and the script of the current language into the boxes.
fn load(c: &Controls, consoles: &Consoles) {
    unsafe {
        SendMessageW(c.lang, CB_SETCURSEL, WPARAM(consoles.lang.index()), LPARAM(0));
        let _ = ShowWindow(c.to_sheet, if consoles.lang == Lang::Sql { SW_SHOWNA } else { SW_HIDE });
    }
    set_window_text(c.code, &crlf(&consoles.code[consoles.lang.index()]));
    show_output(c, &consoles.shown());
    set_window_text(c.window, &format!("{} 명령 창 — AegisSheet", consoles.lang.title()));
}

fn show_output(c: &Controls, text: &str) {
    let text = crlf(text);
    set_window_text(c.output, &text);
    // keep the end of the log in view
    let end = text.encode_utf16().count();
    unsafe {
        SendMessageW(c.output, EM_SETSEL, WPARAM(end), LPARAM(end as isize));
        SendMessageW(c.output, EM_SCROLLCARET, WPARAM(0), LPARAM(0));
    }
}

/// Opens (or brings back) the command window for `lang`.
pub fn open(owner: HWND, lang: Lang) {
    let controls = match WINDOW.get() {
        Some(c) => c,
        None => {
            let Some((font, scale)) = with(|a| (a.font, a.scale())) else { return };
            let Some(c) = create(owner, font, scale) else { return };
            c
        }
    };
    remember_code(&controls);
    with(|a| {
        a.consoles.lang = lang;
        load(&controls, &a.consoles);
    });
    unsafe {
        let _ = ShowWindow(controls.window, SW_SHOW);
        let _ = SetFocus(controls.code);
    }
}

fn remember_code(c: &Controls) {
    let text = window_text(c.code).replace("\r\n", "\n");
    // the box is empty before the first load; keep what was typed earlier
    if !text.is_empty() {
        with(|a| {
            let i = a.consoles.lang.index();
            a.consoles.code[i] = text;
        });
    }
}

/// Builds the window without showing it.
fn create(owner: HWND, font: HFONT, scale: f32) -> Option<Controls> {
    unsafe {
        let inst = GetModuleHandleW(None).ok()?;
        let class = w!("AegisConsole");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: inst.into(),
            lpszClassName: class,
            hbrBackground: GetSysColorBrush(COLOR_BTNFACE),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let px = |v: f32| (v * scale).round() as i32;
        let mut r = RECT::default();
        let _ = GetWindowRect(owner, &mut r);
        let (w, h) = (px(720.0), px(560.0));
        let (x, y) = ((r.right - w - px(32.0)).max(0), (r.top + px(96.0)).max(0));
        let window =
            CreateWindowExW(WINDOW_EX_STYLE(0), class, w!("명령 창"), WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, x, y, w, h, owner, None, inst, None).ok()?;
        // a fixed-width font that has Hangul, so that tables with Korean text stay aligned
        let mono = CreateFontW(-px(15.0), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, w!("GulimChe"));
        let child = |cls: PCWSTR, text: &str, style: WINDOW_STYLE, ex: WINDOW_EX_STYLE, id: usize, face: HFONT| {
            let t = wide(text);
            let hwnd =
                CreateWindowExW(ex, cls, pcwstr(&t), WS_CHILD | WS_VISIBLE | style, 0, 0, 10, 10, window, HMENU(id as _), inst, None).unwrap_or_default();
            SendMessageW(hwnd, WM_SETFONT, WPARAM(face.0 as usize), LPARAM(1));
            hwnd
        };
        let lang = child(w!("COMBOBOX"), "", WINDOW_STYLE(CBS_DROPDOWNLIST) | WS_TABSTOP, WINDOW_EX_STYLE(0), ID_LANG, font);
        for l in Lang::ALL {
            let t = wide(l.title());
            SendMessageW(lang, CB_ADDSTRING, WPARAM(0), LPARAM(t.as_ptr() as isize));
        }
        let button = |text: &str, id: usize| child(w!("BUTTON"), text, WS_TABSTOP, WINDOW_EX_STYLE(0), id, font);
        let run = button("실행 (Ctrl+Enter)", ID_RUN);
        let clear = button("결과 지우기", ID_CLEAR);
        let reset = button("처음부터", ID_RESET);
        let to_sheet = child(w!("BUTTON"), "결과를 새 시트에", WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP, WINDOW_EX_STYLE(0), ID_TO_SHEET, font);
        let multiline = WINDOW_STYLE((ES_MULTILINE | ES_AUTOVSCROLL | ES_AUTOHSCROLL) as u32) | WS_VSCROLL | WS_HSCROLL | WS_TABSTOP;
        let read_only = multiline | WINDOW_STYLE(ES_READONLY as u32);
        // the script box is created first among the two so that Tab reaches it from the buttons
        let code = child(w!("EDIT"), "", multiline | WINDOW_STYLE(ES_WANTRETURN as u32), WS_EX_CLIENTEDGE, ID_CODE, mono);
        let output = child(w!("EDIT"), "", read_only, WS_EX_CLIENTEDGE, ID_OUTPUT, mono);
        for e in [code, output] {
            SendMessageW(e, EM_SETLIMITTEXT, WPARAM(2_000_000), LPARAM(0));
        }
        let controls = Controls { window, owner, lang, run, clear, reset, to_sheet, output, code, mono, scale };
        WINDOW.set(Some(controls));
        layout(&controls);
        super::theme::apply(window);
        Some(controls)
    }
}

/// Gives the window the theme chosen in the app.
pub fn apply_theme() {
    if let Some(c) = WINDOW.get() {
        super::theme::apply(c.window);
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::RedrawWindow(
                c.window,
                None,
                None,
                windows::Win32::Graphics::Gdi::RDW_INVALIDATE | windows::Win32::Graphics::Gdi::RDW_ERASE | windows::Win32::Graphics::Gdi::RDW_ALLCHILDREN,
            );
        }
    }
}

fn layout(c: &Controls) {
    let px = |v: f32| (v * c.scale).round() as i32;
    let mut r = RECT::default();
    unsafe {
        let _ = GetClientRect(c.window, &mut r);
        let (w, h) = (r.right, r.bottom);
        let put = |hwnd: HWND, x: i32, y: i32, cw: i32, ch: i32| {
            let _ = MoveWindow(hwnd, x, y, cw.max(0), ch.max(0), true);
        };
        let (m, row) = (px(8.0), px(28.0));
        // the height of a combo box includes its opened list
        put(c.lang, m, m + px(2.0), px(130.0), px(200.0));
        put(c.run, px(146.0), m, px(130.0), row);
        put(c.clear, px(282.0), m, px(92.0), row);
        put(c.reset, px(380.0), m, px(80.0), row);
        put(c.to_sheet, px(472.0), m, px(150.0), row);
        let top = m + row + m;
        let code_h = ((h - top) * 36 / 100).max(px(90.0));
        put(c.output, m, top, w - 2 * m, h - top - code_h - 2 * m);
        put(c.code, m, h - code_h - m, w - 2 * m, code_h);
    }
}

/// Runs what is in the script box, asking for query parameters first.
fn run_clicked(c: &Controls) {
    let code = window_text(c.code).replace("\r\n", "\n");
    if code.trim().is_empty() {
        return;
    }
    remember_code(c);
    let Some((lang, font)) = with(|a| (a.consoles.lang, a.font)) else { return };
    let mut parameters = Vec::new();
    if lang == Lang::Sql {
        let names = with(|a| aegis_db::query_parameters(&a.view.wb, code.trim()).unwrap_or_default()).unwrap_or_default();
        if !names.is_empty() {
            let mut fields: Vec<Field> = names.iter().map(|n| Field::Text { label: n.clone(), text: String::new(), password: false }).collect();
            if !form(c.window, "쿼리 매개 변수", &mut fields, "실행", font, c.scale) {
                return;
            }
            parameters = names.into_iter().zip(&fields).map(|(n, f)| (n, parse_input(f.text()))).collect();
        }
    }
    let to_sheet = unsafe { SendMessageW(c.to_sheet, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1 };
    unsafe {
        let previous = SetCursor(LoadCursorW(None, IDC_WAIT).unwrap_or_default());
        with(|a| {
            execute(a, lang, &code, &parameters, to_sheet);
            show_output(c, &a.consoles.shown());
        });
        SetCursor(previous);
        let _ = SetFocus(c.code);
    }
}

fn hide(c: &Controls) {
    remember_code(c);
    unsafe {
        let _ = ShowWindow(c.window, SW_HIDE);
        let _ = SetFocus(c.owner);
    }
}

/// Shows the current state again after the app dropped it (another workbook was opened).
pub fn reload(a: &App) {
    if let Some(c) = WINDOW.get() {
        load(&c, &a.consoles);
    }
}

/// Keys of the command window, taken before the main message loop dispatches them.
pub fn pre_translate(msg: &MSG) -> bool {
    let Some(c) = WINDOW.get() else { return false };
    unsafe {
        if msg.hwnd != c.window && !IsChild(c.window, msg.hwnd).as_bool() {
            return false;
        }
        if msg.message == WM_KEYDOWN {
            let key = msg.wParam.0;
            let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
            if key == VK_F5.0 as usize || (ctrl && key == VK_RETURN.0 as usize) {
                run_clicked(&c);
                return true;
            }
            if key == VK_ESCAPE.0 as usize {
                hide(&c);
                return true;
            }
        }
        IsDialogMessageW(c.window, msg).as_bool()
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let controls = WINDOW.get().filter(|c| c.window == hwnd);
    if let Some(answer) = super::theme::dialog_message(hwnd, msg, wp) {
        return answer;
    }
    match (msg, controls) {
        (WM_SIZE, Some(c)) => {
            layout(&c);
            return LRESULT(0);
        }
        (WM_GETMINMAXINFO, _) => {
            let info = lp.0 as *mut MINMAXINFO;
            if let Some(info) = info.as_mut() {
                let scale = controls.map_or(1.0, |c| c.scale);
                info.ptMinTrackSize.x = (640.0 * scale) as i32;
                info.ptMinTrackSize.y = (320.0 * scale) as i32;
            }
            return LRESULT(0);
        }
        (WM_COMMAND, Some(c)) => {
            let (id, code) = (wp.0 & 0xFFFF, (wp.0 >> 16) & 0xFFFF);
            match id {
                ID_RUN => run_clicked(&c),
                ID_CLEAR | ID_RESET => {
                    remember_code(&c);
                    with(|a| {
                        if id == ID_RESET {
                            a.consoles.forget();
                        } else {
                            let i = a.consoles.lang.index();
                            a.consoles.log[i].clear();
                        }
                        load(&c, &a.consoles);
                    });
                }
                ID_LANG if code == CBN_SELCHANGE => {
                    let pick = SendMessageW(c.lang, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
                    if let Some(&lang) = usize::try_from(pick).ok().and_then(|i| Lang::ALL.get(i)) {
                        remember_code(&c);
                        with(|a| {
                            a.consoles.lang = lang;
                            load(&c, &a.consoles);
                        });
                    }
                }
                _ => {}
            }
            return LRESULT(0);
        }
        (WM_CLOSE, Some(c)) => {
            hide(&c);
            return LRESULT(0);
        }
        (WM_DESTROY, Some(c)) => {
            let _ = DeleteObject(c.mono);
            WINDOW.set(None);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

/// Used by `--smoke-test`: builds the window hidden, checks its boxes and removes it.
pub fn smoke(a: &mut App) -> Result<(), String> {
    let c = create(a.hwnd, a.font, a.scale()).ok_or("the command window could not be created")?;
    let check = (|| {
        a.consoles.lang = Lang::Matlab;
        load(&c, &a.consoles);
        if window_text(c.lang) != Lang::Matlab.title() {
            return Err(format!("the language box shows '{}'", window_text(c.lang)));
        }
        execute(a, Lang::Matlab, "x = [1 2 3] * 2", &[], false);
        show_output(&c, &a.consoles.shown());
        if !window_text(c.output).contains("2  4  6") {
            return Err(format!("command window output is wrong: {}", window_text(c.output)));
        }
        Ok(())
    })();
    unsafe {
        let _ = DestroyWindow(c.window);
    }
    a.consoles.forget();
    check
}
