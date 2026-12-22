//! Access-style commands of the `db` package: reading Access and SQLite files, writing SQLite,
//! editing the record on the selected row and the grouped report.

use super::form::{form, run_form_spec, Field};
use super::{screen, sys, with};
use aegis_core::CellCoord;
use std::path::Path;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{IDYES, MB_DEFBUTTON2, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MB_YESNO};

const READ_FILTERS: &[(&str, &str)] = &[("데이터베이스 (*.accdb; *.mdb; *.sqlite; *.db)", "*.accdb;*.mdb;*.sqlite;*.sqlite3;*.db"), ("모든 파일", "*.*")];

/// Adds the tables, relationships and queries of a database file to the open workbook.
pub fn import(hwnd: HWND) {
    let Some(path) = sys::file_dialog(hwnd, false, READ_FILTERS, "accdb", None) else { return };
    import_path(hwnd, &path);
}

fn import_path(hwnd: HWND, path: &Path) {
    let mut password: Option<String> = None;
    let imported = loop {
        match with(|a| aegis_db::import_database(&a.view.wb, path, password.as_deref())) {
            Some(Ok(imported)) => break imported,
            // jetdb says "password-protected" or "invalid password"
            Some(Err(e)) if e.contains("password") => {
                let Some((font, scale)) = with(|a| (a.font, a.scale())) else { return };
                let label = if password.is_some() { "암호가 틀렸습니다. 다시 입력하세요" } else { "데이터베이스 암호" };
                match sys::prompt(hwnd, "Access 데이터베이스 암호", label, "", true, font, scale) {
                    Some(p) => password = Some(p),
                    None => return,
                }
            }
            Some(Err(e)) => return sys::error(hwnd, &format!("가져오지 못했습니다:\n{e}")),
            None => return,
        }
    };
    let result = with(|a| {
        let first = imported.changes.new_sheets.first().cloned();
        a.view.change_layout("Import database", |wb| imported.apply(wb))?;
        a.view.touch();
        if let Some(i) = first.and_then(|s| a.view.wb.sheet_index(&s)) {
            a.view.select_sheet(i);
        }
        screen::check_pii(a);
        a.refresh(false);
        a.say(format!("가져왔습니다: {}", imported.summary()), false);
        Ok::<(), String>(())
    });
    match result {
        Some(Err(e)) => sys::error(hwnd, &format!("가져오지 못했습니다:\n{e}")),
        Some(Ok(())) if !imported.notes.is_empty() => {
            let shown: Vec<&str> = imported.notes.iter().take(15).map(String::as_str).collect();
            sys::message(hwnd, &shown.join("\n"), "가져오기 참고 사항", MB_OK | MB_ICONINFORMATION);
        }
        _ => {}
    }
}

pub fn export(hwnd: HWND) {
    let Some(name) = with(|a| a.view.path.as_ref().and_then(|p| p.file_stem()).and_then(|s| s.to_str()).unwrap_or("database").to_string()) else { return };
    let filters = [("SQLite 데이터베이스 (*.sqlite; *.db)", "*.sqlite;*.sqlite3;*.db")];
    let Some(path) = sys::file_dialog(hwnd, true, &filters, "sqlite", Some(&format!("{name}.sqlite"))) else { return };
    match with(|a| aegis_db::export_sqlite(&a.view.wb, &path)) {
        Some(Ok(notes)) => {
            with(|a| a.say(format!("SQLite로 내보냈습니다: {}", path.display()), false));
            if !notes.is_empty() {
                let shown: Vec<&str> = notes.iter().take(15).map(String::as_str).collect();
                sys::message(hwnd, &shown.join("\n"), "내보내기 참고 사항", MB_OK | MB_ICONINFORMATION);
            }
        }
        Some(Err(e)) => sys::error(hwnd, &format!("내보내지 못했습니다:\n{e}")),
        None => {}
    }
}

