//! Economics official package (`package = "econ"`): registers 11 econometric spreadsheet functions
//! into `aegis-core`'s [`FunctionRegistry`].

#![allow(clippy::neg_cmp_op_on_partial_ord, clippy::too_many_arguments, clippy::manual_range_contains)]

pub mod engine;

use aegis_core::formula::eval::{to_number, Evaluator, R};
use aegis_core::formula::parser::Expr;
use aegis_core::formula::registry::{register_default_provider, set_message, FunctionInfo, FunctionProvider, FunctionRegistry};
use aegis_core::value::{Array, ErrorCode, Value};
use std::borrow::Cow;
use std::fmt::Display;
use std::sync::{Arc, OnceLock};

fn fail(code: ErrorCode, msg: impl Display) -> ErrorCode {
    set_message(msg);
    code
}

fn num_err(msg: impl Display) -> ErrorCode {
    fail(ErrorCode::Num, msg)
}

fn val_err(msg: impl Display) -> ErrorCode {
    fail(ErrorCode::Value, msg)
}

fn arg(a: &[Expr], i: usize) -> Result<&Expr, ErrorCode> {
    match a.get(i) {
        Some(e) if !matches!(e, Expr::Missing) => Ok(e),
        _ => Err(val_err(format!("missing required argument {}", i + 1))),
    }
}

fn present(a: &[Expr], i: usize) -> Option<&Expr> {
    a.get(i).filter(|e| !matches!(e, Expr::Missing))
}

// Keep positions (including missing periods) and exact numbers for lag/diff.
fn series(ev: &mut Evaluator, e: &Expr) -> Result<Vec<Value>, ErrorCode> {
    ev.array(e)?
        .data
        .iter()
        .map(|v| {
            let n = aegis_core::formula::ops::coerce_numeric_text(v);
            if n.is_empty() || n.is_numeric() {
                Ok(n)
            } else {
                to_number(v).map(Value::num)
            }
        })
        .collect()
}

fn num_vec(ev: &mut Evaluator, e: &Expr) -> Result<Vec<f64>, ErrorCode> {
    let arr = ev.array(e)?;
    let mut out = Vec::with_capacity(arr.data.len());
    for v in &arr.data {
        if v.is_empty() {
            return Err(val_err("missing observation in numeric range"));
        }
        let x = to_number(v)?;
        if !x.is_finite() {
            return Err(num_err("non-finite numeric input"));
        }
        out.push(x);
    }
    if out.is_empty() {
        return Err(val_err("expected a non-empty numeric range"));
    }
    Ok(out)
}

fn text_vec(ev: &mut Evaluator, e: &Expr) -> Result<Vec<String>, ErrorCode> {
    let arr = ev.array(e)?;
    let mut out = Vec::with_capacity(arr.data.len());
    for v in &arr.data {
        if let Value::Error(err) = v {
            return Err(*err);
        }
        out.push(v.display());
    }
    Ok(out)
}

fn x_columns(ev: &mut Evaluator, e: &Expr, n: usize) -> Result<Vec<Vec<f64>>, ErrorCode> {
    let arr = ev.array(e)?;
    let (rows, cols) = (arr.rows, arr.cols);
    let mut mat = Vec::with_capacity(rows);
    for r in 0..rows {
        let mut row = Vec::with_capacity(cols);
        for c in 0..cols {
            if arr.at(r, c).is_empty() {
                return Err(val_err("missing observation in X"));
            }
            let x = to_number(arr.at(r, c))?;
            if !x.is_finite() {
                return Err(num_err("non-finite value in X"));
            }
            row.push(x);
        }
        mat.push(row);
    }
    if rows == n {
        Ok((0..cols).map(|c| (0..rows).map(|r| mat[r][c]).collect()).collect())
    } else if cols == n {
        Ok(mat)
    } else {
        Err(val_err(format!("X dimensions ({rows}x{cols}) do not match y length ({n})")))
    }
}

