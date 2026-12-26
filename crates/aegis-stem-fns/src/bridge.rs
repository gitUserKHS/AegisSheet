//! Spreadsheet bridge to the STEM engine (`aegis-stem`): matrix algebra, differential
//! equations, Monte Carlo, quantitative finance, optimization, calculus, sensitivity analysis,
//! regression and structural analysis. Most functions spill a labelled table.
//!
//! Conventions shared by the functions:
//! - *equations* and *expressions* are text such as `"dx/dt = a*x - b*x*y; dy/dt = ..."`;
//! - *parameters* are text (`"a=1.1, b=0.4"`), a two-column range (name | value) or a two-row
//!   range (names over values);
//! - *initial values* are text (`"x=10, y=5"`), a range of names and values, or plain numbers in
//!   the order the states appear in the equations.
//!
//! When a function fails, the cell shows an error code and `last_message()` holds the reason.

use aegis_core::formula::eval::{to_number, Evaluator, R};
use aegis_core::formula::parser::Expr;
use aegis_core::formula::registry::{clear_message, last_message, set_message};
use aegis_core::value::{Array, ErrorCode, Value};
use aegis_stem::expr::{parse_assignments, split_top_level, valid_name, EquationSystem, Function};
use aegis_stem::linalg::{self, LinalgError, Matrix};
use aegis_stem::montecarlo::{self, Dist};
use aegis_stem::{calculus, fem, finance, lp, ode, optimize, pde, sensitivity, stats};
use std::fmt::Display;

pub fn stem_last_message() -> Option<String> {
    last_message()
}

pub fn stem_clear_message() {
    clear_message()
}

fn fail(code: ErrorCode, msg: impl Display) -> ErrorCode {
    set_message(msg);
    code
}

fn num_err(msg: impl Display) -> ErrorCode {
    fail(ErrorCode::Num, msg)
}

/// `#VALUE!` for matrices of the wrong shape, as in Excel; `#NUM!` for one without an inverse.
fn shape_err(e: LinalgError) -> ErrorCode {
    let code = if matches!(e, LinalgError::Shape(_)) { ErrorCode::Value } else { ErrorCode::Num };
    fail(code, e)
}

fn val_err(msg: impl Display) -> ErrorCode {
    fail(ErrorCode::Value, msg)
}

/// Every STEM function name with a one-line signature (for help and autocomplete).
pub const CATALOG: &[(&str, &str)] = &[
    ("MMULT", "MMULT(A, B) matrix product"),
    ("MINVERSE", "MINVERSE(A) inverse"),
    ("MDETERM", "MDETERM(A) determinant"),
    ("MUNIT", "MUNIT(n) identity"),
    ("MPOWER", "MPOWER(A, k) integer power"),
    ("MEXP", "MEXP(A) matrix exponential e^A"),
    ("MTRACE", "MTRACE(A) trace"),
    ("MRANK", "MRANK(A) numerical rank"),
    ("MCOND", "MCOND(A) 2-norm condition number"),
    ("PINV", "PINV(A) Moore-Penrose pseudo-inverse"),
    ("LINSOLVE", "LINSOLVE(A, b) solves Ax=b (least squares when A is not square)"),
    ("CHOLESKY", "CHOLESKY(A) lower factor L with A = L Lᵀ"),
    ("QR.Q", "QR.Q(A) orthogonal factor"),
    ("QR.R", "QR.R(A) triangular factor"),
    ("SVD", "SVD(A) singular values"),
    ("EIGEN", "EIGEN(A) eigenvalues as re | im rows"),
    ("EIGVEC", "EIGVEC(A) eigenvectors of a symmetric matrix (columns)"),
    ("MARKOV.STEADY", "MARKOV.STEADY(P) stationary distribution of a row-stochastic matrix"),
    ("MARKOV.DIST", "MARKOV.DIST(P, start, steps) distribution after n steps"),
    ("MARKOV.ABSORB", "MARKOV.ABSORB(P) expected steps to absorption per transient state"),
    ("LEONTIEF", "LEONTIEF(A, demand) total output x = (I-A)⁻¹ d"),
    ("ODE.SOLVE", "ODE.SOLVE(equations, initial, t_end, [dt], [method], [params], [t0]) time series"),
    ("ODE.FINAL", "ODE.FINAL(equations, initial, t_end, [dt], [method], [params], [t0]) final state"),
    ("ODE.EQUILIBRIUM", "ODE.EQUILIBRIUM(equations, guess, [params]) fixed point and stability"),
    ("PDE.HEAT", "PDE.HEAT(D, reaction, initial, x0, x1, nx, t_end, dt, [snapshots], [left], [right], [params])"),
    ("PDE.WAVE", "PDE.WAVE(c, initial, x0, x1, nx, t_end, dt, [snapshots], [params])"),
    ("MC.SIM", "MC.SIM(expression, inputs, [n], [seed], [params]) summary statistics"),
    ("MC.SAMPLES", "MC.SAMPLES(expression, inputs, [n], [seed], [params]) sample column"),
    ("MC.HIST", "MC.HIST(expression, inputs, [n], [bins], [seed], [params]) histogram"),
    ("MC.PI", "MC.PI(n, [seed]) estimate | standard error"),
    ("MC.INTEGRATE", "MC.INTEGRATE(expression, ranges, [n], [seed], [params]) estimate | standard error"),
    ("RAND.DIST", "RAND.DIST(distribution, n, [seed]) random sample column"),
    ("BROWNIAN", "BROWNIAN(paths, steps, t, [mu], [sigma], [x0], [seed]) Wiener paths"),
    ("BS.PRICE", "BS.PRICE(type, S, K, T, r, sigma, [q]) Black-Scholes price"),
    ("BS.GREEKS", "BS.GREEKS(type, S, K, T, r, sigma, [q]) price and greeks"),
    ("BS.IV", "BS.IV(type, price, S, K, T, r, [q]) implied volatility"),
    ("BINOMIAL.PRICE", "BINOMIAL.PRICE(type, S, K, T, r, sigma, [steps], [american], [q])"),
    ("MC.OPTION", "MC.OPTION(type, S, K, T, r, sigma, [n], [seed], [q], [asian_fixings])"),
    ("GBM.PATHS", "GBM.PATHS(S0, mu, sigma, T, steps, paths, [seed]) price paths"),
    ("VAR.PARAM", "VAR.PARAM(weights, mu, cov, [confidence]) parametric VaR / CVaR"),
    ("VAR.MC", "VAR.MC(weights, mu, cov, [confidence], [n], [seed]) Monte Carlo VaR / CVaR"),
    ("VAR.HIST", "VAR.HIST(pnl, [confidence]) historical VaR / CVaR"),
    ("FRONTIER", "FRONTIER(mu, cov, [points]) Markowitz efficient frontier"),
    ("MAXSHARPE", "MAXSHARPE(mu, cov, [rf], [long_only]) tangency portfolio"),
    ("OPTIMIZE", "OPTIMIZE(objective, start, [constraints], [method], [params], [goal]) minimizer"),
    ("ROOT", "ROOT(expression, guess_or_bracket, [variable], [params]) root of f = 0"),
    ("SOLVE.SYSTEM", "SOLVE.SYSTEM(equations, guess, [params]) nonlinear system f_i = 0"),
    ("EQ.EVAL", "EQ.EVAL(expression, [params]) evaluates a text expression"),
    ("DERIV", "DERIV(expression, variable, at, [order], [params]) numerical derivative"),
    ("D.SYMBOLIC", "D.SYMBOLIC(expression, variable) symbolic derivative as text"),
    ("INTEGRATE", "INTEGRATE(expression, variable, a, b, [params]) adaptive quadrature"),
    ("LP.SOLVE", "LP.SOLVE(c, A, relations, b, [goal]) linear programme (x >= 0)"),
    ("SENSITIVITY", "SENSITIVITY(expression, base, [pct]) tornado table"),
    ("SENS.GRID", "SENS.GRID(expression, base, p1, lo1, hi1, n1, p2, lo2, hi2, n2) response surface"),
    ("SOBOL", "SOBOL(expression, ranges, [n], [seed]) global sensitivity indices"),
    ("REGRESS", "REGRESS(y, X, [intercept], [names]) OLS with standard errors"),
    ("CURVEFIT", "CURVEFIT(model, x, y, start, [variable]) nonlinear least squares"),
    ("DESCRIBE", "DESCRIBE(data) descriptive statistics"),
    ("HISTOGRAM", "HISTOGRAM(data, [bins]) bin edges and counts"),
    ("CORRMAT", "CORRMAT(data) correlation matrix of the columns"),
    ("COVMAT", "COVMAT(data) sample covariance matrix of the columns"),
    ("TRUSS", "TRUSS(nodes, members) 2-D truss forces and displacements"),
];

