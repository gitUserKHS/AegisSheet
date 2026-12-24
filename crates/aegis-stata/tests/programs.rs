//! Programs, matrices, resampling, temporary files, graphs drawn over each other and `outreg2`.

use aegis_core::changes::{FileAccess, ScriptOutcome};
use aegis_core::present::{ChartKind, Mark};
use aegis_core::value::{CellCoord, Value};
use aegis_core::workbook::Workbook;
use aegis_stata::Session;
use std::path::PathBuf;

fn data() -> FileAccess {
    FileAccess::Within(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data"))
}

fn attempt(code: &str) -> ScriptOutcome {
    Session::new().run(&format!("import delimited using auto.csv, clear\n{code}"), None, "", data())
}

fn run(code: &str) -> String {
    let out = attempt(code);
    assert_eq!(out.error, None, "{code}\n{}", out.output);
    out.output
}

fn error(code: &str) -> String {
    let out = attempt(code);
    out.error.unwrap_or_else(|| panic!("no error: {code}\n{}", out.output))
}

/// The lines `display "@..."` wrote.
fn marked(code: &str) -> Vec<String> {
    run(code).lines().filter_map(|l| l.strip_prefix('@')).map(|l| l.trim().to_string()).collect()
}

const OLS: &str = r#"
program ols, eclass
    version 17
    syntax varlist(numeric min=2) [if] [in], [Level(integer 95) noCONStant]
    marksample touse
    gettoken y x : varlist
    tempname b V XX Xy s2 yy
    quietly matrix accum `XX' = `varlist' if `touse', `constant'
    local n = r(N)
    local k = colsof(`XX')
    matrix `yy' = `XX'[1,1]
    matrix `Xy' = `XX'[2...,1]
    matrix `XX' = `XX'[2...,2...]
    matrix `b' = (invsym(`XX')*`Xy')'
    matrix `yy' = `yy' - `b'*`Xy'
    scalar `s2' = `yy'[1,1]/(`n' - `k' + 1)
    matrix `V' = `s2'*invsym(`XX')
    ereturn post `b' `V', obs(`n') dof(`=`n'-`k'+1') depname(`y') esample(`touse')
    ereturn local cmd "ols"
    ereturn display, level(`level')
end
"#;

#[test]
fn an_estimator_written_as_a_program_equals_regress() {
    for (options, model) in [("", "price weight length foreign if mpg > 15"), (", noconstant", "price weight length in 5/60")] {
        let show = "display \"@\" %18.9g _b[weight] %18.9g _se[length] %9.0f e(N)\n";
        let lines = marked(&format!("{OLS}\nols {model}{options}\n{show}regress {model}{options}\n{show}"));
        assert_eq!((lines.len(), lines[0].split_whitespace().count()), (2, 3));
        assert_eq!(lines[0], lines[1]);
    }
    // the results serve the commands that follow an estimation
    let lines = marked(&format!(
        "{OLS}\nols price weight length\ntest weight = length\nlocal a = r(F)\nlincom weight + length\nlocal b = r(estimate)\npredict h\nregress price weight length\ntest weight = length\ndisplay \"@\" reldif(`a', r(F)) < 1e-9\ndisplay \"@\" reldif(`b', _b[weight] + _b[length]) < 1e-9\npredict g\nquietly count if abs(h - g) > 1e-6\ndisplay \"@\" r(N)"
    ));
    assert_eq!(lines, ["1", "1", "0"]);
}

#[test]
fn syntax_reads_what_a_program_is_called_with() {
    let define = r#"
capture program drop show
program show, rclass
    syntax varlist(min=1) [if] [in] using/ [, Scale(real 1) Title(string) noPRInt BY(varname) List(numlist) *]
    display "@`varlist'|`if'|`in'|`using'|`scale'|`title'|`print'|`by'|`list'|`options'"
end
"#;
    let lines = marked(&format!(
        "{define}\nshow mpg weight if foreign == 1 in 3/70 using \"a b.txt\", s(2.5) title(\"two words\") noprint by(rep78) list(1/3 7) other(x) more"
    ));
    assert_eq!(lines, ["mpg weight|if foreign == 1|in 3/70|a b.txt|2.5|two words|noprint|rep78|1 2 3 7|other(x) more"]);
    for (call, message) in
        [("show nothing using a", "nothing"), ("show mpg", "using"), ("show mpg using a, scale(big)", "scale"), ("show mpg using a, by(nothing)", "nothing")]
    {
        let e = error(&format!("{define}\n{call}"));
        assert!(e.contains(message), "{call}: {e}");
    }
    assert!(error("program p\nsyntax varlist, level(integer)\nend\np mpg").contains("level"));
    // positional arguments, and results that come back
    let lines = marked(
        "program sq, rclass\nargs a b\nreturn scalar total = `a'^2 + `b'^2\nreturn local words \"`0'\"\nmatrix M = (`a', `b')\nreturn matrix M = M\nend\nsq 3 4\ndisplay \"@\" r(total)\ndisplay \"@`r(words)'\"\nmatrix R = r(M)\ndisplay \"@\" R[1,2]",
    );
    assert_eq!(lines, ["25", "3 4", "4"]);
}

#[test]
fn programs_nest_stop_and_report_errors() {
    let lines = marked(
        "program inner\nlocal x 5\nif `1' > 2 {\n display \"@big\"\n exit\n}\ndisplay \"@small\"\nend\nprogram outer\nlocal x 1\ninner 1\ninner 3\ndisplay \"@`x'\"\nend\nouter\ncapture error 459\ndisplay \"@\" _rc\ncapture confirm variable nothing\ndisplay \"@\" _rc\ncapture confirm variable mpg\ndisplay \"@\" _rc\nlocal i 0\nwhile `++i' < 10 {\n if `i' == 3 continue\n if `i' > 5 continue, break\n display \"@`i'\"\n}",
    );
    assert_eq!(lines, ["small", "big", "1", "459", "111", "0", "1", "2", "4", "5"]);
    assert!(error("program loop\nloop\nend\nloop").contains("nest"), "a program that calls itself without end stops");
    assert!(error("program p\nerror 198\nend\np").contains("line"), "the line of the call is named");
    assert!(error("program p\ndisplay 1").contains("end"));
    // the definition stays out of the way of built-in commands
    assert!(error("program regress\nend").contains("regress"));
}

#[test]
fn macros_and_lists() {
    let lines = marked(
        r#"local list "a b c b"
local u : list uniq list
local n : word count `list'
local w : word 3 of `list'
local z : subinstr local list "b" "x", all
local d : list list - u
local t : type price
label variable price "Price of the car"
local v : variable label price
display "@`u'|`n'|`w'|`z'|`t'|`v'"
tokenize "one two three"
display "@`1'-`3'"
macro shift
display "@`1'"
gettoken first rest : list
display "@`first'|`rest'"
display "@`: list sizeof list' `=2+3' `:display %4.2f 3.14159'"
forvalues k = 1/2 {
  foreach v of varlist price mpg {
    local all `all' `v'`k'
  }
}
display "@`all'""#,
    );
    assert_eq!(lines, ["a b c|4|c|a x c x|int|Price of the car", "one-three", "two", "a| b c b", "4 5 3.14", "price1 mpg1 price2 mpg2"]);
}

#[test]
fn matrices() {
    let lines = marked(
        r#"matrix A = (4,2\2,3)
matrix B = inv(A)*A
display "@" B[1,1] " " round(B[1,2], 1e-12) " " det(A) " " trace(A) " " rowsof(A) "x" colsof(A)
matrix C = A \ (9,9)
matrix D = C'
display "@" D[2,3] " " rowsof(C)
matrix rownames A = p q
matrix colnames A = u v
local r : rownames A
display "@`r' " A["q","u"] " " rownumb(A, "q")
matrix symeigen X v = A
display "@" %9.6f v[1,1] %9.6f v[1,2]
matrix L = cholesky(A)
matrix E = L*L' - A
display "@" mreldif(A, L*L') < 1e-12
matrix S = I(3)*2 + J(3,3,1) # J(1,1,1)
display "@" S[1,1] " " S[2,3]
matrix A[1,2] = 7
display "@" A[1,2]
matrix accum XX = weight mpg, deviations noconstant
quietly correlate weight mpg, covariance
display "@" reldif(XX[1,2]/(r(N)-1), r(cov_12)) < 1e-12
matrix vecaccum yX = price weight mpg
display "@" colsof(yX)
mkmat price mpg in 1/3, matrix(M)
display "@" M[2,1] " " M[3,2]
svmat M, names(col1)
display "@" col12[3]
quietly regress price mpg
matrix b = e(b)
matrix V = e(V)
display "@" (b[1,1] == _b[mpg]) + (sqrt(V[1,1]) == _se[mpg])"#,
    );
    let want = ["1 0 8 7 2x2", "9 3", "p q 2 2", "5.561553 1.438447", "1", "3 1", "7", "1", "3", "4749 22", "22", "2"];
    assert_eq!(lines, want);
    let lines = marked(
        "tabulate rep78 foreign, matcell(N) matrow(R)\ndisplay \"@\" N[3,1] \" \" N[5,2] \" \" R[4,1]\ntabstat price mpg, statistics(mean sd) by(foreign) save\nmatrix S = r(Stat2)\ndisplay \"@\" rowsof(S) \" `r(name2)' \" %9.4f S[1,2]\nmatrix T = r(StatTotal)\ndisplay \"@\" %9.3f T[1,1]\ncorrelate price mpg weight\nmatrix C = r(C)\ndisplay \"@\" %6.4f C[3,2]",
    );
    assert_eq!(lines, ["27 9 4", "2 1   24.7727", "6165.257", "-0.8072"]);
    let list = run("matrix A = (1,2.5\\3,4)\nmatrix list A\nmatrix dir\nmatrix drop A\nmatrix dir");
    assert!(list.contains("A[2,2]") && list.contains("2.5"), "{list}");
    for (code, message) in [
        ("matrix A = (1,2\\3)", "conform"),
        ("matrix A = B", "B"),
        ("matrix A = (1,2)*(1,2)", "conform"),
        ("matrix A = inv((1,2\\2,4))", "singular"),
        ("matrix A = (1,2)\ndisplay A[3,1]", "."),
    ] {
        let out = attempt(code);
        let text = out.error.clone().unwrap_or(out.output);
        assert!(text.contains(message), "{code}: {text}");
    }
}

#[test]
fn resampling() {
    // the same seed gives the same result, and the point estimates are those of the whole sample
    let boot = "bootstrap m=r(mean) s=r(sd), reps(50) seed(11): summarize price\n";
    let show = "display \"@\" %18.10g _b[m] %18.10g _se[m]\n";
    let lines = marked(&format!("{boot}{show}{boot}{show}quietly summarize price\ndisplay \"@\" %18.10g r(mean) %18.10g r(sd)/sqrt(r(N))"));
    assert_eq!(lines[0], lines[1]);
    let numbers = |l: &str| l.split_whitespace().map(|v| v.parse::<f64>().unwrap()).collect::<Vec<_>>();
    let (a, b) = (numbers(&lines[0]), numbers(&lines[2]));
    assert_eq!(a[0], b[0]);
    assert!((a[1] / b[1] - 1.0).abs() < 0.4, "{lines:?}");
    let out = run(&format!("{boot}estat bootstrap, all"));
    assert!(out.contains("(N)") && out.contains("(P)") && out.contains("(BC)"), "{out}");
    // the jackknife of a mean is its usual standard error
    let lines = marked("jackknife m=r(mean): summarize price\nlocal j = _se[m]\nquietly summarize price\ndisplay \"@\" reldif(`j', r(sd)/sqrt(r(N))) < 1e-10");
    assert_eq!(lines, ["1"]);
    let out = run("regress mpg weight, vce(bootstrap, reps(20) seed(3))\nregress mpg weight, vce(jackknife)\npermute foreign d=(r(mu_1)-r(mu_2)), reps(30) seed(5): ttest mpg, by(foreign)");
    assert!(out.contains("Bootstrap") && out.contains("Jackknife") && out.contains("permutation"), "{out}");
    let lines = marked("statsby b=_b[weight] n=e(N), by(foreign) clear: regress mpg weight\ndisplay \"@\" _N \" \" n[1] \" \" n[2]");
    assert_eq!(lines, ["2 52 22"]);
    let simulate = "program sim, rclass\ndrop _all\nset obs 40\ngenerate x = rnormal(3, 1)\nsummarize x\nreturn scalar m = r(mean)\nend\nset seed 12\nsimulate m=r(m), reps(100) nodots: sim\nquietly summarize m\ndisplay \"@\" _N \" \" abs(r(mean) - 3) < .1 \" \" abs(r(sd) - 1/sqrt(40)) < .05";
    assert_eq!(marked(simulate), ["100 1 1"]);
    // the data come back after a command that fails, too
    let lines = marked("capture bootstrap r(nothing), reps(5): summarize price\ndisplay \"@\" _N");
    assert_eq!(lines, ["74"]);
}

#[test]
fn temporary_names_and_files() {
    let lines = marked(
        "tempvar t\ngenerate `t' = price/2\nsummarize `t'\nlocal m = r(mean)\ntempfile f\npreserve\ncollapse (mean) avg=price, by(foreign)\nsave `f'\nrestore\nmerge m:1 foreign using `f'\ncount if _merge == 3\ndisplay \"@\" r(N) \" \" _N\nprogram p\ntempvar z\ngenerate `z' = 1\nend\np\nquietly ds\ndisplay \"@\" wordcount(\"`r(varlist)'\")",
    );
    // make ... foreign, the temporary one of the script, avg and _merge
    assert_eq!(lines, ["74 74", "15"]);
}

fn blank() -> Workbook {
    Workbook::new()
}

/// Runs a script that draws, on a workbook, and returns the workbook with the result.
fn draw(code: &str) -> Workbook {
    let mut wb = blank();
    let out = Session::new().run(&format!("import delimited using auto.csv, clear\n{code}"), Some(&wb), "Sheet1", data());
    assert_eq!(out.error, None, "{code}\n{}", out.output);
    out.changes.apply(&mut wb).unwrap();
    wb
}

#[test]
fn graphs_over_each_other() {
    let wb = draw(
        "label variable weight \"Weight (lbs.)\"\ntwoway (scatter mpg weight if foreign == 0, mcolor(navy)) (scatter mpg weight if foreign == 1, mcolor(\"255 0 0\")) (lfit mpg weight), title(\"Both\") legend(order(1 \"Domestic\" 2 \"Foreign\" 3 \"Fit\")) ytitle(\"MPG\") xlabel(2000(1000)5000)",
    );
    let sheet = wb.sheet("Graph1").unwrap();
    let chart = &sheet.look.charts[0];
    assert_eq!((chart.kind, chart.title.as_str()), (ChartKind::ScatterLine, "Both"));
    assert_eq!(chart.marks, [Mark::Points, Mark::Points, Mark::Line]);
    assert_eq!(chart.colors, [Some(0x1A476F), Some(0xFF0000), None]);
    assert_eq!((chart.x_title.as_str(), chart.y_title.as_str()), ("Weight (lbs.)", "MPG"));
    let at = |r: u64, c: u32| sheet.value(CellCoord::new(r, c));
    assert_eq!((1..4).map(|c| at(0, c).display()).collect::<Vec<_>>(), ["Domestic", "Foreign", "Fit"]);
    // 52 domestic cars, 22 foreign ones and the two ends of the line, one block after another
    assert_eq!(chart.data.r1, 76);
    assert!(at(52, 1).is_numeric() && at(53, 1).is_empty() && at(53, 2).is_numeric() && at(75, 3).is_numeric() && at(76, 3).is_numeric());
    // the line is the regression
    let line = |r: u64| (at(r, 0).as_f64().unwrap(), at(r, 3).as_f64().unwrap());
    let ((x0, y0), (x1, y1)) = (line(75), line(76));
    assert!(((y1 - y0) / (x1 - x0) + 0.006_008_687).abs() < 1e-8, "{y0} {y1}");
    // the other way to write it; plots over the same observations share their rows
    let wb = draw("scatter mpg weight || line price weight, sort || lowess mpg weight ||, xline(3000) by(foreign)");
    assert_eq!(wb.sheet("Graph1").unwrap().look.charts.len(), 2);
    let wb = draw("generate mpg2 = mpg\nscatter mpg mpg2 weight");
    let chart = &wb.sheet("Graph1").unwrap().look.charts[0];
    assert_eq!((chart.kind, chart.data.r1, chart.data.c1), (ChartKind::Scatter, 74, 2));
}

#[test]
fn other_graphs() {
    let wb = draw(
        "histogram mpg, normal kdensity\ngraph box price, over(foreign)\ngraph bar price, over(foreign) over(rep78) stack\ngraph bar (mean) price (median) mpg, over(foreign) blabel(bar)\ntwoway (lfitci mpg weight) (rcap mpg turn weight) (bar mpg weight, barwidth(50))\ntwoway function y = x^2, range(0 3) n(4)\nkdensity mpg, normal",
    );
    assert_eq!(wb.sheets().len(), 8);
    let chart = |name: &str| wb.sheet(name).unwrap().look.charts[0].clone();
    assert_eq!(chart("Graph1_3").kind, ChartKind::StackedColumn);
    assert!(chart("Graph1_4").labels);
    let f = wb.sheet("Graph1_6").unwrap();
    assert_eq!((1..5).map(|r| f.value(CellCoord::new(r, 1)).as_f64().unwrap()).collect::<Vec<_>>(), [0.0, 1.0, 4.0, 9.0]);
    // quartiles of the box and the bandwidth Stata prints
    let b = wb.sheet("Graph1_2").unwrap();
    assert_eq!((b.value(CellCoord::new(1, 1)).as_f64(), b.value(CellCoord::new(2, 1)).as_f64()), (Some(4184.0), Some(6234.0)));
    let lines = marked("kdensity mpg, generate(at d) nograph\ndisplay \"@\" %7.4f r(bwidth) \" \" r(n)\nlowess mpg weight, generate(sm) nograph\nquietly count if missing(sm)\ndisplay \"@\" r(N)");
    assert_eq!(lines, ["1.9746 50", "0"]);
    for (code, message) in [
        ("twoway (scatter mpg weight", ")"),
        ("twoway (pie mpg weight)", "pie"),
        ("twoway", "plot"),
        ("scatter mpg weight, legend(order(5 \"x\"))", "legend"),
        ("graph matrix mpg weight", "matrix"),
        ("scatter mpg weight, nonsense", "nonsense"),
        ("scatter mpg weight if price < 0", "no observations"),
    ] {
        let out = Session::new().run(&format!("import delimited using auto.csv, clear\n{code}"), Some(&blank()), "Sheet1", data());
        assert!(out.error.as_deref().is_some_and(|e| e.contains(message)), "{code}: {:?}", out.error);
    }
}

#[test]
fn outreg2_makes_a_table_of_models() {
    let wb = draw("regress mpg weight\noutreg2 using tab, replace ctitle(One)\nregress mpg weight foreign\noutreg2 using tab, append ctitle(Two) dec(3) addstat(F, e(F)) addtext(Year, Yes)");
    let sheet = wb.sheets().iter().find(|s| s.name.starts_with("tab")).expect("the table is a sheet");
    let rows = sheet.used_size().0;
    let row = |name: &str| (0..rows).find(|&r| sheet.value(CellCoord::new(r, 0)).display() == name).unwrap_or_else(|| panic!("{name}"));
    let cell = |name: &str, c: u32| match sheet.value(CellCoord::new(row(name), c)) {
        Value::Text(t) => t.to_string(),
        v => v.display(),
    };
    assert_eq!((cell("weight", 1), cell("weight", 2)), ("-0.006***".into(), "-0.007***".into()));
    assert_eq!((cell("foreign", 1), cell("foreign", 2)), (String::new(), "-1.650".into()));
    assert_eq!((cell("Observations", 2), cell("R-squared", 1), cell("F", 2), cell("Year", 2)), ("74".into(), "0.652".into(), "69.748".into(), "Yes".into()));
    // text files stay inside the folder given
    let e = error("regress mpg weight\noutreg2 using ../../x.tex, replace");
    assert!(e.contains("x.tex") || e.contains("folder"), "{e}");
}
