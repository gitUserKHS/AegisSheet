//! STEM function package (`package = "stem"`): registers all 62 scientific, engineering and
//! quantitative-finance functions from `aegis-stem` into `aegis-core`'s [`FunctionRegistry`].

#![allow(clippy::neg_cmp_op_on_partial_ord, clippy::excessive_precision, clippy::too_many_arguments, clippy::type_complexity, clippy::manual_range_contains)]

mod bridge;

use aegis_core::formula::eval::Evaluator;
use aegis_core::formula::parser::Expr;
use aegis_core::formula::registry::{register_default_provider, FunctionInfo, FunctionProvider, FunctionRegistry};
use aegis_core::{Value, Workbook};
use std::borrow::Cow;
use std::sync::{Arc, OnceLock};

pub use bridge::{stem_clear_message as clear_message, stem_last_message as last_message, CATALOG};

/// Categories in the order the guides list them.
pub const STEM_CATEGORIES: [&str; 9] =
    ["linear algebra", "differential equations", "Monte Carlo", "finance", "optimization", "calculus", "sensitivity", "statistics", "structures"];

struct StemDoc {
    name: &'static str,
    category: &'static str,
    example: &'static str,
    returns: &'static str,
}

const STEM_DOCS: &[StemDoc] = &[
    StemDoc { name: "MMULT", category: "linear algebra", example: "=MMULT({1,2;3,4},{5;6})", returns: "matrix A·B (spills)" },
    StemDoc { name: "MINVERSE", category: "linear algebra", example: "=MINVERSE({4,7;2,6})", returns: "inverse matrix" },
    StemDoc { name: "MDETERM", category: "linear algebra", example: "=MDETERM({4,7;2,6})", returns: "number" },
    StemDoc { name: "MUNIT", category: "linear algebra", example: "=MUNIT(3)", returns: "n x n identity matrix" },
    StemDoc { name: "MPOWER", category: "linear algebra", example: "=MPOWER({1,1;1,0},10)", returns: "matrix A^k" },
    StemDoc { name: "MEXP", category: "linear algebra", example: "=MEXP({0,1;-1,0})", returns: "matrix e^A" },
    StemDoc { name: "MTRACE", category: "linear algebra", example: "=MTRACE({1,2;3,4})", returns: "number" },
    StemDoc { name: "MRANK", category: "linear algebra", example: "=MRANK({1,2;2,4})", returns: "number" },
    StemDoc { name: "MCOND", category: "linear algebra", example: "=MCOND({1,2;3,4})", returns: "number" },
    StemDoc { name: "PINV", category: "linear algebra", example: "=PINV({1,2;3,4;5,6})", returns: "pseudo-inverse matrix" },
    StemDoc { name: "LINSOLVE", category: "linear algebra", example: "=LINSOLVE({2,1;1,3},{3;5})", returns: "solution column x" },
    StemDoc { name: "CHOLESKY", category: "linear algebra", example: "=CHOLESKY({4,2;2,3})", returns: "lower-triangular L" },
    StemDoc { name: "QR.Q", category: "linear algebra", example: "=QR.Q({1,2;3,4})", returns: "orthogonal Q" },
    StemDoc { name: "QR.R", category: "linear algebra", example: "=QR.R({1,2;3,4})", returns: "upper-triangular R" },
    StemDoc { name: "SVD", category: "linear algebra", example: "=SVD({3,0;0,4})", returns: "singular values" },
    StemDoc { name: "EIGEN", category: "linear algebra", example: "=EIGEN({2,1;1,3})", returns: "eigenvalues: real | imaginary" },
    StemDoc { name: "EIGVEC", category: "linear algebra", example: "=EIGVEC({2,1;1,2})", returns: "eigenvectors as columns" },
    StemDoc { name: "MARKOV.STEADY", category: "linear algebra", example: "=MARKOV.STEADY({0.9,0.1;0.5,0.5})", returns: "stationary distribution" },
    StemDoc { name: "MARKOV.DIST", category: "linear algebra", example: "=MARKOV.DIST({0.9,0.1;0.5,0.5},{1,0},3)", returns: "distribution after n steps" },
    StemDoc {
        name: "MARKOV.ABSORB",
        category: "linear algebra",
        example: "=MARKOV.ABSORB({1,0,0;0.3,0.4,0.3;0,0,1})",
        returns: "expected steps and absorption probabilities",
    },
    StemDoc { name: "LEONTIEF", category: "linear algebra", example: "=LEONTIEF({0.2,0.3;0.1,0.1},{100;50})", returns: "total output column" },
    StemDoc {
        name: "ODE.SOLVE",
        category: "differential equations",
        example: "=ODE.SOLVE(\"dx/dt = a*x - b*x*y; dy/dt = d*x*y - g*y\", \"x=10, y=5\", 10, 0.5, \"RK4\", \"a=1.1, b=0.4, d=0.1, g=0.4\")",
        returns: "table t | x | y (one row per dt)",
    },
    StemDoc {
        name: "ODE.FINAL",
        category: "differential equations",
        example: "=ODE.FINAL(\"dx/dt = -k*x\", \"x=1\", 5, 0.1, \"RK4\", \"k=0.5\")",
        returns: "last row: t | state",
    },
    StemDoc {
        name: "ODE.EQUILIBRIUM",
        category: "differential equations",
        example: "=ODE.EQUILIBRIUM(\"dx/dt = a*x - b*x*y; dy/dt = d*x*y - g*y\", \"x=4, y=3\", \"a=1.1, b=0.4, d=0.1, g=0.4\")",
        returns: "fixed point, eigenvalues and stability class",
    },
    StemDoc {
        name: "PDE.HEAT",
        category: "differential equations",
        example: "=PDE.HEAT(0.1, \"0\", \"sin(pi*x)\", 0, 1, 21, 1, 0.01, 3)",
        returns: "u(x) snapshots over time",
    },
    StemDoc {
        name: "PDE.WAVE",
        category: "differential equations",
        example: "=PDE.WAVE(1, \"sin(pi*x)\", 0, 1, 21, 1, 0.01, 3)",
        returns: "u(x) snapshots over time",
    },
    StemDoc {
        name: "MC.SIM",
        category: "Monte Carlo",
        example: "=MC.SIM(\"price*qty - cost\", \"price~N(10,1); qty~U(90,110); cost~tri(700,800,900)\", 20000, 42)",
        returns: "mean, standard error, 95% CI, percentiles, P(>0)",
    },
    StemDoc { name: "MC.SAMPLES", category: "Monte Carlo", example: "=MC.SAMPLES(\"x^2\", \"x~N(0,1)\", 10, 7)", returns: "column of samples" },
    StemDoc { name: "MC.HIST", category: "Monte Carlo", example: "=MC.HIST(\"x+y\", \"x~U(0,1); y~U(0,1)\", 5000, 10, 1)", returns: "bin | count table" },
    StemDoc { name: "MC.PI", category: "Monte Carlo", example: "=MC.PI(100000, 1)", returns: "estimate | standard error" },
    StemDoc {
        name: "MC.INTEGRATE",
        category: "Monte Carlo",
        example: "=MC.INTEGRATE(\"exp(-x^2-y^2)\", \"x=-2..2, y=-2..2\", 50000, 3)",
        returns: "estimate | standard error",
    },
    StemDoc { name: "RAND.DIST", category: "Monte Carlo", example: "=RAND.DIST(\"N(100,15)\", 5, 11)", returns: "column of random numbers" },
    StemDoc { name: "BROWNIAN", category: "Monte Carlo", example: "=BROWNIAN(3, 10, 1, 0, 1, 0, 5)", returns: "t | path1 | path2 ..." },
    StemDoc { name: "BS.PRICE", category: "finance", example: "=BS.PRICE(\"call\", 100, 100, 1, 0.05, 0.2)", returns: "option price" },
    StemDoc {
        name: "BS.GREEKS",
        category: "finance",
        example: "=BS.GREEKS(\"put\", 100, 95, 0.5, 0.03, 0.25)",
        returns: "price, delta, gamma, vega, theta, rho",
    },
    StemDoc { name: "BS.IV", category: "finance", example: "=BS.IV(\"call\", 10.45, 100, 100, 1, 0.05)", returns: "implied volatility" },
    StemDoc {
        name: "BINOMIAL.PRICE",
        category: "finance",
        example: "=BINOMIAL.PRICE(\"put\", 100, 100, 1, 0.05, 0.2, 500, TRUE)",
        returns: "option price (American when TRUE)",
    },
    StemDoc {
        name: "MC.OPTION",
        category: "finance",
        example: "=MC.OPTION(\"call\", 100, 100, 1, 0.05, 0.2, 100000, 42)",
        returns: "price, standard error, 95% CI",
    },
    StemDoc { name: "GBM.PATHS", category: "finance", example: "=GBM.PATHS(100, 0.05, 0.2, 1, 12, 3, 9)", returns: "t | path1 | path2 ..." },
    StemDoc { name: "VAR.PARAM", category: "finance", example: "=VAR.PARAM({0.6;0.4}, {0.08;0.05}, {0.04,0.01;0.01,0.02}, 0.95)", returns: "VaR | CVaR" },
    StemDoc { name: "VAR.MC", category: "finance", example: "=VAR.MC({0.6;0.4}, {0.08;0.05}, {0.04,0.01;0.01,0.02}, 0.95, 50000, 1)", returns: "VaR | CVaR" },
    StemDoc { name: "VAR.HIST", category: "finance", example: "=VAR.HIST({-3;1;2;-1;4;-6;2;0;1;-2}, 0.9)", returns: "VaR | CVaR" },
    StemDoc {
        name: "FRONTIER",
        category: "finance",
        example: "=FRONTIER({0.08;0.12;0.05}, {0.04,0.01,0;0.01,0.09,0.01;0,0.01,0.01}, 5)",
        returns: "risk | return | weights per point",
    },
    StemDoc {
        name: "MAXSHARPE",
        category: "finance",
        example: "=MAXSHARPE({0.08;0.12;0.05}, {0.04,0.01,0;0.01,0.09,0.01;0,0.01,0.01}, 0.02, TRUE)",
        returns: "weights, return, risk, Sharpe ratio",
    },
    StemDoc {
        name: "OPTIMIZE",
        category: "optimization",
        example: "=OPTIMIZE(\"(x-3)^2 + (y+1)^2\", \"x=0, y=0\", \"x + y <= 1\", \"NM\")",
        returns: "variables at the optimum and the objective",
    },
    StemDoc { name: "ROOT", category: "optimization", example: "=ROOT(\"cos(x) = x\", {0,1})", returns: "root" },
    StemDoc {
        name: "SOLVE.SYSTEM",
        category: "optimization",
        example: "=SOLVE.SYSTEM(\"x^2 + y^2 - 4; x - y\", \"x=1, y=1\")",
        returns: "solution per variable",
    },
    StemDoc { name: "EQ.EVAL", category: "calculus", example: "=EQ.EVAL(\"sqrt(k/m)\", \"k=4, m=1\")", returns: "number" },
    StemDoc { name: "DERIV", category: "calculus", example: "=DERIV(\"sin(x)\", \"x\", 0)", returns: "number" },
    StemDoc { name: "D.SYMBOLIC", category: "calculus", example: "=D.SYMBOLIC(\"sin(x)*exp(-x^2)\", \"x\")", returns: "derivative as text" },
    StemDoc { name: "INTEGRATE", category: "calculus", example: "=INTEGRATE(\"exp(-x^2)\", \"x\", \"-inf\", \"inf\")", returns: "number" },
    StemDoc {
        name: "LP.SOLVE",
        category: "optimization",
        example: "=LP.SOLVE({3,5}, {1,0;0,2;3,2}, {\"<=\";\"<=\";\"<=\"}, {4;12;18})",
        returns: "solution, objective and shadow prices",
    },
    StemDoc {
        name: "SENSITIVITY",
        category: "sensitivity",
        example: "=SENSITIVITY(\"price*qty - cost\", \"price=10, qty=100, cost=800\", 0.1)",
        returns: "tornado table sorted by impact",
    },
    StemDoc {
        name: "SENS.GRID",
        category: "sensitivity",
        example: "=SENS.GRID(\"price*qty - cost\", \"price=10, qty=100, cost=800\", \"price\", 8, 12, 3, \"qty\", 80, 120, 3)",
        returns: "response grid (p1 down, p2 across)",
    },
    StemDoc {
        name: "SOBOL",
        category: "sensitivity",
        example: "=SOBOL(\"x + 2*y + x*z\", \"x=0..1, y=0..1, z=0..1\", 4000, 1)",
        returns: "first-order and total indices",
    },
    StemDoc { name: "REGRESS", category: "statistics", example: "=REGRESS({2.1;3.9;6.2;8.1;9.8}, {1;2;3;4;5})", returns: "coefficients, SE, t, p, R², F" },
    StemDoc {
        name: "CURVEFIT",
        category: "statistics",
        example: "=CURVEFIT(\"a*exp(b*x)\", {0;1;2;3}, {1;2.7;7.4;20.1}, \"a=1, b=1\")",
        returns: "fitted parameters and fit statistics",
    },
    StemDoc { name: "DESCRIBE", category: "statistics", example: "=DESCRIBE({3;1;4;1;5;9;2;6})", returns: "count, mean, sd, quartiles ..." },
    StemDoc { name: "HISTOGRAM", category: "statistics", example: "=HISTOGRAM({3;1;4;1;5;9;2;6}, 3)", returns: "bin edges | counts" },
    StemDoc { name: "CORRMAT", category: "statistics", example: "=CORRMAT({1,2;2,4.1;3,5.9;4,8.2})", returns: "correlation matrix" },
    StemDoc { name: "COVMAT", category: "statistics", example: "=COVMAT({1,2;2,4.1;3,5.9;4,8.2})", returns: "covariance matrix" },
    StemDoc {
        name: "TRUSS",
        category: "structures",
        example: "=TRUSS({0,0,1,1,0,0;4,0,0,1,0,0;2,3,0,0,0,-10}, {1,2,200000000000,0.001;1,3,200000000000,0.001;2,3,200000000000,0.001})",
        returns: "member forces and node displacements",
    },
];