fn names_arg(ev: &mut Evaluator, a: &[Expr], idx: usize, k: usize) -> Result<Vec<String>, ErrorCode> {
    match present(a, idx) {
        Some(e) => {
            let arr = ev.array(e)?;
            let out: Vec<String> = arr.data.iter().map(Value::text_value).collect();
            if out.len() != k {
                return Err(val_err(format!("expected {k} regressor names, got {}", out.len())));
            }
            Ok(out)
        }
        None => Ok((1..=k).map(|i| format!("x{i}")).collect()),
    }
}

fn robust_table(r: &engine::RobustOls) -> Value {
    let mut rows: Vec<Vec<Value>> =
        vec![["term", "coefficient", "std error", "t", "p-value", "95% CI lo", "95% CI hi"].iter().map(|h| Value::text(*h)).collect()];
    for i in 0..r.coef.len() {
        rows.push(vec![
            Value::text(r.names[i].clone()),
            Value::num(r.coef[i]),
            Value::num(r.se[i]),
            Value::num(r.t[i]),
            Value::num(r.p[i]),
            Value::num(r.ci_lo[i]),
            Value::num(r.ci_hi[i]),
        ]);
    }
    let pad = |k: &str, v: Value| vec![Value::text(k), v, Value::Empty, Value::Empty, Value::Empty, Value::Empty, Value::Empty];
    rows.push(pad("SE type", Value::text(r.se_label.clone())));
    rows.push(pad("R²", Value::num(r.r2)));
    rows.push(pad("adjusted R²", Value::num(r.adj_r2)));
    rows.push(pad("n", Value::int(r.n as i64)));
    rows.push(pad("df", Value::int(r.df as i64)));
    if let Some(g) = r.groups {
        rows.push(pad("clusters", Value::int(g as i64)));
    }
    Value::array(Array::from_rows(rows))
}

