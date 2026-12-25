//! Commands on made-up data that a do-file can build itself; the expected numbers were calculated
//! apart from this program with numpy and scipy.

use aegis_core::changes::FileAccess;
use aegis_stata::Session;

const DATA: &str = "clear
set obs 60
gen i=_n
gen x=mod(i*7,11)+mod(i,5)/10
gen z=mod(i*13,17)/4
gen a=mod(i,3)+1
gen b=mod(floor(i*5/3),2)+1
gen f=mod(i*7,8)+1
gen t=mod(i*3,5)+1
gen y=2+.5*x-.3*z+a*.7+mod(i*29,23)/10+mod(f,3)*.4
gen u=.3*x-.2*z+mod(i*31,19)/9
gen o=(u>=1.2)+(u>=2.2)
gen m=1+(mod(i*11,7)+x>8)+(mod(i*17,9)+z>9)
drop u
";

fn run(code: &str) -> String {
    let out = Session::new().run(&format!("{DATA}{code}"), None, "", FileAccess::None);
    assert_eq!(out.error, None, "{code}\n{}", out.output);
    out.output
}

fn error(code: &str) -> String {
    let out = Session::new().run(&format!("{DATA}{code}"), None, "", FileAccess::None);
    out.error.unwrap_or_else(|| panic!("no error: {code}\n{}", out.output))
}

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
        assert!((got - want).abs() <= 2e-6 * want.abs().max(1e-3) || (got.is_nan() && want.is_nan()), "{code}: {name} is {got}, not {want}");
    }
}

#[test]
fn categorical_outcomes() {
    check(
        "ologit o x z",
        &[("_b[x]", 0.70532881), ("_se[x]", 0.14095294), ("_b[/cut1]", 0.89797199), ("_se[/cut2]", 0.9846854), ("e(ll)", -40.68613764703322)],
    );
    check("oprobit o x z", &[("_b[z]", -0.09940578), ("_se[x]", 0.07574061), ("_b[/cut2]", 2.19926654), ("e(ll)", -39.999715191368544)]);
    check(
        "mlogit m x z",
        &[("[1]_b[x]", -0.9245444), ("[1]_se[z]", 0.36526842), ("[3]_b[z]", 1.07746115), ("[3]_se[_cons]", 2.77926607), ("e(ll)", -30.592444531820167)],
    );
    // the probabilities of one observation add up, and their means are the shares of a model with a constant
    check("mlogit m x z\npredict p1 p2 p3\ngen s=p1+p2+p3\nsummarize s\nscalar low=r(min)\nsummarize p2", &[("low", 1.0), ("r(mean)", 32.0 / 60.0)]);
    check("ologit o x z\npredict q*\npredict w, outcome(2)\ngen s=q1+q2+q3+abs(q3-w)\nsummarize s", &[("r(min)", 1.0), ("r(max)", 1.0)]);
    check("mlogit m x z\ntest x", &[("r(df)", 2.0)]);
    assert!(error("ologit o x z\nmargins, dydx(x)").contains("not supported"));
    assert!(error("ologit o x z\npredict p1 p2").contains("3"));
}

#[test]
fn many_fixed_effects() {
    check("reghdfe y x z, absorb(f t)", &[("_b[x]", 0.4538881465391435), ("_se[x]", 0.03871790193026252), ("e(df_r)", 46.0)]);
    check("reghdfe y x z, absorb(f t) vce(robust)", &[("_se[x]", 0.03716219231227267)]);
    check("reghdfe y x z, absorb(f t) vce(cluster f)", &[("_se[x]", 0.027406603203837296), ("e(df_r)", 7.0)]);
    // with one set of effects it is areg, and xtreg when the errors are clustered on the panel
    check("areg y x z, absorb(f) robust\nscalar s=_se[_cons]\nreghdfe y x z, absorb(f) vce(robust)", &[("_se[_cons]/s", 1.0)]);
    check("xtset f\nxtreg y x z, fe vce(cluster f)\nscalar s=_se[x]\nreghdfe y x z, absorb(f) vce(cluster f)", &[("_se[x]/s", 1.0)]);
    check("replace f=99 in 1\nreghdfe y x, absorb(f)", &[("e(N)", 59.0), ("e(num_singletons)", 1.0)]);
}

#[test]
fn variance_constraints_and_functions_of_coefficients() {
    check("anova y a##b", &[("e(rss)", 177.8538125), ("e(F_1)", 1.8801139700055678), ("e(F_2)", 0.0576403865393647), ("e(F_3)", 0.03299022617241075)]);
    check("oneway y a\nscalar s=r(F)\nanova y a", &[("e(F)/s", 1.0)]);
    check(
        "constraint 1 x=z\ncnsreg y x z, constraints(1)",
        &[("_b[x]", 0.38863008), ("_b[z]", 0.38863008), ("_se[x]", 0.0488029), ("_se[_cons]", 0.38960451), ("e(df_r)", 58.0)],
    );
    assert!(error("cnsreg y x z, constraints(4)").contains("not defined"));
    check("regress y x z\nnlcom _b[x]/_b[z]", &[("el(r(b),1,1)", -1.6581648534509137), ("sqrt(el(r(V),1,1))", 0.5543825483385753)]);
    check("regress y x z\nscalar s=exp(_b[x])*_se[x]\nnlcom (r: exp(_b[x])) (d: _b[x]-_b[z]), post", &[("_se[r]/s", 1.0), ("e(N)", 60.0)]);
    check("regress y x z\nestat vif", &[("r(vif_1)", 1.003358421691216)]);
    check("regress y x z i.a\ntest 2.a 3.a\nscalar s=r(F)\ntestparm i.a", &[("r(F)/s", 1.0), ("r(df)", 2.0)]);
    check("regress y x z\nscalar s=_se[x]\nmargins, dydx(x)", &[("el(r(b),1,1)/_b[x]", 1.0), ("sqrt(el(r(V),1,1))/s", 1.0), ("r(N)", 60.0)]);
    assert!(error("regress y x z\ntestparm a").contains("no such variables"));
}

