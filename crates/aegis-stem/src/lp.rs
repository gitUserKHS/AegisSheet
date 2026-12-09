//! Linear programming with the two-phase simplex method (Bland's rule, dense tableau):
//! maximize or minimize cᵀx subject to rows `a·x (<=|>=|=) b` and x >= 0.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rel {
    Le,
    Ge,
    Eq,
}

impl Rel {
    pub fn parse(s: &str) -> Option<Rel> {
        match s.trim() {
            "<=" | "<" | "≤" => Some(Rel::Le),
            ">=" | ">" | "≥" => Some(Rel::Ge),
            "=" | "==" => Some(Rel::Eq),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum LpOutcome {
    Optimal { x: Vec<f64>, value: f64, duals: Vec<f64> },
    Infeasible,
    Unbounded,
}

/// Solves the LP. `a` has one row per constraint. Variables are non-negative.
pub fn simplex(c: &[f64], a: &[Vec<f64>], rel: &[Rel], b: &[f64], maximize: bool) -> Result<LpOutcome, String> {
    let n = c.len();
    let m = a.len();
    if rel.len() != m || b.len() != m {
        return Err("constraint rows, relations and right-hand sides differ in count".into());
    }
    if a.iter().any(|r| r.len() != n) {
        return Err(format!("every constraint row needs {n} coefficients"));
    }
    if m > 2000 || n > 2000 {
        return Err("problem too large for the dense simplex (limit 2000 x 2000)".into());
    }
    // Normalize to b >= 0
    let mut rows: Vec<(Vec<f64>, Rel, f64, f64)> = Vec::with_capacity(m); // (coeffs, rel, rhs, sign flip)
    for i in 0..m {
        if b[i] < 0.0 {
            let r = match rel[i] {
                Rel::Le => Rel::Ge,
                Rel::Ge => Rel::Le,
                Rel::Eq => Rel::Eq,
            };
            rows.push((a[i].iter().map(|v| -v).collect(), r, -b[i], -1.0));
        } else {
            rows.push((a[i].clone(), rel[i], b[i], 1.0));
        }
    }
    let n_slack = rows.iter().filter(|r| r.1 != Rel::Eq).count();
    let n_art = rows.iter().filter(|r| r.1 != Rel::Le).count();
    let cols = n + n_slack + n_art + 1; // last column = rhs
    let mut t = vec![vec![0.0; cols]; m + 2]; // + phase-2 objective row + phase-1 objective row
    let mut basis = vec![0usize; m];
    let mut slack_col = vec![usize::MAX; m];
    let (mut s_idx, mut a_idx) = (n, n + n_slack);
    for (i, (coef, r, rhs, _)) in rows.iter().enumerate() {
        t[i][..n].copy_from_slice(coef);
        t[i][cols - 1] = *rhs;
        match r {
            Rel::Le => {
                t[i][s_idx] = 1.0;
                basis[i] = s_idx;
                slack_col[i] = s_idx;
                s_idx += 1;
            }
            Rel::Ge => {
                t[i][s_idx] = -1.0;
                slack_col[i] = s_idx;
                s_idx += 1;
                t[i][a_idx] = 1.0;
                basis[i] = a_idx;
                a_idx += 1;
            }
            Rel::Eq => {
                t[i][a_idx] = 1.0;
                basis[i] = a_idx;
                a_idx += 1;
            }
        }
    }
    let obj = m;
    let ph1 = m + 1;
    let sgn = if maximize { -1.0 } else { 1.0 }; // we minimize sgn*c
    for j in 0..n {
        t[obj][j] = sgn * c[j];
    }
    // Phase-1 objective: minimize the sum of artificials (express in non-basic terms)
    for i in 0..m {
        if basis[i] >= n + n_slack {
            for j in 0..cols {
                t[ph1][j] -= t[i][j];
            }
        }
    }
    for v in &mut t[ph1][n + n_slack..cols - 1] {
        *v = 0.0;
    }
    let eps = 1e-9;
    let pivot = |t: &mut Vec<Vec<f64>>, basis: &mut Vec<usize>, r: usize, c: usize| {
        let pv = t[r][c];
        for v in t[r].iter_mut() {
            *v /= pv;
        }
        let prow = t[r].clone();
        for (i, row) in t.iter_mut().enumerate() {
            if i != r && row[c].abs() > 0.0 {
                let f = row[c];
                for (x, p) in row.iter_mut().zip(&prow) {
                    *x -= f * p;
                }
            }
        }
        basis[r] = c;
    };
    let run = |t: &mut Vec<Vec<f64>>, basis: &mut Vec<usize>, zrow: usize, allowed: usize| -> Result<bool, String> {
        for _ in 0..50_000 {
            // Bland: smallest index with negative reduced cost
            let Some(c) = (0..allowed).find(|&j| t[zrow][j] < -eps) else { return Ok(true) };
            let mut best: Option<(usize, f64)> = None;
            for i in 0..m {
                if t[i][c] > eps {
                    let ratio = t[i][cols - 1] / t[i][c];
                    match best {
                        Some((bi, br)) if ratio > br + 1e-12 || ((ratio - br).abs() <= 1e-12 && basis[i] > basis[bi]) => {}
                        _ => best = Some((i, ratio)),
                    }
                }
            }
            let Some((r, _)) = best else { return Ok(false) };
            pivot(t, basis, r, c);
        }
        Err("simplex iteration limit reached".into())
    };
    if n_art > 0 {
        run(&mut t, &mut basis, ph1, cols - 1)?;
        if t[ph1][cols - 1] < -1e-7 {
            return Ok(LpOutcome::Infeasible);
        }
        // Drive remaining artificials out of the basis
        for i in 0..m {
            if basis[i] >= n + n_slack {
                if let Some(c) = (0..n + n_slack).find(|&j| t[i][j].abs() > eps) {
                    pivot(&mut t, &mut basis, i, c);
                }
            }
        }
    }
    if !run(&mut t, &mut basis, obj, n + n_slack)? {
        return Ok(LpOutcome::Unbounded);
    }
    let mut x = vec![0.0; n];
    for i in 0..m {
        if basis[i] < n {
            x[basis[i]] = t[i][cols - 1];
        }
    }
    let value: f64 = c.iter().zip(&x).map(|(a, b)| a * b).sum();
    // Shadow prices from the reduced costs of slack columns (sign: per unit increase of b)
    let duals: Vec<f64> = (0..m)
        .map(|i| {
            let flip = rows[i].3;
            if slack_col[i] == usize::MAX {
                f64::NAN
            } else {
                let rc = t[obj][slack_col[i]];
                let s = if rows[i].1 == Rel::Le { 1.0 } else { -1.0 };
                -sgn * rc * s * flip
            }
        })
        .collect();
    Ok(LpOutcome::Optimal { x, value, duals })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn production_planning() {
        // max 3x + 5y  s.t. x <= 4, 2y <= 12, 3x + 2y <= 18  -> x=2, y=6, z=36
        let r = simplex(&[3.0, 5.0], &[vec![1.0, 0.0], vec![0.0, 2.0], vec![3.0, 2.0]], &[Rel::Le; 3], &[4.0, 12.0, 18.0], true).unwrap();
        match r {
            LpOutcome::Optimal { x, value, duals } => {
                assert!((x[0] - 2.0).abs() < 1e-9 && (x[1] - 6.0).abs() < 1e-9);
                assert!((value - 36.0).abs() < 1e-9);
                assert!((duals[1] - 1.5).abs() < 1e-9 && (duals[2] - 1.0).abs() < 1e-9 && duals[0].abs() < 1e-9);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn diet_minimization_and_edge_cases() {
        // min 2x + 3y s.t. x + y >= 4, x + 3y >= 6 -> x=3, y=1, z=9
        let r = simplex(&[2.0, 3.0], &[vec![1.0, 1.0], vec![1.0, 3.0]], &[Rel::Ge, Rel::Ge], &[4.0, 6.0], false).unwrap();
        match r {
            LpOutcome::Optimal { x, value, .. } => {
                assert!((value - 9.0).abs() < 1e-9, "{x:?}");
            }
            other => panic!("{other:?}"),
        }
        let inf = simplex(&[1.0], &[vec![1.0], vec![1.0]], &[Rel::Le, Rel::Ge], &[1.0, 2.0], true).unwrap();
        assert_eq!(inf, LpOutcome::Infeasible);
        let unb = simplex(&[1.0, 1.0], &[vec![1.0, -1.0]], &[Rel::Le], &[1.0], true).unwrap();
        assert_eq!(unb, LpOutcome::Unbounded);
        let eq = simplex(&[1.0, 1.0], &[vec![1.0, 2.0]], &[Rel::Eq], &[4.0], false).unwrap();
        match eq {
            LpOutcome::Optimal { value, .. } => assert!((value - 2.0).abs() < 1e-9),
            other => panic!("{other:?}"),
        }
    }
}
