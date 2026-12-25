//! Behaviour of the command language: data management, estimates checked against values that can
//! be worked out by hand or against a second method, and the sheet/file boundaries.

use aegis_core::changes::FileAccess;
use aegis_core::value::{CellCoord, Value};
use aegis_core::workbook::Workbook;
use aegis_stata::Session;

fn book(rows: &[&str]) -> (Workbook, String) {
    let mut wb = Workbook::new();
    let name = wb.sheets()[0].name.clone();
    for (r, line) in rows.iter().enumerate() {
        for (c, cell) in line.split(',').enumerate() {
            wb.set(&name, CellCoord::new(r as u64, c as u32), cell).unwrap();
        }
    }
    (wb, name)
}

/// Runs on a sheet and fails the test on any error.
fn run(wb: &Workbook, sheet: &str, code: &str) -> String {
    let out = Session::new().run(code, Some(wb), sheet, FileAccess::None);
    assert_eq!(out.error, None, "{code}\n{}", out.output);
    out.output
}

/// The values `display` prints for each expression after running `code`.
fn values(wb: &Workbook, sheet: &str, code: &str, expressions: &[&str]) -> Vec<f64> {
    let mut script = code.to_string();
    for e in expressions {
        script.push_str(&format!("\ndisplay \"@\" %20.12f {e}"));
    }
    let out = run(wb, sheet, &script);
    out.lines().filter_map(|l| l.strip_prefix('@')).map(|v| v.trim().parse().unwrap_or(f64::NAN)).collect()
}

#[track_caller]
fn close(a: f64, b: f64) {
    assert!((a - b).abs() <= 1e-6 * b.abs().max(1.0), "{a} != {b}");
}

fn simple() -> (Workbook, String) {
    book(&["x,y", "1,2", "2,4", "3,5", "4,4", "5,5"])
}

#[test]
fn regress_matches_hand_computation() {
    let (wb, s) = simple();
    let v = values(&wb, &s, "regress y x", &["_b[x]", "_b[_cons]", "_se[x]", "e(r2)", "e(F)", "e(N)", "e(df_r)", "e(rss)"]);
    close(v[0], 0.6);
    close(v[1], 2.2);
    close(v[2], 0.282_842_712_474_619);
    close(v[3], 0.6);
    close(v[4], 4.5);
    close(v[5], 5.0);
    close(v[6], 3.0);
    close(v[7], 2.4);
    let output = run(&wb, &s, "reg y x\npredict e, residuals\npredict fit\nsu e\nestat vif\nestat hettest\nestat ic\ntest x = 0.6\nlincom x*2 + _cons");
    assert!(output.contains("R-squared") && output.contains("_cons") && output.contains("Mean VIF"), "{output}");
    let v =
        values(&wb, &s, "reg y x\npredict e, resid\nsu e\nlocal m = r(mean)\ntest x = 0.6\nlocal f = r(F)\nlincom 2*x + _cons", &["`m'", "`f'", "r(estimate)"]);
    close(v[0], 0.0);
    close(v[1], 0.0);
    close(v[2], 3.4);
}

#[test]
fn factor_variables_and_interactions() {
    // y = 1 + 2x + 3*(g==2) + 5*(g==3) + 4*x*(g==3), exactly
    let mut rows = vec!["g,x,y".to_string()];
    for g in 1..=3 {
        for x in 0..5 {
            let y = 1 + 2 * x + if g == 2 { 3 } else { 0 } + if g == 3 { 5 + 4 * x } else { 0 };
            rows.push(format!("{g},{x},{y}"));
        }
    }
    let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
    let (wb, s) = book(&rows);
    let v = values(&wb, &s, "regress y i.g##c.x", &["_b[x]", "_b[2.g]", "_b[3.g]", "_b[3.g#c.x]", "_b[2.g#x]", "_b[_cons]", "e(df_m)"]);
    for (a, b) in v.iter().zip([2.0, 3.0, 5.0, 4.0, 0.0, 1.0, 5.0]) {
        close(*a, b);
    }
    let v = values(&wb, &s, "regress y ib3.g x", &["_b[1.g]", "_b[2.g]"]);
    assert!(v[0] < 0.0 && v[1] < 0.0, "{v:?}");
    // collinear columns are dropped with a note
    let out = run(&wb, &s, "gen x2 = 2*x\nregress y x x2");
    assert!(out.contains("omitted because of collinearity"), "{out}");
    run(&wb, &s, "regress y c.x#c.x g#c.x i.g\nregress y x i.g");
    run(&wb, &s, "regress y x i.g\ntest 2.g 3.g\nmargins, dydx(*)\nmargins, dydx(x) atmeans\nmargins");
}