pub fn call(ev: &mut Evaluator, name: &str, a: &[Expr]) -> Option<Value> {
    let r: R = match name {
        // ---- linear algebra ----
        "MMULT" => (|| Ok(mat_value(&matrix(ev, arg(a, 0)?)?.mul(&matrix(ev, arg(a, 1)?)?).map_err(shape_err)?)))(),
        "MINVERSE" => (|| Ok(mat_value(&matrix(ev, arg(a, 0)?)?.inverse().map_err(shape_err)?)))(),
        "MDETERM" => (|| Ok(Value::num(matrix(ev, arg(a, 0)?)?.det().map_err(shape_err)?)))(),
        "MUNIT" => (|| {
            let n = ev.int_arg(arg(a, 0)?)?;
            if !(1..=2000).contains(&n) {
                return Err(ErrorCode::Value);
            }
            Ok(mat_value(&Matrix::identity(n as usize)))
        })(),
        "MPOWER" => (|| {
            let m = matrix(ev, arg(a, 0)?)?;
            let k = ev.int_arg(arg(a, 1)?)?;
            if k < 0 {
                return Ok(mat_value(&m.inverse().map_err(num_err)?.pow(k.unsigned_abs()).map_err(num_err)?));
            }
            Ok(mat_value(&m.pow(k as u64).map_err(num_err)?))
        })(),
        "MEXP" => (|| Ok(mat_value(&matrix(ev, arg(a, 0)?)?.expm().map_err(num_err)?)))(),
        "MTRACE" => (|| {
            let m = matrix(ev, arg(a, 0)?)?;
            if !m.is_square() {
                return Err(val_err("matrix must be square"));
            }
            Ok(Value::num(m.trace()))
        })(),
        "MRANK" => (|| Ok(Value::int(matrix(ev, arg(a, 0)?)?.rank().map_err(num_err)? as i64)))(),
        "MCOND" => (|| Ok(Value::num(matrix(ev, arg(a, 0)?)?.cond().map_err(num_err)?)))(),
        "PINV" => (|| Ok(mat_value(&matrix(ev, arg(a, 0)?)?.pinv().map_err(num_err)?)))(),
        "LINSOLVE" => (|| {
            let m = matrix(ev, arg(a, 0)?)?;
            let b = matrix(ev, arg(a, 1)?)?;
            if b.cols == 1 || b.rows == 1 {
                let bv = b.data.clone();
                return Ok(col_value(&m.solve(&bv).map_err(num_err)?));
            }
            // several right-hand sides: solve column by column
            let mut cols = Vec::new();
            for c in 0..b.cols {
                cols.push(m.solve(&b.col(c)).map_err(num_err)?);
            }
            let rows = cols[0].len();
            Ok(Value::array(Array::new(rows, cols.len(), (0..rows).flat_map(|r| cols.iter().map(move |c| Value::num(c[r]))).collect())))
        })(),
        "CHOLESKY" => (|| Ok(mat_value(&matrix(ev, arg(a, 0)?)?.cholesky().map_err(num_err)?)))(),
        "QR.Q" => (|| Ok(mat_value(&matrix(ev, arg(a, 0)?)?.qr().q())))(),
        "QR.R" => (|| Ok(mat_value(&matrix(ev, arg(a, 0)?)?.qr().r())))(),
        "SVD" => (|| Ok(col_value(&matrix(ev, arg(a, 0)?)?.svd().map_err(num_err)?.s)))(),
        "EIGEN" => (|| {
            let m = matrix(ev, arg(a, 0)?)?;
            let ev_ = m.eigenvalues().map_err(num_err)?;
            Ok(table(&["re", "im"], ev_.iter().map(|(re, im)| vec![*re, *im]).collect()))
        })(),
        "EIGVEC" => (|| {
            let m = matrix(ev, arg(a, 0)?)?;
            if !m.is_symmetric(1e-9 * m.norm_inf().max(1.0)) {
                return Err(val_err("EIGVEC needs a symmetric matrix"));
            }
            let (vals, vecs) = m.eig_symmetric().map_err(num_err)?;
            let mut rows = vec![vals];
            rows.extend(vecs.to_rows());
            Ok(Value::array(Array::from_rows(rows.into_iter().map(|r| r.into_iter().map(Value::num).collect()).collect())))
        })(),
        "MARKOV.STEADY" => (|| Ok(row_value(&linalg::markov_stationary(&matrix(ev, arg(a, 0)?)?).map_err(num_err)?)))(),
        "MARKOV.DIST" => (|| {
            let p = matrix(ev, arg(a, 0)?)?;
            let start = vector(ev, arg(a, 1)?)?;
            let steps = ev.int_arg(arg(a, 2)?)?;
            if steps < 0 {
                return Err(ErrorCode::Value);
            }
            Ok(row_value(&linalg::markov_distribution(&p, &start, steps as u64).map_err(num_err)?))
        })(),
        "MARKOV.ABSORB" => (|| {
            let p = matrix(ev, arg(a, 0)?)?;
            let (transient, absorbing, steps, probs) = linalg::markov_absorbing(&p).map_err(num_err)?;
            let mut header = vec![Value::text("state"), Value::text("expected steps")];
            header.extend(absorbing.iter().map(|s| Value::text(format!("P(absorb in {})", s + 1))));
            let mut rows = vec![header];
            for (i, t) in transient.iter().enumerate() {
                let mut row = vec![Value::int(*t as i64 + 1), Value::num(steps[i])];
                row.extend(probs.row(i).iter().map(|v| Value::num(*v)));
                rows.push(row);
            }
            Ok(Value::array(Array::from_rows(rows)))
        })(),
        "LEONTIEF" => (|| {
            let m = matrix(ev, arg(a, 0)?)?;
            let d = vector(ev, arg(a, 1)?)?;
            let (x, _) = linalg::leontief(&m, &d).map_err(num_err)?;
            Ok(col_value(&x))
        })(),
        // ---- differential equations ----
        "ODE.SOLVE" | "ODE.FINAL" => ode_solve(ev, a, name == "ODE.FINAL"),
        "ODE.EQUILIBRIUM" => ode_equilibrium(ev, a),
        "PDE.HEAT" => pde_heat(ev, a),
        "PDE.WAVE" => pde_wave(ev, a),
        // ---- Monte Carlo ----
        "MC.SIM" | "MC.SAMPLES" | "MC.HIST" => mc_sim(ev, a, name),
        "MC.PI" => (|| {
            let n = count_arg(ev, a, 0, 1_000_000)?;
            let seed = seed_arg(ev, a, 1)?;
            let (p, se) = montecarlo::estimate_pi(n, seed);
            Ok(table(&["estimate", "std error"], vec![vec![p, se]]))
        })(),
        "MC.INTEGRATE" => (|| {
            let expr = ev.text(arg(a, 0)?)?;
            let ranges = ranges_arg(ev, arg(a, 1)?)?;
            let n = count_arg(ev, a, 2, 100_000)?;
            let seed = seed_arg(ev, a, 3)?;
            let params = params_opt(ev, a, 4)?;
            let (v, se) = montecarlo::integrate(&expr, &ranges, &params, n, seed).map_err(val_err)?;
            Ok(table(&["estimate", "std error"], vec![vec![v, se]]))
        })(),
        "RAND.DIST" => (|| {
            let d = Dist::parse(&ev.text(arg(a, 0)?)?).map_err(val_err)?;
            let n = count_arg(ev, a, 1, 1000)?;
            if n > 1_000_000 {
                return Err(val_err("at most 1,000,000 samples can spill"));
            }
            let seed = seed_arg(ev, a, 2)?;
            let x = montecarlo::parallel_samples(n, seed, |r, out| {
                for o in out.iter_mut() {
                    *o = d.sample(r);
                }
            });
            Ok(col_value(&x))
        })(),
        "BROWNIAN" => (|| {
            let paths = ev.int_arg(arg(a, 0)?)?;
            let steps = ev.int_arg(arg(a, 1)?)?;
            let t = ev.number(arg(a, 2)?)?;
            let mu = ev.number_or(a, 3, 0.0)?;
            let sigma = ev.number_or(a, 4, 1.0)?;
            let x0 = ev.number_or(a, 5, 0.0)?;
            let seed = seed_arg(ev, a, 6)?;
            if paths < 1 || steps < 1 || paths * (steps + 1) > 2_000_000 || t <= 0.0 {
                return Err(val_err("need paths, steps >= 1, t > 0 and at most 2,000,000 points"));
            }
            let p = montecarlo::brownian_paths(paths as usize, steps as usize, t, mu, sigma, x0, seed);
            Ok(paths_table(&p, t, steps as usize))
        })(),
        // ---- finance ----
        "BS.PRICE" | "BS.GREEKS" => (|| {
            let (kind, s, k, t, r, sigma) = option_args(ev, a)?;
            let q = ev.number_or(a, 6, 0.0)?;
            let g = finance::black_scholes(kind, s, k, t, r, sigma, q).map_err(num_err)?;
            if name == "BS.PRICE" {
                return Ok(Value::num(g.price));
            }
            Ok(kv(vec![("price", g.price), ("delta", g.delta), ("gamma", g.gamma), ("vega", g.vega), ("theta", g.theta), ("rho", g.rho)]))
        })(),
        "BS.IV" => (|| {
            let kind = option_kind(ev, arg(a, 0)?)?;
            let price = ev.number(arg(a, 1)?)?;
            let s = ev.number(arg(a, 2)?)?;
            let k = ev.number(arg(a, 3)?)?;
            let t = ev.number(arg(a, 4)?)?;
            let r = ev.number(arg(a, 5)?)?;
            let q = ev.number_or(a, 6, 0.0)?;
            Ok(Value::num(finance::implied_vol(kind, price, s, k, t, r, q).map_err(num_err)?))
        })(),
        "BINOMIAL.PRICE" => (|| {
            let (kind, s, k, t, r, sigma) = option_args(ev, a)?;
            let steps = ev.int_or(a, 6, 200)?;
            let american = ev.bool_or(a, 7, false)?;
            let q = ev.number_or(a, 8, 0.0)?;
            if !(1..=20_000).contains(&steps) {
                return Err(val_err("steps must be 1..20000"));
            }
            Ok(Value::num(finance::binomial(kind, s, k, t, r, sigma, q, steps as usize, american).map_err(num_err)?))
        })(),
        "MC.OPTION" => (|| {
            let (kind, s, k, t, r, sigma) = option_args(ev, a)?;
            let n = count_arg(ev, a, 6, 100_000)?;
            let seed = seed_arg(ev, a, 7)?;
            let q = ev.number_or(a, 8, 0.0)?;
            let fixings = ev.int_or(a, 9, 0)?;
            let p = if fixings > 0 {
                finance::mc_asian(kind, s, k, t, r, sigma, q, fixings as usize, n, seed)
            } else {
                finance::mc_european(kind, s, k, t, r, sigma, q, n, seed)
            }
            .map_err(num_err)?;
            Ok(table(&["price", "std error", "ci95 low", "ci95 high"], vec![vec![p.price, p.se, p.ci95.0, p.ci95.1]]))
        })(),
        "GBM.PATHS" => (|| {
            let s0 = ev.number(arg(a, 0)?)?;
            let mu = ev.number(arg(a, 1)?)?;
            let sigma = ev.number(arg(a, 2)?)?;
            let t = ev.number(arg(a, 3)?)?;
            let steps = ev.int_arg(arg(a, 4)?)?;
            let paths = ev.int_arg(arg(a, 5)?)?;
            let seed = seed_arg(ev, a, 6)?;
            if paths < 1 || steps < 1 || paths * (steps + 1) > 2_000_000 || t <= 0.0 || s0 <= 0.0 {
                return Err(val_err("need S0 > 0, T > 0, steps, paths >= 1 and at most 2,000,000 points"));
            }
            // gbm_paths gives one row per time step; the table wants one series per path
            let grid = finance::gbm_paths(s0, mu, sigma, t, steps as usize, paths as usize, seed);
            let p: Vec<Vec<f64>> = (0..paths as usize).map(|k| grid.iter().map(|row| row[k]).collect()).collect();
            Ok(paths_table(&p, t, steps as usize))
        })(),
        "VAR.PARAM" | "VAR.MC" => (|| {
            let w = vector(ev, arg(a, 0)?)?;
            let mu = vector(ev, arg(a, 1)?)?;
            let cov = matrix(ev, arg(a, 2)?)?;
            let conf = ev.number_or(a, 3, 0.95)?;
            let res = if name == "VAR.PARAM" {
                finance::var_parametric(&w, &mu, &cov, conf)
            } else {
                let n = count_arg(ev, a, 4, 100_000)?;
                let seed = seed_arg(ev, a, 5)?;
                finance::var_monte_carlo(&w, &mu, &cov, conf, n, seed)
            }
            .map_err(num_err)?;
            Ok(kv(vec![("VaR", res.var), ("CVaR", res.cvar), ("mean", res.mean), ("sd", res.sd)]))
        })(),
        "VAR.HIST" => (|| {
            let pnl = ev.numbers(&a[..1.min(a.len())])?;
            let conf = ev.number_or(a, 1, 0.95)?;
            if pnl.is_empty() || !(0.0 < conf && conf < 1.0) {
                return Err(ErrorCode::Num);
            }
            let res = finance::var_from_pnl(&pnl, conf);
            Ok(kv(vec![("VaR", res.var), ("CVaR", res.cvar), ("mean", res.mean), ("sd", res.sd)]))
        })(),
        "FRONTIER" => (|| {
            let mu = vector(ev, arg(a, 0)?)?;
            let cov = matrix(ev, arg(a, 1)?)?;
            let points = ev.int_or(a, 2, 20)?;
            if !(2..=10_000).contains(&points) {
                return Err(val_err("points must be 2..10000"));
            }
            let f = finance::efficient_frontier(&mu, &cov, points as usize, None).map_err(num_err)?;
            let mut header = vec![Value::text("return"), Value::text("risk")];
            header.extend((1..=mu.len()).map(|i| Value::text(format!("w{i}"))));
            let mut rows = vec![header];
            for p in f {
                let mut row = vec![Value::num(p.ret), Value::num(p.risk)];
                row.extend(p.weights.iter().map(|w| Value::num(*w)));
                rows.push(row);
            }
            Ok(Value::array(Array::from_rows(rows)))
        })(),
        "MAXSHARPE" => (|| {
            let mu = vector(ev, arg(a, 0)?)?;
            let cov = matrix(ev, arg(a, 1)?)?;
            let rf = ev.number_or(a, 2, 0.0)?;
            let long_only = ev.bool_or(a, 3, false)?;
            let p = finance::max_sharpe(&mu, &cov, rf, long_only).map_err(num_err)?;
            let mut rows = vec![("return".to_string(), p.ret), ("risk".to_string(), p.risk), ("sharpe".to_string(), (p.ret - rf) / p.risk)];
            rows.extend(p.weights.iter().enumerate().map(|(i, w)| (format!("w{}", i + 1), *w)));
            Ok(kv_owned(rows))
        })(),
        // ---- optimization and calculus ----
        "OPTIMIZE" => optimize_fn(ev, a),
        "ROOT" => root_fn(ev, a),
        "SOLVE.SYSTEM" => solve_system(ev, a),
        "EQ.EVAL" => (|| {
            let params = params_opt(ev, a, 1)?;
            let src = ev.eval(arg(a, 0)?);
            let one = |s: &Value| -> R {
                if let Value::Error(e) = s {
                    return Err(*e);
                }
                let mut f = Function::new(&s.text_value(), &[], &params).map_err(val_err)?;
                finite(f.call(&[]))
            };
            Ok(match &src {
                Value::Array(arr) => Value::array(Array::new(arr.rows, arr.cols, arr.data.iter().map(|s| one(s).unwrap_or_else(Value::Error)).collect())),
                s => one(s)?,
            })
        })(),
        "DERIV" => (|| {
            let expr = ev.text(arg(a, 0)?)?;
            let var = name_arg(ev, arg(a, 1)?)?;
            let at = ev.eval(arg(a, 2)?);
            let order = ev.int_or(a, 3, 1)?;
            let params = params_opt(ev, a, 4)?;
            let f = Function::new(&expr, std::slice::from_ref(&var), &params).map_err(val_err)?;
            let one = |x: f64| -> R {
                let mut g = f.clone();
                match order {
                    1 => finite(calculus::derivative(|t| g.call(&[t]), x)),
                    2 => finite(calculus::second_derivative(|t| g.call(&[t]), x)),
                    _ => Err(val_err("order must be 1 or 2")),
                }
            };
            Ok(match &at {
                Value::Array(arr) => {
                    Value::array(Array::new(arr.rows, arr.cols, arr.data.iter().map(|v| to_number(v).and_then(one).unwrap_or_else(Value::Error)).collect()))
                }
                v => one(to_number(v)?)?,
            })
        })(),
        "D.SYMBOLIC" => (|| {
            let expr = ev.text(arg(a, 0)?)?;
            let var = name_arg(ev, arg(a, 1)?)?;
            let node = aegis_stem::expr::parse(&expr).map_err(val_err)?;
            let d = node.derivative(&var).ok_or_else(|| val_err("expression has no symbolic derivative (unsupported function)"))?;
            Ok(Value::text(d.to_string()))
        })(),
        "INTEGRATE" => (|| {
            let expr = ev.text(arg(a, 0)?)?;
            let var = name_arg(ev, arg(a, 1)?)?;
            let lo = bound_arg(ev, arg(a, 2)?)?;
            let hi = bound_arg(ev, arg(a, 3)?)?;
            let params = params_opt(ev, a, 4)?;
            let mut f = Function::new(&expr, std::slice::from_ref(&var), &params).map_err(val_err)?;
            let r = calculus::integrate(|x| f.call(&[x]), lo, hi, 1e-10).map_err(num_err)?;
            finite(r.value)
        })(),
        "LP.SOLVE" => lp_solve(ev, a),
        // ---- sensitivity ----
        "SENSITIVITY" => sensitivity_fn(ev, a),
        "SENS.GRID" => sens_grid(ev, a),
        "SOBOL" => sobol_fn(ev, a),
        // ---- statistics ----
        "REGRESS" => regress(ev, a),
        "CURVEFIT" => curvefit(ev, a),
        "DESCRIBE" => (|| {
            let x = ev.numbers(&a[..1.min(a.len())])?;
            if x.is_empty() {
                return Err(ErrorCode::DivZero);
            }
            let s = stats::summarize(&x);
            let mut rows: Vec<(String, f64)> = vec![
                ("n".into(), s.n as f64),
                ("mean".into(), s.mean),
                ("sd".into(), s.sd),
                ("se".into(), s.se),
                ("min".into(), s.min),
                ("max".into(), s.max),
                ("skew".into(), s.skew),
                ("kurtosis".into(), s.kurtosis),
                ("ci95 low".into(), s.ci95.0),
                ("ci95 high".into(), s.ci95.1),
            ];
            rows.extend(s.percentiles.iter().map(|(p, v)| (format!("p{}", p * 100.0), *v)));
            Ok(kv_owned(rows))
        })(),
        "HISTOGRAM" => (|| {
            let x = ev.numbers(&a[..1.min(a.len())])?;
            let bins = ev.int_or(a, 1, 0)?;
            if x.is_empty() {
                return Err(ErrorCode::DivZero);
            }
            let bins = if bins <= 0 { ((x.len() as f64).log2().ceil() as i64 + 1).clamp(1, 200) } else { bins.min(10_000) };
            let h = stats::histogram(&x, bins as usize);
            Ok(table(&["from", "to", "count"], h.iter().map(|(lo, hi, c)| vec![*lo, *hi, *c as f64]).collect()))
        })(),
        "CORRMAT" | "COVMAT" => (|| {
            let m = matrix(ev, arg(a, 0)?)?;
            if m.rows < 2 {
                return Err(ErrorCode::DivZero);
            }
            let cols: Vec<Vec<f64>> = (0..m.cols).map(|c| m.col(c)).collect();
            let k = cols.len();
            let mut out = Matrix::zeros(k, k);
            for i in 0..k {
                for j in 0..k {
                    out[(i, j)] = if name == "CORRMAT" { stats::correlation(&cols[i], &cols[j]) } else { stats::covariance(&cols[i], &cols[j]) };
                }
            }
            Ok(mat_value(&out))
        })(),
        "TRUSS" => truss(ev, a),
        _ => return None,
    };
    Some(r.unwrap_or_else(Value::Error))
}