fn call_econ(ev: &mut Evaluator, name: &str, a: &[Expr]) -> Option<Value> {
    let r: R = match name {
        "ECON.LAG" => (|| {
            let y = series(ev, arg(a, 0)?)?;
            let k = ev.int_or(a, 1, 1)? as isize;
            let fill = match present(a, 2) {
                Some(e) => ev.scalar(e),
                None => Value::Empty,
            };
            let rows: Vec<Vec<Value>> = engine::lag(&y, k).into_iter().map(|v| vec![v.unwrap_or_else(|| fill.clone())]).collect();
            Ok(Value::array(Array::from_rows(rows)))
        })(),
        "ECON.DIFF" => (|| {
            let y = series(ev, arg(a, 0)?)?;
            let d = ev.int_or(a, 1, 1)?;
            let s = ev.int_or(a, 2, 1)?;
            if d < 0 || s < 1 || d > 10 {
                return Err(val_err("diff order d must be 0..=10 and seasonal period s >= 1"));
            }
            let out = engine::diff_by(&y, d as usize, s as usize, |x, prev| {
                if x.is_empty() || prev.is_empty() {
                    Value::Empty
                } else {
                    aegis_core::formula::ops::add_sub(x, prev, true)
                }
            })
            .map_err(num_err)?;
            let rows: Vec<Vec<Value>> = out.into_iter().map(|v| vec![v]).collect();
            Ok(Value::array(Array::from_rows(rows)))
        })(),
        "ECON.HPFILTER" => (|| {
            let y = num_vec(ev, arg(a, 0)?)?;
            let lam = ev.number_or(a, 1, 1600.0)?;
            let (trend, cycle) = engine::hp_filter(&y, lam).map_err(num_err)?;
            let mut rows = vec![vec![Value::text("t"), Value::text("original"), Value::text("trend"), Value::text("cycle")]];
            for i in 0..y.len() {
                rows.push(vec![Value::int(i as i64 + 1), Value::num(y[i]), Value::num(trend[i]), Value::num(cycle[i])]);
            }
            Ok(Value::array(Array::from_rows(rows)))
        })(),
        "ECON.ACF" => (|| {
            let y = num_vec(ev, arg(a, 0)?)?;
            let max_lag = ev.int_or(a, 1, (y.len() / 3).clamp(1, 20) as i64)?;
            if max_lag < 1 {
                return Err(val_err("max_lag must be >= 1"));
            }
            let r = engine::acf(&y, max_lag as usize).map_err(num_err)?;
            let bound = 1.959_963_984_540_054 / (y.len() as f64).sqrt();
            let mut rows = vec![vec![Value::text("lag"), Value::text("acf"), Value::text("ci95_bound")]];
            for (k, &val) in r.iter().enumerate() {
                rows.push(vec![Value::int(k as i64), Value::num(val), Value::num(bound)]);
            }
            Ok(Value::array(Array::from_rows(rows)))
        })(),
        "ECON.PACF" => (|| {
            let y = num_vec(ev, arg(a, 0)?)?;
            let max_lag = ev.int_or(a, 1, (y.len() / 3).clamp(1, 20) as i64)?;
            if max_lag < 1 {
                return Err(val_err("max_lag must be >= 1"));
            }
            let r = engine::pacf(&y, max_lag as usize).map_err(num_err)?;
            let bound = 1.959_963_984_540_054 / (y.len() as f64).sqrt();
            let mut rows = vec![vec![Value::text("lag"), Value::text("pacf"), Value::text("ci95_bound")]];
            for (i, &val) in r.iter().enumerate() {
                rows.push(vec![Value::int(i as i64 + 1), Value::num(val), Value::num(bound)]);
            }
            Ok(Value::array(Array::from_rows(rows)))
        })(),
        "ECON.ADF" => (|| {
            let y = num_vec(ev, arg(a, 0)?)?;
            let lags = match present(a, 1) {
                Some(e) => {
                    let l = ev.int_arg(e)?;
                    if l < 0 {
                        None
                    } else {
                        Some(l as usize)
                    }
                }
                None => None,
            };
            let trend = engine::TrendSpec::parse(&ev.text_or(a, 2, "c")?).map_err(val_err)?;
            let res = engine::adf_test(&y, lags, trend).map_err(num_err)?;
            let rows = vec![
                vec![Value::text("metric"), Value::text("value")],
                vec![Value::text("ADF statistic"), Value::num(res.stat)],
                vec![Value::text("approx p-value"), Value::num(res.p_value)],
                vec![Value::text("lags"), Value::int(res.lags as i64)],
                vec![Value::text("n"), Value::int(res.n_obs as i64)],
                vec![Value::text("trend"), Value::text(res.trend.as_str())],
                vec![Value::text("critical 1%"), Value::num(res.crit_1)],
                vec![Value::text("critical 5%"), Value::num(res.crit_5)],
                vec![Value::text("critical 10%"), Value::num(res.crit_10)],
                vec![
                    Value::text("conclusion (5%)"),
                    Value::text(if res.stationary_5pct { "stationary (reject unit root)" } else { "unit root (fail to reject)" }),
                ],
            ];
            Ok(Value::array(Array::from_rows(rows)))
        })(),
        "ECON.KPSS" => (|| {
            let y = num_vec(ev, arg(a, 0)?)?;
            let trend = engine::TrendSpec::parse(&ev.text_or(a, 1, "c")?).map_err(val_err)?;
            let lags = match present(a, 2) {
                Some(e) => {
                    let l = ev.int_arg(e)?;
                    if l < 0 {
                        None
                    } else {
                        Some(l as usize)
                    }
                }
                None => None,
            };
            let res = engine::kpss_test(&y, trend, lags).map_err(num_err)?;
            let rows = vec![
                vec![Value::text("metric"), Value::text("value")],
                vec![Value::text("KPSS LM statistic"), Value::num(res.stat)],
                vec![Value::text("bandwidth"), Value::int(res.lags as i64)],
                vec![Value::text("n"), Value::int(res.n_obs as i64)],
                vec![Value::text("trend"), Value::text(res.trend.as_str())],
                vec![Value::text("critical 10%"), Value::num(res.crit_10)],
                vec![Value::text("critical 5%"), Value::num(res.crit_5)],
                vec![Value::text("critical 2.5%"), Value::num(res.crit_2_5)],
                vec![Value::text("critical 1%"), Value::num(res.crit_1)],
                vec![
                    Value::text("conclusion (5%)"),
                    Value::text(if res.stationary_5pct { "stationary (fail to reject H0)" } else { "non-stationary (reject H0)" }),
                ],
            ];
            Ok(Value::array(Array::from_rows(rows)))
        })(),
        "ECON.REGRESS_HC" => (|| {
            let y = num_vec(ev, arg(a, 0)?)?;
            let cols = x_columns(ev, arg(a, 1)?, y.len())?;
            let hc = engine::HcType::parse(&ev.text_or(a, 2, "HC1")?).map_err(val_err)?;
            let intercept = ev.bool_or(a, 3, true)?;
            let names = names_arg(ev, a, 4, cols.len())?;
            let res = engine::regress_hc(&y, &cols, &names, hc, intercept).map_err(num_err)?;
            Ok(robust_table(&res))
        })(),
        "ECON.REGRESS_CLUSTER" => (|| {
            let y = num_vec(ev, arg(a, 0)?)?;
            let cols = x_columns(ev, arg(a, 1)?, y.len())?;
            let clusters = text_vec(ev, arg(a, 2)?)?;
            let intercept = ev.bool_or(a, 3, true)?;
            let names = names_arg(ev, a, 4, cols.len())?;
            let res = engine::regress_cluster(&y, &cols, &clusters, &names, intercept).map_err(num_err)?;
            Ok(robust_table(&res))
        })(),
        "ECON.PANEL_FE" => (|| {
            let y = num_vec(ev, arg(a, 0)?)?;
            let cols = x_columns(ev, arg(a, 1)?, y.len())?;
            let entities = text_vec(ev, arg(a, 2)?)?;
            let times = match present(a, 3) {
                Some(e) => Some(text_vec(ev, e)?),
                None => None,
            };
            let cluster_se = ev.bool_or(a, 4, true)?;
            let names = names_arg(ev, a, 5, cols.len())?;
            let res = engine::panel_fe(&y, &cols, &entities, times.as_deref(), cluster_se, &names).map_err(num_err)?;
            let mut rows: Vec<Vec<Value>> = vec![["term", "coefficient", "std error", "t", "p-value"].iter().map(|h| Value::text(*h)).collect()];
            for i in 0..res.coef.len() {
                rows.push(vec![Value::text(res.names[i].clone()), Value::num(res.coef[i]), Value::num(res.se[i]), Value::num(res.t[i]), Value::num(res.p[i])]);
            }
            let pad = |k: &str, v: Value| vec![Value::text(k), v, Value::Empty, Value::Empty, Value::Empty];
            rows.push(pad("within R²", Value::num(res.within_r2)));
            rows.push(pad("overall R²", Value::num(res.overall_r2)));
            rows.push(pad("F", Value::num(res.f_stat)));
            rows.push(pad("F p-value", Value::num(res.f_p)));
            rows.push(pad("entities", Value::int(res.entities as i64)));
            if let Some(nt) = res.times {
                rows.push(pad("time periods", Value::int(nt as i64)));
            }
            rows.push(pad("n", Value::int(res.n as i64)));
            rows.push(pad("SE", Value::text(if res.clustered { "entity-clustered" } else { "classical within" })));
            Ok(Value::array(Array::from_rows(rows)))
        })(),
        "ECON.ARIMA" => (|| {
            let y = num_vec(ev, arg(a, 0)?)?;
            let p = ev.int_arg(arg(a, 1)?)?;
            let d = ev.int_arg(arg(a, 2)?)?;
            let q = ev.int_arg(arg(a, 3)?)?;
            let horizon = ev.int_or(a, 4, 5)?;
            let include_mean = ev.bool_or(a, 5, d == 0)?;
            if p < 0 || d < 0 || q < 0 || horizon < 0 {
                return Err(val_err("p, d, q and horizon must be non-negative integers"));
            }
            let fit = engine::arima_fit(&y, p as usize, d as usize, q as usize, horizon as usize, include_mean).map_err(num_err)?;
            let mut rows: Vec<Vec<Value>> = vec![vec![Value::text("term"), Value::text("estimate"), Value::text("std error"), Value::text("extra")]];
            if let (Some(m), Some(se)) = (fit.mean_coef, fit.mean_se) {
                rows.push(vec![Value::text("mean"), Value::num(m), Value::num(se), Value::Empty]);
            }
            for (i, (&c, &se)) in fit.ar.iter().zip(&fit.ar_se).enumerate() {
                rows.push(vec![Value::text(format!("ar{}", i + 1)), Value::num(c), Value::num(se), Value::Empty]);
            }
            for (i, (&c, &se)) in fit.ma.iter().zip(&fit.ma_se).enumerate() {
                rows.push(vec![Value::text(format!("ma{}", i + 1)), Value::num(c), Value::num(se), Value::Empty]);
            }
            rows.push(vec![Value::text("sigma²"), Value::num(fit.sigma2), Value::Empty, Value::Empty]);
            rows.push(vec![Value::text("logLik"), Value::num(fit.loglik), Value::Empty, Value::Empty]);
            rows.push(vec![Value::text("AIC"), Value::num(fit.aic), Value::Empty, Value::Empty]);
            rows.push(vec![Value::text("BIC"), Value::num(fit.bic), Value::Empty, Value::Empty]);
            if !fit.forecasts.is_empty() {
                rows.push(vec![Value::text("step"), Value::text("forecast"), Value::text("lower 95%"), Value::text("upper 95%")]);
                for (h, &(pt, lo, hi)) in fit.forecasts.iter().enumerate() {
                    rows.push(vec![Value::int(h as i64 + 1), Value::num(pt), Value::num(lo), Value::num(hi)]);
                }
            }
            Ok(Value::array(Array::from_rows(rows)))
        })(),
        _ => return None,
    };
    Some(r.unwrap_or_else(Value::Error))
}

