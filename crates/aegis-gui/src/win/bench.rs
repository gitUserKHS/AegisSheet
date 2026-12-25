//! `--paint-times <workbook>`: how long scrolling, moving and selecting take in a hidden window.

use super::*;
use std::time::Instant;

/// Runs `act` and paints, `n` times; prints the middle, the slow and the worst frame.
fn measure(a: &mut App, name: &str, n: usize, mut act: impl FnMut(&mut App, usize)) -> Result<(), String> {
    let (mut frames, mut acts, mut finish) = (Vec::with_capacity(n), 0.0, 0.0);
    for i in 0..n {
        let t = Instant::now();
        act(a, i);
        acts += t.elapsed().as_secs_f64() * 1000.0;
        a.paint().map_err(|e| e.to_string())?;
        finish += a.gfx.finish_ms;
        frames.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let first = frames[0];
    frames.sort_by(f64::total_cmp);
    let at = |p: f64| frames[((n - 1) as f64 * p) as usize];
    println!(
        "{name:<16} median {:7.2} ms   95% {:7.2}   worst {:7.2}   first {first:7.2}   input {:6.2}   finish {:6.2}",
        at(0.5),
        at(0.95),
        at(1.0),
        acts / n as f64,
        finish / n as f64
    );
    Ok(())
}

pub fn run(a: &mut App, path: &Path, sheet: Option<&str>) -> Result<(), String> {
    a.gfx.immediate = true;
    // a maximized window on a common large screen
    unsafe {
        SetWindowPos(a.hwnd, None, 0, 0, 2560, 1400, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE).map_err(|e| e.to_string())?;
    }
    let mut ks = KeyStore::new();
    let (wb, _) = files::load(path, &mut ks)?;
    a.open_workbook(wb, ks, Some(path.to_path_buf()));
    if let Some(i) = sheet.and_then(|s| a.view.wb.sheet_index(s)) {
        a.view.select_sheet(i);
    }
    a.layout();
    a.refresh(false);
    let l = a.lay();
    let (x, y) = (l.cells_x + l.cells_w / 2.0, l.cells_y + l.cells_h / 2.0);
    let shown = (a.view.visible_rows(l.cells_h).len(), a.view.visible_cols(l.cells_w).len());
    let (rows, cols) = a.view.used_size();
    println!("{rows} x {cols} cells, {} x {} shown", shown.0, shown.1);
    measure(a, "paint again", 100, |_, _| {})?;
    measure(a, "wheel down", 200, |a, _| a.on_wheel(x, y, -120))?;
    measure(a, "wheel up", 100, |a, _| a.on_wheel(x, y, 120))?;
    measure(a, "sideways", 20, |a, i| {
        a.view.scroll_by(0, if i < 10 { 1 } else { -1 });
        a.place_editor();
    })?;
    measure(a, "scroll bar", 50, |a, i| {
        a.view.top = rows * i as u64 / 50;
        a.place_editor();
    })?;
    a.view.select(CellCoord::new(1, 1), CellCoord::new(1, 1));
    a.refresh(true);
    measure(a, "arrow down", 200, |a, _| {
        a.grid_key(VK_DOWN);
    })?;
    a.view.select(CellCoord::new(1, 1), CellCoord::new(1, 1));
    a.refresh(true);
    measure(a, "select down", 30, |a, _| {
        a.view.move_by(1, 0, true);
        a.refresh(true);
    })?;
    a.view.select(CellCoord::new(0, 0), CellCoord::new(rows.max(1) - 1, cols.max(1) - 1));
    a.refresh(false);
    measure(a, "wheel, selected", 50, |a, i| a.on_wheel(x, y, if i % 2 == 0 { -120 } else { 120 }))?;
    // with what can be shown besides the sheet
    (a.ui.inspector, a.ui.ratio) = (true, 0.68);
    for (name, tab) in [("formula panel", inspect::Tab::Dag), ("history panel", inspect::Tab::History), ("audit panel", inspect::Tab::Audit)] {
        a.ui.tab = tab;
        a.view.select(CellCoord::new(1, 1), CellCoord::new(1, 1));
        a.refresh(true);
        measure(a, name, 40, |a, _| {
            a.grid_key(VK_DOWN);
        })?;
    }
    (a.ui.kpi, a.ui.profile) = (true, true);
    a.layout();
    measure(a, "numbers, wheel", 40, |a, _| a.on_wheel(x, y, -120))?;
    a.view.select(CellCoord::new(1, 1), CellCoord::new(1, 1));
    a.refresh(true);
    measure(a, "numbers, select", 20, |a, _| {
        a.view.move_by(1, 0, true);
        a.refresh(true);
    })
}
