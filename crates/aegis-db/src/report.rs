//! Grouped report, as in Access: detail records under each group with subtotals and a grand total.

use crate::query::run_query;
use aegis_core::changes::ChangeSet;
use aegis_core::present::{Area, CellStyle};
use aegis_core::value::{col_name, CellCoord, Value};
use aegis_core::{Workbook, LOCKED_TEXT};

/// Builds a report sheet over a table or saved query, grouped by `group_by`, totalling `totals`.
pub fn grouped_report(wb: &Workbook, source: &str, group_by: &str, totals: &[String], report_sheet: &str) -> Result<ChangeSet, String> {
    let quoted = format!("\"{}\"", source.replace('"', "\"\""));
    let result = run_query(wb, &format!("SELECT * FROM {quoted}"), &[])?;
    let find = |name: &str| result.columns.iter().position(|c| c.eq_ignore_ascii_case(name.trim())).ok_or_else(|| format!("'{source}' has no column '{name}'"));
    let group = find(group_by)?;
    let sums: Vec<usize> = totals.iter().map(|t| find(t)).collect::<Result<_, _>>()?;
    if result.rows.is_empty() {
        return Err(format!("'{source}' has no records"));
    }
    // an encrypted column arrives as `****`, whose sum is no sum
    let hidden: Vec<bool> = (0..result.columns.len()).map(|c| result.rows.iter().any(|r| matches!(&r[c], Value::Text(t) if &**t == LOCKED_TEXT))).collect();
    // the grouping column is shown in the group titles, not in every record
    let shown: Vec<usize> = (0..result.columns.len()).filter(|&c| c != group).collect();
    if shown.is_empty() {
        return Err("a report needs at least one column besides the grouping column".into());
    }
    let mut order: Vec<usize> = (0..result.rows.len()).collect();
    order.sort_by(|&a, &b| {
        let (x, y) = (&result.rows[a][group], &result.rows[b][group]);
        match (x.as_f64(), y.as_f64()) {
            (Some(p), Some(q)) => p.total_cmp(&q),
            _ => x.display().to_lowercase().cmp(&y.display().to_lowercase()),
        }
    });

    let mut changes = ChangeSet::default();
    let sheet = changes.unused_sheet_name(wb, report_sheet);
    changes.new_sheets.push(sheet.clone());
    let width = shown.len().max(2) as u32;
    let bold = CellStyle { bold: true, ..Default::default() };
    let shade = CellStyle { bold: true, fill_color: Some(0x00E7_EEF7), ..Default::default() };
    let style = |changes: &mut ChangeSet, row: u64, s: &CellStyle| {
        changes.styles.push((sheet.clone(), Area::new(CellCoord::new(row, 0), CellCoord::new(row, width - 1)), s.clone()));
    };
    changes.write(&sheet, CellCoord::new(0, 0), &Value::text(format!("{source} — {}별 보고서", result.columns[group])));
    style(&mut changes, 0, &bold);
    for (c, &i) in shown.iter().enumerate() {
        changes.write(&sheet, CellCoord::new(1, c as u32), &Value::text(result.columns[i].clone()));
    }
    style(&mut changes, 1, &shade);

    let mut row = 2u64;
    let mut subtotal_rows = Vec::new();
    let mut i = 0;
    while i < order.len() {
        let key = result.rows[order[i]][group].display();
        let mut j = i;
        while j < order.len() && result.rows[order[j]][group].display().eq_ignore_ascii_case(&key) {
            j += 1;
        }
        let title = format!("{}: {} ({}건)", result.columns[group], if key.is_empty() { "(없음)" } else { &key }, j - i);
        changes.write(&sheet, CellCoord::new(row, 0), &Value::text(title));
        style(&mut changes, row, &bold);
        row += 1;
        let first = row;
        for &r in &order[i..j] {
            for (c, &col) in shown.iter().enumerate() {
                changes.write(&sheet, CellCoord::new(row, c as u32), &result.rows[r][col]);
            }
            row += 1;
        }
        if !sums.is_empty() {
            if shown.first().is_some_and(|c| !sums.contains(c)) {
                changes.write(&sheet, CellCoord::new(row, 0), &Value::text("소계"));
            }
            for (c, col) in shown.iter().enumerate() {
                if !sums.contains(col) {
                    continue;
                }
                if hidden[*col] {
                    changes.write(&sheet, CellCoord::new(row, c as u32), &Value::text(LOCKED_TEXT));
                } else {
                    let letter = col_name(c as u32);
                    changes.write_input(&sheet, CellCoord::new(row, c as u32), format!("=SUM({letter}{}:{letter}{row})", first + 1));
                }
            }
            style(&mut changes, row, &shade);
            subtotal_rows.push(row);
            row += 1;
        }
        row += 1;
        i = j;
    }
    if !sums.is_empty() {
        if shown.first().is_some_and(|c| !sums.contains(c)) {
            changes.write(&sheet, CellCoord::new(row, 0), &Value::text("총계"));
        }
        for (c, col) in shown.iter().enumerate() {
            if !sums.contains(col) {
                continue;
            }
            let at = CellCoord::new(row, c as u32);
            if hidden[*col] {
                changes.write(&sheet, at, &Value::text(LOCKED_TEXT));
            } else if subtotal_rows.len() <= 200 {
                let letter = col_name(c as u32);
                let cells: Vec<String> = subtotal_rows.iter().map(|r| format!("{letter}{}", r + 1)).collect();
                changes.write_input(&sheet, at, format!("=SUM({})", cells.join(",")));
            } else {
                // too many groups for one formula: the value as it is now
                let total: f64 = result.rows.iter().filter_map(|r| r[*col].as_f64()).sum();
                changes.write(&sheet, at, &Value::num(total));
            }
        }
        style(&mut changes, row, &shade);
    }
    Ok(changes)
}
