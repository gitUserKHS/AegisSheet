//! The Access-style features end to end: query syntax, crosstabs, action queries, record forms,
//! reports and database files. `data/sample.mdb` is a small Jet 4 database made with the OLE DB
//! provider of Windows: two related tables (cascading) and two stored queries.

use aegis_core::value::{CellCoord, Value};
use aegis_core::workbook::Workbook;
use aegis_db::*;
use std::path::{Path, PathBuf};

fn book() -> Workbook {
    let mut wb = db_template();
    wb.register_provider(provider());
    wb
}

fn grid(r: &QueryResult) -> Vec<Vec<String>> {
    r.rows.iter().map(|row| row.iter().map(Value::display).collect()).collect()
}

fn query(wb: &Workbook, sql: &str) -> Vec<Vec<String>> {
    grid(&run_query(wb, sql, &[]).unwrap_or_else(|e| panic!("{sql}: {e}")))
}

fn approve(wb: &mut Workbook, sql: &str) {
    let staged = stage_sql_write(wb, sql, "tester").unwrap_or_else(|e| panic!("{sql}: {e}"));
    wb.approve_branch(&staged.branch_name, "reviewer", false).unwrap();
    wb.recalc();
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("aegis-db-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

#[test]
fn unregister_keeps_rows_and_queries_and_protects_incoming_keys() {
    let mut wb = book();
    let schema = load_schema(&wb);
    assert!(unregister_table(&mut wb, "Customers").is_err());
    assert_eq!(load_schema(&wb), schema);
    wb.rename_sheet("Customers", "Clients").unwrap();
    aegis_db::schema::rename_table_references(&mut wb, "Customers", "Clients");
    assert!(check_integrity(&wb, None).ok);
    assert!(unregister_table(&mut wb, "Clients").is_err());
    let before = wb.value_a1("Orders", "A2");
    unregister_table(&mut wb, "Orders").unwrap();
    unregister_table(&mut wb, "Clients").unwrap();
    let after = load_schema(&wb);
    assert!(after.tables.is_empty());
    assert_eq!(after.queries, schema.queries);
    assert_eq!(wb.value_a1("Orders", "A2"), before);
    assert!(!wb.value_a1("Orders", "A1").is_empty());
}

#[test]
fn access_concat_obeys_precedence_and_null_rules() {
    let wb = book();
    assert_eq!(query(&wb, "SELECT 1+2 & '원' AS price, 'A' & 1+2 label, '가' & NULL & '나', IsNull(NULL & NULL)"), [["3원", "A3", "가나", "-1"]]);
    assert_eq!(query(&wb, "SELECT UCase('école'), LCase('ÄBC'), IsNull(UCase(NULL))"), [["ÉCOLE", "äbc", "-1"]]);
    assert_eq!(query(&wb, "SELECT TOP 1 UCase('a' & (1+2)) & '-' & (3*2) WHERE 'a' & 2 = 'a2'"), [["A3-6"]]);
    assert_eq!(query(&wb, "SELECT CASE WHEN 'a' & 2 = 'a2' THEN 'Y' & 1 ELSE 'Z' END & '!'"), [["Y1!"]]);
    // halves go to the even digit, as Access rounds
    let rounded = query(&wb, "SELECT Round(2.5), Round(3.5), Round(37/8,2), Round(2.675,2), Round(-4.625,2), Round(Sum(Amount),0), Round(NULL,1) FROM Orders");
    assert_eq!(rounded, [["2", "4", "4.62", "2.68", "-4.62", "485000", ""]]);
    let r = run_query(&wb, "SELECT 'sum=' & :x + 2", &[("x".into(), Value::int(3))]).unwrap();
    assert_eq!(grid(&r), [["sum=5"]]);
}

#[test]
fn access_syntax_and_saved_queries() {
    let mut wb = book();
    assert_eq!(query(&wb, "SELECT TOP 2 OrderID FROM Orders ORDER BY Amount DESC"), [["102"], ["101"]]);
    assert_eq!(query(&wb, "SELECT Name & '(' & Region & ')' FROM Customers WHERE Name LIKE '한*'"), [["한빛상사(서울)"]]);
    assert_eq!(
        query(&wb, "SELECT Left(Name, 2), Len(Name), Nz(NULL, 'x'), Format(1234567.5, '#,##0.00') FROM Customers WHERE CustomerID = 2"),
        [["푸른", "4", "x", "1,234,567.50"]]
    );
    assert_eq!(query(&wb, "SELECT StDev(Amount) > 70000, First(OrderID), Last(OrderID) FROM Orders"), [["-1", "101", "103"]]);

    // a saved query may be used inside another
    save_query(&mut wb, SavedQuery { name: "Big".into(), sql: "SELECT TOP 1 * FROM CustomerTotals".into(), description: String::new() }).unwrap();
    assert_eq!(query(&wb, "Big"), [["한빛상사", "245000"]]);

    // parameters, both ways of writing them
    let sql = "PARAMETERS [Least] Currency; SELECT OrderID FROM Orders WHERE Amount >= [Least] ORDER BY OrderID";
    assert_eq!(query_parameters(&wb, sql).unwrap(), ["Least"]);
    assert_eq!(grid(&run_query(&wb, sql, &[("least".into(), Value::int(150000))]).unwrap()), [["101"], ["102"]]);
    assert!(run_query(&wb, sql, &[]).unwrap_err().contains("parameter"));
    assert_eq!(query_parameters(&wb, "SELECT :a + :b").unwrap(), ["a", "b"]);

    // a query over one with parameters, a crosstab and a lookup among them, asks for the same ones
    let mut save = |name: &str, sql: &str| save_query(&mut wb, SavedQuery { name: name.into(), sql: sql.into(), description: String::new() }).unwrap();
    save("Above", sql);
    save("AboveCount", "SELECT Count(*) AS n, DMax('OrderID', 'Above') AS top FROM Above");
    save("AboveCross", "PARAMETERS [Least] Currency; TRANSFORM Sum(Amount) SELECT 'all' AS k FROM Orders WHERE Amount >= [Least] GROUP BY 'all' PIVOT OrderID");
    save("OverCross", "PARAMETERS k2 Text; SELECT k & k2 FROM AboveCross");
    assert_eq!(query_parameters(&wb, "AboveCount").unwrap(), ["Least"]);
    assert_eq!(query_parameters(&wb, "OverCross").unwrap(), ["k2", "Least"]);
    let least = |n: i64| ("Least".to_string(), Value::int(n));
    assert_eq!(grid(&run_query(&wb, "AboveCount", &[least(150_000)]).unwrap()), [["2", "102"]]);
    assert_eq!(grid(&run_query(&wb, "AboveCount", &[least(200_000)]).unwrap()), [["1", "102"]]);
    assert!(run_query(&wb, "AboveCount", &[]).unwrap_err().contains("the parameter 'Least'"));
    assert_eq!(grid(&run_query(&wb, "OverCross", &[least(1), ("k2".into(), Value::text("!"))]).unwrap()), [["all!"]]);
}

/// The indexes made for a query inside another change nothing but the time.
#[test]
fn correlated_queries_over_many_records() {
    let mut wb = Workbook::empty();
    wb.add_sheet("readings").unwrap();
    let sheet = wb.sheet_mut("readings").unwrap();
    for (c, name) in ["tag", "at", "value"].into_iter().enumerate() {
        sheet.put_value(CellCoord::new(0, c as u32), name.into(), Value::text(name));
    }
    for r in 1..=6000u64 {
        // tags in both cases are the same to Access
        let tag = format!("{}{}", if r % 2 == 0 { "T" } else { "t" }, r % 300);
        for (c, v) in [Value::text(tag), Value::int(r as i64), Value::num((r * 7 % 1000) as f64 / 10.0)].into_iter().enumerate() {
            sheet.put_value(CellCoord::new(r, c as u32), v.display(), v);
        }
    }
    let started = std::time::Instant::now();
    let last = "SELECT Count(*), Sum(at) FROM readings AS a WHERE a.at = (SELECT Max(b.at) FROM readings AS b WHERE b.tag = a.tag)";
    assert_eq!(query(&wb, last), [["300".to_string(), (5701..=6000).sum::<i64>().to_string()]]);
    assert!(started.elapsed().as_secs() < 10, "{:?}", started.elapsed());
}

#[test]
fn sums_are_exact_and_dates_compare() {
    let mut wb = Workbook::empty();
    wb.add_sheet("Sheet1").unwrap();
    for (a, v) in [("A1", "ordered"), ("B1", "price"), ("A2", "2024-01-05"), ("B2", "0.1"), ("A3", "2024-03-09"), ("B3", "0.2")] {
        wb.set_a1("Sheet1", a, v).unwrap();
    }
    assert_eq!(query(&wb, "SELECT SUM(price) = 0.3, SUM(price) FROM Sheet1"), [["-1", "0.3"]]);
    assert_eq!(query(&wb, "SELECT price FROM Sheet1 WHERE ordered >= #2/1/2024#"), [["0.2"]]);
    assert_eq!(query(&wb, "SELECT Year(ordered), Month(ordered), Format(ordered, 'yyyy/mm') FROM Sheet1 WHERE price < 0.15"), [["2024", "1", "2024/01"]]);
}

#[test]
fn sums_and_averages_preserve_high_precision_decimals() {
    let mut wb = Workbook::new();
    wb.register_provider(provider());
    for (at, text) in [("A1", "amount"), ("A2", "123456789012345.01"), ("A3", "-123456789012345.00")] {
        wb.set_a1("Sheet1", at, text).unwrap();
    }
    assert_eq!(query(&wb, "SELECT SUM(amount), AVG(amount) FROM Sheet1"), [["0.01", "0.005"]]);
    assert_eq!(
        query(&wb, "SELECT amount, SUM(amount) OVER (ORDER BY amount) FROM Sheet1"),
        [["-123456789012345", "-123456789012345"], ["123456789012345.01", "0.01"]]
    );
    assert_eq!(query(&wb, "SELECT SUM(amount), AVG(amount) FROM Sheet1 WHERE amount > 0"), [["123456789012345.01", "123456789012345.01"]]);
    let bound = run_query(&wb, "SELECT amount FROM Sheet1 WHERE amount = :amount", &[("amount".into(), wb.value_a1("Sheet1", "A2"))]).unwrap();
    assert_eq!(grid(&bound), [["123456789012345.01"]]);
    wb.set_a1("Sheet1", "C1", "=DB.SQL(\"SELECT SUM(amount), AVG(amount) FROM t\",A1:A3)").unwrap();
    wb.recalc();
    assert_eq!(wb.value_a1("Sheet1", "C2").display(), "0.01");
    assert_eq!(wb.value_a1("Sheet1", "D2").display(), "0.005");
}

#[test]
fn crosstab_queries_and_formulas() {
    let wb = book();
    let r = run_query(&wb, "TRANSFORM Sum(o.Amount) SELECT c.Name, Count(*) AS n FROM Customers c INNER JOIN Orders o ON c.CustomerID = o.CustomerID GROUP BY c.Name ORDER BY c.Name PIVOT o.OrderID", &[])
        .unwrap();
    assert_eq!(r.columns, ["Name", "n", "101", "102", "103"]);
    assert_eq!(grid(&r), [["푸른물산", "1", "", "240000", ""], ["한빛상사", "2", "150000", "", "95000"]]);

    let mut wb = wb;
    wb.set_a1("Customers", "E1", "=DB.SQL(\"SELECT CustomerID, SUM(Amount) AS s FROM t GROUP BY CustomerID ORDER BY 1\", Orders!A1:C4)").unwrap();
    wb.set_a1("Customers", "H1", "=DB.CROSSTAB(Orders!A1:C4, \"CustomerID\", \"OrderID\", \"Amount\", \"count\")").unwrap();
    wb.set_a1("Customers", "E9", "=DB.CROSSTAB(Orders!A1:C4, \"Nope\", \"OrderID\", \"Amount\")").unwrap();
    wb.recalc();
    assert_eq!(wb.value_a1("Customers", "F2").display(), "245000");
    assert_eq!(wb.value_a1("Customers", "I2").display(), "1");
    assert!(wb.value_a1("Customers", "E9").is_error());
    // the formula follows its data
    wb.set_a1("Orders", "C2", "1").unwrap();
    wb.recalc();
    assert_eq!(wb.value_a1("Customers", "F2").display(), "95001");
}

#[test]
fn action_queries_become_checked_drafts() {
    let mut wb = book();
    approve(&mut wb, "INSERT INTO Orders (OrderID, CustomerID, Amount) SELECT OrderID + 100, CustomerID, Amount * 1.1 FROM Orders WHERE CustomerID = 1");
    assert_eq!(query(&wb, "SELECT OrderID, Amount FROM Orders WHERE OrderID > 200 ORDER BY 1"), [["201", "165000"], ["203", "104500"]]);
    approve(&mut wb, "UPDATE Orders SET Amount = Amount + 1 WHERE CustomerID IN (SELECT CustomerID FROM Customers WHERE Region = '부산')");
    assert_eq!(wb.value_a1("Orders", "C3").display(), "240001");
    approve(&mut wb, "DELETE * FROM Orders WHERE OrderID > 200");
    assert_eq!(query(&wb, "SELECT COUNT(*) FROM Orders"), [["3"]]);

    for bad in [
        "DROP TABLE Orders",
        "ATTACH DATABASE 'x.db' AS x",
        "PRAGMA table_info(Orders)",
        "UPDATE Orders SET Amount = 'many'",
        "UPDATE Orders SET CustomerID = 5",
    ] {
        assert!(stage_sql_write(&mut wb, bad, "tester").is_err(), "{bad}");
    }
    for bad in ["ATTACH DATABASE 'x.db' AS x", "VACUUM INTO 'x.db'", "PRAGMA writable_schema = 1", "SELECT load_extension('x')", "SELECT 1; DROP TABLE Orders"]
    {
        assert!(run_query(&wb, bad, &[]).is_err(), "{bad}");
    }
    assert!(run_query(&wb, "DELETE FROM Orders", &[]).unwrap_err().contains("action query"));
}

#[test]
fn keys_cascade_forms_and_reports() {
    let mut wb = book();
    let mut schema = load_schema(&wb);
    for t in &mut schema.tables {
        for fk in &mut t.foreign_keys {
            fk.on_delete = FkAction::Cascade;
            fk.on_update = FkAction::Cascade;
        }
    }
    save_schema(&mut wb, &schema);
    approve(&mut wb, "UPDATE Customers SET CustomerID = 10 WHERE CustomerID = 1");
    assert_eq!(query(&wb, "SELECT OrderID FROM Orders WHERE CustomerID = 10 ORDER BY 1"), [["101"], ["103"]]);

    // edit one record through its form
    let form = record_edit_form(&wb, "Orders", 2).unwrap();
    assert!(form.title.contains("3행"), "{}", form.title);
    let mut sub = aegis_packages::forms::FormSubmission::default();
    sub.values.insert("Amount".into(), aegis_core::json::Json::Str("5".into()));
    let staged = stage_form_update(&mut wb, "Orders", 2, &sub, "tester").unwrap();
    wb.approve_branch(&staged.branch_name, "reviewer", false).unwrap();
    assert_eq!(wb.value_a1("Orders", "C3").display(), "5");
    assert!(record_edit_form(&wb, "Orders", 40).is_err());

    let report = grouped_report(&wb, "Orders", "CustomerID", &["Amount".into()], "Report").unwrap();
    let mut trial = wb.clone();
    report.apply(&mut trial).unwrap();
    let used = trial.sheet("Report").unwrap().used_size().0;
    assert_eq!(trial.sheet("Report").unwrap().value(CellCoord::new(used - 1, 1)).display(), "245005");

    let made = make_table(&wb, "SELECT Name, Region INTO Copy FROM Customers", &[]).unwrap();
    made.apply(&mut wb).unwrap();
    assert_eq!(wb.value_a1("Copy", "B3").display(), "부산");
    assert!(make_table(&wb, "SELECT Name INTO Copy FROM Customers", &[]).is_err());

    let staged = stage_record_delete(&mut wb, "Customers", 1, "tester").unwrap();
    wb.approve_branch(&staged.branch_name, "reviewer", false).unwrap();
    assert_eq!(query(&wb, "SELECT OrderID FROM Orders"), [["102"]]);
}

#[test]
fn encrypted_columns_stay_hidden() {
    let mut wb = book();
    wb.sheet_mut("Customers").unwrap().columns[1].encrypted = true;
    wb.set_key_unlocked("", true);
    wb.set_a1("Orders", "Z2", "=Customers!B2").unwrap();
    wb.recalc();
    assert_eq!(wb.value_a1("Orders", "Z2").display(), "한빛상사");
    let rows = query(&wb, "SELECT * FROM Orders");
    assert!(rows.iter().any(|r| r.iter().any(|v| v == "****")) && !rows.iter().flatten().any(|v| v.contains("상사")), "{rows:?}");
    assert!(run_query(&wb, "SELECT OrderID FROM Orders WHERE Z LIKE '한*'", &[]).unwrap_err().contains("encrypted"));
    assert!(stage_sql_write(&mut wb, "UPDATE Orders SET CustomerID = Z", "tester").unwrap_err().contains("encrypted"));
    let rows = query(&wb, "SELECT * FROM Customers");
    assert!(rows.iter().all(|r| !r.iter().any(|v| v.contains("상사") || v.contains("물산"))), "{rows:?}");
    assert!(run_query(&wb, "SELECT CustomerID FROM Customers WHERE Name = '한빛상사'", &[]).unwrap_err().contains("encrypted"));
    assert!(run_query(&wb, "SELECT CustomerID FROM Customers ORDER BY Name", &[]).is_err());
    assert!(stage_sql_write(&mut wb, "UPDATE Customers SET Name = 'x'", "tester").unwrap_err().contains("encrypted"));
    assert!(stage_sql_write(&mut wb, "UPDATE Customers SET Region = Name", "tester").unwrap_err().contains("encrypted"));

    // functions that read those results by the name of the table; other columns are no secret
    aegis_db::register_default();
    wb.sheet_mut("Orders").unwrap().column_mut(25).name = "Copy".into();
    wb.define_name("who", "=DB.LOOKUP(\"Orders\",A1,\"Copy\",\"OrderID\")").unwrap();
    wb.add_sheet("Report").unwrap();
    let first = wb.value_a1("Orders", "A2").display();
    for (a, t) in [
        ("A1", first.as_str()),
        ("A2", "=who&\"!\""),
        ("A3", "Orders"),
        ("A4", "=DB.LOOKUP(A3,A1,\"Copy\",\"OrderID\")"),
        ("A5", "=DB.COUNT(\"Orders\",\"OrderID\")"),
    ] {
        wb.set_a1("Report", a, t).unwrap();
    }
    wb.recalc();
    assert_eq!(wb.value_a1("Report", "A2").display(), "한빛상사!");
    let (secret, sh) = (wb.secret_results(), wb.sheet("Report").unwrap());
    assert_eq!([1, 3, 4].map(|r| secret.has(sh, CellCoord::new(r, 0))), [true, true, false]);

    let path = temp("secret.db");
    let notes = export_sqlite(&wb, &path).unwrap();
    assert!(notes.iter().any(|n| n.contains("****")) && notes.iter().any(|n| n.contains("Orders: 1 formula result")), "{notes:?}");
    let bytes = std::fs::read(&path).unwrap();
    assert!(!bytes.windows("한빛상사".len()).any(|w| w == "한빛상사".as_bytes()));

    // a report has no totals of what it does not show
    wb.sheet_mut("Orders").unwrap().columns[2].encrypted = true;
    let report = grouped_report(&wb, "Orders", "CustomerID", &["Amount".into()], "Totals").unwrap();
    report.apply(&mut wb).unwrap();
    let sheet = wb.sheet("Totals").unwrap();
    let used = sheet.used_size().0;
    assert_eq!(sheet.value(CellCoord::new(used - 1, 1)).display(), "****");
}

/// The functions take the table by name: they must still wait for the formulas in it.
#[test]
fn functions_are_calculated_after_their_table() {
    aegis_db::register_default();
    let mut wb = Workbook::empty();
    for s in ["Report", "Orders", "Rates"] {
        wb.add_sheet(s).unwrap();
    }
    let cells = [
        // titles given by formulas, and a chain over three sheets
        ("Report", "A1", "=DB.SUM(\"Orders\",\"Amount\")"),
        ("Report", "B1", "=DB.SUM(\"Orders\",\"Amount\",\"Item\",\"pen\")"),
        ("Report", "C1", "=DB.COUNT(\"Orders\",\"Amount\",30)"),
        ("Report", "D1", "=DB.LOOKUP(\"Orders\",\"ink\",\"Amount\")"),
        ("Report", "E1", "=DB.EXISTS(\"Orders\",50,\"Amount\")"),
        ("Report", "F1", "=DB.SUM(F2,\"Amount\")"),
        ("Report", "F2", "=F3"),
        ("Report", "F3", "Orders"),
        ("Report", "G1", "=total"),
        ("Orders", "A1", "Item"),
        ("Orders", "B1", "Qty"),
        ("Orders", "C1", "=\"Am\"&\"ount\""),
        ("Orders", "A2", "pen"),
        ("Orders", "A3", "ink"),
        ("Orders", "B2", "3"),
        ("Orders", "B3", "5"),
        ("Orders", "C2", "=B2*DB.LOOKUP(\"Rates\",\"x\",\"Rate\",\"Key\")"),
        ("Orders", "C3", "=B3*DB.LOOKUP(\"Rates\",\"x\",\"Rate\",\"Key\")"),
        // next to its own table, also with a misspelled name
        ("Orders", "E1", "=DB.SUM(\"Orders\",\"Amount\")"),
        ("Orders", "F1", "=DB.SUM(\"Orders\",\"Amont\")"),
        ("Orders", "G1", "=DB.SUM(\"Orders\",\"Amont\")"),
        ("Rates", "A1", "Key"),
        ("Rates", "B1", "Rate"),
        ("Rates", "A2", "x"),
        ("Rates", "B2", "=4+6"),
    ];
    for (s, a, t) in cells {
        wb.set_a1(s, a, t).unwrap();
    }
    wb.define_name("total", "=DB.SUM(\"Orders\",\"Amount\")*2").unwrap();
    let shown = |wb: &Workbook| ["A1", "B1", "C1", "D1", "E1", "F1", "G1"].map(|a| wb.value_a1("Report", a).display());
    wb.recalc();
    assert_eq!(shown(&wb), ["80", "30", "1", "50", "TRUE", "80", "160"]);
    assert_eq!(wb.value_a1("Orders", "E1").display(), "80");
    for a in ["F1", "G1"] {
        assert_eq!(wb.value_a1("Orders", a).display(), "#VALUE!");
    }
    wb.set_a1("Rates", "B2", "=1+1").unwrap();
    wb.recalc();
    assert_eq!(shown(&wb), ["16", "6", "0", "10", "FALSE", "16", "32"]);

    // a total inside the column it adds up is a circle, not a number that grows
    wb.set_a1("Orders", "C4", "=DB.SUM(\"Orders\",\"Amount\")").unwrap();
    wb.recalc();
    assert_eq!(wb.value_a1("Orders", "C4").display(), "#CYCLE!");
}

#[test]
fn sqlite_files_round_trip() {
    let wb = book();
    let path = temp("shop.db");
    export_sqlite(&wb, &path).unwrap();

    let mut other = Workbook::empty();
    let imported = import_database(&other, &path, None).unwrap();
    imported.apply(&mut other).unwrap();
    let schema = load_schema(&other);
    let orders = schema.table("Orders").unwrap();
    assert_eq!(orders.primary_key, ["OrderID"]);
    assert_eq!(orders.foreign_keys[0].ref_sheet, "Customers");
    assert!(check_integrity(&other, None).ok);
    assert_eq!(query(&other, "SELECT Name, Region FROM Customers ORDER BY CustomerID"), [["한빛상사", "서울"], ["푸른물산", "부산"]]);
    // importing again must not overwrite the sheets
    let again = import_database(&other, &path, None).unwrap();
    assert!(again.changes.new_sheets.iter().all(|s| s.ends_with("_2")), "{:?}", again.changes.new_sheets);
}

#[test]
fn sqlite_implicit_foreign_key_uses_parent_primary_key_order() {
    let path = temp("implicit-foreign-key.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TABLE child(id INTEGER PRIMARY KEY, a INTEGER, b INTEGER, FOREIGN KEY(a,b) REFERENCES PARENT ON DELETE CASCADE);
         CREATE TABLE parent(x INTEGER, y INTEGER, PRIMARY KEY(y,x));
         INSERT INTO parent VALUES(11,22);
         INSERT INTO child VALUES(1,22,11);",
    )
    .unwrap();
    drop(db);
    let mut wb = Workbook::empty();
    import_database(&wb, &path, None).unwrap().apply(&mut wb).unwrap();
    let schema = load_schema(&wb);
    let fk = &schema.table("child").unwrap().foreign_keys[0];
    assert_eq!(fk.ref_columns, ["y", "x"]);
    assert_eq!(fk.on_delete, FkAction::Cascade);
    assert!(check_integrity(&wb, None).ok);
    assert!(stage_sql_write(&mut wb, "INSERT INTO child VALUES(2,99,99)", "tester").is_err());
    approve(&mut wb, "DELETE FROM parent");
    assert!(wb.value_a1("child", "A2").is_empty());
}

#[test]
fn access_files_are_imported() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/sample.mdb");
    let mut wb = Workbook::empty();
    let imported = import_database(&wb, &path, None).unwrap();
    imported.apply(&mut wb).unwrap();
    assert_eq!(imported.rows, 5, "{:?}", imported.notes);
    let schema = load_schema(&wb);
    let customers = schema.table("Customers").unwrap();
    assert_eq!(customers.primary_key, ["CustomerID"]);
    let orders = schema.table("Orders").unwrap();
    let fk = &orders.foreign_keys[0];
    assert_eq!((fk.ref_sheet.as_str(), fk.on_delete, fk.on_update), ("Customers", FkAction::Cascade, FkAction::Cascade));
    assert!(check_integrity(&wb, None).ok, "{:?}", check_integrity(&wb, None).violations);
    assert_eq!(
        query(&wb, "SELECT CustomerName, Joined, Active, Credit FROM Customers ORDER BY CustomerID"),
        [["Hanbit", "2024-01-15", "TRUE", "1000.5"], ["푸른물산", "2023-11-02 13:30", "FALSE", "0.1"]]
    );
    assert_eq!(wb.value_a1("Customers", "D2").display(), "TRUE");

    // the stored queries run, including the one with a parameter
    assert_eq!(query(&wb, "SELECT * FROM CustomerTotals ORDER BY Total"), [["푸른물산", "240000"], ["Hanbit", "245000.25"]]);
    assert_eq!(query_parameters(&wb, "OrdersAbove").unwrap(), ["MinAmount"], "{:?}", schema.query("OrdersAbove"));
    let above = run_query(&wb, "OrdersAbove", &[("MinAmount".into(), Value::int(100_000))]).unwrap();
    assert_eq!(grid(&above), [["2", "240000"], ["1", "150000.25"]]);
}

/// Required fields, default values and the old bracketed subquery of a file made with Access.
#[test]
fn rules_of_an_access_file_are_kept() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/rules.mdb");
    let mut wb = Workbook::empty();
    let imported = import_database(&wb, &path, None).unwrap();
    imported.apply(&mut wb).unwrap();
    let schema = load_schema(&wb);
    let accounts = schema.table("accounts").unwrap();
    assert!(accounts.primary_key == ["acct"], "{accounts:?}");
    let refused = stage_sql_write(&mut wb, "UPDATE accounts SET acct_name = NULL", "test");
    assert!(refused.as_ref().is_err_and(|e| e.contains("acct_name")), "{refused:?}");
    let by_kind = run_query(&wb, "ByKind", &[]).unwrap();
    assert!(!grid(&by_kind).is_empty());
}

