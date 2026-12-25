//! Data-quality and performance commands: `validate-schema`, `optimize`, `import-jsonl` and
//! `bench` (the C++ `aegis_cli` showcase).

use crate::{load_any, render_grid, save_any, Fail, Opts};
use aegis_core::contract::{self, ContractReport};
use aegis_core::json::Json;
use aegis_core::optimize::{self, OptimizeOptions};
use aegis_core::sql::{self, SqlOptions};
use aegis_core::{samples, CellCoord, ColumnSchema, Decimal128, IsoDate, StrongType, Value, Workbook};
use aegis_io::{csv, jsonl};
use aegis_security::KeyStore;
use std::fmt::Write as _;
use std::path::Path;
use std::time::Instant;

/// An error that ends the command with exit code 1 (2 is kept for "found problems").
fn err1(msg: impl Into<String>) -> Fail {
    Fail { code: 1, out: String::new(), msg: msg.into() }
}

fn stem_of(path: &str, fallback: &str) -> String {
    Path::new(path).file_stem().and_then(|s| s.to_str()).map(str::trim).filter(|s| !s.is_empty()).unwrap_or(fallback).to_string()
}

fn sql_table(res: &sql::SqlResult, rows: usize) -> String {
    let mut grid = vec![res.columns.iter().map(|c| c.name.clone()).collect::<Vec<_>>()];
    grid.extend(res.rows.iter().map(|r| r.iter().map(|v| v.display()).collect()));
    render_grid(&grid, rows, false)
}

/// JSON has no dates, only text that says one: in the date columns of a contract that text is a date.
fn read_json_dates(wb: &mut Workbook, sheet: &str, columns: &[ColumnSchema]) {
    let Some(sh) = wb.sheet_mut(sheet) else { return };
    for c in 0..sh.columns.len() as u32 {
        let name = sh.columns[c as usize].name.trim().to_lowercase();
        if !columns.iter().any(|k| k.ty == StrongType::IsoDate && k.name.trim().to_lowercase() == name) {
            continue;
        }
        let dates: Vec<(CellCoord, IsoDate)> = sh
            .cells()
            .filter(|(at, _)| at.col == c)
            .filter_map(|(at, cell)| if let Value::Text(t) = &cell.value { Some((*at, IsoDate::parse(t.trim())?)) } else { None })
            .collect();
        for (at, d) in dates {
            sh.put_value(at, d.to_string(), Value::Date(d));
        }
    }
}