pub struct StemProvider {
    infos: Vec<FunctionInfo>,
}

impl StemProvider {
    pub fn new() -> StemProvider {
        let infos = CATALOG
            .iter()
            .map(|&(name, line)| {
                let open = line.find('(');
                let close = line.find(')');
                let params = match (open, close) {
                    (Some(o), Some(c)) if c > o => &line[o + 1..c],
                    _ => "",
                };
                let summary = close.map_or("", |c| line[c + 1..].trim());
                let doc = STEM_DOCS.iter().find(|d| d.name == name);
                FunctionInfo {
                    name: Cow::Borrowed(name),
                    package: Cow::Borrowed("stem"),
                    category: Cow::Borrowed(doc.map_or("STEM", |d| d.category)),
                    params: Cow::Borrowed(params),
                    summary: Cow::Borrowed(summary),
                    example: doc.map(|d| Cow::Borrowed(d.example)),
                    returns: doc.map(|d| Cow::Borrowed(d.returns)),
                    pure: true,
                }
            })
            .collect();
        StemProvider { infos }
    }

    pub fn shared() -> Arc<StemProvider> {
        static STEM: OnceLock<Arc<StemProvider>> = OnceLock::new();
        STEM.get_or_init(|| Arc::new(StemProvider::new())).clone()
    }
}