#[test]
fn damaged_database_files_give_errors() {
    let wb = Workbook::empty();
    let good = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/sample.mdb")).unwrap();
    let mut state = 0x2545_F491_4F6C_DD1D_u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for round in 0..40 {
        let mut bytes = good.clone();
        if round % 4 == 0 {
            bytes.truncate(next() as usize % bytes.len());
        }
        for _ in 0..200 {
            let at = 4096 + next() as usize % (bytes.len().saturating_sub(4096).max(1));
            if at < bytes.len() {
                bytes[at] = next() as u8;
            }
        }
        let path = temp("damaged.mdb");
        std::fs::write(&path, &bytes).unwrap();
        // either result is fine; a crash or a hang is not
        let _ = import_database(&wb, &path, None);
    }
    let path = temp("not.db");
    std::fs::write(&path, b"hello, this is text").unwrap();
    assert!(import_database(&wb, &path, None).is_err());
}

#[test]
fn defining_a_table_on_a_csv_import_keeps_the_first_record() {
    let mut wb = aegis_core::Workbook::new();
    let sheet = wb.sheets()[0].name.clone();
    wb.set_a1(&sheet, "A1", "1").unwrap();
    wb.set_a1(&sheet, "B1", "Kim").unwrap();
    for (c, name) in ["id", "name"].iter().enumerate() {
        wb.sheet_mut(&sheet).unwrap().column_mut(c as u32).name = name.to_string();
    }
    let column = |name: &str| aegis_db::DbColumnDef {
        name: name.into(),
        ty: aegis_core::StrongType::Any,
        not_null: false,
        unique: false,
        default_value: String::new(),
        auto_number: false,
    };
    let def =
        aegis_db::TableDef { sheet: sheet.clone(), columns: vec![column("id"), column("name")], primary_key: vec!["id".into()], foreign_keys: Vec::new() };
    aegis_db::define_table(&mut wb, def).unwrap();
    assert_eq!(wb.value_a1(&sheet, "A1").display(), "id");
    assert_eq!(wb.value_a1(&sheet, "B2").display(), "Kim");
    let result = aegis_db::run_query(&wb, &format!("SELECT name FROM {sheet}"), &[]).unwrap();
    assert_eq!(result.rows.len(), 1);
}