/// `aegis validate-schema <schema.json> <data> [--sheet S] [--output F] [--report F]`:
/// exit 0 when every row keeps the contract, 2 when rows were quarantined, 1 on errors.
pub fn validate_schema(o: &Opts) -> Result<String, Fail> {
    let (Some(schema_path), Some(data)) = (o.positional.get(1), o.positional.get(2)) else {
        return Err(err1("validate-schema needs <schema.json> <data.csv|.xlsx|.aegis|.jsonl>"));
    };
    let text = std::fs::read_to_string(schema_path).map_err(|e| err1(format!("{schema_path}: {e}")))?;
    let mut schema = contract::parse_schema(&text).map_err(|e| err1(format!("Schema error: {e}")))?;
    if let Some(s) = o.get("sheet") {
        schema.sheet = s.to_string();
    }
    let t0 = Instant::now();
    let mut ks = KeyStore::new();
    let (mut wb, sheet, header_rows) = if data.to_ascii_lowercase().ends_with(".csv") {
        if schema.header_rows > 1 {
            return Err(err1("CSV input supports at most one header row"));
        }
        let sheet = if schema.sheet.is_empty() { stem_of(data, "Data") } else { schema.sheet.clone() };
        let bytes = aegis_security::fs::read_limited(Path::new(data), 1 << 30).map_err(err1)?;
        let mut wb = Workbook::empty();
        let opts = csv::ImportOptions { has_header: schema.header_rows > 0, contract: schema.columns.clone(), ..Default::default() };
        csv::import(&mut wb, &sheet, &bytes, &opts).map_err(|e| err1(format!("Import failed: {e}")))?;
        (wb, sheet, 0) // the header row became the column names
    } else {
        let (mut wb, _) = load_any(Path::new(data), &mut ks).map_err(|e| err1(format!("Load failed: {e}")))?;
        let sheet = if schema.sheet.is_empty() {
            wb.sheets().first().map(|s| s.name.clone()).ok_or_else(|| err1("Workbook has no sheets"))?
        } else {
            schema.sheet.clone()
        };
        let lower = data.to_ascii_lowercase();
        if lower.ends_with(".jsonl") || lower.ends_with(".ndjson") {
            read_json_dates(&mut wb, &sheet, &schema.columns);
        }
        (wb, sheet, schema.header_rows)
    };
    if wb.sheet(&sheet).is_none() {
        return Err(err1(format!("Sheet not found: {sheet}")));
    }
    let rep: ContractReport = wb.enforce_contract(&sheet, header_rows, true, Some(&schema.columns)).map_err(|e| err1(format!("Validation failed: {e}")))?;
    let ms = t0.elapsed().as_secs_f64() * 1000.0;

    let mut out = format!("Schema contract check: {data} [{sheet}]\n");
    for c in &schema.columns {
        let _ = writeln!(out, "  {}: {}", c.name, contract::describe(c));
    }
    for w in &rep.warnings {
        let _ = writeln!(out, "  warning: {w}");
    }
    let _ = writeln!(
        out,
        "  rows checked     : {}\n  rows valid       : {}\n  rows quarantined : {}\n  elapsed          : {ms:.1} ms",
        rep.checked, rep.passed, rep.quarantined
    );
    for (col, n) in &rep.column_counts {
        let _ = writeln!(out, "    {col}: {n} violation(s)");
    }
    for q in rep.rows.iter().take(20) {
        let _ = writeln!(out, "  row {}: {}", q.source_row, q.reason);
    }
    if rep.rows.len() > 20 {
        let _ = writeln!(out, "  ... {} more", rep.rows.len() - 20);
    }
    if let Some(path) = o.get("report") {
        let mut root = Json::obj();
        root.set("input", Json::str(data.as_str()));
        root.set("sheet", Json::str(&sheet));
        root.set("checked", Json::Int(rep.checked as i64));
        root.set("valid", Json::Int(rep.passed as i64));
        root.set("quarantined", Json::Int(rep.quarantined as i64));
        let mut counts = Json::obj();
        for (col, n) in &rep.column_counts {
            counts.set(col, Json::Int(*n as i64));
        }
        root.set("violations_by_column", counts);
        let rows = rep
            .rows
            .iter()
            .map(|q| {
                let mut j = Json::obj();
                j.set("source_row", Json::Int(q.source_row as i64));
                j.set("reason", Json::str(&q.reason));
                j
            })
            .collect();
        root.set("violations", Json::Arr(rows));
        root.set("warnings", Json::Arr(rep.warnings.iter().map(Json::str).collect()));
        aegis_security::fs::atomic_write(Path::new(path), (root.dump_pretty(2) + "\n").as_bytes(), None)
            .map_err(|e| err1(format!("Cannot write report: {e}")))?;
    }
    if let Some(path) = o.get("output") {
        save_any(&wb, &ks, Path::new(path), o).map_err(|e| err1(format!("Save failed: {e}")))?;
        let q = if rep.quarantine_sheet.is_empty() { String::new() } else { format!(" (quarantine sheet: {})", rep.quarantine_sheet) };
        let _ = writeln!(out, "  wrote {path}{q}");
    }
    if rep.quarantined > 0 {
        return Err(Fail { code: 2, out, msg: format!("{} row(s) broke the contract", rep.quarantined) });
    }
    Ok(out)
}

/// `aegis optimize <file> [--dry-run] [--output F]`: removes bloat and rewrites slow formulas,
/// applied only when every value stays the same (exit 2 otherwise).
pub fn optimize(o: &Opts) -> Result<String, Fail> {
    let path = o.positional.get(1).ok_or_else(|| err1("optimize needs <input.xlsx|.aegis>"))?;
    let output = o.get("output");
    let dry_run = o.get("dry-run").is_some() || output.is_none();
    let mut ks = KeyStore::new();
    let (mut wb, _) = load_any(Path::new(path), &mut ks).map_err(|e| err1(format!("Load failed: {e}")))?;
    let rep = optimize::run(&mut wb, &OptimizeOptions { dry_run, ..Default::default() });
    let mut out = format!("AegisSheet Optimizer ({}): {path}\n", if dry_run { "DRY-RUN" } else { "APPLY" });
    for l in optimize::report_lines(&rep) {
        let _ = writeln!(out, "  {l}");
    }
    if !rep.ok || !rep.all_values_match {
        let msg = if rep.error.is_empty() { "some values would change; nothing was applied".to_string() } else { rep.error.clone() };
        return Err(Fail { code: 2, out, msg });
    }
    if let (false, Some(dst)) = (dry_run, output) {
        out.push_str(&save_any(&wb, &ks, Path::new(dst), o).map_err(|e| err1(format!("Save failed: {e}")))?);
    }
    Ok(out)
}