impl Default for StemProvider {
    fn default() -> StemProvider {
        StemProvider::new()
    }
}

impl FunctionProvider for StemProvider {
    fn package(&self) -> &str {
        "stem"
    }

    fn functions(&self) -> &[FunctionInfo] {
        &self.infos
    }

    fn call(&self, ev: &mut Evaluator, name: &str, args: &[Expr]) -> Option<Value> {
        bridge::call(ev, name, args)
    }
}

/// Returns the shared STEM [`FunctionProvider`].
pub fn provider() -> Arc<dyn FunctionProvider> {
    StemProvider::shared()
}

/// Registers the STEM provider into `aegis-core`'s process-wide default registry.
pub fn register_default() {
    register_default_provider(provider());
}

/// Returns a [`FunctionRegistry`] containing core + STEM functions.
pub fn registry_with_stem() -> FunctionRegistry {
    FunctionRegistry::with_providers([provider()])
}

/// The four-sheet STEM model template: `01_Control`, `02_Formula`, `03_Data_Buffer` and
/// `04_Dashboard` (Lotka–Volterra predator–prey system).
pub fn stem_template() -> Workbook {
    let mut wb = Workbook::empty();
    if !wb.registry.has_package("stem") {
        wb.register_provider(provider());
    }
    for s in ["01_Control", "02_Formula", "03_Data_Buffer", "04_Dashboard"] {
        wb.add_sheet(s).expect("template sheet");
    }
    let c = "01_Control";
    let rows: &[(&str, &str, &str)] = &[
        ("A1", "parameter", ""),
        ("A2", "alpha", "1.1"),
        ("A3", "beta", "0.4"),
        ("A4", "delta", "0.1"),
        ("A5", "gamma", "0.4"),
        ("A6", "initial", ""),
        ("A7", "x", "10"),
        ("A8", "y", "10"),
        ("A9", "t_end", "50"),
        ("A10", "dt", "0.05"),
        ("A11", "method", "RK45"),
    ];
    for (a1, label, val) in rows {
        wb.set_a1(c, a1, label).expect("template");
        if !val.is_empty() {
            let b = a1.replacen('A', "B", 1);
            wb.set_a1(c, &b, val).expect("template");
        }
    }
    wb.set_a1(c, "B1", "value").expect("template");
    wb.set_a1(c, "C1", "meaning").expect("template");
    for (a1, text) in [
        ("C2", "prey growth rate"),
        ("C3", "predation rate"),
        ("C4", "predator growth per prey eaten"),
        ("C5", "predator death rate"),
        ("C7", "initial prey"),
        ("C8", "initial predators"),
    ] {
        wb.set_a1(c, a1, text).expect("template");
    }
    let f = "02_Formula";
    wb.set_a1(f, "A1", "system").expect("template");
    wb.set_a1(f, "B1", "dx/dt = alpha*x - beta*x*y; dy/dt = delta*x*y - gamma*y").expect("template");
    wb.set_a1(f, "A2", "prey equilibrium").expect("template");
    wb.set_a1(f, "B2", "gamma/delta").expect("template");
    wb.set_a1(f, "A3", "predator equilibrium").expect("template");
    wb.set_a1(f, "B3", "alpha/beta").expect("template");
    wb.set_a1(
        "03_Data_Buffer",
        "A1",
        "=ODE.SOLVE('02_Formula'!B1, '01_Control'!A7:B8, '01_Control'!B9, '01_Control'!B10, '01_Control'!B11, '01_Control'!A2:B5)",
    )
    .expect("template");
    let d = "04_Dashboard";
    let dash: &[(&str, &str)] = &[
        ("A1", "peak prey"),
        ("B1", "=MAX('03_Data_Buffer'!B:B)"),
        ("A2", "peak predators"),
        ("B2", "=MAX('03_Data_Buffer'!C:C)"),
        ("A3", "mean prey"),
        ("B3", "=AVERAGE('03_Data_Buffer'!B:B)"),
        ("A4", "prey equilibrium"),
        ("B4", "=EQ.EVAL('02_Formula'!B2, '01_Control'!A2:B5)"),
        ("A5", "predator equilibrium"),
        ("B5", "=EQ.EVAL('02_Formula'!B3, '01_Control'!A2:B5)"),
        ("A7", "fixed point and stability"),
        ("A8", "=ODE.EQUILIBRIUM('02_Formula'!B1, B4:B5, '01_Control'!A2:B5)"),
        ("A13", "tornado: prey equilibrium (±10 %)"),
        ("A14", "=SENSITIVITY('02_Formula'!B2, '01_Control'!A2:B5, 0.1)"),
    ];
    for (a1, text) in dash {
        wb.set_a1(d, a1, text).expect("template");
    }
    wb.recalc();
    wb
}