#[test]
fn access_operators_and_date_arithmetic() {
    let wb = Workbook::new();
    let one = |sql: &str| query(&wb, sql).remove(0);
    assert_eq!(one("SELECT 7/2, 7\\2, 7 Mod 4, -7 Mod 3, 2^3, -2^2"), ["3.5", "3", "3", "-1", "8", "4"]);
    assert_eq!(one("SELECT 7/2*2, 1+6/4, 2*3^2, 17 \\ 5 * 1, 10 - 7 Mod 4, 5 & 7\\2, 1/0 Is Null"), ["7", "2.5", "18", "3", "7", "53", "-1"]);
    assert_eq!(one("SELECT CASE WHEN 1 THEN 9 END \\ 2, Mod(9,4), 1 - 2 - 3"), ["4", "1", "-4"]);
    assert_eq!(query(&wb, "SELECT SUM(x) OVER (ORDER BY x)/2 FROM (SELECT 1 AS x UNION ALL SELECT 2)"), [["0.5"], ["1.5"]]);
    // dates: literals, functions, aliases and columns
    assert_eq!(one("SELECT #2024-03-01# - #2024-02-01#, #2024-03-01# + 30, Date() - 1 < Date()"), ["29", "2024-03-31", "-1"]);
    assert_eq!(one("SELECT d + 1, e - d FROM (SELECT #2024-02-28# AS d, #2024-03-01# AS e)"), ["2024-02-29", "2"]);
    let mut wb = Workbook::new();
    let sheet = wb.sheets()[0].name.clone();
    for (r, line) in ["start,end", "2024-01-30,2024-03-01", "2024-02-01,2024-02-11"].iter().enumerate() {
        for (c, v) in line.split(',').enumerate() {
            wb.set_a1(&sheet, &format!("{}{}", ["A", "B"][c], r + 1), v).unwrap();
        }
    }
    assert_eq!(query(&wb, &format!("SELECT [end] - start AS n FROM {sheet} WHERE [end] - start > 15")), [["31"]]);
    assert_eq!(query(&wb, &format!("SELECT Avg([end] - start)/2 FROM {sheet}")), [["10.25"]]);
    let headings = run_query(&wb, "SELECT 7/2, Left('abc', 1)", &[]).unwrap().columns;
    assert_eq!(headings, ["7/2", "Left('abc', 1)"]);
}