// ---- argument helpers ----------------------------------------------------------------------

fn arg(a: &[Expr], i: usize) -> Result<&Expr, ErrorCode> {
    match a.get(i) {
        Some(Expr::Missing) | None => Err(val_err(format!("argument {} is required", i + 1))),
        Some(e) => Ok(e),
    }
}

fn present(a: &[Expr], i: usize) -> Option<&Expr> {
    a.get(i).filter(|e| !matches!(e, Expr::Missing))
}

fn finite(x: f64) -> R {
    if x.is_finite() {
        Ok(Value::num(x))
    } else {
        Err(num_err("result is not finite"))
    }
}

/// A number, or the text `inf` / `-inf` for an infinite integration bound.
fn bound_arg(ev: &mut Evaluator, e: &Expr) -> Result<f64, ErrorCode> {
    match ev.scalar(e) {
        Value::Text(t) => match t.trim().to_ascii_lowercase().as_str() {
            "inf" | "+inf" | "infinity" | "∞" => Ok(f64::INFINITY),
            "-inf" | "-infinity" | "-∞" => Ok(f64::NEG_INFINITY),
            _ => to_number(&Value::Text(t)),
        },
        v => to_number(&v),
    }
}

fn cell_number(v: &Value) -> Result<f64, ErrorCode> {
    match v {
        Value::Error(e) => Err(*e),
        Value::Empty => Err(val_err("blank cell inside a numeric range")),
        Value::Text(t) => to_number(v).map_err(|_| val_err(format!("'{t}' is not a number"))),
        v => to_number(v),
    }
}

