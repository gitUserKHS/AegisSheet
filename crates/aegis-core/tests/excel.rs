//! Excel functions against known results, and the behaviour of references that are computed.

use aegis_core::formula::functions::NAMES;
use aegis_core::formula::signatures::SIGNATURES;
use aegis_core::value::{CellCoord, Value};
use aegis_core::workbook::Workbook;

/// The displayed values of a sheet: `,` between columns, `;` between rows.
fn shown(wb: &Workbook, sheet: &str) -> String {
    let s = wb.sheet(sheet).unwrap();
    let (rows, cols) = s.used_size();
    let row = |r: u64| (0..cols).map(|c| wb.value(sheet, CellCoord::new(r, c)).display()).collect::<Vec<_>>().join(",");
    (0..rows).map(row).collect::<Vec<_>>().join(";")
}

fn same(got: &str, want: &str) -> bool {
    got == want || matches!((got.parse::<f64>(), want.parse::<f64>()), (Ok(a), Ok(b)) if (a - b).abs() <= 1e-7 * b.abs().max(1.0))
}

#[test]
fn formulas_give_the_expected_results() {
    let mut wb = Workbook::new();
    let mut testing = false;
    let mut bad = Vec::new();
    let mut count = 0;
    for line in include_str!("data/formulas.txt").lines().map(|l| l.trim_end_matches('\r')).filter(|l| !l.starts_with("# ")) {
        match line {
            "[data]" => {
                wb = Workbook::new();
                wb.add_sheet("D").unwrap();
                testing = false;
            }
            "[tests]" => testing = true,
            _ if !testing => {
                let (at, input) = line.split_once(": ").unwrap();
                wb.set_a1("D", at, input).unwrap();
            }
            _ => {
                let (formula, want) = line.split_once(" => ").unwrap();
                let mut wb = wb.clone();
                wb.add_sheet("T").unwrap();
                let got = match wb.set_a1("T", "A1", formula) {
                    Ok(_) => {
                        wb.recalc();
                        shown(&wb, "T")
                    }
                    Err(e) => format!("not accepted: {e}"),
                };
                count += 1;
                if !same(&got, want) {
                    bad.push(format!("{formula}\n   got {got:?} want {want:?}"));
                }
            }
        }
    }
    assert!(count > 300);
    assert!(bad.is_empty(), "{} of {count}:\n{}", bad.len(), bad.join("\n"));
}

/// XLOOKUP over a list of keys uses an index; every key must find what a lookup of its own finds.
#[test]
fn a_list_of_keys_finds_what_single_keys_find() {
    let mut wb = Workbook::new();
    let items = ["3", "apple", "APPLE", "3", "'3", "TRUE", "", "2026-01-02", "1.5", "kim", "0", "-0", "5 kg", "5000 g", "=1/0", "=NA()", "~a*", "a?"];
    for r in 0..120usize {
        let text = items[(r * 7 + r / 9) % items.len()];
        wb.set("Sheet1", CellCoord::new(r as u64, 0), &if r % 5 == 0 { format!("k{r}") } else { text.to_string() }).unwrap();
        wb.set("Sheet1", CellCoord::new(r as u64, 1), &format!("{r}")).unwrap();
        wb.set("Sheet1", CellCoord::new(r as u64, 3), &if r % 4 == 0 { format!("K{}", r + 1 - r % 3) } else { items[r % items.len()].to_string() }).unwrap();
        wb.set("Sheet1", CellCoord::new(r as u64, 5), &format!("=XLOOKUP(D{0},$A$1:$A$120,$B$1:$B$120,\"none\")", r + 1)).unwrap();
    }
    wb.set_a1("Sheet1", "E1", "=XLOOKUP(D1:D120,A1:A120,B1:B120,\"none\")").unwrap();
    wb.recalc();
    let mut found = 0;
    for r in 0..120 {
        let shown = |c: u32| wb.value("Sheet1", CellCoord::new(r, c)).display();
        assert_eq!(shown(4), shown(5), "key {:?}", shown(3));
        found += usize::from(shown(4).parse::<f64>().is_ok());
    }
    assert!(found > 40, "{found}");
}