#[test]
fn robust_and_clustered_errors_agree_with_the_econometrics_engine() {
    let y = [3.0, 5.2, 6.1, 9.4, 9.9, 13.0, 13.1, 18.0, 17.2, 22.5, 20.1, 27.0];
    let x: Vec<f64> = (1..=12).map(f64::from).collect();
    let id: Vec<String> = (0..12).map(|i| (i / 3).to_string()).collect();
    let mut rows = vec!["x,y,id".to_string()];
    rows.extend((0..12).map(|i| format!("{},{},{}", x[i], y[i], id[i])));
    let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
    let (wb, s) = book(&rows);
    let names = vec!["x".to_string()];
    let hc = aegis_econ::engine::regress_hc(&y, std::slice::from_ref(&x), &names, aegis_econ::engine::HcType::Hc1, true).unwrap();
    let cl = aegis_econ::engine::regress_cluster(&y, std::slice::from_ref(&x), &id, &names, true).unwrap();
    let v = values(&wb, &s, "regress y x, robust", &["_se[x]", "_se[_cons]"]);
    close(v[0], hc.se[1]);
    close(v[1], hc.se[0]);
    let v = values(&wb, &s, "regress y x, vce(cluster id)", &["_se[x]", "e(N_clust)", "e(df_r)"]);
    close(v[0], cl.se[1]);
    close(v[1], 4.0);
    close(v[2], 3.0);
    run(&wb, &s, "regress y x, vce(hc3)\nregress y x, noconstant beta");
}

/// A 2x2 table: x=0 has 3 ones in 10, x=1 has 6 ones in 10.
fn binary() -> (Workbook, String) {
    let mut rows = vec!["x,y"];
    rows.extend(std::iter::repeat_n("0,1", 3));
    rows.extend(std::iter::repeat_n("0,0", 7));
    rows.extend(std::iter::repeat_n("1,1", 6));
    rows.extend(std::iter::repeat_n("1,0", 4));
    book(&rows)
}

#[test]
fn logit_probit_and_poisson() {
    let (wb, s) = binary();
    let v = values(&wb, &s, "logit y x", &["_b[x]", "_b[_cons]", "_se[x]", "e(ll)"]);
    close(v[0], 3.5f64.ln());
    close(v[1], (3.0f64 / 7.0).ln());
    close(v[2], (1.0f64 / 3.0 + 1.0 / 7.0 + 1.0 / 6.0 + 1.0 / 4.0).sqrt());
    close(v[3], 3.0 * 0.3f64.ln() + 7.0 * 0.7f64.ln() + 6.0 * 0.6f64.ln() + 4.0 * 0.4f64.ln());
    let v = values(&wb, &s, "probit y x", &["normal(_b[_cons])", "normal(_b[_cons] + _b[x])"]);
    close(v[0], 0.3);
    close(v[1], 0.6);
    let v = values(&wb, &s, "poisson y x", &["exp(_b[_cons])", "exp(_b[x])"]);
    close(v[0], 0.3);
    close(v[1], 2.0);
    // the average marginal effect of the factor is the difference in proportions
    let out = Session::new().run("logit y i.x\nmargins, dydx(x)", Some(&wb), &s, FileAccess::None);
    assert!(out.error.is_none() && out.output.contains("1.x") && out.output.contains(".3"), "{}", out.output);
    let out = run(&wb, &s, "logistic y x\npredict p\nsu p\nlogit y x, or robust\nestat ic");
    assert!(out.contains("Odds ratio") && out.contains("3.5"), "{out}");
    // separation is reported, not looped on
    let (wb, s) = book(&["x,y", "1,0", "2,0", "3,1", "4,1"]);
    assert!(Session::new().run("logit y x", Some(&wb), &s, FileAccess::None).error.is_some());
}

fn panel() -> (Workbook, String) {
    let mut rows = vec!["id,t,x,y".to_string()];
    let noise = [0.3, -0.2, 0.1, -0.4, 0.2, 0.0, 0.5, -0.1, -0.3, 0.2, 0.1, -0.2, 0.4, -0.5, 0.3, -0.1, 0.2, -0.2, 0.0, 0.1];
    for id in 0..4 {
        for t in 0..5 {
            let x = ((id * 7 + t * 3) % 11) as f64 + t as f64 * 0.5;
            let y = 2.0 * x + [1.0, 4.0, -2.0, 7.0][id] + noise[id * 5 + t];
            rows.push(format!("{id},{},{x},{y}", 2000 + t));
        }
    }
    let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
    book(&rows)
}

#[test]
fn panel_estimators() {
    let (wb, s) = panel();
    let lsdv = values(&wb, &s, "regress y x i.id", &["_b[x]", "_se[x]"]);
    let fe = values(&wb, &s, "xtset id t\nxtreg y x, fe", &["_b[x]", "_se[x]", "e(N_g)"]);
    close(fe[0], lsdv[0]);
    close(fe[1], lsdv[1]);
    close(fe[2], 4.0);
    let a = values(&wb, &s, "areg y x, absorb(id)", &["_b[x]", "_se[x]"]);
    close(a[0], lsdv[0]);
    close(a[1], lsdv[1]);
    let re = values(&wb, &s, "xtset id t\nxtreg y x, re", &["_b[x]", "e(sigma_e)", "e(rho)"]);
    assert!((re[0] - 2.0).abs() < 0.2 && re[1] > 0.0 && (0.0..=1.0).contains(&re[2]), "{re:?}");
    run(&wb, &s, "xtset id t\nxtreg y x, fe vce(robust)\npredict u, u\npredict e, e\nxtreg y x, re robust theta\nregress y L.x D.x i.t\ngen lag = L.y\ncount if missing(lag)\nassert r(N) == 4");
}