pub fn edit_record(hwnd: HWND) {
    let Some((sheet, row, spec, font, scale)) = with(|a| {
        let (sheet, row) = (a.view.sheet_name(), a.view.cursor.row);
        let spec = aegis_db::record_edit_form(&a.view.wb, &sheet, row);
        (sheet, row, spec, a.font, a.scale())
    }) else {
        return;
    };
    let spec = match spec {
        Ok(s) => s,
        Err(e) => return sys::error(hwnd, &format!("수정 폼을 열 수 없습니다:\n{e}")),
    };
    let Some(submission) = run_form_spec(hwnd, &spec, font, scale) else { return };
    with(|a| match aegis_db::stage_form_update(&mut a.view.wb, &sheet, row, &submission, "user") {
        Ok(out) => {
            a.view.touch();
            a.refresh(false);
            a.say(format!("수정 초안 '{}' 생성 ({}셀) — 검토 → AI 초안 검토에서 승인하세요", out.branch_name, out.staged_cells), false);
        }
        Err(e) => a.say(format!("레코드 수정 실패: {e}"), true),
    });
}

pub fn delete_record(hwnd: HWND) {
    let Some((sheet, row)) = with(|a| (a.view.sheet_name(), a.view.cursor.row)) else { return };
    let question = format!("'{sheet}' 표의 {}행 레코드를 지우는 초안을 만들까요?\n관계의 삭제 규칙(제한·연쇄·NULL)이 적용됩니다.", row + 1);
    if sys::message(hwnd, &question, "레코드 삭제", MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) != IDYES {
        return;
    }
    with(|a| match aegis_db::stage_record_delete(&mut a.view.wb, &sheet, row, "user") {
        Ok(out) => {
            a.view.touch();
            a.refresh(false);
            a.say(format!("삭제 초안 '{}' 생성 ({}행) — 검토 → AI 초안 검토에서 승인하세요", out.branch_name, out.affected_rows), false);
        }
        Err(e) => a.say(format!("레코드 삭제 실패: {e}"), true),
    });
}

pub fn group_report(hwnd: HWND) {
    let Some((sheet, headers, font, scale)) = with(|a| {
        let sh = a.view.sheet();
        let (_, cols) = sh.used_size();
        let headers: Vec<String> = if sh.names_are_titles() {
            (0..cols).map(|c| sh.column_title(c)).collect()
        } else {
            (0..cols).map(|c| sh.value(CellCoord::new(0, c)).display()).filter(|h| !h.is_empty()).collect()
        };
        (a.view.sheet_name(), headers, a.font, a.scale())
    }) else {
        return;
    };
    let mut fields = vec![
        Field::Info("그룹마다 머리글·상세·소계를, 끝에 총계를 넣은 보고서 시트를 만듭니다.".into()),
        Field::Text { label: "원본 DB 표 또는 저장 쿼리".into(), text: sheet.clone(), password: false },
        Field::Text {
            label: "묶음 기준 열 이름".into(), text: headers.get(1).or_else(|| headers.first()).cloned().unwrap_or_default(), password: false
        },
        Field::Text { label: "합계를 낼 열 이름 (쉼표로 여러 개)".into(), text: headers.last().cloned().unwrap_or_default(), password: false },
        Field::Text { label: "보고서 시트 이름".into(), text: format!("{sheet}_Report"), password: false },
    ];
    if !form(hwnd, "그룹 보고서", &mut fields, "만들기", font, scale) {
        return;
    }
    let totals: Vec<String> = fields[3].text().split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect();
    let (source, group, name) = (fields[1].text().trim().to_string(), fields[2].text().trim().to_string(), fields[4].text().trim().to_string());
    let result = with(|a| {
        let changes = aegis_db::grouped_report(&a.view.wb, &source, &group, &totals, &name)?;
        a.view.apply_changes("Grouped report", &changes)?;
        if let Some(i) = changes.new_sheets.first().and_then(|s| a.view.wb.sheet_index(s)) {
            a.view.select_sheet(i);
        }
        a.refresh(false);
        a.say("그룹 보고서를 만들었습니다 (Ctrl+Z로 되돌리기)", false);
        Ok::<(), String>(())
    });
    if let Some(Err(e)) = result {
        sys::error(hwnd, &format!("보고서를 만들지 못했습니다:\n{e}"));
    }
}