#[cfg(test)]
mod tests {
    use super::*;
    use aegis_core::formula::guide;
    use aegis_core::CellCoord;
    use std::panic::{catch_unwind, AssertUnwindSafe};

    fn book(cells: &[(&str, &str)]) -> Workbook {
        let mut wb = Workbook::with_registry(registry_with_stem());
        for (a, t) in cells {
            wb.set_a1("Sheet1", a, t).unwrap();
        }
        wb.recalc();
        wb
    }

    #[test]
    fn every_stem_function_has_a_working_example() {
        let reg = registry_with_stem();
        let prov = StemProvider::shared();
        assert_eq!(prov.functions().len(), CATALOG.len());
        assert_eq!(STEM_DOCS.len(), CATALOG.len());
        for info in prov.functions() {
            assert!(STEM_CATEGORIES.contains(&info.category.as_ref()), "{}: unknown category {}", info.name, info.category);
            let ex = info.example.as_deref().unwrap_or_else(|| panic!("{} has no example", info.name));
            assert!(ex.starts_with(&format!("={}(", info.name)), "{}: example {ex}", info.name);
            clear_message();
            let v = Workbook::with_registry(reg.clone()).evaluate("Sheet1", ex).unwrap();
            let bad = |x: &Value| x.is_error();
            let failed = match &v {
                Value::Array(a) => a.data.iter().any(bad),
                v => bad(v),
            };
            assert!(!failed, "{}: {ex} gave {} ({:?})", info.name, v.display(), last_message());
        }
        let d = guide::describe_in(&reg, "=ode.solve(").unwrap();
        assert_eq!((d.kind.as_str(), d.category.as_str()), ("stem", "differential equations"));
        assert!(d.signature.starts_with("ODE.SOLVE(equations, initial, t_end"));
        assert!(d.example.as_deref().unwrap().contains("RK4"));
    }