#[test]
fn access_functions() {
    let wb = Workbook::new();
    let one = |sql: &str| query(&wb, sql).remove(0);
    assert_eq!(
        one("SELECT DateDiff('m',#2024-01-31#,#2024-03-01#), DateDiff('ww',#2024-05-04#,#2024-05-05#), DateDiff('h','2024-01-01 22:59','2024-01-02 01:00')"),
        ["2", "1", "3"]
    );
    assert_eq!(
        one("SELECT DateAdd('m',1,#2024-01-31#), DateAdd('yyyy',-1,#2024-02-29#), DateAdd('h',5,'2024-01-01 22:00')"),
        ["2024-02-29", "2023-02-28", "2024-01-02 03:00"]
    );
    assert_eq!(
        one("SELECT DatePart('q',#2024-05-01#), DatePart('ww',#2024-12-31#), Weekday(#2024-05-01#), Weekday(#2024-05-01#,2), WeekdayName(4), DateSerial(2024,13,1)"),
        ["2", "53", "4", "3", "수요일", "2025-01-01"]
    );
    assert_eq!(one("SELECT InStr('hello','L'), InStr(4,'hello','l'), InStrRev('hello','l'), StrReverse('abc'), String(3,'x')"), ["3", "4", "4", "cba", "xxx"]);
    assert_eq!(
        one("SELECT Switch(1=2,'a',True,'b'), Choose(2,'x','y'), Fix(-2.5), Int(-2.5), Sgn(-3), Round(Log(10),3)"),
        ["b", "y", "-2", "-3", "-1", "2.303"]
    );
    assert_eq!(
        one("SELECT Format('2024-05-01 09:07','yyyy/m/d hh:nn'), Format(#2024-05-01#,'yyyy-q'), Format(0.256,'Percent'), Format(-5,'0;(0)')"),
        ["2024/5/1 09:07", "2024-2", "25.60%", "(5)"]
    );
    assert_eq!(one("SELECT 'B12' LIKE 'b##', '가1' LIKE '가#', 'zeta' NOT LIKE '[a-c]*', 'xyz' LIKE '[!x]*'"), ["-1", "-1", "-1", "0"]);
    let bad = run_query(&wb, "SELECT DateDiff('zz',#2024-01-01#,#2024-01-02#)", &[]).unwrap_err();
    assert!(bad.contains("interval"), "{bad}");
    // every function survives odd arguments
    let names = "DateDiff DateAdd DatePart DateSerial DateValue CDate IsDate Weekday WeekdayName MonthName Hour Minute Second InStr InStrRev StrReverse \
        StrConv StrComp String Chr Asc Fix Sgn Log Exp Tan CBool CCur CSng CVar Choose Switch Format Left Right Mid Space Mod Val Year";
    for name in names.split_whitespace() {
        for arguments in
            ["", "NULL", "'x'", "-1", "1e300", "NULL,NULL", "'d',1", "1e300,1e300", "'d',1e300,'2024-01-01'", "'ww','2024-01-01','9999-12-31',0", "1,2,3,4,5,6"]
        {
            let _ = run_query(&wb, &format!("SELECT {name}({arguments})"), &[]);
        }
    }
    for sql in [
        "SELECT ^",
        "SELECT 1 \\",
        "SELECT Mod 3",
        "SELECT 1 Mod",
        "SELECT (1 ^ ) - 2",
        "SELECT END ^ 2",
        "SELECT 9e18 ^ 99, -9e18 \\ -1, 1 - ",
        "SELECT 1 LIKE '['",
    ] {
        let _ = run_query(&wb, sql, &[]);
    }
}