/// Bond, depreciation, database and Korean text functions against answers read from Excel itself.
#[test]
fn answers_of_excel_itself() {
    let mut wb = Workbook::new();
    wb.add_sheet("D").unwrap();
    let mut testing = false;
    let mut cases = Vec::new();
    for line in include_str!("data/excel_answers.txt").lines().map(|l| l.trim_end_matches('\r')).filter(|l| !l.starts_with("# ")) {
        match line {
            "[data]" => testing = false,
            "[tests]" => testing = true,
            _ if !testing => {
                let (at, input) = line.split_once(": ").unwrap();
                wb.set_a1("D", at, input).unwrap();
            }
            _ => cases.push(line.split_once(" => ").unwrap()),
        }
    }
    assert!(cases.len() > 500);
    wb.add_sheet("T").unwrap();
    for (r, (formula, _)) in cases.iter().enumerate() {
        wb.set("T", CellCoord::new(r as u64, 0), formula).unwrap();
    }
    wb.recalc();
    let mut bad = Vec::new();
    for (r, (formula, want)) in cases.iter().enumerate() {
        let got = wb.value("T", CellCoord::new(r as u64, 0));
        let number = |t: &str| t.parse::<f64>().ok();
        let same = got.display() == *want || matches!((got.as_f64(), number(want)), (Some(a), Some(b)) if (a - b).abs() <= 1e-7 * b.abs().max(1.0));
        if !same {
            bad.push(format!("{formula}\n   got {:?} want {want:?}", got.display()));
        }
    }
    assert!(bad.is_empty(), "{} of {}:\n{}", bad.len(), cases.len(), bad.join("\n"));
}

#[test]
fn every_function_has_an_argument_hint() {
    let missing: Vec<&&str> = NAMES.iter().filter(|n| !SIGNATURES.iter().any(|s| s.0 == **n)).collect();
    assert!(missing.is_empty(), "{missing:?}");
    let mut names: Vec<&str> = SIGNATURES.iter().map(|s| s.0).collect();
    names.sort_unstable();
    let before = names.len();
    names.dedup();
    assert_eq!(before, names.len(), "a function is listed twice");
}

/// OFFSET and INDIRECT read cells the formula text does not name: they must be calculated first,
/// and an edit of such a cell must reach the formula.
#[test]
fn computed_references_are_recalculated() {
    let mut wb = Workbook::new();
    let s = wb.sheets()[0].name.clone();
    // the readers come before the cells they read
    for (at, v) in [("A1", "=OFFSET(C1,2,-2)"), ("A2", "=INDIRECT(\"A\"&4)"), ("A3", "=A5*2"), ("A4", "=A3+1"), ("A5", "10"), ("B1", "=SUM(A5:INDEX(A5:A9,2))")]
    {
        wb.set_a1(&s, at, v).unwrap();
    }
    wb.recalc();
    let show = |wb: &Workbook, at: &str| wb.value_a1(&s, at).display();
    assert_eq!([show(&wb, "A1"), show(&wb, "A2"), show(&wb, "B1")], ["20", "21", "10"]);
    wb.set_a1(&s, "A5", "50").unwrap();
    wb.set_a1(&s, "A6", "1").unwrap();
    wb.recalc();
    assert_eq!([show(&wb, "A1"), show(&wb, "A2"), show(&wb, "B1")], ["100", "101", "51"]);
}

#[test]
fn korean_sheet_names_up_to_31_characters() {
    let mut wb = Workbook::new();
    let name = "가".repeat(31);
    wb.add_sheet(&name).unwrap();
    assert!(wb.add_sheet(&"나".repeat(32)).is_err());
    wb.set_a1(&name, "A1", "7").unwrap();
    let first = wb.sheets()[0].name.clone();
    wb.set_a1(&first, "A1", &format!("={name}!A1*2")).unwrap();
    wb.recalc();
    assert_eq!(wb.value_a1(&first, "A1").display(), "14");
}