/// `aegis import-jsonl <in.jsonl> [--sheet S] [--no-flatten] [--sql "SELECT ..."] [--sql-sheet S]
/// [--output F]`
pub fn import_jsonl(o: &Opts) -> Result<String, Fail> {
    let path = o.positional.get(1).ok_or_else(|| err1("import-jsonl needs <in.jsonl|.ndjson>"))?;
    let sheet = o.get("sheet").map(str::to_string).unwrap_or_else(|| stem_of(path, "JsonlData"));
    let f = std::fs::File::open(path).map_err(|e| err1(format!("{path}: {e}")))?;
    let opts = jsonl::ImportOptions { flatten_nested: o.get("no-flatten").is_none(), ..Default::default() };
    let mut wb = Workbook::empty();
    let t0 = Instant::now();
    let rep = jsonl::import(&mut wb, &sheet, std::io::BufReader::new(f), &opts).map_err(|e| err1(format!("JSONL import failed: {e}")))?;
    let mut out = format!(
        "Stream-imported JSONL '{path}' -> [{sheet}]\n  rows loaded      : {}\n  columns created  : {}\n  malformed skipped: {}\n  elapsed          : {:.1} ms\n",
        rep.rows,
        rep.cols,
        rep.skipped,
        t0.elapsed().as_secs_f64() * 1000.0
    );
    for w in &rep.warnings {
        let _ = writeln!(out, "  warning: {w}");
    }
    if let Some(q) = o.get("sql") {
        let target = o.get("sql-sheet").unwrap_or("SqlView");
        let res = wb
            .bind_query(target, q, &SqlOptions { other: Some(aegis_db::run_common), ..Default::default() }, "cli")
            .map_err(|e| err1(format!("SQL error: {e}")))?;
        let _ = writeln!(out, "\nSQL Bound View [{target}] ({} rows, scanned {} in {:.1} ms):", res.rows.len(), res.rows_scanned, res.elapsed_ms);
        out.push_str(&sql_table(&res, o.rows));
    }
    if let Some(dst) = o.get("output") {
        out.push_str(&save_any(&wb, &KeyStore::new(), Path::new(dst), o).map_err(|e| err1(format!("Save failed: {e}")))?);
    }
    Ok(out)
}

