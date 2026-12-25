//! What an encrypted column holds must not leave through the results of formulas that read it.

use aegis_core::pivot::{PivotMore, PivotOp, PivotOrder, PivotTable};
use aegis_core::present::{Area, Chart, ChartKind};
use aegis_core::{CellCoord, Value, Workbook, LOCKED_TEXT};
use aegis_io::{aegis, csv, xlsx};
use aegis_security::keystore::{KeyStore, TitleRow, MIN_KDF_ITERATIONS};

const PASS: &str = "correct horse";

fn at(a1: &str) -> CellCoord {
    CellCoord::from_a1(a1).unwrap()
}

/// Every part of a file as text (`.aegis` v3 and `.xlsx` are ZIP archives).
fn text_of(bytes: &[u8]) -> String {
    match aegis_io::zip::unpack(bytes, &Default::default()) {
        Ok(parts) => parts.iter().map(|p| String::from_utf8_lossy(&p.data).into_owned()).collect(),
        Err(_) => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Names in A and pay in B, both encrypted and unlocked, with formulas over them. Every value to
/// hide contains `Kim` or `777`.
fn payroll() -> (Workbook, KeyStore) {
    let mut wb = Workbook::new();
    let cells = [
        ("A1", "name"),
        ("B1", "pay"),
        ("C1", "mirror"),
        ("D1", "team"),
        ("A2", "Kim-1"),
        ("B2", "7771"),
        ("A3", "Kim-2"),
        ("B3", "7772"),
        ("C2", "=A2"),
        ("C3", "=C2&\"!\""),
        ("D2", "x"),
        ("D3", "y"),
        ("F1", "=H1"),
        ("H1", "=SUM(B2:B3)*0+7773"),
        ("F2", "=A1&\"-title\""),
        ("F3", "=COUNTA(D2:D3)"),
        ("J1", "=SORT(A2:A3,1,-1)"),
        ("K2", "=J2"),
        ("L1", "=who"),
    ];
    for (a, t) in cells {
        wb.set_a1("Sheet1", a, t).unwrap();
    }
    wb.define_name("who", "=Sheet1!$A$3").unwrap();
    wb.add_sheet("Other").unwrap();
    wb.set_a1("Other", "A1", "=Sheet1!K2").unwrap();
    wb.recalc();
    assert_eq!(wb.value_a1("Other", "A1").display(), "Kim-1");
    assert_eq!(wb.value_a1("Sheet1", "L1").display(), "Kim-2");
    let mut ks = KeyStore::new();
    ks.create_key("k", PASS, MIN_KDF_ITERATIONS).unwrap();
    for c in [0, 1] {
        ks.encrypt_column_titled(&mut wb, "Sheet1", c, "k", TitleRow::At(0)).unwrap();
    }
    wb.recalc();
    (wb, ks)
}

fn clean(text: &str) -> bool {
    !text.contains("Kim") && !text.contains("777")
}

#[test]
fn formulas_that_read_encrypted_columns_are_found() {
    if !aegis_security::sys::available() {
        return;
    }
    let (wb, _) = payroll();
    let (secret, sh) = (wb.secret_results(), wb.sheet("Sheet1").unwrap());
    for a in ["C2", "C3", "F1", "H1", "J1", "J2", "K2", "L1"] {
        assert!(secret.has(sh, at(a)), "{a}");
    }
    // the readable title and other columns are no secret
    for a in ["A1", "D2", "F2", "F3", "J3"] {
        assert!(!secret.has(sh, at(a)), "{a}");
    }
    assert!(secret.has(wb.sheet("Other").unwrap(), at("A1")));
    assert!(secret.any_in(sh, at("I2"), at("J2")) && !secret.any_in(sh, at("D1"), at("D9")));
    assert!(Workbook::new().secret_results().is_empty());

    // a table given by name, here without the package that knows the function; circles end too
    let mut wb = wb;
    wb.add_sheet("Other2").unwrap();
    let cells = [
        ("M1", "=M2+1"),
        ("M2", "=DB.SUM(\"sheet1\",\"mirror\")"),
        // the name of the table is in a cell
        ("M4", "=DB.SUM(P1,\"mirror\",\"team\",\"Other2\")"),
        ("N1", "=DB.SUM(\"Other2\",\"mirror\")"),
        ("N2", "=DB.SQL(\"SELECT * FROM t\",Other2!A1:B3)"),
        ("N3", "=DB.COUNT(Other2!A1:B3,\"Sheet1\")"),
        ("N4", "=N5+P1"),
        ("N5", "=N4"),
        ("P1", "Sheet1"),
    ];
    for (a, t) in cells {
        wb.set_a1("Other", a, t).unwrap();
    }
    wb.recalc();
    let (secret, sh) = (wb.secret_results(), wb.sheet("Other").unwrap());
    for a in ["M1", "M2", "M4"] {
        assert!(secret.has(sh, at(a)), "{a}");
    }
    for a in ["N1", "N2", "N3", "N4", "N5"] {
        assert!(!secret.has(sh, at(a)), "{a}");
    }
}

#[test]
fn an_aegis_file_saved_unlocked_holds_no_results_of_encrypted_columns() {
    if !aegis_security::sys::available() {
        return;
    }
    let (wb, ks) = payroll();
    for v in [aegis::Version::V2, aegis::Version::V3] {
        let bytes = aegis::to_bytes(&wb, &ks, v).unwrap();
        let text = text_of(&bytes);
        // `777` is in the text of a formula
        // as words: the ciphertext is random hexadecimal and may hold the same digits
        assert!(!text.split(|c: char| !c.is_alphanumeric()).any(|w| ["Kim", "7771", "7772"].contains(&w)), "{text}");
        assert!(text.contains("name-title"), "other results are saved");
        let mut keys = KeyStore::new();
        let (mut back, _) = aegis::load_bytes(&bytes, &mut keys).unwrap();
        assert_eq!(back.value_a1("Sheet1", "C2").display(), LOCKED_TEXT);
        keys.unlock("k", PASS).unwrap();
        keys.reveal(&mut back).unwrap();
        back.recalc();
        for a in ["C3", "F1", "J2", "K2", "L1"] {
            assert_eq!(back.value_a1("Sheet1", a), wb.value_a1("Sheet1", a), "{a}");
        }
    }
}

#[test]
fn results_an_older_version_saved_are_dropped() {
    if !aegis_security::sys::available() {
        return;
    }
    let (mut wb, ks) = payroll();
    wb.set_a1("Sheet1", "C2", "=NOT.HERE(A2)").unwrap();
    wb.set_a1("Sheet1", "F3", "=NOT.HERE(D2)").unwrap();
    wb.recalc();
    let root = aegis::to_json(&wb, &ks).unwrap().dump();
    // as 2.3.1 wrote them
    let marks = [("[[1,\"=NOT.HERE(A2)\"]", "Kim-1"), ("[2,\"=NOT.HERE(D2)\"]]", "kept")];
    assert!(marks.iter().all(|(f, _)| root.contains(f)), "{root}");
    let cache = |formula: &str, row: u32, text: &str| {
        let i = root.find(formula).unwrap();
        let end = i + root[i..].find("]]").unwrap() + 2;
        let rest = &root[end..];
        let rest = rest.strip_prefix(",\"formula_cache\":[").map_or_else(|| format!("],{}", rest.trim_start_matches(',')), |r| format!(",{r}"));
        format!("{},\"formula_cache\":[[{row},\"{text}\",\"text\"]{rest}", &root[..end])
    };
    let root = cache("\"=NOT.HERE(A2)\"", 1, "Kim-1");
    let root = root.replace("[2,\"#NAME?\",\"error\"]", "[2,\"kept\",\"text\"]");
    let (back, _) = aegis::load_bytes(root.as_bytes(), &mut KeyStore::new()).unwrap();
    assert_eq!(back.value_a1("Sheet1", "F3").display(), "kept");
    assert_eq!(back.value_a1("Sheet1", "C2").display(), "#NAME?");
    assert!(!format!("{:?}", back.sheet("Sheet1").unwrap().cell(at("C3")).map(|c| c.value.display())).contains("Kim"));
}

#[test]
fn exports_hide_the_results_too() {
    if !aegis_security::sys::available() {
        return;
    }
    let (mut wb, mut ks) = payroll();
    wb.set_a1("Sheet1", "H1", "=SUM(B2:B3)").unwrap();
    wb.set_a1("Sheet1", "H2", "=B2").unwrap();
    // a chart over results, and a pivot whose cache would copy its source
    let mut ch = Chart::new(ChartKind::Column, Area::new(at("C1"), at("C3")), at("P1"));
    ch.titles = Some((true, false));
    wb.sheet_mut("Other").unwrap().look.charts.push(Chart { sheet: "Sheet1".into(), data: Area::new(at("G1"), at("H2")), ..ch.clone() });
    wb.sheet_mut("Sheet1").unwrap().look.charts.push(ch);
    for (a, v) in [("E1", "count"), ("E2", "1"), ("E3", "2")] {
        wb.set_a1("Sheet1", a, v).unwrap();
    }
    let mut pivot = PivotTable {
        name: String::new(),
        source_sheet: "Sheet1".into(),
        source: Area::new(at("C1"), at("E3")),
        names_as_titles: false,
        output: Area::cell(at("A1")),
        group_col: 2,
        value_col: 4,
        op: PivotOp::Count,
        caption: String::new(),
        more: Default::default(),
    };
    // its result would copy the hidden labels into ordinary cells
    assert!(wb.create_pivot("Pivot", pivot.clone()).unwrap_err().contains("encrypted"));
    pivot.group_col = 3;
    wb.create_pivot("Pivot", pivot).unwrap();
    wb.recalc();

    let (bytes, rep) = xlsx::export(&wb, &xlsx::ExportOptions::default()).unwrap();
    let text = text_of(&bytes);
    assert!(clean(&text), "{text}");
    assert!(rep.warnings.iter().any(|w| w.contains("read encrypted columns")), "{:?}", rep.warnings);
    assert!(text.contains("<f>A2</f><v>****</v>") && text.contains("name-title"), "{text}");
    let (back, _) = xlsx::import(&bytes, &xlsx::ImportOptions::default()).unwrap();
    assert_eq!(back.sheet("Sheet1").unwrap().cell(at("J1")).unwrap().input, "=SORT(A2:A3,1,-1)");

    let out = csv::export(&wb, "Sheet1", true, true).unwrap();
    assert!(clean(&out) && out.contains("****,****,****,x") && out.contains("name,pay,mirror,team") && out.contains("name-title"), "{out}");

    // asked for, they are all there
    let all = xlsx::ExportOptions { include_decrypted: true, ..Default::default() };
    let text = text_of(&xlsx::export(&wb, &all).unwrap().0);
    assert!(text.contains("Kim-1!") && text.contains("7771"), "{text}");
    let text = csv::export_with(&wb, "Sheet1", true, true, true).unwrap();
    assert!(text.contains("Kim-1,7771,Kim-1,x") && text.contains("Kim-1!"), "{text}");

    // locked or not, the files say the same
    ks.lock(&mut wb, "k").unwrap();
    wb.recalc();
    assert_eq!(csv::export(&wb, "Sheet1", true, true).unwrap(), out);
}

#[test]
fn a_saved_pivot_names_no_label_of_an_encrypted_column() {
    if !aegis_security::sys::available() {
        return;
    }
    let mut wb = Workbook::new();
    for (a, t) in [("A1", "name"), ("B1", "pay"), ("A2", "Kim-1"), ("B2", "1"), ("A3", "Kim-2"), ("B3", "2"), ("A4", "Kim-3"), ("B4", "3")] {
        wb.set_a1("Sheet1", a, t).unwrap();
    }
    let p = PivotTable {
        name: "P".into(),
        source_sheet: "Sheet1".into(),
        source: Area::new(at("A1"), at("B4")),
        names_as_titles: false,
        output: Area::cell(at("A1")),
        group_col: 0,
        value_col: 1,
        op: PivotOp::Sum,
        caption: String::new(),
        more: PivotMore {
            hidden: vec![(0, "Kim-1".into())],
            orders: vec![(0, PivotOrder::Listed(vec!["Kim-3".into(), "Kim-2".into(), "Kim-1".into()]))],
            ..Default::default()
        },
    };
    wb.create_pivot("Result", p).unwrap();
    assert!(aegis::to_json(&wb, &KeyStore::new()).unwrap().dump().contains("Kim-1"));
    // what a person can still see of the result is an ordinary cell
    for r in 1..=5 {
        wb.set_a1("Result", &format!("A{r}"), "").unwrap();
    }
    let mut ks = KeyStore::new();
    ks.create_key("k", PASS, MIN_KDF_ITERATIONS).unwrap();
    ks.encrypt_column_titled(&mut wb, "Sheet1", 0, "k", TitleRow::At(0)).unwrap();
    let saved = aegis::to_json(&wb, &ks).unwrap().dump();
    assert!(saved.contains("pivot_tables") || saved.contains("pivots"));
    let json = saved.split("\"history\"").next().unwrap();
    assert!(!json.contains("Kim-"), "{json}");
}

#[test]
fn a_locked_copy_holds_no_secrets_and_comes_back() {
    if !aegis_security::sys::available() {
        return;
    }
    let (mut wb, ks) = payroll();
    wb.set_a1("Sheet1", "A2", "Kim-9").unwrap(); // not encrypted yet
    wb.recalc();
    let mut copy = ks.locked_copy(&wb).unwrap();
    for sh in copy.sheets() {
        for (p, c) in sh.cells() {
            assert!(!c.value.display().contains("Kim") && !c.input.contains("Kim-"), "{}!{}", sh.name, p.to_a1());
        }
    }
    assert_eq!(copy.value_a1("Sheet1", "C2"), Value::text(LOCKED_TEXT));
    assert!(!copy.is_key_unlocked("k") && wb.is_key_unlocked("k"));
    assert_eq!(wb.value_a1("Sheet1", "C2").display(), "Kim-9");
    ks.reveal(&mut copy).unwrap();
    copy.recalc();
    for a in ["A2", "B3", "C3", "F1", "K2"] {
        assert_eq!(copy.value_a1("Sheet1", a), wb.value_a1("Sheet1", a), "{a}");
    }
}

/// A sum over `****` is 0, which reads as a real result.
#[test]
fn results_that_read_a_locked_column_are_locked_too() {
    if !aegis_security::sys::available() {
        return;
    }
    let (mut wb, mut ks) = payroll();
    wb.set_a1("Sheet1", "D5", "=SUM(B2:B3)").unwrap();
    wb.set_a1("Sheet1", "D6", "=D5/2").unwrap();
    wb.set_a1("Sheet1", "D7", "=COUNTA(D2:D3)").unwrap();
    wb.recalc();
    assert_eq!(wb.value_a1("Sheet1", "D5").display(), "15543");
    ks.lock(&mut wb, "k").unwrap();
    for _ in 0..2 {
        wb.recalc();
        for a in ["C2", "C3", "D5", "D6", "H1", "F1", "J1", "J2", "K2", "L1"] {
            assert_eq!(wb.value_a1("Sheet1", a).display(), LOCKED_TEXT, "{a}");
        }
        // what reads no secret stays as it is
        assert_eq!((wb.value_a1("Sheet1", "D7").display(), wb.value_a1("Sheet1", "F2").display()), ("2".into(), "name-title".into()));
    }
    let eval = |wb: &Workbook, f: &str| wb.evaluate("Sheet1", f).unwrap().display();
    for f in ["=SUM(B2:B3)", "=AVERAGE(B:B)", "=D5+1", "=who", "=J1#"] {
        assert_eq!(eval(&wb, f), LOCKED_TEXT, "{f}");
    }
    // computed references never read an encrypted column
    assert_eq!(eval(&wb, "=INDIRECT(\"B2\")&\"\""), "#REF!");
    assert_eq!((eval(&wb, "=COUNTA(D2:D3)"), eval(&wb, "=1+1")), ("2".into(), "2".into()));
    ks.unlock("k", PASS).unwrap();
    ks.reveal(&mut wb).unwrap();
    wb.recalc();
    assert_eq!((wb.value_a1("Sheet1", "D6").display(), eval(&wb, "=SUM(B2:B3)")), ("7771.5".into(), "15543".into()));
}