#[test]
fn top_percent_takes_a_share_of_the_rows() {
    let mut wb = Workbook::new();
    wb.register_provider(provider());
    wb.add_sheet("T").unwrap();
    wb.set_a1("T", "A1", "n").unwrap();
    wb.set_a1("T", "B1", "g").unwrap();
    for i in 1..=7 {
        wb.set_a1("T", &format!("A{}", i + 1), &i.to_string()).unwrap();
        wb.set_a1("T", &format!("B{}", i + 1), if i % 2 == 0 { "x" } else { "y" }).unwrap();
    }
    let one = |sql: &str| query(&wb, sql).concat().join(",");
    assert_eq!(one("SELECT TOP 25 PERCENT n FROM T ORDER BY n DESC"), "7,6"); // 1.75 rows, rounded up
    assert_eq!(one("SELECT TOP 100 PERCENT n FROM T ORDER BY n"), "1,2,3,4,5,6,7");
    assert_eq!(one("SELECT TOP 0 PERCENT n FROM T"), "");
    assert_eq!(one("SELECT DISTINCT TOP 50 PERCENT g FROM T ORDER BY g"), "x");
    assert_eq!(one("SELECT TOP 50 PERCENT n FROM T WHERE g='y' ORDER BY n;"), "1,3");
    assert_eq!(one("SELECT TOP 50 PERCENT g, Sum(n) AS total FROM T GROUP BY g ORDER BY Sum(n) DESC"), "y,16");
    assert_eq!(one("SELECT n FROM T WHERE n IN (SELECT TOP 30 PERCENT n FROM T ORDER BY n) ORDER BY n"), "1,2,3");
    assert_eq!(one("SELECT TOP 50 PERCENT n FROM (SELECT TOP 50 PERCENT n FROM T ORDER BY n) ORDER BY n DESC"), "4,3");
    assert_eq!(one("SELECT TOP 2 n FROM T ORDER BY n"), "1,2");
    // the share of each group: x has 2, 4, 6 and y has 1, 3, 5, 7
    let each = |inner: &str| one(&format!("SELECT n FROM T AS a WHERE n IN ({inner}) ORDER BY n"));
    assert_eq!(each("SELECT TOP 50 PERCENT n FROM T AS b WHERE b.g=a.g ORDER BY n"), "1,2,3,4");
    assert_eq!(each("SELECT TOP 50 PERCENT b.n FROM T AS b WHERE b.g=a.g ORDER BY b.n DESC"), "4,5,6,7");
    assert_eq!(each("SELECT TOP 30 PERCENT n FROM T AS b WHERE b.g=a.g ORDER BY 1"), "1,2,3");
    assert_eq!(each("SELECT TOP 30 PERCENT n*1 AS v FROM T AS b WHERE b.g=a.g ORDER BY v DESC"), "5,6,7");
    assert_eq!(each("SELECT DISTINCT TOP 1 PERCENT n FROM T AS b WHERE b.g=a.g ORDER BY n"), "1,2");
    assert_eq!(each("SELECT TOP 0 PERCENT n FROM T AS b WHERE b.g=a.g"), "");
    assert_eq!(each("SELECT TOP 50 PERCENT Max(n) FROM T AS b WHERE b.g=a.g GROUP BY n/4 ORDER BY Max(n)"), "1,2,3,4");
    assert_eq!(one("SELECT DISTINCT g, (SELECT TOP 10 PERCENT n FROM T AS b WHERE b.g=a.g ORDER BY n DESC) AS best FROM T AS a ORDER BY g"), "x,6,y,7");
    assert_eq!(one("SELECT Nz(NULL,(SELECT TOP 10 PERCENT n FROM T ORDER BY n DESC))"), "7");
    assert_eq!(
        one("SELECT n FROM T AS a WHERE n IN (SELECT TOP 100 PERCENT n FROM T AS b WHERE b.g=a.g AND n IN (SELECT TOP 50 PERCENT n FROM T AS c WHERE c.g=b.g ORDER BY n)) ORDER BY n"),
        "1,2,3,4"
    );
    // tables of the FROM clause keep their column names
    assert_eq!(one("SELECT q.n FROM T AS a, (SELECT TOP 20 PERCENT n, g FROM T ORDER BY n) AS q WHERE a.n=q.n"), "1,2");
    assert_eq!(one("SELECT q.n FROM T AS a INNER JOIN (SELECT TOP 20 PERCENT n FROM T ORDER BY n) AS q ON a.n=q.n ORDER BY q.n"), "1,2");
    let found = run_query(&wb, "SELECT TOP 50 PERCENT n FROM T WHERE n > :least ORDER BY n", &[("least".into(), Value::int(3))]).unwrap();
    assert_eq!(grid(&found).concat(), ["4", "5"]);
    assert_eq!(found.columns, ["n"]);
    let made = make_table(&wb, "SELECT TOP 50 PERCENT n INTO Half FROM T ORDER BY n", &[]).unwrap();
    assert_eq!(made.new_sheets, ["Half"]);
    assert!(run_query(&wb, "SELECT TOP 101 PERCENT n FROM T", &[]).unwrap_err().contains("100"));
}

