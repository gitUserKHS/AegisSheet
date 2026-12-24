//! The commands beyond the basics, checked on Grunfeld's investment data (`data/grunfeld.csv`),
//! for which Stata's own output is published, and against scipy and numpy for the rest; and
//! reading text files the way `import delimited` does.

use aegis_core::changes::FileAccess;
use aegis_core::workbook::Workbook;
use aegis_stata::Session;
use std::path::PathBuf;

const LOAD: &str = "import delimited using grunfeld.csv, clear\n";

fn data() -> FileAccess {
    FileAccess::Within(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data"))
}

fn run(code: &str) -> String {
    let out = Session::new().run(&format!("{LOAD}{code}"), None, "", data());
    assert_eq!(out.error, None, "{code}\n{}", out.output);
    out.output
}

fn error(code: &str) -> String {
    let out = Session::new().run(&format!("{LOAD}{code}"), None, "", data());
    out.error.unwrap_or_else(|| panic!("no error: {code}\n{}", out.output))
}

/// Runs `code` and compares the named expressions with their expected values.
#[track_caller]
fn check(code: &str, expected: &[(&str, f64)]) {
    let mut script = code.to_string();
    for (name, _) in expected {
        script.push_str(&format!("\ndisplay \"@\" %30.18e {name}"));
    }
    let out = run(&script);
    let found: Vec<f64> = out.lines().filter_map(|l| l.strip_prefix('@')).map(|v| v.trim().parse().unwrap_or(f64::NAN)).collect();
    assert_eq!(found.len(), expected.len(), "{out}");
    for ((name, want), got) in expected.iter().zip(found) {
        assert!((got - want).abs() <= 1e-6 * want.abs(), "{code}: {name} is {got}, not {want}");
    }
}

#[test]
fn hausman_matches_the_published_output() {
    let models = "xtset company year\nxtreg invest mvalue kstock, fe\nestimates store fixed\nxtreg invest mvalue kstock, re\nestimates store random\n";
    let out = run(&format!("{models}hausman fixed random"));
    for text in [".1097812   .0104927", ".308113   .0171805", "28.898935", ".0003427   .0055213", ".0019524   .0024516", "= 2.33", "0.3119"] {
        assert!(out.contains(text), "{text}\n{out}");
    }
    check(&format!("{models}hausman fixed ."), &[("r(df)", 2.0)]);
    assert!(error("regress invest mvalue\nestimates store a\nhausman b a").contains("not found"));
    assert!(error("regress invest mvalue, robust\nestimates store a\nregress invest mvalue\nhausman a").contains("vce(robust)"));
}

#[test]
fn regression_diagnostics() {
    let fit = "regress invest mvalue kstock\n";
    check(&format!("{fit}estat ovtest"), &[("r(F)", 13.656_686_590_138_701), ("r(p)", 4.045_123_667_004_007e-8)]);
    for (kind, max) in [("rstudent", 4.645_590_024_170_56), ("cooksd", 1.797_567_839_705_632), ("leverage", 0.216_289_798_857_816_7)] {
        check(&format!("{fit}predict z, {kind}\nsummarize z"), &[("r(max)", max)]);
    }
    check(
        "keep if company == 1\ntsset year\nnewey invest mvalue kstock, lag(2)",
        &[("_se[mvalue]", 0.030_310_712_684_949_45), ("_se[_cons]", 118.107_846_497_111_21), ("e(N)", 20.0)],
    );
    assert!(error("newey invest mvalue, lag(1)").contains("tsset"));
}

#[test]
fn normality_and_two_sample_tests() {
    check("swilk invest", &[("r(W)", 0.623_850_734_143_537_4), ("r(p)", 9.617_483_457_139_661e-21)]);
    check("swilk invest in 1/7", &[("r(W)", 0.982_078_839_637_838_7), ("r(p)", 0.969_012_544_399_919_1)]);
    check(
        "gen l = ln(invest)\nsktest l, noadjust",
        &[("r(p_skew)", 0.003_007_692_304_885_430_4), ("r(p_kurt)", 0.064_503_546_018_034_67), ("r(chi2)", 12.220_426_373_244_536)],
    );
    check("gen hi = company <= 2\nsdtest kstock, by(hi)", &[("r(F)", 0.181_795_384_026_288_17), ("r(p)", 1.163_882_045_398_405_4e-14)]);
    check("ttest mvalue = kstock, unpaired", &[("r(t)", 8.449_149_136_060_987), ("r(p)", 5.580_418_961_247_422e-16)]);
    check("gen big = invest > 100\ngen late = company > 5\nprtest big, by(late)", &[("r(z)", 8.076_437_341_141_936)]);
    check("gen big = invest > 100\ngen late = company > 5\ntabulate late big, exact", &[("r(p_exact)", 1.101_934_523_833_553_7e-17)]);
}

#[test]
fn classification_of_outcomes() {
    check("gen big = invest > 100\nroctab big kstock", &[("r(area)", 0.728_401_253_918_495_3), ("r(se)", 0.037_987_621_067_904_07)]);
    let fit = "gen big = invest > 100\ngen v = mvalue/100\nlogit big v\n";
    check(&format!("{fit}lroc"), &[("r(area)", 0.965_768_025_078_369_9)]);
    check(&format!("{fit}estat classification"), &[("r(P_corr)", 91.0)]);
    let out = run("gen big = invest > 100\nlogit big i.company if company < 5\nmargins company");
    // the average prediction at a level of the only factor is the share in that group
    assert!(out.contains("1.company") || out.contains("2.company"), "{out}");
    assert!(error("regress invest mvalue\nlroc").contains("logit"));
}

#[test]
fn distribution_commands() {
    check("centile invest, centile(50 90)", &[("r(c_2)", 461.01)]);
    check("winsor2 invest, cuts(5 95)\nsummarize invest_w", &[("r(mean)", 133.170_05)]);
    check("winsor invest, gen(w) p(0.05)\nsummarize w", &[("r(mean)", 132.978_8)]);
    check("winsor2 invest, cuts(5 95) trim replace\nsummarize invest", &[("r(N)", 180.0)]);
    check("xtset company year\nxtsum invest", &[("r(sd_b)", 198.824_205_637_829_46), ("r(sd_w)", 106.198_644_682_202_44), ("r(Tbar)", 20.0)]);
    check("cumul invest, gen(c)\nsummarize c", &[("r(max)", 1.0), ("r(min)", 0.005)]);
}

#[test]
fn levels_keys_and_missing_values() {
    let out = run("levelsof company if company < 4, local(all)\nforeach c of local all {\ndisplay \"[`c']\"\n}\ndisplay r(r)");
    assert!(out.contains("1 2 3\n") && out.contains("[3]") && out.ends_with("3\n"), "{out}");
    let out = run("gen s = cond(company == 1, \"서울 본사\", \"부산\")\nlevelsof s, local(all)\nforeach c of local all {\ndisplay \"[`c']\"\n}\nlevelsof s, clean separate(;)");
    assert!(out.contains("[서울 본사]") && out.contains("[부산]") && out.contains("부산;서울 본사"), "{out}");
    run("isid company year");
    assert!(error("isid company").contains("does not uniquely identify"));
    let out = run("replace invest = . in 1/3\nmisstable summarize");
    assert!(out.contains("invest") && out.contains("197") && !out.contains("mvalue"), "{out}");
    let out = run("gen g = company < 3\ncontract g, freq(n)\nlist\nassert n[1] == 160 & n[2] == 40");
    assert!(out.contains("160"), "{out}");
}

#[test]
fn temporary_names_are_dropped_at_the_end() {
    let mut session = Session::new();
    let out = session.run(&format!("{LOAD}tempvar a b\ngen `a' = invest * 2\ngen `b' = `a' + 1\nsummarize `b'\ndisplay r(mean)"), None, "", data());
    assert_eq!(out.error, None, "{}", out.output);
    assert_eq!(session.data_summary().1, ["company", "year", "invest", "mvalue", "kstock"]);
}

#[test]
fn tables_of_models_and_groups() {
    let out = run(
        "eststo clear\neststo: quietly regress invest mvalue\neststo both: quietly regress invest mvalue kstock\nesttab, se r2 star(* 0.10 ** 0.05 *** 0.01)",
    );
    for text in ["(1)", "(2)", "mvalue", "***", "R-sq", "0.812", "Standard errors in parentheses", "* p<0.1, ** p<0.05, *** p<0.01"] {
        assert!(out.contains(text), "{text}\n{out}");
    }
    let out = run("gen late = year > 1944\ntable company late if company < 3, statistic(mean invest) nformat(%9.1f)");
    assert!(out.contains("company by late: mean invest") && out.contains("798.4") && out.contains("Total"), "{out}");
    let out = run("table company if company < 3, statistic(frequency) statistic(mean invest)");
    assert!(out.contains("frequency") && out.contains("608.02"), "{out}");
    assert!(error("esttab using a.rtf").contains("does not write files") || error("esttab using a.rtf").contains("no estimation"));
}

#[test]
fn months_quarters_and_times() {
    let out = run(
        "gen d = mdy(3, 31, year)\ngen m = mofd(d)\nformat m %tm\ngen q = qofd(d)\nformat q %tq\nformat d %tdCCYY/NN/DD\nlist d m q in 1/1\ntabulate q if year < 1937",
    );
    assert!(out.contains("1935/03/31  1935m3  1935q1") && out.contains("1936q1"), "{out}");
    let out = run(
        "display %td mdy(1,31,2026) \"|\" %tm monthly(\"2026-03\", \"YM\") \"|\" string(quarterly(\"2026q2\", \"YQ\"), \"%tq\") \"|\" %tc clock(\"2026-01-31 14:30:05\", \"YMDhms\")",
    );
    assert!(out.contains("31jan2026|2026m3|2026q2|31jan2026 14:30:05"), "{out}");
    check(
        "scalar a = dofm(tm(2026m3))",
        &[("a", 24166.0), ("day(a)", 1.0), ("month(a)", 3.0), ("week(a)", 9.0), ("halfyear(a)", 1.0), ("hh(cofd(a) + 7200000)", 2.0)],
    );
}

#[test]
fn text_files_with_import_options() {
    let dir = std::env::temp_dir().join(format!("aegis-stata-more-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let access = FileAccess::Within(dir.clone());
    std::fs::write(dir.join("a.txt"), "acct|Name|amt|when|small\n1010|현금|1200|2026-01-31|-7.2e-05\n0200|매출|x|2026-02-28|1\n").unwrap();
    let go = |code: &str| Session::new().run(code, None, "", access.clone());
    let ok = |code: &str| {
        let out = go(code);
        assert_eq!(out.error, None, "{code}\n{}", out.output);
        out.output
    };
    ok("import delimited using a.txt, delimiters(\"|\") clear\nassert _N == 2\nassert small[1] == -7.2e-5\nassert name[1] == \"현금\"\nassert when[1] == \"2026-01-31\"\ngen d = date(when, \"YMD\")\nassert month(d[2]) == 2");
    ok("import delimited using a.txt, delimiters(\"|\") stringcols(1) numericcols(3) case(preserve) clear\nassert acct[2] == \"0200\"\nassert missing(amt[2])\nassert Name[2] == \"매출\"");
    let text = go("import delimited using a.txt, delimiters(\"|\") clear\nformat when %td");
    assert!(text.error.is_some_and(|e| e.contains("date(when, \"YMD\")")));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn odd_input_never_panics() {
    let commands = [
        "levelsof",
        "isid",
        "misstable",
        "centile",
        "xtsum",
        "table",
        "winsor2",
        "winsor",
        "contract",
        "cumul",
        "tempvar",
        "tempfile",
        "sdtest",
        "prtest",
        "swilk",
        "sktest",
        "roctab",
        "hausman",
        "newey",
        "lroc",
        "esttab",
        "eststo",
        "estat ovtest",
        "estat classification",
        "margins",
    ];
    let tails = [
        "",
        " invest",
        " invest mvalue",
        " nothing",
        " invest, by(company)",
        " invest == 3",
        " (company) (year), statistic(mean invest)",
        ", lag(9999)",
        " invest in 1/1",
        " company if company > 99",
    ];
    let mut wb = Workbook::new();
    wb.recalc();
    for command in commands {
        for tail in tails {
            for before in ["", "regress invest mvalue kstock\n", "xtset company year\ngen z = invest > 100\nlogit z mvalue\n"] {
                let _ = Session::new().run(&format!("{LOAD}{before}{command}{tail}"), None, "", data());
            }
            // and without any data
            let _ = Session::new().run(&format!("{command}{tail}"), Some(&wb), "Sheet1", FileAccess::None);
        }
    }
}