#[test]
fn instrumental_variables() {
    let (wb, s) = book(&["z,x,y", "1,2,3", "2,2,5", "3,5,6", "4,4,10", "5,7,11", "6,6,13", "7,9,15", "8,9,19"]);
    // an instrument equal to the regressor gives OLS
    let ols = values(&wb, &s, "regress y x", &["_b[x]"]);
    let same = values(&wb, &s, "gen w = x\nivregress 2sls y (x = w)", &["_b[x]"]);
    close(same[0], ols[0]);
    // just identified: cov(z,y) / cov(z,x)
    let v = values(&wb, &s, "ivregress 2sls y (x = z)", &["_b[x]"]);
    let z: Vec<f64> = (1..=8).map(f64::from).collect();
    let x = [2.0, 2.0, 5.0, 4.0, 7.0, 6.0, 9.0, 9.0];
    let y = [3.0, 5.0, 6.0, 10.0, 11.0, 13.0, 15.0, 19.0];
    let cov = |a: &[f64], b: &[f64]| {
        let (ma, mb) = (a.iter().sum::<f64>() / 8.0, b.iter().sum::<f64>() / 8.0);
        a.iter().zip(b).map(|(p, q)| (p - ma) * (q - mb)).sum::<f64>()
    };
    close(v[0], cov(&z, &y) / cov(&z, &x));
    run(&wb, &s, "ivregress 2sls y (x = z), robust small");
}

#[test]
fn time_series() {
    let mut rows = vec!["t,y".to_string()];
    let mut y = 0.0;
    for t in 1..=80 {
        y = 0.6 * y + ((t * 37 % 17) as f64 - 8.0) / 4.0;
        rows.push(format!("{t},{y}"));
    }
    let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
    let (wb, s) = book(&rows);
    let out = run(&wb, &s, "tsset t\ndfuller y, lags(1)\narima y, arima(1,0,0)\nestat ic\ngen dy = D.y\ndfuller D.y");
    assert!(out.contains("ar.L1") && out.contains("MacKinnon"), "{out}");
}

#[test]
fn descriptive_statistics_and_tests() {
    let (wb, s) = simple();
    let v = values(&wb, &s, "su y, detail", &["r(mean)", "r(sd)", "r(p50)", "r(N)"]);
    close(v[0], 4.0);
    close(v[1], 1.5f64.sqrt());
    close(v[2], 4.0);
    close(v[3], 5.0);
    let v = values(&wb, &s, "correlate x y", &["r(rho)"]);
    close(v[0], 0.6f64.sqrt());
    let v = values(&wb, &s, "ttest y == 3", &["r(t)", "r(df_t)"]);
    close(v[0], 1.0 / (1.5f64 / 5.0).sqrt());
    close(v[1], 4.0);
    let (wb, s) = binary();
    let v = values(&wb, &s, "tabulate x y, chi2 row column", &["r(chi2)"]);
    // 20 * (7*6 - 3*4)^2 / (10*10*11*9)
    close(v[0], 20.0 * 900.0 / 9900.0);
    let out = run(&wb, &s, "tab y\ntab x, summarize(y)\ntabstat y x, stats(mean sd n) by(x)\npwcorr x y, sig obs star(0.5)\nttest y, by(x) unequal\nci means y\nbysort x: summarize y");
    assert!(out.contains("Total") && out.contains("-> x = 1"), "{out}");
}

#[test]
fn data_management() {
    let (wb, s) = book(&["name,dept,pay,joined", "kim,a,10,2020-01-02", "lee,b,30,2021-03-04", "park,a,20,2019-05-06", "choi,b,,2022-07-08"]);
    let v = values(
        &wb,
        &s,
        "egen mean = mean(pay), by(dept)\negen rank = rank(pay)\nbysort dept (pay): gen first = _n == 1\nbysort dept: gen running = sum(pay)\ngsort -pay\ngen top = name[1]\ngen year = year(joined)\ncount if year >= 2021",
        &["mean[1]", "r(N)", "_N"],
    );
    close(v[1], 2.0);
    close(v[2], 4.0);
    let v = values(&wb, &s, "collapse (sum) total=pay (count) n=pay, by(dept)", &["total[1]", "total[2]", "n[2]", "_N"]);
    assert_eq!(v, [30.0, 30.0, 1.0, 2.0]);
    let v = values(&wb, &s, "encode dept, gen(code)\ndecode code, gen(back)\nassert back == dept\nrecode code (1=10) (2=20), gen(r)\ntostring r, gen(rs)\ndestring rs, gen(rn)\nassert rn == r", &["r[1]", "code[2]"]);
    assert_eq!(v, [10.0, 2.0]);
    let out = run(&wb, &s, "rename pay salary\norder salary name\nlabel variable salary \"Monthly pay\"\ndescribe\nlist in 1/2\nsort name\nkeep name salary\nduplicates report\ndrop if missing(salary)\ncount");
    assert!(out.contains("Monthly pay") && out.contains("  3"), "{out}");
}

