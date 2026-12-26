//! Runs the `aegis` binary on files in a temporary folder.

use std::path::{Path, PathBuf};
use std::process::Command;

struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("aegis_cli_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }

    fn file(&self, name: &str, text: &str) -> String {
        let p = self.0.join(name);
        std::fs::write(&p, text).unwrap();
        p.to_string_lossy().into_owned()
    }

    fn path(&self, name: &str) -> String {
        self.0.join(name).to_string_lossy().into_owned()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn aegis(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_aegis")).args(args).output().unwrap();
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
}

fn ok(args: &[&str]) -> String {
    let (code, out, err) = aegis(args);
    assert_eq!(code, 0, "aegis {args:?}\n{out}{err}");
    out
}

fn book(d: &Dir, name: &str, script: &str) -> String {
    let txt = d.file(&format!("{name}.txt"), script);
    let file = d.path(&format!("{name}.aegis"));
    ok(&["convert", &txt, &file]);
    file
}

const BASE: &str = "[Data]\nA1: Item\nB1: Qty\nA2: pen\nB2: 3\nA3: ink\nB3: 5\nC2: =B2*10\n";

#[test]
fn help_aliases_show_usage_without_a_value() {
    let usage = ok(&["help"]);
    assert!(!usage.is_empty());
    assert_eq!(ok(&["--help"]), usage);
    assert_eq!(ok(&["-h"]), usage);
}

#[test]
fn version_and_help_of_one_command() {
    assert_eq!(ok(&["--version"]).trim(), format!("aegis {}", env!("CARGO_PKG_VERSION")));
    let usage = ok(&["branch", "--help"]);
    assert!(usage.contains("aegis branch") && !usage.contains("aegis eval"), "{usage}");
}

/// A database edit waits as a draft; who approved it and what an import did is in the audit log.
#[test]
fn database_edits_are_approved_from_the_command_line() {
    let d = Dir::new("draft");
    let file = d.path("b.aegis");
    ok(&["template", "db", "--output", &file]);
    ok(&["db", "write", &file, "UPDATE Customers SET Name = 'bank' WHERE CustomerID = 1"]);
    let list = ok(&["draft", &file]);
    let name = list.split_whitespace().find(|w| w.starts_with("draft/")).unwrap_or_else(|| panic!("{list}")).to_string();
    assert!(ok(&["draft", &file, "show", &name]).contains("bank"));
    assert!(!ok(&["open", &file]).contains("bank"));
    ok(&["draft", &file, "approve", &name, "--reviewer", "김검토"]);
    assert!(ok(&["open", &file]).contains("bank"));
    let (code, _, err) = aegis(&["draft", &file, "approve", &name]);
    assert!(code != 0 && !err.is_empty());
    assert!(ok(&["audit", &file]).contains("김검토"));
    // names of branches may be Korean, and the main line can be asked for by name
    ok(&["branch", &file, "create", "결산-검토"]);
    ok(&["branch", &file, "checkout", "결산-검토"]);
    ok(&["branch", &file, "checkout", "main"]);
}

#[test]
fn a_closed_pipe_is_not_an_error() {
    use std::process::Stdio;
    let mut child = Command::new(env!("CARGO_BIN_EXE_aegis")).args(["functions", "EXCEL"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    drop(child.stdout.take());
    let out = child.wait_with_output().unwrap();
    assert!(!String::from_utf8_lossy(&out.stderr).contains("panicked"));
}

#[test]
fn stata_output_after_reverting_a_saved_edit() {
    let d = Dir::new("stata-save");
    let input = book(&d, "input", "[Data]\nA1: x\nA2: 1\n");
    let script = d.file("edit.do", "replace x = 2\nsave, replace\nreplace x = 1\nsave, replace\n");
    let output = d.path("output.aegis");
    ok(&["stata", &script, "--book", &input, "--output", &output]);
    assert!(ok(&["diff", &input, &output]).contains("changed cells: 0"));
}

#[test]
fn diff_merge_and_conflicts() {
    let d = Dir::new("merge");
    let base = book(&d, "base", BASE);
    let ours = book(&d, "ours", &BASE.replace("B2: 3", "B2: 4"));
    let theirs = book(&d, "theirs", &BASE.replace("B3: 5", "B3: 6"));
    let clash = book(&d, "clash", &BASE.replace("B2: 3", "B2: 9"));
    assert!(ok(&["diff", &base, &ours]).contains("changed cells: 1\n  Data!B2: 3 -> 4\n"));
    let merged = d.path("m.aegis");
    assert!(ok(&["merge", &base, &ours, &theirs, "--output", &merged]).contains("auto-merged=1"));
    assert!(ok(&["open", &merged]).contains("40"), "the formula sees the merged value");
    let (code, out, err) = aegis(&["merge", &base, &ours, &clash]);
    assert_eq!(code, 2);
    assert!(out.contains("CONFLICT Data!B2 | base=3 | ours=4 | theirs=9") && err.contains("conflict"), "{out}{err}");
    assert!(ok(&["merge", &base, &ours, &clash, "--strategy", "theirs"]).contains("resolved-conflicts=1"));
}

#[test]
fn branches() {
    let d = Dir::new("branch");
    let f = book(&d, "b", BASE);
    ok(&["branch", &f, "create", "what-if", "higher qty"]);
    assert!(ok(&["branch", &f, "checkout", "what-if"]).contains("active: what-if"));
    assert!(ok(&["branch", &f]).contains("  * what-if (from main) - higher qty"));
    assert_eq!(aegis(&["branch", &f, "delete", "what-if"]).0, 2, "the active branch cannot be deleted");
    ok(&["branch", &f, "checkout", "main"]);
    ok(&["branch", &f, "delete", "what-if"]);
    assert!(!ok(&["branch", &f]).contains("what-if"));
}

#[test]
fn sql_tidy_brief_xray() {
    let d = Dir::new("analysis");
    let csv = d.file("s.csv", "Item,Qty,Price\npen,3,100\nink,5,50\npad,8,20\n");
    let out = ok(&["sql", &csv, "SELECT Item, Qty FROM s WHERE Qty > 3 ORDER BY Qty DESC", "--csv"]);
    assert_eq!(out, "Item,Qty\npad,8\nink,5\n", "--csv prints only the table");
    let bound = d.path("bound.aegis");
    ok(&["sql", &csv, "SELECT SUM(Qty) AS q FROM s", "--bind", "View", "--output", &bound]);
    assert!(ok(&["open", &bound, "--sheet", "View"]).contains("16"));
    assert!(ok(&["brief", &csv]).contains("Qty (Int64): 3 values, 0.0% missing, 3 distinct; min 3"));

    let rep = book(
        &d,
        "rep",
        "[rep]\nA1: Sales 2026\nA3: Region\nB3: Jan\nC3: Feb\nD3: Mar\nA4: North\nB4: 10\nC4: 20\nD4: 1\nA5: South\nB5: 5\nC5: 5.5\nD5: 2\nA6: Total\nB6: =SUM(B4:B5)\nC6: =SUM(C4:C5)\nD6: =SUM(D4:D5)\n",
    );
    assert!(ok(&["tidy", &rep, "--sheet", "rep", "--dry-run"]).contains("\"unpivot\": true"));
    assert!(ok(&["tidy", &rep, "--sheet", "rep"]).contains("grand total 43.5 = report total 43.5 (exact)"));
    assert!(ok(&["open", &rep, "--sheet", "_Tidy_rep"]).contains("North"));

    let x = ok(&["xray", &book(&d, "x", BASE), "--sheet", "Data", "--cell", "C2"]);
    assert!(x.contains("Data!C2 = 30  (=B2*10)") && x.contains("Data!B2  3") && x.contains("Mul"), "{x}");
}

#[test]
fn circular_references_are_calculated_when_asked() {
    let d = Dir::new("iterate");
    // interest on the average balance
    let f = book(&d, "loan", "[S]\nA1: 100\nA2: =A1*0.1+A3/2\nA3: =A2*0.5\n");
    assert!(ok(&["open", &f]).contains("#CYCLE!"));
    assert!(ok(&["iterate", &f]).contains("off (at most 100 times"));
    assert!(ok(&["iterate", &f, "--count", "500", "--delta", "1e-12"]).contains("on (at most 500 times"));
    let shown = ok(&["open", &f]);
    assert!(shown.contains("13.33333333") && shown.contains("6.66666666"), "{shown}");
    let x = d.path("loan.xlsx");
    ok(&["convert", &f, &x]);
    assert!(ok(&["iterate", &x]).contains("on (at most 500 times"));
    assert_eq!(aegis(&["iterate", &f, "maybe"]).0, 2);
    assert_eq!(aegis(&["iterate", &f, "--count", "0"]).0, 2);
    ok(&["iterate", &f, "off"]);
    assert!(ok(&["open", &f]).contains("#CYCLE!"));
}

#[test]
fn wasm_modules() {
    let d = Dir::new("wasm");
    let f = book(&d, "w", BASE);
    // (func (export "mul") (param f64 f64) (result f64) local.get 0 local.get 1 f64.mul)
    let wasm: &[u8] = &[
        0, 0x61, 0x73, 0x6d, 1, 0, 0, 0, 1, 7, 1, 0x60, 2, 0x7c, 0x7c, 1, 0x7c, 3, 2, 1, 0, 7, 7, 1, 3, b'm', b'u', b'l', 0, 0, 10, 9, 1, 7, 0, 0x20, 0, 0x20,
        1, 0xa2, 0x0b,
    ];
    let w = d.path("mul.wasm");
    std::fs::write(&w, wasm).unwrap();
    ok(&["wasm", &f, "add", "math", &w]);
    ok(&["wasm", &f, "udf", "TIMES", "math", "mul"]);
    assert!(ok(&["wasm", &f]).contains("=WASM.TIMES(...) -> math::mul [Float64]"));
    assert_eq!(aegis(&["wasm", &f, "remove", "nope"]).0, 2);
    assert!(Path::new(&f).exists());
}

#[test]
fn packages_econ_db_bi_cli() {
    let d = Dir::new("pkgs");
    // Econ functions & eval
    assert!(ok(&["functions", "ECON"]).contains("ECON.ARIMA"));
    assert!(ok(&["function", "ECON.HPFILTER"]).contains("package: econ"));
    assert!(ok(&["eval", "=BI.GROWTH(120, 100)"]).contains("0.2"));
    // Feature profile hides econ from list but still evaluates it
    let basic_list = ok(&["functions", "--profile", "basic"]);
    assert!(!basic_list.contains("ECON.ARIMA") && !basic_list.contains("ODE.SOLVE"));

    // DB template -> integrity check -> query -> draft write
    let db_file = d.path("db.aegis");
    ok(&["template", "db", "--output", &db_file]);
    assert!(ok(&["db", "check", &db_file]).contains("OK (0 violations)"));
    assert!(ok(&["db", "query", &db_file, "CustomerTotals", "--csv"]).contains("Total"));
    assert!(ok(&["db", "write", &db_file, "INSERT INTO Customers (CustomerID, Name, Region) VALUES (4, '최민수', '대전')"]).contains("draft/db-"));

    // BI template -> refresh & slicer apply
    let bi_file = d.path("bi.aegis");
    ok(&["template", "bi", "--output", &bi_file]);
    let ref_all = ok(&["bi", "refresh", &bi_file]);
    assert!(ref_all.contains("730,000"), "{ref_all}");
    let ref_seoul = ok(&["bi", "refresh", &bi_file, "--slicer", "region", "--select", "서울"]);
    assert!(ref_seoul.contains("320,000"), "{ref_seoul}");

    // Package store keygen + trust + list
    let store_dir = d.path("store");
    let kg = ok(&["pkg", "keygen"]);
    let pubkey = kg.lines().find_map(|l| l.trim().strip_prefix("public_key:")).unwrap().trim().to_string();
    assert!(ok(&["pkg", "trust", "TestPub", &pubkey, "--store", &store_dir]).contains("trusted publisher 'TestPub'"));
    assert!(ok(&["pkg", "list", "--store", &store_dir]).contains("TestPub"));
}