/// Cells read inside a LAMBDA with a name are inputs of the formulas that call it.
#[test]
fn named_functions_pass_on_their_inputs() {
    let mut wb = Workbook::new();
    let s = wb.sheets()[0].name.clone();
    wb.define_name("taxed", &format!("=LAMBDA(x,x*(1+{s}!$B$2))")).unwrap();
    for (at, v) in [("A1", "=taxed(100)"), ("B2", "=B3/100"), ("B3", "10")] {
        wb.set_a1(&s, at, v).unwrap();
    }
    wb.recalc();
    assert_eq!(wb.value_a1(&s, "A1").display(), "110");
    let (reads, _) = wb.formula_footprint(&s, "=taxed(1)").unwrap();
    assert!(reads.contains(&(s.clone(), 1, 1)), "{reads:?}");
}

/// Names may stand for several areas, also written the way Excel stores them.
#[test]
fn names_of_several_areas() {
    let mut wb = Workbook::new();
    let s = wb.sheets()[0].name.clone();
    for (at, v) in [("A1", "1"), ("A2", "2"), ("C1", "10"), ("C2", "20")] {
        wb.set_a1(&s, at, v).unwrap();
    }
    wb.define_name("both", &format!("={s}!$A$1:$A$2,{s}!$C$1:$C$2")).unwrap();
    wb.define_name("more", &format!("=(both,{s}!$A$2)")).unwrap();
    wb.define_name("total", "=LAMBDA(r,SUM(r))").unwrap();
    // names that lead back to themselves end in an error
    wb.define_name("ring", &format!("=(ring,{s}!$A$2)")).unwrap();
    wb.define_name("knot", &format!("=({s}!$A$2,SUM(knot))")).unwrap();
    let cells = [
        ("E1", "=SUM(both)"),
        ("E2", "=SUM(more)"),
        ("E3", "=AREAS(more)"),
        ("E4", "=LARGE(both,2)"),
        ("E5", "=SUM(ring)"),
        ("E6", "=SUM(knot)"),
        ("E7", "=both"),
        ("E8", "=LET(r,both,SUM(r))"),
        ("E9", "=total((both,A2))"),
    ];
    for (at, v) in cells {
        wb.set_a1(&s, at, v).unwrap();
    }
    wb.recalc();
    let at = |wb: &Workbook, a: &str| wb.value_a1(&s, a).display();
    assert_eq!((at(&wb, "E1"), at(&wb, "E2"), at(&wb, "E3"), at(&wb, "E4")), ("33".into(), "35".into(), "3".into(), "10".into()));
    assert!(at(&wb, "E5").starts_with('#') && at(&wb, "E6").starts_with('#'), "{} {}", at(&wb, "E5"), at(&wb, "E6"));
    assert_eq!(at(&wb, "E7"), "#VALUE!");
    assert_eq!((at(&wb, "E8"), at(&wb, "E9")), ("33".into(), "35".into()));
    // every area is an input
    wb.set_a1(&s, "C2", "120").unwrap();
    wb.recalc();
    assert_eq!((at(&wb, "E1"), at(&wb, "E4")), ("133".into(), "10".into()));
    assert_eq!((at(&wb, "E8"), at(&wb, "E9")), ("133".into(), "135".into()));
    let trace = wb.debug_formula(&s, CellCoord::from_a1("E2").unwrap()).unwrap();
    assert!(trace.trace.iter().any(|t| t.stack_top == "{3 areas}"));
    // a list needs references, and parentheses in a cell
    assert!(wb.set_a1(&s, "G1", "=SUM((1,2))").is_err());
    assert!(wb.set_a1(&s, "G1", "=A1,C1").is_err());
}