#[test]
fn reshape_merge_and_append() {
    let (mut wb, s) = book(&["id,v2020,v2021", "1,10,11", "2,20,21"]);
    wb.add_sheet("names").unwrap();
    for (r, line) in ["id,name", "1,one", "3,three"].iter().enumerate() {
        for (c, cell) in line.split(',').enumerate() {
            wb.set("names", CellCoord::new(r as u64, c as u32), cell).unwrap();
        }
    }
    let v = values(&wb, &s, "reshape long v, i(id) j(year)", &["_N", "v[2]", "year[2]"]);
    assert_eq!(v, [4.0, 11.0, 2021.0]);
    let v = values(&wb, &s, "reshape long v, i(id) j(year)\nreshape wide v, i(id) j(year)", &["_N", "v2021[2]"]);
    assert_eq!(v, [2.0, 21.0]);
    let v = values(&wb, &s, "merge 1:1 id using names", &["_N", "_merge[1]", "_merge[2]", "_merge[3]"]);
    assert_eq!(v, [3.0, 3.0, 1.0, 2.0]);
    let v = values(&wb, &s, "merge m:1 id using names, keep(match) nogenerate", &["_N"]);
    assert_eq!(v, [1.0]);
    let v = values(&wb, &s, "append using names", &["_N", "id[4]"]);
    assert_eq!(v, [4.0, 3.0]);
    assert!(Session::new().run("merge 1:1 id using nowhere", Some(&wb), &s, FileAccess::None).error.is_some());
}

