//! Help for people and AI agents meeting the function library for the first time: every STEM
//! function with its category, a worked example (checked by a test to evaluate without an
//! error) and what it returns, plus `describe` for any function name and `preview` to show a
//! result as a small grid. Used by `aegis function` and the MCP tools `list_functions`,
//! `describe_function` and `try_formula`.

use super::functions::NAMES;
use super::signatures::SIGNATURES;
use super::stem::CATALOG;
use crate::value::Value;

/// A STEM function's category, a runnable example and the shape of its result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StemDoc {
    pub name: &'static str,
    pub category: &'static str,
    pub example: &'static str,
    pub returns: &'static str,
}

/// Categories in the order the guides list them.
pub const STEM_CATEGORIES: [&str; 9] =
    ["linear algebra", "differential equations", "Monte Carlo", "finance", "optimization", "calculus", "sensitivity", "statistics", "structures"];

pub const STEM_DOCS: &[StemDoc] = &[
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

/// Everything known about one function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FunctionDoc {
    pub name: String,
    /// "stem" or "spreadsheet"
    pub kind: &'static str,
    pub category: &'static str,
    /// `NAME(arguments)` with optional arguments in brackets
    pub signature: String,
    pub summary: String,
    pub example: Option<&'static str>,
    pub returns: Option<&'static str>,
}

/// The STEM documentation of `name` (case-insensitive).
pub fn stem_doc(name: &str) -> Option<&'static StemDoc> {
    STEM_DOCS.iter().find(|d| d.name.eq_ignore_ascii_case(name))
}

/// Signature, category, example and result shape of any function; None for unknown names.
pub fn describe(name: &str) -> Option<FunctionDoc> {
    let upper = name.trim().trim_start_matches('=').trim_end_matches('(').to_ascii_uppercase();
    if let Some((n, line)) = CATALOG.iter().find(|(n, _)| *n == upper) {
        let close = line.find(')').map_or(line.len(), |i| i + 1);
        let d = stem_doc(n);
        return Some(FunctionDoc {
            name: n.to_string(),
            kind: "stem",
            category: d.map_or("STEM", |d| d.category),
            signature: line[..close].to_string(),
            summary: line[close..].trim().to_string(),
            example: d.map(|d| d.example),
            returns: d.map(|d| d.returns),
        });
    }
    let n = NAMES.iter().find(|n| **n == upper)?;
    let params = SIGNATURES.iter().find(|(s, _)| s == n).map(|(_, p)| *p);
    Some(FunctionDoc {
        name: n.to_string(),
        kind: "spreadsheet",
        category: "spreadsheet (Excel-compatible)",
        signature: match params {
            Some(p) => format!("{n}({p})"),
            None => format!("{n}(...)"),
        },
        summary: "Same arguments, in the same order, and result as the Microsoft Excel function of this name (parameter names are shown in Korean).".into(),
        example: None,
        returns: None,
    })
}

/// A value as rows of display text, at most `max_rows` x `max_cols` (a single value is 1 x 1).
pub fn preview(v: &Value, max_rows: usize, max_cols: usize) -> Vec<Vec<String>> {
    match v {
        Value::Array(a) => (0..a.rows.min(max_rows)).map(|r| a.row(r).iter().take(max_cols).map(Value::display).collect()).collect(),
        v => vec![vec![v.display()]],
    }
}

/// Rows x columns of a value (1 x 1 for a single value).
pub fn shape(v: &Value) -> (usize, usize) {
    match v {
        Value::Array(a) => (a.rows, a.cols),
        _ => (1, 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Workbook;

    #[test]
    fn every_stem_function_has_a_working_example() {
        assert_eq!(STEM_DOCS.len(), CATALOG.len());
        for (name, _) in CATALOG {
            let d = stem_doc(name).unwrap_or_else(|| panic!("{name} has no example"));
            assert!(STEM_CATEGORIES.contains(&d.category), "{name}: unknown category {}", d.category);
            assert!(d.example.starts_with(&format!("={name}(")), "{name}: example {}", d.example);
            super::super::stem::clear_message();
            let v = Workbook::new().evaluate("Sheet1", d.example).unwrap();
            let bad = |x: &Value| x.is_error();
            let failed = match &v {
                Value::Array(a) => a.data.iter().any(bad),
                v => bad(v),
            };
            assert!(!failed, "{name}: {} gave {} ({:?})", d.example, v.display(), super::super::stem::last_message());
        }
    }

    #[test]
    fn describe_any_function() {
        let d = describe("=ode.solve(").unwrap();
        assert_eq!((d.kind, d.category), ("stem", "differential equations"));
        assert!(d.signature.starts_with("ODE.SOLVE(equations, initial, t_end"));
        assert!(d.example.unwrap().contains("RK4"));
        let s = describe("vlookup").unwrap();
        assert_eq!(s.kind, "spreadsheet");
        assert!(s.signature.starts_with("VLOOKUP(") && !s.signature.ends_with("(...)"));
        assert!(describe("NOPE").is_none());
        let v = Workbook::new().evaluate("Sheet1", "=MUNIT(3)").unwrap();
        assert_eq!(shape(&v), (3, 3));
        assert_eq!(preview(&v, 2, 2), vec![vec!["1", "0"], vec!["0", "1"]]);
    }
}
