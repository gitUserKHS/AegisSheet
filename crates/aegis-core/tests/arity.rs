//! Every function, called with too few, too many or odd arguments, returns a value or an error
//! instead of panicking.

use aegis_core::formula::functions::NAMES;
use aegis_core::{CellCoord, Workbook};
use std::panic::{catch_unwind, AssertUnwindSafe};

#[test]
fn every_function_survives_any_argument_count() {
    let args = [
        "0",
        "-1",
        "1E300",
        "1E15,1E15,1E15,1E15",
        "0,0,0,0,0,0",
        "\"\",\"\",\"\",\"\"",
        "TRUE,TRUE,TRUE,TRUE",
        "A1:A1,A1:A1,A1:A1,A1:A1",
        "A1:B2,1,1,1,1",
        "A1:B2,LAMBDA(x,x)",
        "Z9,Z9,Z9",
        "\"2024-01-31\",\"9999-12-31\",1",
        "",
        "1",
        "1,2",
        "1,2,3",
        "1,2,3,4",
        "A1:B2",
        "(A1:B2,Z9)",
        "(A1:B2,Z9),(A1,B2),2,2",
        "r,(A1:B2,Z9),r",
        "(A1:B2,Z9),LAMBDA(r,r)",
        "\"x\"",
        "A1:B2,\"x\"",
        "{1,2;3,4},0",
        "-1,-1,-1,-1,-1,-1,-1",
    ];
    let mut base = Workbook::new();
    base.add_sheet("S").unwrap();
    base.set("S", CellCoord::new(0, 0), "1").unwrap();
    base.set("S", CellCoord::new(1, 1), "x").unwrap();
    let mut bad = Vec::new();
    for name in NAMES {
        for a in args {
            let f = format!("={name}({a})");
            let mut wb = base.clone();
            let r = catch_unwind(AssertUnwindSafe(|| {
                if wb.set("S", CellCoord::new(5, 5), &f).is_ok() {
                    wb.recalc();
                }
            }));
            if r.is_err() {
                bad.push(f);
            }
        }
    }
    assert!(bad.is_empty(), "{} formulas panicked:\n{}", bad.len(), bad.join("\n"));
}