#[test]
fn macros_loops_and_conditions() {
    let (wb, s) = simple();
    let out = run(
        &wb,
        &s,
        r#"local total = 0
forvalues i = 1/4 {
    local total = `total' + `i'
}
display "sum = `total'"
foreach v of varlist x y {
    quietly summarize `v'
    display "`v': " r(mean)
}
global suffix new
gen z_$suffix = x
local i 0
while `i' < 3 {
    local ++i
}
if `i' == 3 {
    display "three"
}
else {
    display "other"
}
capture drop nothing
display _rc
scalar k = 7
display k * 2
local words : word count a b c
display `words'
preserve
drop if x > 1
count
restore
count"#,
    );
    for expected in ["sum = 10", "x: 3", "y: 4", "three", "14", "  1", "  5"] {
        assert!(out.contains(expected), "missing {expected:?} in\n{out}");
    }
    assert!(!out.contains("other"));
    let e = Session::new().run("gen a = 1\nregress nothing x", Some(&wb), &s, FileAccess::None).error.unwrap();
    assert!(e.starts_with("line 2"), "{e}");
    assert!(Session::new().run("while 1 == 1 {\n}", Some(&wb), &s, FileAccess::None).error.is_some());
}

#[test]
fn saving_writes_only_what_changed() {
    let (mut wb, s) = book(&["x,y", "1,=A2*10", "2,=A3*10"]);
    let out = Session::new().run("gen z = x + 1\nsave, replace", Some(&wb), &s, FileAccess::None);
    assert_eq!(out.error, None);
    assert_eq!(out.changes.cells.len(), 3, "{:?}", out.changes.cells);
    out.changes.apply(&mut wb).unwrap();
    assert_eq!(wb.value_a1(&s, "C3").display(), "3");
    wb.set(&s, CellCoord::new(1, 0), "5").unwrap();
    wb.recalc();
    assert_eq!(wb.value_a1(&s, "B2").display(), "50", "the formula survived");
    // dropping rows clears them; a new sheet keeps the original
    let out = Session::new().run("drop if x == 2\nsave result", Some(&wb), &s, FileAccess::None);
    assert_eq!(out.error, None);
    out.changes.apply(&mut wb).unwrap();
    assert_eq!(wb.value_a1("result", "A2").display(), "5");
    assert_eq!(wb.value_a1("result", "A3").display(), "");
    assert_eq!(wb.value_a1(&s, "A3").display(), "2");
    assert!(Session::new().run("save", Some(&wb), &s, FileAccess::None).error.is_some());
}

#[test]
fn repeated_saves_replace_the_previous_plan() {
    let (mut wb, s) = book(&["x,y", "1,15", "5,25"]);
    let code = format!(
        "use {s}!A1:A3, clear\nreplace x = 2 in 1\ngen temporary = 99\nsave, replace\nreplace x = 1 in 1\ndrop temporary\ndrop in 2\nsave, replace\nsave, replace"
    );
    let out = Session::new().run(&code, Some(&wb), &s, FileAccess::None);
    assert_eq!(out.error, None, "{}", out.output);
    assert_eq!(out.changes.cells.len(), 1, "{:?}", out.changes.cells);
    out.changes.apply(&mut wb).unwrap();
    assert_eq!(wb.value_a1(&s, "A2").display(), "1");
    assert!(wb.value_a1(&s, "A3").is_empty());
    assert_eq!(wb.value_a1(&s, "B3").display(), "25");
    assert!(wb.value_a1(&s, "C1").is_empty());
}

#[test]
fn encrypted_columns_stay_hidden() {
    let (mut wb, s) = book(&["id,secret", "1,111", "2,222"]);
    wb.sheet_mut(&s).unwrap().column_mut(1).encrypted = true;
    let out = Session::new().run("describe\nlist", Some(&wb), &s, FileAccess::None);
    assert!(out.output.contains("not loaded") && !out.output.contains("111"), "{}", out.output);
    let out = Session::new().run("gen z = id\nsave, replace", Some(&wb), &s, FileAccess::None);
    assert!(out.error.unwrap().contains("encrypted"));

    // nor do they come back through a formula, on this sheet or another one
    wb.set_a1(&s, "C1", "copied").unwrap();
    wb.set_a1(&s, "C2", "=B2").unwrap();
    wb.add_sheet("Copy").unwrap();
    for (a, t) in [("A1", "k"), ("B1", "v"), ("A2", "5"), ("B2".to_string().as_str(), format!("={s}!B3*1").as_str())] {
        wb.set_a1("Copy", a, t).unwrap();
    }
    wb.set_key_unlocked("", true);
    wb.recalc();
    assert_eq!(wb.value_a1("Copy", "B2").display(), "222");
    let out = Session::new().run("describe\nlist\nuse Copy, clear\nlist", Some(&wb), &s, FileAccess::None);
    assert!(out.error.is_none() && out.output.contains("B, C not loaded") && !out.output.contains("111") && !out.output.contains("222"), "{}", out.output);
}

#[test]
fn files_need_permission_and_dta_round_trips() {
    let dir = std::env::temp_dir().join(format!("aegis-stata-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (wb, s) = book(&["city,pop,when", "서울,10,2020-01-01", "부산,3,2021-06-30"]);
    let access = FileAccess::Within(dir.clone());
    let out =
        Session::new().run("label define yn 10 \"big\"\nlabel values pop yn\nsave data.dta\nexport delimited using data.csv", Some(&wb), &s, access.clone());
    assert_eq!(out.error, None, "{}", out.output);
    let mut session = Session::new();
    let out = session.run("use data.dta\nassert pop[1] == 10\nassert city[2] == \"부산\"\nassert year(when[2]) == 2021\nlist", None, "", access.clone());
    assert_eq!(out.error, None, "{}", out.output);
    assert!(out.output.contains("big") && out.output.contains("2021-06-30"), "{}", out.output);
    let out = Session::new().run("import delimited data.csv, clear\ncount", None, "", access.clone());
    assert_eq!(out.error, None, "{}", out.output);
    assert!(Session::new().run("save data.dta", Some(&wb), &s, access.clone()).error.is_some(), "needs replace");
    assert!(Session::new().run("use ../data.dta", None, "", access).error.is_some());
    assert!(Session::new().run("use data.dta", None, "", FileAccess::None).error.is_some());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn graphs_become_chart_sheets() {
    let (mut wb, s) = simple();
    let out = Session::new().run(
        "histogram y, bin(3) frequency\nscatter y x\ngraph bar (mean) y, over(x)\ntwoway line y x, title(\"trend\")",
        Some(&wb),
        &s,
        FileAccess::None,
    );
    assert_eq!(out.error, None, "{}", out.output);
    assert_eq!(out.changes.new_sheets.len(), 4);
    assert_eq!(out.changes.charts.len(), 4);
    out.changes.apply(&mut wb).unwrap();
    assert_eq!(wb.sheets().len(), 5);
    assert_eq!(wb.sheet("Graph1").unwrap().look.charts.len(), 1);
}

#[test]
fn the_sheet_function() {
    let mut wb = Workbook::with_registry(aegis_stata::registry());
    let s = wb.sheets()[0].name.clone();
    for (r, line) in ["x,y", "1,2", "2,4", "3,5", "4,4", "5,5"].iter().enumerate() {
        for (c, cell) in line.split(',').enumerate() {
            wb.set(&s, CellCoord::new(r as u64, c as u32), cell).unwrap();
        }
    }
    wb.set(&s, CellCoord::new(0, 3), "=STATA.RUN(A1:B6, \"regress y x\")").unwrap();
    wb.recalc();
    assert_eq!(wb.value_a1(&s, "D1").display(), "variable");
    assert_eq!(wb.value_a1(&s, "D2").display(), "x");
    assert!((wb.value_a1(&s, "E2").as_f64().unwrap() - 0.6).abs() < 1e-9);
    wb.set(&s, CellCoord::new(20, 0), "=STATA.RUN(A1:B6, \"gen z = x*y; collapse (sum) z\")").unwrap();
    wb.recalc();
    assert_eq!(wb.value_a1(&s, "A22").display(), "66");
    wb.set(&s, CellCoord::new(30, 0), "=STATA.RUN(A1:B6, \"use other.dta\")").unwrap();
    wb.recalc();
    assert!(matches!(wb.value_a1(&s, "A31"), Value::Error(_)));
    // the documented example works
    let example = aegis_stata::provider().functions()[0].example.clone().unwrap();
    wb.set(&s, CellCoord::new(40, 0), &example).unwrap();
    wb.recalc();
    assert_eq!(wb.value_a1(&s, "A42").display(), "x");
}

#[test]
fn odd_input_never_panics() {
    let (wb, s) = book(&["x,y,s", "1,,a", "1,2,", ",3,c"]);
    let commands = [
        "",
        "gen",
        "gen = 1",
        "gen a =",
        "gen a = (((",
        "gen a = x[",
        "gen a = x[0] + x[99] + x[-1]",
        "replace s = 1",
        "regress",
        "regress y",
        "regress y y",
        "regress s x",
        "regress y i.x##i.x##i.x",
        "logit y x",
        "xtreg y x",
        "summarize s",
        "su nope",
        "tab",
        "tab x y s",
        "collapse",
        "collapse (nope) x",
        "reshape",
        "reshape long z, i(x) j(k)",
        "merge",
        "merge 9:9 x using s",
        "append using",
        "sort",
        "keep",
        "drop in 0",
        "list in 9/1",
        "list if",
        "forvalues i = 1/0 {\n}",
        "forvalues i = 1(0)5 {\n}",
        "foreach {\n}",
        "}",
        "{",
        "`",
        "$",
        "local",
        "display (",
        "display 1/0",
        "predict z",
        "test x",
        "margins, dydx(*)",
        "estimates table nope",
        "histogram s",
        "scatter x",
        "graph bar",
        "use",
        "save",
        "export",
        "import delimited x.csv",
        "recode x (",
        "recode x (a=1)",
        "label define l 1",
        "encode x, gen(q)",
        "egen q = nope(x)",
        "egen q = mean()",
        "tsset s",
        "arima y, arima(1)",
        "dfuller y",
        "ttest x",
        "ci proportions x",
        "set obs -1",
        "set obs 99999999999",
        "by x: gen q = 1",
        "assert 0",
        "if 1 display 2",
        "quietly",
        "capture",
        "bysort : x",
        "gen str10 q = \"가나다\" + s\ndisplay substr(q[1], -2, 5)",
        "gen q = real(\"1e999\") + runiform()",
        "gen q = strpos(s, \"\") + mod(x, 0) + date(\"2020-13-40\", \"YMD\") + mdy(2, 30, 2020)",
        "ivregress 2sls y (x = x)",
        "areg y x, absorb(x)",
    ];
    for command in commands {
        let _ = Session::new().run(command, Some(&wb), &s, FileAccess::None);
        let _ = Session::new().run(command, None, "", FileAccess::None);
    }
}