pub struct EconProvider {
    infos: Vec<FunctionInfo>,
}

impl EconProvider {
    pub fn new() -> EconProvider {
        let info = |name: &'static str, params: &'static str, summary: &'static str, example: &'static str, returns: &'static str| FunctionInfo {
            name: Cow::Borrowed(name),
            package: Cow::Borrowed("econ"),
            category: Cow::Borrowed("econometrics"),
            params: Cow::Borrowed(params),
            summary: Cow::Borrowed(summary),
            example: Some(Cow::Borrowed(example)),
            returns: Some(Cow::Borrowed(returns)),
            pure: true,
        };
        EconProvider {
            infos: vec![
                info(
                    "ECON.ARIMA",
                    "series, p, d, q, [horizon], [include_mean]",
                    "ARIMA(p,d,q) estimation (CSS), SE, AIC/BIC and multi-step forecasts with 95% PI",
                    "=ECON.ARIMA({10;11;12;11.5;13;14;13.5;15;16;15.5;17;18;17.5;19;20}, 1, 1, 0, 3)",
                    "parameters, fit statistics and forecast table",
                ),
                info(
                    "ECON.ADF",
                    "series, [lags], [trend]",
                    "Augmented Dickey-Fuller unit root test (trend: \"n\", \"c\", \"ct\"; auto AIC lag)",
                    "=ECON.ADF({1;-0.4;0.8;-0.6;0.5;-0.3;0.7;-0.5;0.4;-0.2;0.6;-0.4;0.3;-0.1;0.5}, 0, \"c\")",
                    "ADF statistic, p-value, critical values and conclusion",
                ),
                info(
                    "ECON.KPSS",
                    "series, [trend], [lags]",
                    "KPSS stationarity test with Newey-West Bartlett long-run variance (trend: \"c\" or \"ct\")",
                    "=ECON.KPSS({1;-0.4;0.8;-0.6;0.5;-0.3;0.7;-0.5;0.4;-0.2;0.6;-0.4;0.3;-0.1;0.5}, \"c\")",
                    "KPSS LM statistic, critical values and conclusion",
                ),
                info(
                    "ECON.REGRESS_HC",
                    "y, X, [hc_type], [intercept], [names]",
                    "OLS regression with heteroskedasticity-consistent standard errors (HC0/HC1/HC2/HC3)",
                    "=ECON.REGRESS_HC({2.1;4.2;5.8;8.3;9.9;12.2}, {1;2;3;4;5;6}, \"HC3\")",
                    "coefficients, robust SE, t, p-value, 95% CI, R²",
                ),
                info(
                    "ECON.REGRESS_CLUSTER",
                    "y, X, clusters, [intercept], [names]",
                    "OLS regression with Liang-Zeger / Stata cluster-robust standard errors",
                    "=ECON.REGRESS_CLUSTER({2.1;4.2;5.8;8.3;9.9;12.2}, {1;2;3;4;5;6}, {\"A\";\"A\";\"B\";\"B\";\"C\";\"C\"})",
                    "coefficients, cluster SE, t, p-value, 95% CI, R²",
                ),
                info(
                    "ECON.PANEL_FE",
                    "y, X, entity_ids, [time_ids], [cluster_se], [names]",
                    "One-way or two-way fixed-effects (within) panel regression",
                    "=ECON.PANEL_FE({12;15;17;22;25;28;31;35;38}, {1;2;3;1;2;3;1;2;3}, {\"A\";\"A\";\"A\";\"B\";\"B\";\"B\";\"C\";\"C\";\"C\"})",
                    "within coefficients, SE, t, p-value, within/overall R², F",
                ),
                info(
                    "ECON.HPFILTER",
                    "series, [lambda]",
                    "Hodrick-Prescott trend-cycle decomposition (default lambda=1600)",
                    "=ECON.HPFILTER({100;102;101;105;108;107;111;114}, 1600)",
                    "table t | original | trend | cycle",
                ),
                info(
                    "ECON.LAG",
                    "series, [k], [fill]",
                    "Shifts a series backward by k periods (negative k for lead)",
                    "=ECON.LAG({10;20;30;40}, 1, 0)",
                    "lagged column",
                ),
                info(
                    "ECON.DIFF",
                    "series, [d], [seasonal_s]",
                    "Regular and seasonal differencing operator (1 - L^s)^d y_t",
                    "=ECON.DIFF({10;13;17;22;28}, 1, 1)",
                    "differenced column",
                ),
                info(
                    "ECON.ACF",
                    "series, [max_lag]",
                    "Sample autocorrelation function with 95% Bartlett bounds",
                    "=ECON.ACF({1;2;1.5;2.5;2;3;2.5;3.5;3;4}, 4)",
                    "lag | acf | ci95_bound table",
                ),
                info(
                    "ECON.PACF",
                    "series, [max_lag]",
                    "Sample partial autocorrelation function (Durbin-Levinson)",
                    "=ECON.PACF({1;2;1.5;2.5;2;3;2.5;3.5;3;4}, 4)",
                    "lag | pacf | ci95_bound table",
                ),
            ],
        }
    }

    pub fn shared() -> Arc<EconProvider> {
        static ECON: OnceLock<Arc<EconProvider>> = OnceLock::new();
        ECON.get_or_init(|| Arc::new(EconProvider::new())).clone()
    }
}