/// `aegis bench [--size N]`: the 2,000,000-row columnar benchmark and engine showcase.
pub fn bench(o: &Opts) -> Result<String, Fail> {
    let n: u64 = o.get("size").map_or(Ok(2_000_000), str::parse).map_err(|_| err1("--size needs a number of rows"))?;
    if !(1..=10_000_000).contains(&n) {
        return Err(err1("--size must be between 1 and 10,000,000"));
    }
    let mut out = String::from(
        "====================================================================\n AegisSheet 2 (Rust) Engine Benchmark & Showcase\n====================================================================\n\n",
    );
    let mut wb = samples::demo_workbook();
    let t = Instant::now();
    samples::add_big_sheet(&mut wb, "BigData", n).map_err(err1)?;
    let load_ms = t.elapsed().as_secs_f64() * 1000.0;
    let data: Vec<f64> = (0..n).map(|i| ((i % 1000) + 1) as f64 * 1.5).collect();
    const ITERS: u32 = 10;
    let t = Instant::now();
    let mut scalar = 0.0;
    for _ in 0..ITERS {
        scalar = std::hint::black_box(&data).iter().fold(0.0, |s, v| s + v);
    }
    let scalar_ms = t.elapsed().as_secs_f64() * 1000.0 / ITERS as f64;
    let t = Instant::now();
    let mut lanes_sum = 0.0;
    for _ in 0..ITERS {
        let d = std::hint::black_box(&data);
        let mut lanes = [0.0f64; 8];
        let chunks = d.chunks_exact(8);
        let rest: f64 = chunks.remainder().iter().sum();
        for c in chunks {
            for (l, v) in lanes.iter_mut().zip(c) {
                *l += v;
            }
        }
        lanes_sum = lanes.iter().sum::<f64>() + rest;
    }
    let lanes_ms = t.elapsed().as_secs_f64() * 1000.0 / ITERS as f64;
    let (min, max) = data.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| (a.min(*v), b.max(*v)));
    let _ = writeln!(out, "[1] {n}-Row Columnar Sheet & 8-Lane Aggregation");
    let _ = writeln!(out, "  Load + recalc      : {load_ms:.2} ms (SUM/AVERAGE/MIN/MAX over A1:A{n})");
    let _ = writeln!(out, "  Memory estimate    : {:.2} MiB", optimize::estimate_memory(&wb) as f64 / (1024.0 * 1024.0));
    let _ = writeln!(out, "  Scalar sum (avg)   : {scalar_ms:.3} ms | Sum={scalar:.2}");
    let _ = writeln!(out, "  8-lane sum (avg)   : {lanes_ms:.3} ms | Sum={lanes_sum:.2} | Min={min:.2} | Max={max:.2}");
    let _ = writeln!(out, "  Speedup            : {:.2}x", if lanes_ms > 0.0 { scalar_ms / lanes_ms } else { 1.0 });
    let t = Instant::now();
    wb.set("BigData", CellCoord::new(0, 5), &format!("=SUM(A1:A{n})")).map_err(err1)?;
    wb.recalc();
    let _ =
        writeln!(out, "  Formula =SUM(A1:A{n}) -> {} ({:.2} ms)\n", wb.value("BigData", CellCoord::new(0, 5)).display(), t.elapsed().as_secs_f64() * 1000.0);

    let _ = writeln!(out, "[2] Strong Typing, Decimal128 & Unit Dimensional Analysis");
    let d = Decimal128::parse("0.1").and_then(|a| Decimal128::parse("0.2").and_then(|b| a.checked_add(&b)));
    let _ = writeln!(out, "  Decimal128(0.1) + Decimal128(0.2) = {} (exact)", d.map_or("?".into(), |v| v.to_string()));
    let _ = writeln!(out, "  Preserved OrderCode A1 = '{}', A5 = '{}'", wb.value_a1("Sales", "A1").display(), wb.value_a1("Sales", "A5").display());
    let _ = writeln!(out, "  Logistics Speed (325 km / 2.5 h) = {}", wb.value_a1("Logistics", "D1").display());
    wb.set_a1("Logistics", "D3", "=B1+C1").map_err(err1)?;
    wb.recalc();
    let _ = writeln!(out, "  Adding Distance(m) + Time(s) (=B1+C1) -> {}\n", wb.value_a1("Logistics", "D3").display());

    let _ = writeln!(out, "[3] SQL Engine (GROUP BY over Sales)");
    let q = "SELECT Region, COUNT(*) AS Orders, SUM(Revenue) AS TotalRevenue FROM Sales GROUP BY Region ORDER BY TotalRevenue DESC";
    match sql::execute(&wb, q, &SqlOptions::default()) {
        Ok(res) => out.push_str(&sql_table(&res, 20)),
        Err(e) => {
            let _ = writeln!(out, "  SQL error: {e}");
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use crate::dispatch;

    #[test]
    fn schema_exit_codes_optimize_and_bench() {
        let dir = std::env::temp_dir().join(format!("aegis_tools_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = |n: &str| dir.join(n).to_string_lossy().to_string();
        std::fs::write(p("s.json"), r#"{"columns":[{"name":"id","type":"Int64","unique":true}]}"#).unwrap();
        std::fs::write(p("ok.csv"), "id\n1\n2\n").unwrap();
        std::fs::write(p("bad.csv"), "id\n1\n1\n").unwrap();
        let run = |args: &[&str]| dispatch(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert!(run(&["validate-schema", &p("s.json"), &p("ok.csv")]).is_ok());
        assert_eq!(run(&["validate-schema", &p("s.json"), &p("bad.csv"), "--output", &p("q.aegis")]).err().map(|f| f.code), Some(2));
        assert_eq!(run(&["validate-schema", &p("none.json"), &p("ok.csv")]).err().map(|f| f.code), Some(1));
        assert!(run(&["optimize", &p("q.aegis")]).unwrap().contains("100% MATCH"));
        let out = run(&["bench", "--size", "100"]).unwrap();
        assert!(out.contains("0.3 (exact)") && out.contains("#UNIT!") && out.contains("Seoul"), "{out}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