/// A CSV import: names in the column settings, records from the first row on.
#[test]
fn sheet_with_names_in_the_column_settings() {
    let (mut wb, s) = book(&["1,3", "2,5", "3,7"]);
    for (c, name) in ["x", "y"].iter().enumerate() {
        wb.sheet_mut(&s).unwrap().column_mut(c as u32).name = name.to_string();
    }
    let v = values(&wb, &s, "regress y x", &["_b[x]", "_b[_cons]", "e(N)"]);
    close(v[0], 2.0);
    close(v[1], 1.0);
    close(v[2], 3.0);

    let out = Session::new().run("generate z = x + y\ndrop if x == 2\nsave, replace", Some(&wb), &s, FileAccess::None);
    assert_eq!(out.error, None, "{}", out.output);
    out.changes.apply(&mut wb).unwrap();
    assert_eq!(wb.sheet(&s).unwrap().schema_header(), Some(vec!["x".to_string(), "y".into(), "z".into()]));
    let shown: Vec<String> = ["A1", "C1", "A2", "C2", "A3", "C3"].iter().map(|a| wb.value_a1(&s, a).display()).collect();
    assert_eq!(shown, ["1", "4", "3", "10", "", ""]);

    // a block of such a sheet has the names too, in scripts and in STATA.RUN
    let (mut wb, s) = book(&["1,3", "2,5", "3,7"]);
    for (c, name) in ["x", "y"].iter().enumerate() {
        wb.sheet_mut(&s).unwrap().column_mut(c as u32).name = name.to_string();
    }
    let v = values(&wb, &s, &format!("use {s}!A2:B3, clear"), &["_N", "y[1]"]);
    assert_eq!(v, [2.0, 5.0]);
    wb.register_provider(aegis_stata::provider());
    let v = wb.evaluate(&s, "=STATA.RUN(A1:B3, \"count\")").unwrap();
    assert!(v.display().trim().starts_with('3'), "{}", v.display());
}

