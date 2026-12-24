//! Estimators beyond least squares, against the output Stata's manuals print for its automobile
//! data (`data/auto.csv`) and against scipy.

use aegis_core::changes::FileAccess;
use aegis_stata::Session;
use std::path::PathBuf;

fn data() -> FileAccess {
    FileAccess::Within(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data"))
}

fn attempt(code: &str) -> (String, Option<String>) {
    let out = Session::new().run(&format!("import delimited using auto.csv, clear\n{code}"), None, "", data());
    (out.output, out.error)
}

fn run(code: &str) -> String {
    let (output, error) = attempt(code);
    assert_eq!(error, None, "{code}\n{output}");
    output
}

fn error(code: &str) -> String {
    let (output, error) = attempt(code);
    error.unwrap_or_else(|| panic!("no error: {code}\n{output}"))
}

/// Runs `code` and compares the named expressions with their expected values.
#[track_caller]
fn near(code: &str, tolerance: f64, expected: &[(&str, f64)]) {
    let mut script = code.to_string();
    for (name, _) in expected {
        script.push_str(&format!("\ndisplay \"@\" %30.18e {name}"));
    }
    let out = run(&script);
    let found: Vec<f64> = out.lines().filter_map(|l| l.strip_prefix('@')).map(|v| v.trim().parse().unwrap_or(f64::NAN)).collect();
    assert_eq!(found.len(), expected.len(), "{out}");
    for ((name, want), got) in expected.iter().zip(found) {
        assert!((got - want).abs() <= tolerance * want.abs().max(1e-9), "{code}: {name} is {got}, not {want}");
    }
}

#[test]
fn quantile_regression_matches_the_published_output() {
    near(
        "qreg price weight length foreign",
        1e-6,
        &[
            ("_b[weight]", 3.933588),
            ("_b[length]", -41.25191),
            ("_b[foreign]", 3377.771),
            ("_b[_cons]", 344.6489),
            ("_se[weight]", 1.328718),
            ("_se[length]", 45.46469),
            ("_se[foreign]", 885.4198),
            ("_se[_cons]", 5182.394),
            ("e(sum_adev)", 54411.29),
        ],
    );
    near(
        "qreg price weight length foreign, quantile(.75)",
        1e-6,
        &[("_b[weight]", 9.22291), ("_b[length]", -220.7833), ("_se[weight]", 1.785767), ("_se[foreign]", 1189.984), ("_b[_cons]", 20242.9)],
    );
    let out = run("set seed 1\nqreg price weight, vce(robust)\nbsqreg price weight, reps(20)\npredict r, residuals\nsummarize r");
    assert!(out.contains("Bootstrap") || out.contains("bootstrap"), "{out}");
    assert!(error("qreg price weight, quantile(0)").contains("quantile"));
}

#[test]
fn tobit_matches_the_published_output() {
    near(
        "generate wgt = weight/1000\ntobit mpg wgt, ll(17)",
        1e-5,
        &[("_b[wgt]", -6.87305), ("_se[wgt]", 0.7002559), ("_b[_cons]", 41.49856), ("_se[_cons]", 2.058384), ("e(ll)", -164.25438), ("e(chi2)", 72.84894)],
    );
    // both limits, and what predict makes of them
    let out = run("tobit mpg weight, ll(17) ul(30)\npredict y, ystar(17, 30)\npredict p, pr(17, 30)\npredict m, e(17, 30)\nsummarize y p m");
    assert!(out.contains("Left-censored") && out.contains("Right-censored"), "{out}");
}

#[test]
fn robust_regression_matches_the_published_output() {
    near("rreg mpg weight foreign", 1e-6, &[("_b[weight]", -0.0063976), ("_b[foreign]", -3.182639), ("_b[_cons]", 40.64022)]);
    near("rreg mpg weight foreign", 2e-4, &[("_se[weight]", 0.0003718)]);
    near("rreg mpg weight foreign", 2e-5, &[("_se[foreign]", 0.627964), ("_se[_cons]", 1.263841)]);
    near("rreg mpg weight foreign", 1e-4, &[("e(F)", 168.32)]);
}

#[test]
fn seemingly_unrelated_regression_matches_the_published_output() {
    let system = "sureg (price foreign weight length) (mpg foreign weight) (displacement foreign weight), corr";
    near(
        system,
        1e-6,
        &[
            ("[price]_b[foreign]", 3575.26),
            ("[price]_se[foreign]", 621.7961),
            ("[price]_b[_cons]", 4506.212),
            ("[mpg]_b[_cons]", 41.6797),
            ("[displacement]_b[weight]", 0.0967549),
            ("[displacement]_se[_cons]", 25.17001),
        ],
    );
    let out = run(&format!("{system}\ntest [mpg]foreign = 0\npredict e2, equation(mpg) residuals\nsummarize e2"));
    for text in ["-0.0220", "0.1765", "0.0229", "2.379", "0.4976"] {
        assert!(out.contains(text), "{text}\n{out}");
    }
}

#[test]
fn generalized_linear_models() {
    // the logit of the binomial family is logistic regression
    near(
        "glm foreign mpg weight, family(binomial) link(logit)",
        1e-6,
        &[("_b[mpg]", -0.1685869), ("_se[mpg]", 0.0919175), ("_b[weight]", -0.0039067006), ("_b[_cons]", 13.708367), ("e(ll)", -27.175156)],
    );
    // gaussian identity is least squares
    near("glm mpg weight foreign", 1e-6, &[("_b[weight]", -0.0065878864), ("_se[foreign]", 1.0759941)]);
    let out = run("glm price mpg, family(gamma) link(log) vce(robust)\npredict m\npredict e, response\npredict r, residuals\nassert abs(e - r) < 1e-9\nmargins, dydx(mpg)\nglm mpg weight, family(poisson) eform");
    assert!(out.contains("Gamma") && out.contains("Poisson"), "{out}");
    assert!(error("glm price mpg, family(tweedie)").contains("tweedie"));
}

#[test]
fn stepwise_components_and_the_rest() {
    let out = run("stepwise, pr(.2): regress price mpg weight foreign trunk length turn");
    let removed: Vec<&str> = out.lines().filter_map(|l| l.split("removing ").nth(1)).map(str::trim).collect();
    assert_eq!(removed, ["trunk", "mpg", "turn"], "{out}");
    let out = run("stepwise, pe(.05): regress price mpg weight foreign");
    assert!(out.contains("adding"), "{out}");
    // components of the correlation matrix: the variances add up to the number of variables
    near("pca trunk weight length headroom\nscalar t = e(Ev)[1,1]+e(Ev)[1,2]+e(Ev)[1,3]+e(Ev)[1,4]", 1e-9, &[("t", 4.0)]);
    near("pca trunk weight length headroom, components(2)\npredict a b\nquietly summarize a\nscalar v = r(Var)", 1e-9, &[("v/e(Ev)[1,1]", 1.0)]);
}

#[test]
fn negative_binomial_agrees_with_glm() {
    // the same model with the dispersion given
    let code =
        "nbreg price mpg, exposure(weight)\nscalar b = _b[mpg]\nscalar zz = e(ll)\nlocal a = e(alpha)\nglm price mpg, family(nbinomial `a') exposure(weight)";
    near(code, 1e-6, &[("_b[mpg]/b", 1.0), ("e(ll)/zz", 1.0)]);
    // residuals add up to the statistics in the heading
    let code = "glm price mpg, family(gamma) link(log)\npredict p, pearson\npredict d, deviance\ngenerate p2 = p^2\ngenerate d2 = d^2\nquietly summarize p2\nscalar zz = r(sum)\nquietly summarize d2";
    near(code, 1e-9, &[("zz/e(deviance_p)", 1.0), ("r(sum)/e(deviance)", 1.0)]);
}

#[test]
fn mixed_models_recover_what_anova_gives() {
    // balanced one-way data: REML equals the analysis of variance, MSB = 14, MSW = 2 with 4 per group
    let make = "clear\nset obs 12\ngenerate g = ceil(_n/4)\ngenerate y = 0\n";
    let values = [3.0, 5.0, 4.0, 6.0, 8.0, 7.0, 9.0, 6.0, 5.0, 4.0, 6.0, 7.0];
    let fill: String = values.iter().enumerate().map(|(i, v)| format!("replace y = {v} in {}\n", i + 1)).collect();
    let mean = |s: &[f64]| s.iter().sum::<f64>() / s.len() as f64;
    let (all, groups): (f64, Vec<f64>) = (mean(&values), values.chunks(4).map(mean).collect());
    let between = 4.0 * groups.iter().map(|m| (m - all).powi(2)).sum::<f64>() / 2.0;
    let within = values.chunks(4).zip(&groups).map(|(c, m)| c.iter().map(|v| (v - m).powi(2)).sum::<f64>()).sum::<f64>() / 9.0;
    let code = format!("{make}{fill}mixed y || g:, reml");
    let se = (between / 12.0).sqrt();
    near(&code, 1e-5, &[("_b[_cons]", all), ("_se[_cons]", se)]);
    let variance = (between - within) / 4.0;
    near(&format!("{make}{fill}mixed y || g:, reml\nestat icc"), 1e-5, &[("r(icc2)", variance / (variance + within))]);
}
