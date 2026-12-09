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