#[test]
fn input_dates_and_stored_results() {
    let wb = Workbook::new();
    let v = |code: &str, e: &[&str]| values(&wb, "", code, e);
    let data = "input x str10 name double y\n1 \"김 철수\" 2.5\n2 lee .\n3 park 7\nend\n";
    assert_eq!(v(data, &["_N", "x[3]", "y[3]", "missing(y[2])", "name[1] == \"김 철수\""]), [3.0, 3.0, 7.0, 1.0, 1.0]);
    assert!(Session::new().run("input x\n1", None, "", FileAccess::None).error.is_some());
    assert!(Session::new().run("input x\n1 2\nend", None, "", FileAccess::None).error.is_some());
    let e = ["td(01jan1960)", "td(1mar2024) == mdy(3,1,2024)", "tm(2024m3)", "tq(1961q2)", "ty(2024)"];
    assert_eq!(v(data, &e), [0.0, 1.0, 770.0, 5.0, 2024.0]);
    let out = run(&wb, "", &format!("{data}summarize x\nreturn list"));
    assert!(out.contains("r(mean) = 2"), "{out}");
    let v = v("set obs 10\ngen x = _n\nxtile q = x, nq(4)", &["q[1]", "q[3]", "q[4]", "q[5]", "q[6]", "q[10]"]);
    assert_eq!(v, [1.0, 1.0, 2.0, 2.0, 3.0, 4.0]);
}

/// Reference values from SciPy (`f_oneway`, `kruskal`, `bartlett`, `mannwhitneyu` without the
/// continuity correction, `wilcoxon` with `zero_method="pratt"`).
#[test]
fn group_comparisons() {
    let wb = Workbook::new();
    let groups = [("a", vec![3, 5, 4, 8, 7, 5]), ("b", vec![6, 9, 5, 11, 8]), ("c", vec![2, 1, 4, 3, 3])];
    let mut code = String::from("input str1 g y\n");
    for (g, values) in &groups {
        values.iter().for_each(|y| code.push_str(&format!("{g} {y}\n")));
    }
    code.push_str("end\n");
    let check = |command: &str, expected: &[(&str, f64)]| {
        let names: Vec<&str> = expected.iter().map(|e| e.0).collect();
        for (v, (name, want)) in values(&wb, "", &format!("{code}{command}"), &names).iter().zip(expected) {
            assert!((v - want).abs() < 1e-9 * want.abs().max(1.0), "{command} {name}: {v} {want}");
        }
    };
    check("oneway y g, tabulate", &[("r(F)", 9.702205882352937), ("r(p)", 0.0026406136631086374), ("r(chi2bart)", 1.821741882461159)]);
    check("kwallis y, by(g)", &[("r(chi2_adj)", 9.998507462686566), ("r(p_adj)", 0.006742977194446621)]);
    check("ranksum y if g != \"c\", by(g)", &[("r(p)", 0.07934368319771502), ("r(sum_obs)", 26.5)]);
    let pairs = "input x y\n3 2\n5 5\n4 6\n8 5\n7 3\n5 4\nend\nsignrank x = y";
    let v = values(&wb, "", pairs, &["r(z)", "r(p)"]);
    close(v[0], 1.2684394141960558);
    close(v[1], 0.204641073807586);
}

/// The exact likelihood of an AR(1), worked out from its covariance matrix with scipy.
#[test]
fn arima_is_full_maximum_likelihood() {
    let (wb, s) = book(&[
        "t,y",
        "1,86.823",
        "2,94.063",
        "3,120.971",
        "4,108.729",
        "5,92.307",
        "6,88.166",
        "7,138.827",
        "8,105.548",
        "9,116.695",
        "10,140.755",
        "11,100.125",
        "12,132.818",
    ]);
    let v = values(&wb, &s, "tsset t\narima y, arima(1,0,0) vce(oim)", &["_b[_cons]", "_b[ar.L1]", "e(N)", "e(ll)", "e(sigma)"]);
    for (a, b) in v.iter().zip([110.50055, -0.15212, 12.0, -52.000768, 18.42085]) {
        assert!((a - b).abs() < 6e-6, "{a} != {b}");
    }
    let out = run(&wb, &s, "tsset t\narima y, arima(0,1,1)");
    assert!(out.contains("-47.61926") && !out.contains("inf"), "{out}");
}

/// `esttab` alone shows what `eststo` kept, not what `estimates store` did.
#[test]
fn esttab_takes_the_models_of_eststo() {
    let (wb, s) = simple();
    let models = |code: &str| {
        let out = run(&wb, &s, code);
        let line = out.lines().rev().find(|l| l.contains("(1)")).unwrap_or_default().to_string();
        line.matches('(').count()
    };
    assert_eq!(models("quietly reg y x\nestimates store a\nquietly reg x y\nestimates store b\nesttab"), 1);
    assert_eq!(models("quietly reg y x\nestimates store a\neststo: quietly reg x y\neststo: quietly reg y x\nesttab"), 2);
    assert_eq!(models("quietly reg y x\nestimates store a\neststo: quietly reg x y\nesttab _all"), 2);
    assert_eq!(models("quietly reg y x\nestimates store a\neststo: quietly reg x y\neststo clear\nesttab a"), 1);
}