/// A table of people as an Access file gives it: AutoNumber, Yes/No, dates with times.
fn people() -> Workbook {
    let mut wb = Workbook::empty();
    let column = |name: &str, ty| aegis_db::DbColumnDef {
        name: name.into(),
        ty,
        not_null: name == "id",
        unique: name == "id",
        default_value: String::new(),
        auto_number: name == "id",
    };
    let (int, text) = (aegis_core::StrongType::Int64, aegis_core::StrongType::String);
    let columns = vec![
        column("id", int),
        column("dept", text),
        column("재직", aegis_core::StrongType::Bool),
        column("pay", int),
        column("joined", aegis_core::StrongType::IsoDate),
    ];
    define_table(&mut wb, TableDef { sheet: "people".into(), columns, primary_key: vec!["id".into()], foreign_keys: Vec::new() }).unwrap();
    for (r, row) in ["1|D1|TRUE|100|2026-03-02 13:45:10", "2|D2|TRUE|200|2026-03-03 09:00", "3|D1|FALSE|300|2026-04-01", "7|D2|TRUE|50|"].iter().enumerate() {
        for (c, t) in row.split('|').enumerate().filter(|(_, t)| !t.is_empty()) {
            wb.set("people", CellCoord::new(r as u64 + 1, c as u32), t).unwrap();
        }
    }
    wb.recalc();
    wb
}