impl Default for EconProvider {
    fn default() -> EconProvider {
        EconProvider::new()
    }
}

impl FunctionProvider for EconProvider {
    fn package(&self) -> &str {
        "econ"
    }

    fn functions(&self) -> &[FunctionInfo] {
        &self.infos
    }

    fn call(&self, ev: &mut Evaluator, name: &str, args: &[Expr]) -> Option<Value> {
        call_econ(ev, name, args)
    }
}

pub fn provider() -> Arc<dyn FunctionProvider> {
    EconProvider::shared()
}

pub fn register_default() {
    register_default_provider(provider());
}

pub fn registry_with_econ() -> FunctionRegistry {
    FunctionRegistry::with_providers([provider()])
}

#[cfg(test)]
mod tests {
    use super::*;
    use aegis_core::formula::registry::{clear_message, last_message};
    use aegis_core::{CellCoord, Workbook};
    use std::panic::{catch_unwind, AssertUnwindSafe};

    #[test]
    fn missing_periods_never_shift_observations() {
        let mut wb = Workbook::with_registry(registry_with_econ());
        for (cell, value) in [("A1", "10"), ("A3", "30"), ("A4", "40")] {
            wb.set_a1("Sheet1", cell, value).unwrap();
        }
        let column = |formula| {
            let Value::Array(a) = wb.evaluate("Sheet1", formula).unwrap() else { panic!("{formula}") };
            a.data.iter().map(Value::display).collect::<Vec<_>>()
        };
        assert_eq!(column("=ECON.LAG(A1:A4,1,-1)"), ["-1", "10", "", "30"]);
        assert_eq!(column("=ECON.LAG(A1:A4,-1,-1)"), ["", "30", "40", "-1"]);
        assert_eq!(column("=ECON.DIFF(A1:A4)"), ["", "", "10"]);
        assert_eq!(column("=ECON.DIFF(A1:A4,1,2)"), ["20", ""]);
        assert_eq!(column("=ECON.DIFF({9007199254740992;9007199254740993})"), ["1"]);
        assert!(wb.evaluate("Sheet1", "=ECON.ACF(A1:A4,1)").unwrap().is_error());
        assert!(wb.evaluate("Sheet1", "=ECON.REGRESS_HC({1;2;3;4},A1:A4)").unwrap().is_error());
        assert_eq!(engine::lag(&[1, 2], isize::MIN), [None, None]);
    }

    #[test]
    fn every_econ_function_has_a_working_example() {
        let reg = registry_with_econ();
        for info in EconProvider::shared().functions() {
            let ex = info.example.as_deref().unwrap();
            clear_message();
            let v = Workbook::with_registry(reg.clone()).evaluate("Sheet1", ex).unwrap();
            let failed = match &v {
                Value::Array(a) => a.data.iter().any(Value::is_error),
                v => v.is_error(),
            };
            assert!(!failed, "{}: {ex} gave {} ({:?})", info.name, v.display(), last_message());
        }
    }

    #[test]
    fn every_econ_function_survives_any_argument_count() {
        let reg = registry_with_econ();
        let args = ["", "1", "1,2", "1,2,3", "A1:B2", "\"x\"", "{1;2;3;4},0", "-1,-1,-1,-1,-1"];
        let mut base = Workbook::with_registry(reg);
        base.set("Sheet1", CellCoord::new(0, 0), "1").unwrap();
        base.set("Sheet1", CellCoord::new(1, 1), "x").unwrap();
        let mut bad = Vec::new();
        for info in EconProvider::shared().functions() {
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
        assert!(bad.is_empty(), "{} ECON formulas panicked:\n{}", bad.len(), bad.join("\n"));
    }
}