/// A numeric range as a matrix (blank or text cells are errors).
fn matrix(ev: &mut Evaluator, e: &Expr) -> Result<Matrix, ErrorCode> {
    let arr = ev.array(e)?;
    let data: Vec<f64> = arr.data.iter().map(cell_number).collect::<Result<_, _>>()?;
    Matrix::from_vec(arr.rows, arr.cols, data).map_err(val_err)
}

/// A numeric row or column (flattened).
fn vector(ev: &mut Evaluator, e: &Expr) -> Result<Vec<f64>, ErrorCode> {
    Ok(matrix(ev, e)?.data)
}

fn mat_value(m: &Matrix) -> Value {
    Value::array(Array::new(m.rows, m.cols, m.data.iter().map(|v| Value::num(*v)).collect()))
}

fn col_value(v: &[f64]) -> Value {
    Value::array(Array::column(v.iter().map(|x| Value::num(*x)).collect()))
}

fn row_value(v: &[f64]) -> Value {
    Value::array(Array::new(1, v.len(), v.iter().map(|x| Value::num(*x)).collect()))
}

/// Header row plus numeric rows.
fn table(header: &[&str], rows: Vec<Vec<f64>>) -> Value {
    let mut out = vec![header.iter().map(|h| Value::text(*h)).collect::<Vec<_>>()];
    out.extend(rows.into_iter().map(|r| r.into_iter().map(Value::num).collect()));
    Value::array(Array::from_rows(out))
}