    #[test]
    fn every_stem_function_survives_any_argument_count() {
        let reg = registry_with_stem();
        let args = ["", "1", "1,2", "1,2,3", "1,2,3,4", "A1:B2", "\"x\"", "{1,2;3,4},0", "-1,-1,-1,-1,-1,-1,-1"];
        let mut base = Workbook::with_registry(reg);
        base.set("Sheet1", CellCoord::new(0, 0), "1").unwrap();
        base.set("Sheet1", CellCoord::new(1, 1), "x").unwrap();
        let mut bad = Vec::new();
        for info in StemProvider::shared().functions() {
            for a in args {
                let f = format!("={}({a})", info.name);
                let mut wb = base.clone();
                let r = catch_unwind(AssertUnwindSafe(|| {
                    if wb.set("Sheet1", CellCoord::new(5, 5), &f).is_ok() {
                        wb.recalc();
                    }
                }));
                if r.is_err() {
                    bad.push(f);
                }
            }
        }
        assert!(bad.is_empty(), "{} STEM formulas panicked:\n{}", bad.len(), bad.join("\n"));
    }

    #[test]
    fn stem_functions_in_cells() {
        let wb = book(&[
            ("A1", "=MDETERM({4,3;6,3})"),
            ("A2", "=INDEX(LINSOLVE({2,1;1,3},{3;5}),2)"),
            ("A3", "=ROOT(\"x^2 - 2\", 1)"),
            ("A4", "=INTEGRATE(\"exp(-x^2)\", \"x\", \"-inf\", \"inf\")"),
            ("A5", "=BS.PRICE(\"call\",100,100,1,0.05,0.2)"),
            ("A6", "=INDEX(OPTIMIZE(\"(x-3)^2 + (y+1)^2\", \"x=0, y=0\"),1,2)"),
            ("A7", "=D.SYMBOLIC(\"x^3\", \"x\")"),
            ("A8", "=INDEX(ODE.FINAL(\"dy/dt = -k*y\", \"y=1\", 1, 0.01, \"RK4\", \"k=2\"),2,2)"),
            ("A9", "=INDEX(LP.SOLVE({3,5},{1,0;0,2;3,2},{\"<=\";\"<=\";\"<=\"},{4;12;18}),4,2)"),
            ("A10", "=EQ.EVAL(\"sqrt(a^2+b^2)\", \"a=3, b=4\")"),
        ]);
        let num = |a: &str| -> f64 { wb.value_a1("Sheet1", a).as_f64().unwrap_or(f64::NAN) };
        assert!((num("A1") + 6.0).abs() < 1e-9);
        assert!((num("A2") - 1.4).abs() < 1e-9);
        assert!((num("A3") - 2f64.sqrt()).abs() < 1e-10);
        assert!((num("A4") - std::f64::consts::PI.sqrt()).abs() < 1e-8);
        assert!((num("A5") - 10.4506).abs() < 1e-3);
        assert!((num("A6") - 3.0).abs() < 1e-4);
        assert_eq!(wb.value_a1("Sheet1", "A7").display(), "3*x^2");
        assert!((num("A8") - (-2f64).exp()).abs() < 1e-8);
        assert!((num("A9") - 36.0).abs() < 1e-9);
        assert_eq!(wb.value_a1("Sheet1", "A10").display(), "5");
    }