#[test]
fn rank_correlations_and_unit_roots() {
    check("spearman x z", &[("r(rho)", -0.06257227896469827), ("r(p)", 0.6348205689433801)]);
    check("ktau a o", &[("r(tau_b)", -0.03743901305874164)]);
    // MacKinnon's surfaces give 5% and 1% at the critical values of long series
    check("tsset i\ndfuller y\nscalar p=normal(2.1659+1.4412*r(Zt)+.038269*r(Zt)^2)", &[("r(p)/p", 1.0)]);
    check("tsset i\ndfuller y, drift lags(1)", &[("r(p)/t(r(N)-3,r(Zt))", 1.0), ("t(55,-9.5)*1e13", 1.695663356967408)]);
}

#[test]
fn shape_of_the_data() {
    check("expand 3 if a==1, generate(copy)\ncount if copy", &[("r(N)", 40.0), ("_N", 100.0)]);
    check("sample 25\ncount", &[("r(N)", 15.0)]);
    check("sample 2, count by(f)\ncount", &[("r(N)", 16.0)]);
    check("keep in 1/4\nkeep x z\nxpose, clear varname", &[("_N", 2.0), ("v3[2]", 1.25), ("_varname[1]==\"x\"", 1.0)]);
    check("stack x y z a, into(p q) clear", &[("_N", 120.0), ("p[61]", 3.25), ("_stack[61]", 2.0)]);
    check("separate y, by(a)\ncount if y2<.", &[("r(N)", 20.0)]);
    check("keep f t\nduplicates drop\ndrop if f==1 & t>1\nfillin f t\ncount if _fillin", &[("_N", 40.0), ("r(N)", 4.0)]);
    check("keep if inlist(i,1,2,5)\ntsset i\ntsfill\ncount if x==.", &[("_N", 5.0), ("r(N)", 2.0)]);
    check("mvdecode a, mv(1=.a \\ 2)\ncount if a==.a\nscalar k=r(N)\nmvencode a, mv(.a=7 \\ else=8)\nsummarize a", &[("k", 20.0), ("r(max)", 8.0)]);
    assert!(error("mvencode a, mv(3)\nmvencode a, mv(3)").contains("override"));
    assert!(error("bysort a: expand 2").contains("by"));
    check("gen s=\"A-\"+string(a)+\"/\"+string(b)\nsplit s, parse(- /) destring", &[("r(k_new)", 3.0), ("s2[1]", 2.0), ("s3[1]", 2.0), ("s1[1]==\"A\"", 1.0)]);
    check("keep if i<=4\nkeep i x z\ngen g=1\nreplace g=2 if i>2\nreplace i=i-2 if i>2\nreshape wide x z, i(i) j(g)\nds", &[("_N", 2.0)]);
    let out = run("keep if i<=4\nkeep i x z\ngen g=1\nreplace g=2 if i>2\nreplace i=i-2 if i>2\nreshape wide x z, i(i) j(g)\nds");
    assert!(out.replace('\n', " ").split_whitespace().collect::<Vec<_>>().join(" ").contains("i x1 z1 x2 z2"), "{out}");
}

#[test]
fn missing_values_in_order_and_in_rows() {
    let gaps = "replace x=. in 1/2\nreplace x=.b in 3\n";
    check(&format!("{gaps}gsort -x"), &[("x[58]==.", 1.0), ("x[1]", 10.4)]);
    check(&format!("{gaps}gsort -x, mfirst"), &[("x[1]==.b", 1.0), ("x[4]", 10.4)]);
    check(
        &format!("{gaps}gen s=\"q\"\nreplace s=\"\" in 1\negen k=rowmiss(s x)\negen n=rownonmiss(s x), strok"),
        &[("k[1]", 2.0), ("k[2]", 1.0), ("n[4]", 2.0)],
    );
    check("egen k=mode(a)\negen l=mode(a), maxmode", &[("k[1]==.", 1.0), ("l[1]", 3.0)]);
    check("egen c=cut(x), at(0,4,20)\negen q=cut(x), group(4)\ncount if c==4\nscalar n=r(N)\nsummarize q", &[("n", 38.0), ("r(max)", 3.0)]);
}

#[test]
fn tables_of_every_variable() {
    let out = run("codebook a y\ncodebook, compact\ninspect x\ntab1 a b\ntab2 a b o");
    for text in ["Unique values:  3", "Percentiles", "unique values)", "-> tabulation of a by o"] {
        assert!(out.contains(text), "{text}\n{out}");
    }
}
