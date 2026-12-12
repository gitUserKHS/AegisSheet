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
    assert_eq!(query(&wb, "SELECT 1+2 & '원' AS price, 'A' & 1+2 label, '가' & NULL & '나', IsNull(NULL & NULL)"), [["3원", "A3", "가나", "1"]]);
    assert_eq!(query(&wb, "SELECT UCase('école'), LCase('ÄBC'), IsNull(UCase(NULL))"), [["ÉCOLE", "äbc", "1"]]);
    assert_eq!(query(&wb, "SELECT TOP 1 UCase('a' & (1+2)) & '-' & (3*2) WHERE 'a' & 2 = 'a2'"), [["A3-6"]]);
    assert_eq!(query(&wb, "SELECT CASE WHEN 'a' & 2 = 'a2' THEN 'Y' & 1 ELSE 'Z' END & '!'"), [["Y1!"]]);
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
    assert_eq!(query(&wb, "SELECT StDev(Amount) > 70000, First(OrderID), Last(OrderID) FROM Orders"), [["1", "101", "103"]]);

    // a saved query may be used inside another
    save_query(&mut wb, SavedQuery { name: "Big".into(), sql: "SELECT TOP 1 * FROM CustomerTotals".into(), description: String::new() }).unwrap();
    assert_eq!(query(&wb, "Big"), [["한빛상사", "245000"]]);

    // parameters, both ways of writing them
    let sql = "PARAMETERS [Least] Currency; SELECT OrderID FROM Orders WHERE Amount >= [Least] ORDER BY OrderID";
    assert_eq!(query_parameters(&wb, sql).unwrap(), ["Least"]);
    assert_eq!(grid(&run_query(&wb, sql, &[("least".into(), Value::int(150000))]).unwrap()), [["101"], ["102"]]);
    assert!(run_query(&wb, sql, &[]).unwrap_err().contains("parameter"));
    assert_eq!(query_parameters(&wb, "SELECT :a + :b").unwrap(), ["a", "b"]);
}

#[test]
fn sums_are_exact_and_dates_compare() {
    let mut wb = Workbook::empty();
    wb.add_sheet("Sheet1").unwrap();
    for (a, v) in [("A1", "ordered"), ("B1", "price"), ("A2", "2024-01-05"), ("B2", "0.1"), ("A3", "2024-03-09"), ("B3", "0.2")] {
        wb.set_a1("Sheet1", a, v).unwrap();
    }
    assert_eq!(query(&wb, "SELECT SUM(price) = 0.3, SUM(price) FROM Sheet1"), [["1", "0.3"]]);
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
    let rows = query(&wb, "SELECT * FROM Customers");
    assert!(rows.iter().all(|r| !r.iter().any(|v| v.contains("상사") || v.contains("물산"))), "{rows:?}");
    assert!(run_query(&wb, "SELECT CustomerID FROM Customers WHERE Name = '한빛상사'", &[]).unwrap_err().contains("encrypted"));
    assert!(run_query(&wb, "SELECT CustomerID FROM Customers ORDER BY Name", &[]).is_err());
    assert!(stage_sql_write(&mut wb, "UPDATE Customers SET Name = 'x'", "tester").unwrap_err().contains("encrypted"));
    assert!(stage_sql_write(&mut wb, "UPDATE Customers SET Region = Name", "tester").unwrap_err().contains("encrypted"));

    let path = temp("secret.db");
    let notes = export_sqlite(&wb, &path).unwrap();
    assert!(notes.iter().any(|n| n.contains("****")), "{notes:?}");
    let bytes = std::fs::read(&path).unwrap();
    assert!(!bytes.windows("한빛상사".len()).any(|w| w == "한빛상사".as_bytes()));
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
        [["Hanbit", "2024-01-15", "1", "1000.5"], ["푸른물산", "2023-11-02 13:30", "0", "0.1"]]
    );
    assert_eq!(wb.value_a1("Customers", "D2").display(), "TRUE");

    // the stored queries run, including the one with a parameter
    assert_eq!(query(&wb, "SELECT * FROM CustomerTotals ORDER BY Total"), [["푸른물산", "240000"], ["Hanbit", "245000.25"]]);
    assert_eq!(query_parameters(&wb, "OrdersAbove").unwrap(), ["MinAmount"], "{:?}", schema.query("OrdersAbove"));
    let above = run_query(&wb, "OrdersAbove", &[("MinAmount".into(), Value::int(100_000))]).unwrap();
    assert_eq!(grid(&above), [["2", "240000"], ["1", "150000.25"]]);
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
    let column =
        |name: &str| aegis_db::DbColumnDef { name: name.into(), ty: aegis_core::StrongType::Any, not_null: false, unique: false, default_value: String::new() };
    let def =
        aegis_db::TableDef { sheet: sheet.clone(), columns: vec![column("id"), column("name")], primary_key: vec!["id".into()], foreign_keys: Vec::new() };
    aegis_db::define_table(&mut wb, def).unwrap();
    assert_eq!(wb.value_a1(&sheet, "A1").display(), "id");
    assert_eq!(wb.value_a1(&sheet, "B2").display(), "Kim");
    let result = aegis_db::run_query(&wb, &format!("SELECT name FROM {sheet}"), &[]).unwrap();
    assert_eq!(result.rows.len(), 1);
}