/// The answers were compared with the Access engine itself.
#[test]
fn yes_is_minus_one_and_double_quotes_are_text() {
    let wb = people();
    let one = |sql: &str| query(&wb, sql).remove(0);
    assert_eq!(one(r#"SELECT IIf([재직],"재직","퇴사"), 재직, 재직 & "", 재직+1, CBool(3)+0 FROM people WHERE id=1"#), ["재직", "TRUE", "-1", "0", "-1"]);
    assert_eq!(one("SELECT SUM(재직), SUM(pay>100), COUNT(*) FROM people"), ["-3", "-2", "4"]);
    for (condition, n) in
        [("재직", "3"), ("재직=True", "3"), ("재직=-1", "3"), ("재직=1", "0"), ("NOT 재직", "1"), ("(pay>100)=재직", "1"), ("(pay>100)=True", "2")]
    {
        assert_eq!(one(&format!("SELECT COUNT(*) FROM people WHERE {condition}")), [n], "{condition}");
    }
    assert_eq!(query(&wb, "SELECT id FROM people ORDER BY 재직, id"), [["1"], ["2"], ["7"], ["3"]]);
    assert_eq!(run_query(&wb, "TRANSFORM COUNT(id) SELECT dept FROM people GROUP BY dept PIVOT 재직", &[]).unwrap().columns, ["dept", "-1", "0"]);
}

#[test]
fn domain_functions_quantifiers_partition_and_times() {
    let wb = people();
    let one = |sql: &str| query(&wb, sql).remove(0);
    // the condition is put together for each record, from a column the other table has too
    assert_eq!(
        query(&wb, r#"SELECT dept, DSum("pay","people","dept='" & [dept] & "'") FROM people GROUP BY dept ORDER BY dept"#),
        [["D1", "400"], ["D2", "250"]]
    );
    assert_eq!(
        one(
            r#"SELECT DLookup("dept","people","id=2"), DLookup("dept","people","id=99"), DCount("*","people","joined>=#2026-03-03#"), DCount("joined","people"), DMax("pay*2","[people]")"#
        ),
        ["D2", "", "2", "3", "600"]
    );
    assert_eq!(one("SELECT COUNT(*) FROM people WHERE pay > ALL (SELECT pay FROM people WHERE dept='D2')"), ["1"]);
    assert_eq!(one("SELECT COUNT(*) FROM people WHERE pay*2 < ANY (SELECT pay FROM people)"), ["2"]);
    assert_eq!(one("SELECT COUNT(*) FROM people WHERE pay > ALL (SELECT pay FROM people WHERE id>99)"), ["4"]);
    assert_eq!(one("SELECT COUNT(*) FROM people a WHERE pay >= ALL (SELECT pay FROM people b WHERE b.dept=a.dept)"), ["2"]);
    assert_eq!(
        one("SELECT Partition(1,1,60,20), Partition(0,1,60,20), Partition(61,1,60,20), Partition(1005,100,1010,20), Partition(7,0,99,5)"),
        [" 1:20", "  : 0", "61:  ", "1000:1010", "  5:  9"]
    );
    assert_eq!(
        one("SELECT Hour(#13:45:10#), Minute(#1:45 PM#), Second('13:45:10'), joined + #1:00:00#, Int(joined) FROM people"),
        ["13", "45", "10", "2026-03-02 14:45:10", "2026-03-02"]
    );
    assert_eq!(one("SELECT COUNT(*) FROM people WHERE joined - Int(joined) > #13:00:00#"), ["1"]);
    assert!(run_query(&wb, r#"SELECT DLookup("x","nowhere")"#, &[]).unwrap_err().contains("nowhere"));
    // the sheets a D function reads count as read by the query
    assert_eq!(aegis_db::referenced_sheets(&wb, r#"SELECT DCount("*","people")"#).unwrap(), ["people"]);

    let mut secret = people();
    secret.sheet_mut("people").unwrap().column_mut(3).encrypted = true;
    let e = run_query(&secret, r#"SELECT DCount("*","people","pay>100")"#, &[]).unwrap_err();
    assert!(e.contains("encrypted column"), "{e}");
}

#[test]
fn auto_numbers_go_on_from_the_largest() {
    let wb = people();
    aegis_db::save_schema(&mut wb.clone(), &load_schema(&wb));
    assert!(load_schema(&wb).tables[0].columns[0].auto_number);
    let plan = aegis_db::plan_write(&wb, "INSERT INTO people (dept, pay) SELECT dept, pay FROM people WHERE dept='D1'", &[]).unwrap();
    let text = |a1: &str| plan.overlay[&("people".to_string(), CellCoord::from_a1(a1).unwrap())].raw_input.clone();
    assert_eq!((text("A6"), text("A7"), text("D7")), ("8".into(), "9".into(), "300".into()));
    // two drafts waiting together do not take the same row or number, nor does it matter that one is refused
    let mut two = people();
    let names: Vec<String> =
        [1, 2, 3].map(|n| stage_sql_write(&mut two, &format!("INSERT INTO people (dept, pay) VALUES ('N{n}', {n})"), "t").unwrap().branch_name).to_vec();
    two.approve_branch(&names[2], "r", false).unwrap();
    two.history.reject_branch(&names[1], "r", "no").unwrap();
    two.approve_branch(&names[0], "r", false).unwrap();
    two.recalc();
    assert_eq!(query(&two, "SELECT id, dept FROM people WHERE id > 7 ORDER BY id"), [["8", "N1"], ["10", "N3"]]);
    assert_eq!(query(&two, "SELECT COUNT(*) FROM people"), [["6"]]);
    assert!(check_integrity(&two, None).ok);
    let given = aegis_db::plan_write(&wb, "INSERT INTO people (id, pay) VALUES (20, 1), (NULL, 2)", &[]).unwrap();
    assert_eq!(given.overlay[&("people".to_string(), CellCoord::from_a1("A7").unwrap())].raw_input, "21");
}

/// As the Access engine stores them: left out, given as Null, and set to Null.
#[test]
fn yes_no_fields_are_never_empty() {
    let mut wb = people();
    approve(&mut wb, "INSERT INTO people (dept, pay) VALUES ('N', 1)");
    approve(&mut wb, "INSERT INTO people (dept, 재직) VALUES ('N', NULL), ('N', TRUE)");
    approve(&mut wb, "INSERT INTO people (dept, pay) SELECT 'N', pay FROM people WHERE id=1");
    approve(&mut wb, "UPDATE people SET 재직=NULL WHERE id=2");
    assert_eq!(
        query(&wb, "SELECT id, 재직 FROM people WHERE id=2 OR dept='N' ORDER BY id"),
        [["2", "FALSE"], ["8", "FALSE"], ["9", "FALSE"], ["10", "TRUE"], ["11", "FALSE"]]
    );
    assert_eq!(query(&wb, "SELECT COUNT(*) FROM people WHERE NOT 재직"), [["5"]]);
    assert_eq!(query(&wb, "SELECT 재직, COUNT(*) FROM people GROUP BY 재직"), [["TRUE", "3"], ["FALSE", "5"]]);
    // a default of the table still counts, and an empty number stays empty
    let mut schema = load_schema(&wb);
    schema.tables[0].columns[2].default_value = "TRUE".into();
    aegis_db::save_schema(&mut wb, &schema);
    approve(&mut wb, "INSERT INTO people (dept) VALUES ('M')");
    assert_eq!(query(&wb, "SELECT 재직, pay FROM people WHERE dept='M'"), [["TRUE", ""]]);
}

#[test]
fn nothing_is_calculated_from_encrypted_columns() {
    let mut wb = people();
    let mut schema = load_schema(&wb);
    for (name, sql) in [
        ("Plain", "SELECT id, dept, pay AS amount FROM people"),
        ("Chain", "SELECT id, amount AS money FROM Plain"),
        ("Total", "SELECT dept, SUM(pay) AS total FROM people GROUP BY dept"),
    ] {
        schema.queries.push(aegis_db::SavedQuery { name: name.into(), sql: sql.into(), description: String::new() });
    }
    aegis_db::save_schema(&mut wb, &schema);
    wb.add_sheet("bonus").unwrap();
    for (a, t) in [("A1", "id"), ("B1", "pay"), ("A2", "1"), ("B2", "5"), ("A3", "2"), ("B3", "6")] {
        wb.set_a1("bonus", a, t).unwrap();
    }
    wb.recalc();
    assert_eq!(query(&wb, "SELECT SUM(money) FROM Chain"), [["650"]]);
    wb.sheet_mut("people").unwrap().column_mut(3).encrypted = true;
    for sql in [
        "SELECT SUM(pay) FROM people",
        "SELECT dept, Avg(p.pay) FROM people AS p GROUP BY dept",
        "SELECT MAX(pay) FROM people",
        "SELECT pay*1 FROM people",
        "SELECT 1+[pay] AS x FROM people",
        "SELECT IIf(id>1, pay, 0) FROM people",
        "SELECT pay & '' FROM people",
        "SELECT COUNT(DISTINCT pay) FROM people",
        "SELECT * FROM (SELECT SUM(pay) AS s FROM people)",
        "SELECT (SELECT SUM(pay) FROM people) FROM bonus",
        "SELECT id FROM people WHERE id IN (SELECT id FROM bonus) AND pay > 1",
        "SELECT p.id FROM people p INNER JOIN bonus b ON p.pay = b.pay",
        "SELECT id, pay AS money FROM people ORDER BY money",
        "SELECT SUM(amount) FROM Plain",
        "SELECT SUM(money) FROM Chain",
        "SELECT * FROM Total",
        "Total",
        "TRANSFORM SUM(pay) SELECT dept FROM people GROUP BY dept PIVOT id",
        r#"SELECT DSum("pay*1","people")"#,
        r#"SELECT DAvg("amount","Plain")"#,
        r#"SELECT DLookup("id","people","pay=100")"#,
        "SELECT id FROM people UNION SELECT SUM(pay) FROM people",
    ] {
        let e = run_query(&wb, sql, &[]).map(|r| grid(&r)).unwrap_err();
        assert!(e.contains("encrypted column"), "{sql}: {e}");
    }
    // showing the mask and counting are fine, and so is a column of another table with the same name
    for (sql, first) in [
        ("SELECT pay FROM people", vec!["****"]),
        ("SELECT TOP 1 pay, id FROM people ORDER BY id", vec!["****", "1"]),
        ("SELECT DISTINCT dept, pay AS p FROM people ORDER BY dept", vec!["D1", "****"]),
        ("SELECT COUNT(pay), COUNT(*) FROM people", vec!["4", "4"]),
        ("SELECT * FROM Chain ORDER BY id", vec!["1", "****"]),
        ("SELECT SUM(b.pay) FROM people AS p INNER JOIN bonus AS b ON p.id = b.id", vec!["11"]),
        ("SELECT SUM(pay) FROM bonus", vec!["11"]),
        (r#"SELECT DCount("pay","people"), DLookup("pay","people","id=1"), DSum("pay","bonus")"#, vec!["4", "****", "11"]),
        (r#"SELECT "pay" & id FROM people WHERE id=1"#, vec!["pay1"]),
    ] {
        assert_eq!(query(&wb, sql)[0], first, "{sql}");
    }
    // a table that is called like its secret column
    wb.rename_sheet("people", "pay").unwrap();
    assert_eq!(query(&wb, "SELECT pay.id, pay.pay FROM pay WHERE pay.id = 1"), [["1", "****"]]);
    assert!(run_query(&wb, "SELECT pay.id FROM pay ORDER BY pay.pay", &[]).is_err());
}

/// A sheet of its own with these rows.
fn sheet(wb: &mut Workbook, name: &str, rows: &[&[&str]]) {
    if wb.sheet_index(name).is_none() {
        wb.add_sheet(name).unwrap();
    }
    for (r, row) in rows.iter().enumerate() {
        for (c, text) in row.iter().enumerate().filter(|(_, t)| !t.is_empty()) {
            wb.set(name, CellCoord::new(r as u64, c as u32), text).unwrap();
        }
    }
    wb.recalc();
}

// every expected value below comes from Access itself (the engine of Office 2016 in Korean)
#[test]
fn access_calculates_with_null_text_and_dates() {
    let mut wb = Workbook::new();
    sheet(&mut wb, "T", &[&["id", "n", "s", "d"], &["1", "1.5", "가", "2026-01-31"], &["2", "", "abc", ""]]);
    let one = |sql: &str| query(&wb, &format!("SELECT {sql} FROM T WHERE id = 1")).remove(0);
    assert_eq!(one("-n^2, -2^2, 2^-1, -(2^2), -1+3, 5-2*3"), ["-2.25", "4", "0.5", "-4", "2", "-1"]);
    assert_eq!(one("'5'*2, '5'+'6', '5'+1, '1,234'*2, 'a'+1, n/0"), ["10", "56", "6", "2468", "", ""]);
    assert_eq!(one("n Xor 1, 1 Eqv 1, 1 Imp 0, True Xor False"), ["0", "-1", "0", "-1"]);
    assert_eq!(one("d*1, CDbl(d), CDate(46053.5), Fix(#2026-01-05 13:00#)"), ["46053", "46053", "2026-01-31 12:00", "2026-01-05"]);
    assert_eq!(one("CInt('12.5'), CLng(3000000000), CByte(256), CDbl('(5)'), CCur(1.00005)"), ["12", "", "", "-5", "1"]);
    assert_eq!(one("DatePart('ww',#2027-01-01#,2,2), DatePart('ww',#2026-01-01#,2,3), Format(#2026-01-05#,'ww',2,2)"), ["53", "52", "2"]);
    assert_eq!(one("#31/1/2026#, #1/5/26#, #3/4/99#"), ["2026-01-31", "2026-01-05", "1999-03-04"]);
    assert!(run_query(&wb, "SELECT #2/30/2026#", &[]).is_err());
}

#[test]
fn access_formats() {
    let wb = Workbook::new();
    let one = |sql: &str| query(&wb, &format!("SELECT {sql}")).remove(0);
    assert_eq!(one("Format('01012345678','@@@-@@@@-@@@@'), Format('abcdefgh','!@@@-@@@'), Format('Abc','>')"), ["010-1234-5678", "cde-fgh", "ABC"]);
    assert_eq!(one("Format(0,'0;-0;없음;널'), Format(Null,'0;-0;없음;널'), Format(1234.5,'Currency')"), ["없음", "널", "₩1,235"]);
    assert_eq!(one("Format(#2026-01-31 13:45:30#,'General Date'), Format(#2026-01-31#,'Long Date')"), ["2026-01-31 오후 1:45:30", "2026년 1월 31일 토요일"]);
    assert_eq!(
        one("FormatNumber(-1234.5,1,-1,-1), FormatCurrency(1.5), FormatPercent(1.5), FormatDateTime(#13:45:00#,4)"),
        ["(1,234.5)", "₩2", "150.00%", "13:45"]
    );
    assert_eq!(one("Str(-0.005), Hex(-1), Oct(8), AscW('가'), Chr(Asc('가')), MonthName(3,True)"), ["-.005", "FFFFFFFF", "10", "-21504", "가", "3"]);
    // the character codes of Korean Windows, which other systems do not have
    if cfg!(windows) {
        assert_eq!(one("Asc('가'), Chr(-20319)"), ["-20319", "가"]);
    }
    assert_eq!(one("Round(Pmt(0.01,12,1000),4), Round(Rate(12,-100,1000),6), SYD(1000,100,5,2), DDB(1000,100,5,2)"), ["-88.8488", "0.029229", "240", "240"]);
    assert_eq!(one("Replace('aAa','a','b'), Replace('aAa','a','b',1,1), Replace('aAa','a','b',2), Replace('aAa','a','b',1,-1,0)"), ["bbb", "bAa", "bb", "bAb"]);
}

#[test]
fn access_compares_texts() {
    let mut wb = Workbook::new();
    let rows: Vec<Vec<&str>> = ["w", "b", "나", "'2", "a-b", "Z", "가", "A", "ab", "'10", "-", "ㄱ", "あ"].iter().map(|w| vec![*w]).collect();
    sheet(&mut wb, "T", &rows.iter().map(Vec::as_slice).collect::<Vec<_>>());
    let list = |sql: &str| query(&wb, sql).into_iter().map(|r| r.join(",")).collect::<Vec<_>>().join(" ");
    assert_eq!(list("SELECT w FROM T ORDER BY w"), "- 10 2 ㄱ 가 나 A ab a-b b Z あ");
    assert_eq!(list("SELECT w FROM T WHERE Left(w,1) = 'a' ORDER BY w"), "A ab a-b");
    assert_eq!(list("SELECT w FROM T WHERE w ALike 'a%' ORDER BY w DESC"), "a-b ab A");
    assert_eq!(list("SELECT w FROM T WHERE w Like '[!a-z]' AND w Not Like '#' ORDER BY w"), "- ㄱ 가 나 あ");
    assert_eq!(list("SELECT w FROM T WHERE w Like 'a%'"), "a-b A ab", "the wildcards of other databases work too");
    assert_eq!(list("SELECT Count(*) FROM T WHERE 9 Between 20 And 1"), "12");
    // an alias in the next item, and headings as they were written
    let r = run_query(&wb, "SELECT Left(w, 1) AS k, k & '!' FROM T WHERE w = 'b'", &[]).unwrap();
    assert_eq!((r.columns, r.rows[0][1].display()), (vec!["k".to_string(), "k & '!'".to_string()], "b!".to_string()));
}

#[test]
fn writes_over_joined_tables() {
    let mut wb = Workbook::new();
    sheet(&mut wb, "Sales", &[&["id", "item", "price"], &["1", "a", "10"], &["2", "b", "20"], &["3", "c", "30"]]);
    sheet(&mut wb, "Items", &[&["item", "rate", "old"], &["a", "2", "TRUE"], &["b", "3", "FALSE"]]);
    for name in ["Sales", "Items"] {
        let columns = wb.sheet(name).unwrap().used_size().1;
        let names = (0..columns).map(|c| wb.value(name, CellCoord::new(0, c)).display());
        let columns = names
            .map(|name| DbColumnDef { name, ty: aegis_core::StrongType::Any, not_null: false, unique: false, default_value: String::new(), auto_number: false })
            .collect();
        define_table(&mut wb, TableDef { sheet: name.into(), columns, primary_key: Vec::new(), foreign_keys: Vec::new() }).unwrap();
    }
    let after = |sql: &str, table: &str| {
        let mut wb = wb.clone();
        approve(&mut wb, sql);
        query(&wb, &format!("SELECT * FROM {table}")).into_iter().map(|r| r.join(",")).collect::<Vec<_>>().join(" ")
    };
    assert_eq!(after("UPDATE Sales INNER JOIN Items ON Sales.item = Items.item SET Sales.price = Sales.price * Items.rate", "Sales"), "1,a,20 2,b,60 3,c,30");
    assert_eq!(after("UPDATE Sales AS s LEFT JOIN Items AS i ON s.item = i.item SET s.price = 0 WHERE i.item Is Null", "Sales"), "1,a,10 2,b,20 3,c,0");
    assert_eq!(after("DELETE Sales.* FROM Sales INNER JOIN Items ON Sales.item = Items.item WHERE Items.old = True", "Sales"), "2,b,20 3,c,30");
    assert_eq!(after("UPDATE Sales SET Sales.price = '1,234.5' WHERE Sales.id = 1", "Sales").split(' ').next(), Some("1,a,1,234.5"));
    let same = stage_sql_write(&mut wb.clone(), "UPDATE Sales SET price = 10 WHERE id = 1", "t").unwrap_err();
    assert!(same.contains("1 row(s) that already hold"), "{same}");
}

#[test]
fn common_sql_reaches_past_the_plain_dialect() {
    let mut wb = Workbook::new();
    sheet(&mut wb, "Pay", &[&["name", "Dept", "pay"], &["Kim", "A", "300"], &["Lee", "a", "500"], &["Park", "A", ""]]);
    let run = |wb: &Workbook, sql: &str| aegis_core::sql::execute(wb, sql, &sql_options());
    let text = |wb: &Workbook, sql: &str| {
        let r = run(wb, sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
        r.rows.iter().map(|r| r.iter().map(Value::display).collect::<Vec<_>>().join(",")).collect::<Vec<_>>().join(";")
    };
    assert_eq!(text(&wb, "SELECT name FROM Pay WHERE pay > (SELECT AVG(pay) FROM Pay)"), "Lee");
    assert_eq!(text(&wb, "SELECT \"name\" FROM Pay WHERE Dept = 'a' UNION SELECT 'x'"), "Lee;x", "texts differ by case");
    assert_eq!(text(&wb, "WITH t AS (SELECT Dept, SUM(pay) AS p FROM Pay GROUP BY Dept) SELECT * FROM t WHERE p > 400"), "a,500");
    assert_eq!(text(&wb, "SELECT CASE WHEN pay > 400 THEN 'H' WHEN pay IS NULL THEN '-' ELSE 'L' END, name || '!' FROM Pay"), "L,Kim!;H,Lee!;-,Park!");
    assert_eq!(text(&wb, "SELECT name, RANK() OVER (ORDER BY pay DESC), pay > 400 FROM Pay WHERE pay > 0 ORDER BY name"), "Kim,2,0;Lee,1,1");
    assert_eq!(text(&wb, "SELECT A FROM Pay WHERE C IN (SELECT MAX(C) FROM Pay)"), "Lee", "columns by their letters");
    assert_eq!(run(&wb, "SELECT name FORM Pay").unwrap_err(), "Expected FROM clause, got 'Pay'");
    let only = aegis_core::sql::SqlOptions { allowed_sheets: vec!["Other".into()], ..sql_options() };
    let denied = aegis_core::sql::execute(&wb, "SELECT name FROM Pay UNION SELECT 1", &only).unwrap_err();
    assert_eq!(denied, "Access denied to sheet: Pay");
    // encrypted columns are masked and never calculated with
    wb.sheet_mut("Pay").unwrap().column_mut(2).encrypted = true;
    wb.recalc();
    assert!(!text(&wb, "SELECT name, C FROM Pay UNION SELECT 'x', 1").contains("300"));
    for sql in ["SELECT name FROM Pay WHERE C > (SELECT AVG(C) FROM Pay)", "SELECT C || '' FROM Pay", "SELECT CASE WHEN C > 400 THEN 1 END FROM Pay"] {
        assert!(run(&wb, sql).unwrap_err().contains("Security policy"), "{sql}");
    }
}

/// Bytes that are not UTF-8 come out of damaged files; they are no reason to stop.
#[test]
fn text_that_is_not_utf8_is_read_anyway() {
    let wb = book();
    assert_eq!(
        query(
            &wb,
            "SELECT CAST(x'41ff42' AS TEXT) AS t, LEN(CAST(x'41ff42' AS TEXT)) AS n FROM Customers WHERE CustomerID = (SELECT MIN(CustomerID) FROM Customers)"
        ),
        [["A\u{fffd}B", "3"]]
    );
    let path = temp("bytes.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("CREATE TABLE t (a TEXT); INSERT INTO t VALUES (CAST(x'41ff42' AS TEXT));").unwrap();
    drop(db);
    let mut back = Workbook::empty();
    aegis_db::import_sqlite(&back, &path).unwrap().changes.apply(&mut back).unwrap();
    assert_eq!(back.value_a1("t", "A2").display(), "A\u{fffd}B");
}