/// Two-column (label | value) table.
fn kv(rows: Vec<(&str, f64)>) -> Value {
    kv_owned(rows.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn kv_owned(rows: Vec<(String, f64)>) -> Value {
    Value::array(Array::from_rows(rows.into_iter().map(|(k, v)| vec![Value::text(k), Value::num(v)]).collect()))
}

fn paths_table(p: &[Vec<f64>], t: f64, steps: usize) -> Value {
    let mut header = vec![Value::text("t")];
    header.extend((1..=p.len()).map(|i| Value::text(format!("path{i}"))));
    let mut rows = vec![header];
    for s in 0..=steps {
        let mut row = vec![Value::num(t * s as f64 / steps as f64)];
        row.extend(p.iter().map(|path| Value::num(path.get(s).copied().unwrap_or(f64::NAN))));
        rows.push(row);
    }
    Value::array(Array::from_rows(rows))
}

fn count_arg(ev: &mut Evaluator, a: &[Expr], i: usize, default: i64) -> Result<usize, ErrorCode> {
    let n = ev.int_or(a, i, default)?;
    if n < 1 || n as usize > montecarlo::MAX_SAMPLES {
        return Err(val_err(format!("sample count must be 1..{}", montecarlo::MAX_SAMPLES)));
    }
    Ok(n as usize)
}

fn seed_arg(ev: &mut Evaluator, a: &[Expr], i: usize) -> Result<u64, ErrorCode> {
    Ok(ev.int_or(a, i, 1)? as u64)
}

fn name_arg(ev: &mut Evaluator, e: &Expr) -> Result<String, ErrorCode> {
    let n = ev.text(e)?.trim().to_string();
    if !valid_name(&n) {
        return Err(val_err(format!("'{n}' is not a variable name")));
    }
    Ok(n)
}

/// (name, value) pairs from text, a two-column range or a two-row range.
fn pairs_from(v: &Value) -> Result<Vec<(String, Value)>, ErrorCode> {
    match v {
        Value::Empty => Ok(Vec::new()),
        Value::Error(e) => Err(*e),
        Value::Array(arr) => {
            let named_rows = arr.cols >= 2 && (0..arr.rows).all(|r| matches!(arr.at(r, 0), Value::Text(_) | Value::Empty));
            let named_cols = arr.rows >= 2 && (0..arr.cols).all(|c| matches!(arr.at(0, c), Value::Text(_) | Value::Empty));
            let mut out = Vec::new();
            if named_rows {
                for r in 0..arr.rows {
                    if let Value::Text(n) = arr.at(r, 0) {
                        out.push((n.trim().to_string(), arr.at(r, 1).clone()));
                    }
                }
            } else if named_cols {
                for c in 0..arr.cols {
                    if let Value::Text(n) = arr.at(0, c) {
                        out.push((n.trim().to_string(), arr.at(1, c).clone()));
                    }
                }
            } else if arr.data.len() == 1 {
                return pairs_from(&arr.data[0]);
            } else {
                return Err(val_err("expected a name | value range"));
            }
            Ok(out)
        }
        v => {
            let text = v.text_value();
            if text.trim().is_empty() {
                return Ok(Vec::new());
            }
            Ok(split_top_level(&text)
                .into_iter()
                .filter(|p| !p.trim().is_empty())
                .map(|p| match p.split_once(['=', '~']) {
                    Some((k, v)) => (k.trim().to_string(), Value::text(v.trim())),
                    None => (p.trim().to_string(), Value::Empty),
                })
                .collect())
        }
    }
}

/// Numeric parameter assignments (`"k=4, w=sqrt(k)"` or a name | value range).
fn params_from(v: &Value) -> Result<Vec<(String, f64)>, ErrorCode> {
    if let Value::Text(t) = v {
        return parse_assignments(t).map_err(val_err);
    }
    let mut out: Vec<(String, f64)> = Vec::new();
    for (k, val) in pairs_from(v)? {
        if !valid_name(&k) {
            return Err(val_err(format!("invalid parameter name '{k}'")));
        }
        let x = match &val {
            Value::Text(t) => {
                let ctx: Vec<String> = out.iter().map(|(n, x)| format!("{n}={x}")).collect();
                let src = if ctx.is_empty() { format!("{k}={t}") } else { format!("{};{k}={t}", ctx.join(";")) };
                parse_assignments(&src).map_err(val_err)?.into_iter().find(|(n, _)| *n == k).map(|(_, x)| x).ok_or(ErrorCode::Value)?
            }
            other => cell_number(other)?,
        };
        out.push((k, x));
    }
    Ok(out)
}

fn params_opt(ev: &mut Evaluator, a: &[Expr], i: usize) -> Result<Vec<(String, f64)>, ErrorCode> {
    match present(a, i) {
        None => Ok(Vec::new()),
        Some(e) => {
            let v = ev.eval(e);
            params_from(&v)
        }
    }
}

/// Values for `names`, from named pairs or positional numbers.
fn values_for(v: &Value, names: &[String], what: &str) -> Result<Vec<f64>, ErrorCode> {
    let positional: Option<Vec<f64>> = match v {
        Value::Array(arr) if arr.data.iter().all(|x| x.is_numeric()) => Some(arr.data.iter().filter_map(|x| x.as_f64()).collect()),
        x if x.is_numeric() => x.as_f64().map(|f| vec![f]),
        _ => None,
    };
    if let Some(p) = positional {
        if p.len() != names.len() {
            return Err(val_err(format!("{what}: {} value(s) given for {} variable(s) ({})", p.len(), names.len(), names.join(", "))));
        }
        return Ok(p);
    }
    let pairs = params_from(v)?;
    names.iter().map(|n| pairs.iter().find(|(k, _)| k == n).map(|(_, x)| *x).ok_or_else(|| val_err(format!("{what}: no value for '{n}'")))).collect()
}

/// Variable ranges `"x=0..1, y=-1..1"` or a three-column range (name | low | high).
fn ranges_arg(ev: &mut Evaluator, e: &Expr) -> Result<Vec<(String, f64, f64)>, ErrorCode> {
    let v = ev.eval(e);
    if let Value::Array(arr) = &v {
        if arr.cols >= 3 {
            let mut out = Vec::new();
            for r in 0..arr.rows {
                if let Value::Text(n) = arr.at(r, 0) {
                    out.push((n.trim().to_string(), cell_number(arr.at(r, 1))?, cell_number(arr.at(r, 2))?));
                }
            }
            return Ok(out);
        }
    }
    let text = v.text_value();
    let mut out = Vec::new();
    for part in split_top_level(&text) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let (name, range) = part.split_once('=').ok_or_else(|| val_err(format!("range '{part}' must look like x=0..1")))?;
        let (lo, hi) = range.split_once("..").ok_or_else(|| val_err(format!("range '{part}' must look like x=0..1")))?;
        let lo = parse_assignments(&format!("v={lo}")).map_err(val_err)?[0].1;
        let hi = parse_assignments(&format!("v={hi}")).map_err(val_err)?[0].1;
        let name = name.trim();
        if !valid_name(name) {
            return Err(val_err(format!("invalid name '{name}'")));
        }
        out.push((name.to_string(), lo, hi));
    }
    if out.is_empty() {
        return Err(val_err("no ranges given"));
    }
    Ok(out)
}

fn option_kind(ev: &mut Evaluator, e: &Expr) -> Result<finance::OptionKind, ErrorCode> {
    let t = ev.text(e)?;
    finance::OptionKind::parse(&t).ok_or_else(|| val_err(format!("option type '{t}' must be call or put")))
}

#[allow(clippy::type_complexity)]
fn option_args(ev: &mut Evaluator, a: &[Expr]) -> Result<(finance::OptionKind, f64, f64, f64, f64, f64), ErrorCode> {
    let kind = option_kind(ev, arg(a, 0)?)?;
    Ok((kind, ev.number(arg(a, 1)?)?, ev.number(arg(a, 2)?)?, ev.number(arg(a, 3)?)?, ev.number(arg(a, 4)?)?, ev.number(arg(a, 5)?)?))
}

// ---- differential equations ----------------------------------------------------------------

fn system_arg(ev: &mut Evaluator, e: &Expr) -> Result<EquationSystem, ErrorCode> {
    let v = ev.eval(e);
    let text = match &v {
        Value::Array(arr) => arr.data.iter().filter(|x| !x.is_empty()).map(|x| x.text_value()).collect::<Vec<_>>().join("\n"),
        Value::Error(e) => return Err(*e),
        v => v.text_value(),
    };
    EquationSystem::parse(&text).map_err(val_err)
}

fn ode_solve(ev: &mut Evaluator, a: &[Expr], final_only: bool) -> R {
    let sys = system_arg(ev, arg(a, 0)?)?;
    let params = params_opt(ev, a, 5)?;
    let compiled = sys.compile(&params).map_err(val_err)?;
    let init = ev.eval(arg(a, 1)?);
    let y0 = values_for(&init, &compiled.states, "initial values")?;
    let t1 = ev.number(arg(a, 2)?)?;
    let t0 = ev.number_or(a, 6, 0.0)?;
    let mut opt = ode::Options::default();
    let method = ev.text_or(a, 4, "RK4")?;
    opt.method = ode::Method::parse(&method).ok_or_else(|| val_err(format!("unknown method '{method}' (EULER, HEUN, RK4, RK45, IMPLICIT)")))?;
    let span = (t1 - t0).abs();
    opt.dt = ev.number_or(a, 3, if span > 0.0 { span / 1000.0 } else { 0.01 })?;
    opt.max_rows = if final_only { usize::MAX } else { 200_000 };
    if !(opt.dt > 0.0) {
        return Err(val_err("dt must be positive"));
    }
    let mut scratch = compiled.scratch();
    let sol = ode::solve(|t, y, dy| compiled.eval(t, y, dy, &mut scratch), t0, &y0, t1, &opt).map_err(num_err)?;
    let aux = compiled.aux_names();
    let mut header = vec![Value::text(compiled.independent.clone())];
    header.extend(compiled.states.iter().map(|s| Value::text(s.clone())));
    header.extend(aux.iter().map(|s| Value::text(s.clone())));
    let mut s2 = compiled.scratch();
    let mut row_of = |t: f64, y: &[f64]| -> Vec<Value> {
        let mut row = vec![Value::num(t)];
        row.extend(y.iter().map(|v| Value::num(*v)));
        if !aux.is_empty() {
            row.extend(compiled.aux_values(t, y, &mut s2).into_iter().map(|(_, v)| Value::num(v)));
        }
        row
    };
    let mut rows = vec![header];
    if final_only {
        let (t, y) = sol.last().ok_or_else(|| num_err("no solution points"))?;
        rows.push(row_of(t, y));
    } else {
        for (t, y) in sol.t.iter().zip(&sol.y) {
            rows.push(row_of(*t, y));
        }
    }
    Ok(Value::array(Array::from_rows(rows)))
}

fn ode_equilibrium(ev: &mut Evaluator, a: &[Expr]) -> R {
    let sys = system_arg(ev, arg(a, 0)?)?;
    let params = params_opt(ev, a, 2)?;
    let compiled = sys.compile(&params).map_err(val_err)?;
    let g = ev.eval(arg(a, 1)?);
    let guess = values_for(&g, &compiled.states, "guess")?;
    let mut scratch = compiled.scratch();
    let (point, eig, kind) = ode::equilibrium(|t, y, dy| compiled.eval(t, y, dy, &mut scratch), &guess).map_err(num_err)?;
    let mut rows: Vec<Vec<Value>> = Vec::new();
    for (n, v) in compiled.states.iter().zip(&point) {
        rows.push(vec![Value::text(n.clone()), Value::num(*v), Value::Empty]);
    }
    rows.push(vec![Value::text("type"), Value::text(kind), Value::Empty]);
    for (i, (re, im)) in eig.iter().enumerate() {
        rows.push(vec![Value::text(format!("λ{}", i + 1)), Value::num(*re), Value::num(*im)]);
    }
    Ok(Value::array(Array::from_rows(rows)))
}

fn grid_value(g: &pde::Grid) -> Value {
    let mut header = vec![Value::text("t \\ x")];
    header.extend(g.x.iter().map(|x| Value::num(*x)));
    let mut rows = vec![header];
    for (t, u) in g.t.iter().zip(&g.u) {
        let mut row = vec![Value::num(*t)];
        row.extend(u.iter().map(|v| Value::num(*v)));
        rows.push(row);
    }
    Value::array(Array::from_rows(rows))
}

fn pde_heat(ev: &mut Evaluator, a: &[Expr]) -> R {
    let d = ev.number(arg(a, 0)?)?;
    let reaction = ev.text_or(a, 1, "0")?;
    let reaction = if reaction.trim().is_empty() { "0".to_string() } else { reaction };
    let initial = ev.text(arg(a, 2)?)?;
    let x0 = ev.number(arg(a, 3)?)?;
    let x1 = ev.number(arg(a, 4)?)?;
    let nx = ev.int_arg(arg(a, 5)?)?;
    let t1 = ev.number(arg(a, 6)?)?;
    let dt = ev.number(arg(a, 7)?)?;
    let snaps = ev.int_or(a, 8, 10)?;
    let left = pde::Boundary::parse(&ev.text_or(a, 9, "N:0")?).map_err(val_err)?;
    let right = pde::Boundary::parse(&ev.text_or(a, 10, "N:0")?).map_err(val_err)?;
    let params = params_opt(ev, a, 11)?;
    if nx < 3 || nx > 16_000 || !(1..=10_000).contains(&snaps) {
        return Err(val_err("nx must be 3..16000 and snapshots 1..10000"));
    }
    let g = pde::reaction_diffusion(d, &reaction, &initial, &params, (x0, x1, nx as usize), (t1, dt, snaps as usize), left, right).map_err(num_err)?;
    Ok(grid_value(&g))
}

fn pde_wave(ev: &mut Evaluator, a: &[Expr]) -> R {
    let c = ev.number(arg(a, 0)?)?;
    let initial = ev.text(arg(a, 1)?)?;
    let x0 = ev.number(arg(a, 2)?)?;
    let x1 = ev.number(arg(a, 3)?)?;
    let nx = ev.int_arg(arg(a, 4)?)?;
    let t1 = ev.number(arg(a, 5)?)?;
    let dt = ev.number(arg(a, 6)?)?;
    let snaps = ev.int_or(a, 7, 10)?;
    let params = params_opt(ev, a, 8)?;
    if nx < 3 || nx > 16_000 || !(1..=10_000).contains(&snaps) {
        return Err(val_err("nx must be 3..16000 and snapshots 1..10000"));
    }
    let g = pde::wave(c, &initial, &params, (x0, x1, nx as usize), (t1, dt, snaps as usize)).map_err(num_err)?;
    Ok(grid_value(&g))
}

// ---- Monte Carlo --------------------------------------------------------------------------

fn dist_inputs(ev: &mut Evaluator, e: &Expr) -> Result<Vec<(String, Dist)>, ErrorCode> {
    let v = ev.eval(e);
    let mut out = Vec::new();
    for (k, d) in pairs_from(&v)? {
        if !valid_name(&k) {
            return Err(val_err(format!("invalid input name '{k}'")));
        }
        let dist = match &d {
            Value::Text(t) => Dist::parse(t).map_err(val_err)?,
            other => Dist::Const(cell_number(other)?),
        };
        out.push((k, dist));
    }
    if out.is_empty() {
        return Err(val_err("no random inputs (write x~N(0,1); y~U(0,1))"));
    }
    Ok(out)
}

fn mc_sim(ev: &mut Evaluator, a: &[Expr], name: &str) -> R {
    let expr = ev.text(arg(a, 0)?)?;
    let inputs = dist_inputs(ev, arg(a, 1)?)?;
    let n = count_arg(ev, a, 2, 10_000)?;
    let (bins, seed, params) =
        if name == "MC.HIST" { (ev.int_or(a, 3, 30)?, seed_arg(ev, a, 4)?, params_opt(ev, a, 5)?) } else { (0, seed_arg(ev, a, 3)?, params_opt(ev, a, 4)?) };
    if name == "MC.SAMPLES" && n > 1_000_000 {
        return Err(val_err("at most 1,000,000 samples can spill"));
    }
    let sim = montecarlo::simulate(&expr, &inputs, &params, n, seed).map_err(val_err)?;
    match name {
        "MC.SAMPLES" => Ok(col_value(&sim.samples)),
        "MC.HIST" => {
            let h = stats::histogram(&sim.samples, bins.clamp(1, 10_000) as usize);
            Ok(table(&["from", "to", "count"], h.iter().map(|(lo, hi, c)| vec![*lo, *hi, *c as f64]).collect()))
        }
        _ => {
            let s = &sim.summary;
            let mut rows: Vec<(String, f64)> = vec![
                ("n".into(), s.n as f64),
                ("mean".into(), s.mean),
                ("sd".into(), s.sd),
                ("std error".into(), s.se),
                ("ci95 low".into(), s.ci95.0),
                ("ci95 high".into(), s.ci95.1),
                ("min".into(), s.min),
                ("max".into(), s.max),
                ("skew".into(), s.skew),
                ("kurtosis".into(), s.kurtosis),
                ("P(>0)".into(), sim.p_positive),
            ];
            rows.extend(s.percentiles.iter().map(|(p, v)| (format!("p{}", p * 100.0), *v)));
            Ok(kv_owned(rows))
        }
    }
}

// ---- optimization ---------------------------------------------------------------------------

fn optimize_fn(ev: &mut Evaluator, a: &[Expr]) -> R {
    let expr = ev.text(arg(a, 0)?)?;
    let start = ev.eval(arg(a, 1)?);
    let params = params_opt(ev, a, 4)?;
    let start_pairs = params_from(&start)?;
    let vars: Vec<String> =
        if start_pairs.is_empty() { optimize::free_names(&expr, &params).map_err(val_err)? } else { start_pairs.iter().map(|(n, _)| n.clone()).collect() };
    if vars.is_empty() {
        return Err(val_err("no decision variables"));
    }
    let x0: Vec<f64> = vars.iter().map(|v| start_pairs.iter().find(|(n, _)| n == v).map_or(0.0, |(_, x)| *x)).collect();
    let mut constraints = Vec::new();
    let mut p = optimize::Problem::new(x0);
    if let Some(e) = present(a, 2) {
        let cv = ev.eval(e);
        let texts: Vec<String> = match &cv {
            Value::Array(arr) => arr.data.iter().filter(|x| !x.is_empty()).map(|x| x.text_value()).collect(),
            Value::Error(e) => return Err(*e),
            v => split_top_level(&v.text_value()).into_iter().map(str::to_string).collect(),
        };
        for t in texts.iter().map(|t| t.trim()).filter(|t| !t.is_empty()) {
            // simple bounds `lo <= x <= hi` and `x >= lo` on a single variable become box bounds
            if let Some((lo, var, hi)) = double_bound(t, &vars) {
                let i = vars.iter().position(|v| *v == var).unwrap_or(0);
                p.bounds[i] = (lo.max(p.bounds[i].0), hi.min(p.bounds[i].1));
                continue;
            }
            constraints.push(optimize::Constraint::parse(t, &vars, &params).map_err(val_err)?);
        }
    }
    let method = ev.text_or(a, 3, "")?;
    let alg = if method.trim().is_empty() {
        if p.bounds.iter().all(|(l, h)| l.is_finite() && h.is_finite()) && constraints.is_empty() && vars.len() > 3 {
            optimize::Algorithm::DifferentialEvolution
        } else {
            optimize::Algorithm::NelderMead
        }
    } else {
        optimize::Algorithm::parse(&method).ok_or_else(|| val_err(format!("unknown method '{method}' (NM, BFGS, GD, DE, GA)")))?
    };
    let goal = ev.text_or(a, 5, "min")?.to_ascii_lowercase();
    p.maximize = matches!(goal.as_str(), "max" | "maximize" | "최대");
    let mut f = Function::new(&expr, &vars, &params).map_err(val_err)?;
    let (res, viol) = optimize::optimize_constrained(|x| f.call(x), &mut constraints, &p, alg).map_err(num_err)?;
    let mut rows: Vec<Vec<Value>> = vars.iter().zip(&res.x).map(|(n, x)| vec![Value::text(n.clone()), Value::num(*x)]).collect();
    rows.push(vec![Value::text("objective"), Value::num(res.value)]);
    rows.push(vec![Value::text("evaluations"), Value::int(res.evaluations as i64)]);
    rows.push(vec![Value::text("converged"), Value::Bool(res.converged)]);
    if !constraints.is_empty() {
        rows.push(vec![Value::text("max violation"), Value::num(viol)]);
    }
    rows.push(vec![Value::text("method"), Value::text(alg.name())]);
    Ok(Value::array(Array::from_rows(rows)))
}

/// Recognizes `lo <= x <= hi`, `x >= lo`, `x <= hi`, `lo <= x` for a decision variable.
fn double_bound(t: &str, vars: &[String]) -> Option<(f64, String, f64)> {
    let num = |s: &str| -> Option<f64> { parse_assignments(&format!("v={s}")).ok().and_then(|v| v.first().map(|p| p.1)).filter(|x| !x.is_nan()) };
    let is_var = |s: &str| vars.iter().any(|v| v == s.trim());
    let parts: Vec<&str> = t.split("<=").collect();
    if parts.len() == 3 && is_var(parts[1]) {
        return Some((num(parts[0])?, parts[1].trim().to_string(), num(parts[2])?));
    }
    if parts.len() == 2 {
        if is_var(parts[0]) {
            return Some((f64::NEG_INFINITY, parts[0].trim().to_string(), num(parts[1])?));
        }
        if is_var(parts[1]) {
            return Some((num(parts[0])?, parts[1].trim().to_string(), f64::INFINITY));
        }
    }
    let parts: Vec<&str> = t.split(">=").collect();
    if parts.len() == 3 && is_var(parts[1]) {
        return Some((num(parts[2])?, parts[1].trim().to_string(), num(parts[0])?));
    }
    if parts.len() == 2 {
        if is_var(parts[0]) {
            return Some((num(parts[1])?, parts[0].trim().to_string(), f64::INFINITY));
        }
        if is_var(parts[1]) {
            return Some((f64::NEG_INFINITY, parts[1].trim().to_string(), num(parts[0])?));
        }
    }
    None
}

fn root_fn(ev: &mut Evaluator, a: &[Expr]) -> R {
    let expr = ev.text(arg(a, 0)?)?;
    let guess = ev.eval(arg(a, 1)?);
    let params = params_opt(ev, a, 3)?;
    let var = match present(a, 2) {
        Some(e) => name_arg(ev, e)?,
        None => {
            let free = optimize::free_names(&expr, &params).map_err(val_err)?;
            match free.as_slice() {
                [one] => one.clone(),
                [] => "x".to_string(),
                _ => return Err(val_err(format!("several unknowns ({}): give the variable name", free.join(", ")))),
            }
        }
    };
    // `f(x) = g(x)` means f - g = 0
    let src = match expr.split_once('=') {
        Some((l, r)) if !l.ends_with(['<', '>', '!']) && !r.starts_with('=') => format!("({l}) - ({r})"),
        _ => expr.clone(),
    };
    let mut f = Function::new(&src, std::slice::from_ref(&var), &params).map_err(val_err)?;
    let x = match &guess {
        Value::Array(arr) if arr.data.len() == 2 => {
            let (lo, hi) = (cell_number(&arr.data[0])?, cell_number(&arr.data[1])?);
            calculus::brent(|x| f.call(&[x]), lo, hi, 1e-14).map_err(num_err)?
        }
        g => calculus::find_root(|x| f.call(&[x]), to_number(g)?).map_err(num_err)?,
    };
    finite(x)
}

fn solve_system(ev: &mut Evaluator, a: &[Expr]) -> R {
    let ev_eq = ev.eval(arg(a, 0)?);
    let lines: Vec<String> = match &ev_eq {
        Value::Array(arr) => arr.data.iter().filter(|x| !x.is_empty()).map(|x| x.text_value()).collect(),
        Value::Error(e) => return Err(*e),
        v => split_top_level(&v.text_value()).into_iter().map(str::to_string).filter(|s| !s.trim().is_empty()).collect(),
    };
    let guess = ev.eval(arg(a, 1)?);
    let params = params_opt(ev, a, 2)?;
    let pairs = params_from(&guess)?;
    let vars: Vec<String> = pairs.iter().map(|(n, _)| n.clone()).collect();
    if vars.len() != lines.len() {
        return Err(val_err(format!("{} equation(s) for {} unknown(s)", lines.len(), vars.len())));
    }
    let mut fs: Vec<Function> = lines
        .iter()
        .map(|l| {
            let src = match l.split_once('=') {
                Some((x, y)) => format!("({x}) - ({y})"),
                None => l.clone(),
            };
            Function::new(&src, &vars, &params).map_err(val_err)
        })
        .collect::<Result<_, _>>()?;
    let x0: Vec<f64> = pairs.iter().map(|(_, x)| *x).collect();
    let x = calculus::newton_system(
        |x, out| {
            for (o, f) in out.iter_mut().zip(fs.iter_mut()) {
                *o = f.call(x);
            }
        },
        &x0,
    )
    .map_err(num_err)?;
    Ok(kv_owned(vars.into_iter().zip(x).collect()))
}

fn lp_solve(ev: &mut Evaluator, a: &[Expr]) -> R {
    let c = vector(ev, arg(a, 0)?)?;
    let m = matrix(ev, arg(a, 1)?)?;
    let rels_v = ev.array(arg(a, 2)?)?;
    let b = vector(ev, arg(a, 3)?)?;
    let goal = ev.text_or(a, 4, "max")?.to_ascii_lowercase();
    let maximize = !matches!(goal.as_str(), "min" | "minimize" | "최소");
    let rows = if m.cols == c.len() {
        m.to_rows()
    } else if m.rows == c.len() {
        m.transpose().to_rows()
    } else {
        return Err(val_err("A must have one column per objective coefficient"));
    };
    let rels: Vec<lp::Rel> = rels_v
        .data
        .iter()
        .map(|r| lp::Rel::parse(&r.text_value()).ok_or_else(|| val_err(format!("relation '{}' must be <=, >= or =", r.text_value()))))
        .collect::<Result<_, _>>()?;
    if rels.len() != rows.len() || b.len() != rows.len() {
        return Err(val_err("A, relations and b need one entry per constraint"));
    }
    match lp::simplex(&c, &rows, &rels, &b, maximize).map_err(num_err)? {
        lp::LpOutcome::Optimal { x, value, duals } => {
            let mut out: Vec<Vec<Value>> = vec![vec![Value::text("variable"), Value::text("value")]];
            out.extend(x.iter().enumerate().map(|(i, v)| vec![Value::text(format!("x{}", i + 1)), Value::num(*v)]));
            out.push(vec![Value::text("objective"), Value::num(value)]);
            out.extend(duals.iter().enumerate().map(|(i, v)| vec![Value::text(format!("shadow price {}", i + 1)), Value::num(*v)]));
            Ok(Value::array(Array::from_rows(out)))
        }
        lp::LpOutcome::Infeasible => Err(num_err("the constraints cannot all be satisfied (infeasible)")),
        lp::LpOutcome::Unbounded => Err(num_err("the objective is unbounded")),
    }
}

// ---- sensitivity ----------------------------------------------------------------------------

fn sensitivity_fn(ev: &mut Evaluator, a: &[Expr]) -> R {
    let expr = ev.text(arg(a, 0)?)?;
    let base_v = ev.eval(arg(a, 1)?);
    let base = params_from(&base_v)?;
    let pct = ev.number_or(a, 2, 0.1)?;
    let names: Vec<String> = base.iter().map(|(n, _)| n.clone()).collect();
    let x0: Vec<f64> = base.iter().map(|(_, v)| *v).collect();
    let mut f = Function::new(&expr, &names, &[]).map_err(val_err)?;
    let (y0, bars) = sensitivity::tornado(|x| f.call(x), &names, &x0, pct).map_err(num_err)?;
    let mut rows: Vec<Vec<Value>> =
        vec![["parameter", "base", "low", "high", "output low", "output high", "swing", "elasticity"].iter().map(|h| Value::text(*h)).collect()];
    for b in bars {
        rows.push(vec![
            Value::text(b.name),
            Value::num(b.base_param),
            Value::num(b.low_param),
            Value::num(b.high_param),
            Value::num(b.low_output),
            Value::num(b.high_output),
            Value::num(b.swing),
            Value::num(b.elasticity),
        ]);
    }
    rows.push(vec![Value::text("base output"), Value::num(y0)]);
    Ok(Value::array(Array::from_rows(rows)))
}

fn sens_grid(ev: &mut Evaluator, a: &[Expr]) -> R {
    let expr = ev.text(arg(a, 0)?)?;
    let base_v = ev.eval(arg(a, 1)?);
    let base = params_from(&base_v)?;
    let names: Vec<String> = base.iter().map(|(n, _)| n.clone()).collect();
    let x0: Vec<f64> = base.iter().map(|(_, v)| *v).collect();
    let mut spec = |off: usize| -> Result<(usize, (f64, f64, usize)), ErrorCode> {
        let n = name_arg(ev, arg(a, off)?)?;
        let i = names.iter().position(|x| *x == n).ok_or_else(|| val_err(format!("'{n}' is not in the base values")))?;
        let lo = ev.number(arg(a, off + 1)?)?;
        let hi = ev.number(arg(a, off + 2)?)?;
        let k = ev.int_arg(arg(a, off + 3)?)?;
        Ok((i, (lo, hi, k.clamp(2, 2000) as usize)))
    };
    let (i1, r1) = spec(2)?;
    let (i2, r2) = spec(6)?;
    let mut f = Function::new(&expr, &names, &[]).map_err(val_err)?;
    let (g1, g2, z) = sensitivity::surface(|x| f.call(x), &x0, i1, r1, i2, r2).map_err(num_err)?;
    let mut header = vec![Value::text(format!("{} \\ {}", names[i1], names[i2]))];
    header.extend(g2.iter().map(|v| Value::num(*v)));
    let mut rows = vec![header];
    for (a1, zr) in g1.iter().zip(z) {
        let mut row = vec![Value::num(*a1)];
        row.extend(zr.into_iter().map(Value::num));
        rows.push(row);
    }
    Ok(Value::array(Array::from_rows(rows)))
}

fn sobol_fn(ev: &mut Evaluator, a: &[Expr]) -> R {
    let expr = ev.text(arg(a, 0)?)?;
    let ranges = ranges_arg(ev, arg(a, 1)?)?;
    let n = count_arg(ev, a, 2, 4096)?;
    let seed = seed_arg(ev, a, 3)?;
    let names: Vec<String> = ranges.iter().map(|r| r.0.clone()).collect();
    let bounds: Vec<(f64, f64)> = ranges.iter().map(|r| (r.1, r.2)).collect();
    let mut f = Function::new(&expr, &names, &[]).map_err(val_err)?;
    let (idx, var) = sensitivity::sobol(|x| f.call(x), &names, &bounds, n, seed).map_err(num_err)?;
    let mut rows: Vec<Vec<Value>> = vec![vec![Value::text("parameter"), Value::text("first order"), Value::text("total")]];
    rows.extend(idx.into_iter().map(|s| vec![Value::text(s.name), Value::num(s.first), Value::num(s.total)]));
    rows.push(vec![Value::text("output variance"), Value::num(var), Value::Empty]);
    Ok(Value::array(Array::from_rows(rows)))
}

// ---- statistics ----------------------------------------------------------------------------

fn regress(ev: &mut Evaluator, a: &[Expr]) -> R {
    let y = vector(ev, arg(a, 0)?)?;
    let x = matrix(ev, arg(a, 1)?)?;
    let intercept = ev.bool_or(a, 2, true)?;
    let x = if x.rows == y.len() {
        x
    } else if x.cols == y.len() {
        x.transpose()
    } else {
        return Err(val_err("X must have one row per observation"));
    };
    let names: Vec<String> = match present(a, 3) {
        Some(e) => ev.array(e)?.data.iter().map(|v| v.text_value()).collect(),
        None => (1..=x.cols).map(|i| format!("x{i}")).collect(),
    };
    if names.len() != x.cols {
        return Err(val_err("one name per X column"));
    }
    let cols: Vec<Vec<f64>> = (0..x.cols).map(|c| x.col(c)).collect();
    let r = stats::ols(&y, &cols, &names, intercept).map_err(num_err)?;
    let mut rows: Vec<Vec<Value>> = vec![["term", "coefficient", "std error", "t", "p-value"].iter().map(|h| Value::text(*h)).collect()];
    for i in 0..r.coef.len() {
        rows.push(vec![Value::text(r.names[i].clone()), Value::num(r.coef[i]), Value::num(r.se[i]), Value::num(r.t[i]), Value::num(r.p[i])]);
    }
    let blank = || Value::Empty;
    for (k, v) in
        [("R²", r.r2), ("adjusted R²", r.adj_r2), ("residual sd", r.sigma), ("F", r.f_stat), ("F p-value", r.f_p), ("n", r.n as f64), ("df", r.df as f64)]
    {
        rows.push(vec![Value::text(k), Value::num(v), blank(), blank(), blank()]);
    }
    Ok(Value::array(Array::from_rows(rows)))
}

fn curvefit(ev: &mut Evaluator, a: &[Expr]) -> R {
    let model = ev.text(arg(a, 0)?)?;
    let xs = vector(ev, arg(a, 1)?)?;
    let ys = vector(ev, arg(a, 2)?)?;
    let start_v = ev.eval(arg(a, 3)?);
    let start = params_from(&start_v)?;
    let var = match present(a, 4) {
        Some(e) => name_arg(ev, e)?,
        None => "x".to_string(),
    };
    if xs.len() != ys.len() {
        return Err(val_err("x and y must have the same length"));
    }
    let mut vars = vec![var];
    vars.extend(start.iter().map(|(n, _)| n.clone()));
    let mut f = Function::new(&model, &vars, &[]).map_err(val_err)?;
    let p0: Vec<f64> = start.iter().map(|(_, v)| *v).collect();
    let mut buf = vec![0.0; vars.len()];
    let fit = stats::curve_fit(
        |x, p| {
            buf[0] = x;
            buf[1..].copy_from_slice(p);
            f.call(&buf)
        },
        &xs,
        &ys,
        &p0,
    )
    .map_err(num_err)?;
    let mut rows: Vec<Vec<Value>> = vec![vec![Value::text("parameter"), Value::text("estimate"), Value::text("std error")]];
    for (i, (n, _)) in start.iter().enumerate() {
        rows.push(vec![Value::text(n.clone()), Value::num(fit.params[i]), Value::num(fit.se[i])]);
    }
    rows.push(vec![Value::text("R²"), Value::num(fit.r2), Value::Empty]);
    rows.push(vec![Value::text("SSE"), Value::num(fit.sse), Value::Empty]);
    rows.push(vec![Value::text("converged"), Value::Bool(fit.converged), Value::Empty]);
    Ok(Value::array(Array::from_rows(rows)))
}

// ---- structures ----------------------------------------------------------------------------

fn truss(ev: &mut Evaluator, a: &[Expr]) -> R {
    let nodes_a = ev.array(arg(a, 0)?)?;
    let mem_a = ev.array(arg(a, 1)?)?;
    let numeric_row = |arr: &Array, r: usize| arr.row(r).iter().all(|v| v.is_numeric() || v.is_empty() || matches!(v, Value::Bool(_)));
    let flag = |v: &Value| -> Result<bool, ErrorCode> {
        match v {
            Value::Empty => Ok(false),
            v => v.truthy(),
        }
    };
    let num0 = |v: &Value| -> Result<f64, ErrorCode> {
        if v.is_empty() {
            Ok(0.0)
        } else {
            cell_number(v)
        }
    };
    if nodes_a.cols < 4 || mem_a.cols < 4 {
        return Err(val_err("nodes: x | y | fix_x | fix_y | [load_x] | [load_y]; members: node_a | node_b | E | area"));
    }
    let mut nodes = Vec::new();
    for r in (0..nodes_a.rows).filter(|r| numeric_row(&nodes_a, *r)) {
        let g = |c: usize| nodes_a.data.get(r * nodes_a.cols + c).cloned().unwrap_or(Value::Empty);
        nodes.push(fem::Node {
            x: num0(&g(0))?,
            y: num0(&g(1))?,
            fix_x: flag(&g(2))?,
            fix_y: flag(&g(3))?,
            load_x: if nodes_a.cols > 4 { num0(&g(4))? } else { 0.0 },
            load_y: if nodes_a.cols > 5 { num0(&g(5))? } else { 0.0 },
        });
    }
    let mut members = Vec::new();
    for r in (0..mem_a.rows).filter(|r| numeric_row(&mem_a, *r)) {
        let row = mem_a.row(r);
        let ia = num0(&row[0])? as usize;
        let ib = num0(&row[1])? as usize;
        if ia < 1 || ib < 1 || ia > nodes.len() || ib > nodes.len() {
            return Err(val_err(format!("member {} refers to a missing node (nodes are numbered from 1)", members.len() + 1)));
        }
        members.push(fem::Member { a: ia - 1, b: ib - 1, e: num0(&row[2])?, area: num0(&row[3])? });
    }
    let res = fem::solve_truss(&nodes, &members).map_err(num_err)?;
    let mut rows: Vec<Vec<Value>> = vec![["member", "force", "stress", "", ""].iter().map(|h| Value::text(*h)).collect()];
    for (i, (f, s)) in res.forces.iter().zip(&res.stresses).enumerate() {
        rows.push(vec![Value::int(i as i64 + 1), Value::num(*f), Value::num(*s), Value::Empty, Value::Empty]);
    }
    rows.push(["node", "ux", "uy", "rx", "ry"].iter().map(|h| Value::text(*h)).collect());
    for (i, ((ux, uy), (rx, ry))) in res.displacements.iter().zip(&res.reactions).enumerate() {
        rows.push(vec![Value::int(i as i64 + 1), Value::num(*ux), Value::num(*uy), Value::num(*rx), Value::num(*ry)]);
    }
    Ok(Value::array(Array::from_rows(rows)))
}