/// Month 5 is missing. The likelihoods were worked out from the covariance matrix of the observed
/// months, the tests from the regressions whose lags exist (scipy, numpy).
#[test]
fn missing_periods_are_not_closed_up() {
    let monthly =
        ["1,86.823", "2,94.063", "3,120.971", "4,108.729", "6,88.166", "7,138.827", "8,105.548", "9,116.695", "10,140.755", "11,100.125", "12,132.818"];
    let (wb, s) = book(&[&["t,y"], &monthly[..]].concat());
    let near = |code: &str, names: &[&str], want: &[f64]| {
        for (a, b) in values(&wb, &s, code, names).iter().zip(want) {
            assert!((a - b).abs() < 2e-5 * b.abs().max(1.0), "{code}: {a} != {b}");
        }
    };
    let arima = |order: &str, want: &[f64]| near(&format!("tsset t\narima y, {order}"), &["e(N)", "e(ll)", "_b[_cons]", "e(sigma)"], want);
    arima("ar(1)", &[11.0, -47.103089, 113.23392, 17.2672]);
    arima("ma(1)", &[11.0, -47.311669, 113.02382, 17.71859]);
    arima("ar(1/2)", &[11.0, -47.070385, 113.02720, 17.22947]);
    arima("arima(1,0,1)", &[11.0, -47.091073, 113.17217, 17.25578]);
    arima("arima(1,1,0)", &[9.0, -40.264296, 4.97932, 19.71094]);
    near("tsset t\narima y, ar(1)\ncount if e(sample)", &["_b[ar.L1]", "r(N)"], &[-0.39569, 11.0]);
    near("tsset t\narima y, arima(1,1,0)\ncount if e(sample)", &["r(N)"], &[9.0]);
    near("tsset t\ndfuller y", &["r(Zt)", "r(N)"], &[-4.332912, 9.0]);
    near("tsset t\ndfuller y, trend", &["r(Zt)", "r(N)"], &[-5.612452, 9.0]);
    let out = run(&wb, &s, "tsset t\narima y, ar(1)\nnewey y t, lag(1)\ndfuller y");
    assert!(out.contains("t, 1 to 12, but with a gap") && out.contains("Delta: 1 unit"), "{out}");
    assert_eq!(out.matches("the series has 1 gap;").count(), 3, "{out}");

    // an empty month is the same as a month that is not there, in any order of the rows
    let mut rows = vec!["t,y", "5,"];
    rows.extend(monthly.iter().rev());
    let (wb2, s2) = book(&rows);
    let one = values(&wb2, &s2, "tsset t\narima y, ar(1)", &["e(ll)", "e(N)"]);
    assert!((one[0] + 47.103089).abs() < 1e-5 && one[1] == 11.0, "{one:?}");
}

#[test]
fn delta_says_how_far_apart_observations_are() {
    let (wb, s) = book(&["t,q,y", "10,40,3", "12,41,5", "14,42,4", "16,43,8", "18,44,6", "20,45,9", "22,46,7", "24,47,12", "26,48,8", "28,49,11"]);
    let plain = values(&wb, &s, "gen n = _n\ntsset n\narima y, ar(1)", &["e(ll)", "_b[ar.L1]"]);
    for by in ["2", "(1+1)", "2 units"] {
        let two = values(&wb, &s, &format!("tsset t, delta({by})\narima y, ar(1)\ncount if L.y < ."), &["e(ll)", "_b[ar.L1]", "r(N)"]);
        assert!((two[0] - plain[0]).abs() < 1e-9 && (two[1] - plain[1]).abs() < 1e-9 && two[2] == 9.0, "{by}: {two:?} {plain:?}");
    }
    let out = run(&wb, &s, "format q %tq\ntsset q, delta(1 quarter)");
    assert!(out.contains("q, 1970q1 to 1972q2") && out.contains("Delta: 1 quarter"), "{out}");
    let error = |code: &str| Session::new().run(code, Some(&wb), &s, FileAccess::None).error.expect(code).to_string();
    assert!(error("tsset t\narima y, ar(1)").contains("no two observations"));
    assert!(error("tsset t, delta(3)").contains("delta()"));
    assert!(error("tsset q, delta(0)").contains("delta()") && error("format q %tq\ntsset q, delta(3 months)").contains("quarters"));
}

/// `by ...: keep` decides for every group before it removes anything.
#[test]
fn by_groups_keep_and_drop() {
    let (wb, s) = book(&["firm,year,x", "b,2021,4", "a,2022,2", "a,2021,1", "b,2022,5", "a,2023,3", "c,2021,6"]);
    let sums = |code: &str| values(&wb, &s, &format!("{code}\nsummarize x"), &["r(N)", "r(sum)"]);
    assert_eq!(sums("bysort firm (year): keep if _n==1"), [3.0, 11.0]);
    assert_eq!(sums("bysort firm (year): keep if _n==_N"), [3.0, 14.0]);
    assert_eq!(sums("bysort firm (year): drop if _n==1"), [3.0, 10.0]);
    assert_eq!(sums("bysort firm: keep if _N>=2"), [5.0, 15.0]);
    assert_eq!(sums("bysort firm (year): keep in 1"), [1.0, 1.0]);
    assert_eq!(sums("bysort firm: drop if x > 100"), [6.0, 21.0]);
    let e = Session::new().run("bysort firm: collapse (sum) x", Some(&wb), &s, FileAccess::None).error;
    assert!(e.unwrap().contains("may not be combined with by"));
}