    #[test]
    fn stem_template_runs() {
        let wb = stem_template();
        let data = wb.sheet("03_Data_Buffer").unwrap();
        assert_eq!(data.value(CellCoord::new(0, 0)).display(), "t");
        let (rows, cols) = data.used_size();
        assert!(rows > 500 && cols == 3, "{rows}x{cols}");
        let eq = wb.value_a1("04_Dashboard", "B4").as_f64().unwrap();
        assert!((eq - 4.0).abs() < 1e-12);
        assert_eq!(wb.value_a1("04_Dashboard", "B8").display(), "4");
        let peak = wb.value_a1("04_Dashboard", "B1").as_f64().unwrap();
        assert!(peak > 10.0 && peak < 100.0, "{peak}");
        assert_eq!(wb.value_a1("04_Dashboard", "A15").display(), "delta");
        assert_eq!(wb.value_a1("04_Dashboard", "A16").display(), "gamma");
    }

    #[test]
    fn profile_change_keeps_exact_results_and_flags_hidden_package() {
        use aegis_core::packages::FeatureProfile;
        let mut reg = registry_with_stem();
        reg.set_visible_packages(Some(FeatureProfile::All.package_set().to_visible_set(Vec::new())));
        let mut wb_all = Workbook::with_registry(reg.clone());
        wb_all.set_a1("Sheet1", "A1", "=MDETERM({4,7;2,6})").unwrap();
        wb_all.recalc();
        assert!(wb_all.hidden_packages_for_cell("Sheet1", CellCoord::from_a1("A1").unwrap()).is_empty());

        // Switch to Basic (Core only): STEM hidden in UI/autocomplete, calculation identical
        reg.set_visible_packages(Some(FeatureProfile::Basic.package_set().to_visible_set(Vec::new())));
        assert!(!reg.names(true).iter().any(|n| n == "MDETERM"));
        assert!(reg.names(false).iter().any(|n| n == "MDETERM"));
        let mut wb_basic = Workbook::with_registry(reg);
        wb_basic.set_a1("Sheet1", "A1", "=MDETERM({4,7;2,6})").unwrap();
        wb_basic.recalc();
        assert_eq!(wb_basic.value_a1("Sheet1", "A1"), wb_all.value_a1("Sheet1", "A1"));
        assert_eq!(wb_basic.hidden_packages_for_cell("Sheet1", CellCoord::from_a1("A1").unwrap()), vec!["stem".to_string()]);
    }
}