/// Excel 2016 (Korean) gives these for the same text in a cell.
#[test]
fn numbers_and_dates_in_text() {
    let mut wb = Workbook::new();
    let name = wb.sheets()[0].name.clone();
    let mut calc = |formula: &str, text: &str| {
        wb.set_a1(&name, "A1", &format!("'{text}")).unwrap();
        wb.set_a1(&name, "B1", formula).unwrap();
        wb.recalc();
        wb.value_a1(&name, "B1")
    };
    for (text, want) in [
        ("５", 5.0),
        ("１，２３４", 1234.0),
        ("－５", -5.0),
        ("５％", 0.05),
        ("（５）", -5.0),
        ("1 1/2", 1.5),
        ("26-1-31", 46053.0),
        ("2026/1", 46023.0),
        ("26-1-31 10:30", 46053.4375),
        ("１２：３０", 12.5 / 24.0),
    ] {
        for formula in ["=VALUE(A1)", "=A1*1"] {
            let got = calc(formula, text);
            assert!(got.as_f64().is_some_and(|v| (v - want).abs() < 1e-9), "{formula} {text}: {got:?}");
        }
    }
    let year = calc("=YEAR(TODAY())", "").as_f64().unwrap();
    for (text, day) in [("1/2", 2.0), ("13/1", 13.0)] {
        assert_eq!(calc("=A1-DATE(YEAR(TODAY()),1,0)", text).as_f64(), Some(day), "{text} {year}");
    }
    for text in ["2026.1.31", "1/32", "2/30", "1/2026", "010-1234-5678", "1 1/0", "a 1/2"] {
        assert_eq!(calc("=A1*1", text).display(), "#VALUE!", "{text}");
    }
    assert_eq!(calc("=YEAR(A1)", "2026.1.31").as_f64(), Some(2026.0), "a function that asks for a date reads it");
    assert_eq!(calc("=TIMEVALUE(A1)", "26-1-31 12:00").as_f64(), Some(0.5));
    // typed into a cell they stay text, never 13 or 2026
    for text in ["13/1", "2026/1", "5/ 1"] {
        assert_eq!(aegis_core::value::parse_input(text), Value::text(text));
    }
}

/// Thousands of formulas (every function with odd arguments, text and dates read as numbers, nested
/// formulas) keep the answers measured in Excel.
#[test]
fn measured_answers_stay_the_same() {
    let mut books: Vec<(Workbook, Vec<(&str, &str)>)> = Vec::new();
    let mut testing = false;
    for line in include_str!("data/excel_measured.txt").lines().filter(|l| !l.starts_with("# ")) {
        match line {
            "[data]" => {
                let mut wb = Workbook::new();
                wb.add_sheet("자료").unwrap();
                wb.add_sheet("T").unwrap();
                books.push((wb, Vec::new()));
                testing = false;
            }
            "[tests]" => testing = true,
            _ => {
                let (wb, tests) = books.last_mut().unwrap();
                if testing {
                    let (formula, want) = line.split_once('\t').unwrap();
                    wb.set("T", CellCoord::new(tests.len() as u64 * 60, 0), formula).unwrap();
                    tests.push((formula, want));
                } else {
                    let (at, input) = line.split_once(": ").unwrap();
                    wb.set_a1("자료", at, input).unwrap();
                }
            }
        }
    }
    let (mut count, mut bad) = (0, Vec::new());
    for (wb, tests) in &mut books {
        wb.recalc();
        for (i, (formula, want)) in tests.iter().enumerate() {
            let got = wb.value("T", CellCoord::new(i as u64 * 60, 0));
            // the character codes of Korean Windows, which other systems do not have
            if !cfg!(windows) && (formula.contains("CHAR(") || formula.contains("CODE(")) {
                continue;
            }
            let (kind, answer) = want.split_once(':').unwrap();
            let equal = match (&got, kind) {
                (Value::Text(_), "t") | (Value::Bool(_), "b") | (Value::Error(_), "e") => got.raw_string() == answer,
                (Value::Text(_) | Value::Bool(_) | Value::Error(_), _) => false,
                _ => {
                    let x = answer.parse::<f64>().unwrap_or(f64::NAN);
                    let v = if let Value::Date(d) = &got { Some(d.to_excel_serial()) } else { got.as_f64() };
                    kind == "n" && v.is_some_and(|v| (v - x).abs() <= 1e-8 * x.abs().max(1e-3))
                }
            };
            count += 1;
            if !equal {
                bad.push(format!("{formula}\n   got {got:?} want {want}"));
            }
        }
    }
    assert!(count > 4000);
    assert!(bad.is_empty(), "{} of {count}:\n{}", bad.len(), bad[..bad.len().min(40)].join("\n"));
}
