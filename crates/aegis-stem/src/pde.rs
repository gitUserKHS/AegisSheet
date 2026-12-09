//! 1-D partial differential equations on a uniform grid:
//! * reaction–diffusion `u_t = D u_xx + f(u, x, t)` — diffusion by Crank–Nicolson (unconditionally
//!   stable), reaction explicitly (IMEX), Dirichlet or Neumann boundaries
//! * wave equation `u_tt = c² u_xx` — leapfrog with CFL check

use crate::expr::{ExprError, Program, Symbols};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Boundary {
    /// fixed value
    Dirichlet(f64),
    /// fixed flux du/dx
    Neumann(f64),
}

impl Boundary {
    /// `"0"`/`"D:1.5"` (value) or `"N:0"` (flux)
    pub fn parse(s: &str) -> Result<Boundary, String> {
        let t = s.trim();
        let (kind, val) = match t.split_once(':') {
            Some((k, v)) => (k.trim().to_ascii_uppercase(), v.trim()),
            None => ("D".to_string(), t),
        };
        let v: f64 = if val.is_empty() { 0.0 } else { val.parse().map_err(|_| format!("bad boundary value '{val}'"))? };
        match kind.as_str() {
            "D" | "DIRICHLET" => Ok(Boundary::Dirichlet(v)),
            "N" | "NEUMANN" => Ok(Boundary::Neumann(v)),
            _ => Err(format!("boundary '{t}' must be D:value or N:flux")),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Grid {
    pub x: Vec<f64>,
    pub t: Vec<f64>,
    /// u[time][space]
    pub u: Vec<Vec<f64>>,
}

/// Solves `u_t = D u_xx + reaction(u, x, t)` with u(x, 0) = initial(x).
#[allow(clippy::too_many_arguments)]
pub fn reaction_diffusion(
    diffusion: f64,
    reaction: &str,
    initial: &str,
    params: &[(String, f64)],
    (x0, x1, nx): (f64, f64, usize),
    (t1, dt, snapshots): (f64, f64, usize),
    left: Boundary,
    right: Boundary,
) -> Result<Grid, String> {
    if nx < 3 || nx > 100_000 {
        return Err("space points must be 3..100000".into());
    }
    if !(x1 > x0) || !(t1 > 0.0) || !(dt > 0.0) || diffusion < 0.0 {
        return Err("need x1 > x0, t1 > 0, dt > 0 and D >= 0".into());
    }
    let steps = (t1 / dt).ceil() as usize;
    if steps > 50_000_000 / nx.max(1) {
        return Err("too many time steps for this grid; increase dt".into());
    }
    let dt = t1 / steps as f64;
    let dx = (x1 - x0) / (nx - 1) as f64;
    let mut sy = Symbols::from_names(&["u", "x", "t"]);
    for (n, _) in params {
        sy.add(n);
    }
    let comp = |src: &str| -> Result<Program, String> { Program::from_source(src, &sy).map_err(|e: ExprError| e.to_string()) };
    let react = comp(if reaction.trim().is_empty() { "0" } else { reaction })?;
    let init = comp(initial)?;
    let mut slots = vec![0.0; sy.len()];
    for (i, (_, v)) in params.iter().enumerate() {
        slots[3 + i] = *v;
    }
    let xs: Vec<f64> = (0..nx).map(|i| x0 + dx * i as f64).collect();
    let mut stack = Vec::new();
    let mut u: Vec<f64> = xs
        .iter()
        .map(|&x| {
            slots[0] = 0.0;
            slots[1] = x;
            slots[2] = 0.0;
            init.eval_with(&slots, &mut stack)
        })
        .collect();
    apply_dirichlet(&mut u, left, right);
    let r = diffusion * dt / (dx * dx);
    // Tridiagonal system (I - r/2 L) u^{n+1} = (I + r/2 L) u^n + dt f
    let (mut sub, mut diag, mut sup) = (vec![0.0; nx], vec![0.0; nx], vec![0.0; nx]);
    for i in 0..nx {
        sub[i] = -0.5 * r;
        diag[i] = 1.0 + r;
        sup[i] = -0.5 * r;
    }
    match left {
        Boundary::Dirichlet(_) => {
            diag[0] = 1.0;
            sup[0] = 0.0;
        }
        Boundary::Neumann(_) => sup[0] = -r, // ghost point u_{-1} = u_1 - 2 dx g
    }
    match right {
        Boundary::Dirichlet(_) => {
            diag[nx - 1] = 1.0;
            sub[nx - 1] = 0.0;
        }
        Boundary::Neumann(_) => sub[nx - 1] = -r,
    }
    let snapshots = snapshots.clamp(2, 10_000).min(steps + 1);
    let every = (steps as f64 / (snapshots - 1) as f64).max(1.0);
    let mut grid = Grid { x: xs.clone(), t: vec![0.0], u: vec![u.clone()] };
    let mut next_snap = every;
    let mut rhs = vec![0.0; nx];
    for step in 1..=steps {
        let t = dt * (step - 1) as f64;
        for i in 0..nx {
            let lap = if i == 0 {
                match left {
                    Boundary::Dirichlet(_) => 0.0,
                    Boundary::Neumann(g) => 2.0 * (u[1] - u[0] - dx * g),
                }
            } else if i == nx - 1 {
                match right {
                    Boundary::Dirichlet(_) => 0.0,
                    Boundary::Neumann(g) => 2.0 * (u[nx - 2] - u[nx - 1] + dx * g),
                }
            } else {
                u[i - 1] - 2.0 * u[i] + u[i + 1]
            };
            slots[0] = u[i];
            slots[1] = xs[i];
            slots[2] = t;
            let fr = react.eval_with(&slots, &mut stack);
            rhs[i] = u[i] + 0.5 * r * lap + dt * fr;
        }
        // Neumann ghost terms enter the implicit side too: add the flux contribution
        if let Boundary::Neumann(g) = left {
            rhs[0] += -r * dx * g;
        }
        if let Boundary::Neumann(g) = right {
            rhs[nx - 1] += r * dx * g;
        }
        if let Boundary::Dirichlet(v) = left {
            rhs[0] = v;
        }
        if let Boundary::Dirichlet(v) = right {
            rhs[nx - 1] = v;
        }
        u = thomas(&sub, &diag, &sup, &rhs);
        if u.iter().any(|v| !v.is_finite()) {
            return Err(format!("solution became infinite at t = {}", dt * step as f64));
        }
        if step as f64 >= next_snap - 1e-9 || step == steps {
            grid.t.push(dt * step as f64);
            grid.u.push(u.clone());
            next_snap += every;
        }
    }
    Ok(grid)
}

fn apply_dirichlet(u: &mut [f64], left: Boundary, right: Boundary) {
    if let Boundary::Dirichlet(v) = left {
        u[0] = v;
    }
    if let Boundary::Dirichlet(v) = right {
        let n = u.len();
        u[n - 1] = v;
    }
}

/// Thomas algorithm for tridiagonal systems.
pub fn thomas(a: &[f64], b: &[f64], c: &[f64], d: &[f64]) -> Vec<f64> {
    let n = d.len();
    let mut cp = vec![0.0; n];
    let mut dp = vec![0.0; n];
    cp[0] = c[0] / b[0];
    dp[0] = d[0] / b[0];
    for i in 1..n {
        let m = b[i] - a[i] * cp[i - 1];
        cp[i] = c[i] / m;
        dp[i] = (d[i] - a[i] * dp[i - 1]) / m;
    }
    let mut x = vec![0.0; n];
    x[n - 1] = dp[n - 1];
    for i in (0..n - 1).rev() {
        x[i] = dp[i] - cp[i] * x[i + 1];
    }
    x
}

/// Wave equation with fixed ends, initial displacement and zero initial velocity.
pub fn wave(c: f64, initial: &str, params: &[(String, f64)], (x0, x1, nx): (f64, f64, usize), (t1, dt, snapshots): (f64, f64, usize)) -> Result<Grid, String> {
    if nx < 3 || nx > 100_000 || !(x1 > x0) || !(t1 > 0.0) || !(dt > 0.0) {
        return Err("invalid grid".into());
    }
    let dx = (x1 - x0) / (nx - 1) as f64;
    let courant = c * dt / dx;
    if courant > 1.0 {
        return Err(format!("CFL condition violated: c*dt/dx = {courant:.3} > 1; reduce dt"));
    }
    let steps = (t1 / dt).ceil() as usize;
    if steps > 50_000_000 / nx {
        return Err("too many time steps".into());
    }
    let mut sy = Symbols::from_names(&["x"]);
    for (n, _) in params {
        sy.add(n);
    }
    let init = Program::from_source(initial, &sy).map_err(|e| e.to_string())?;
    let mut slots = vec![0.0; sy.len()];
    for (i, (_, v)) in params.iter().enumerate() {
        slots[1 + i] = *v;
    }
    let xs: Vec<f64> = (0..nx).map(|i| x0 + dx * i as f64).collect();
    let mut prev: Vec<f64> = xs
        .iter()
        .map(|&x| {
            slots[0] = x;
            init.eval(&slots)
        })
        .collect();
    prev[0] = 0.0;
    prev[nx - 1] = 0.0;
    let c2 = courant * courant;
    let mut cur = prev.clone();
    for i in 1..nx - 1 {
        cur[i] = prev[i] + 0.5 * c2 * (prev[i - 1] - 2.0 * prev[i] + prev[i + 1]);
    }
    let snapshots = snapshots.clamp(2, 10_000).min(steps + 1);
    let every = (steps as f64 / (snapshots - 1) as f64).max(1.0);
    let mut grid = Grid { x: xs, t: vec![0.0], u: vec![prev.clone()] };
    let mut next_snap = every;
    for step in 1..=steps {
        if step > 1 {
            let mut nxt = vec![0.0; nx];
            for i in 1..nx - 1 {
                nxt[i] = 2.0 * cur[i] - prev[i] + c2 * (cur[i - 1] - 2.0 * cur[i] + cur[i + 1]);
            }
            prev = std::mem::replace(&mut cur, nxt);
        }
        if step as f64 >= next_snap - 1e-9 || step == steps {
            grid.t.push(dt * step as f64);
            grid.u.push(cur.clone());
            next_snap += every;
        }
    }
    Ok(grid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heat_equation_decays_like_the_exact_mode() {
        // u = sin(pi x) e^{-pi^2 D t} with u(0)=u(1)=0
        let g = reaction_diffusion(0.1, "0", "sin(pi*x)", &[], (0.0, 1.0, 101), (0.5, 0.001, 6), Boundary::Dirichlet(0.0), Boundary::Dirichlet(0.0)).unwrap();
        let last = g.u.last().unwrap();
        let exact = (-std::f64::consts::PI.powi(2) * 0.1 * 0.5).exp();
        assert!((last[50] - exact).abs() < 1e-4, "{} vs {exact}", last[50]);
        assert_eq!(*g.t.last().unwrap(), 0.5);
    }

    #[test]
    fn insulated_rod_conserves_heat() {
        let g =
            reaction_diffusion(1.0, "", "if(x < 0.5, 1, 0)", &[], (0.0, 1.0, 201), (0.2, 0.0005, 3), Boundary::Neumann(0.0), Boundary::Neumann(0.0)).unwrap();
        let total = |u: &[f64]| {
            let dx = 1.0 / 200.0;
            dx * (u.iter().sum::<f64>() - 0.5 * (u[0] + u[u.len() - 1]))
        };
        assert!((total(&g.u[0]) - total(g.u.last().unwrap())).abs() < 1e-3);
        // approaches the uniform average 0.5
        assert!((g.u.last().unwrap()[100] - 0.5).abs() < 0.01);
    }

    #[test]
    fn fisher_kpp_and_wave() {
        // logistic reaction drives u toward 1
        let g =
            reaction_diffusion(0.01, "r*u*(1-u)", "0.1", &[("r".into(), 1.0)], (0.0, 1.0, 51), (10.0, 0.01, 2), Boundary::Neumann(0.0), Boundary::Neumann(0.0))
                .unwrap();
        assert!((g.u.last().unwrap()[25] - 1.0).abs() < 1e-3);
        let w = wave(1.0, "sin(pi*x)", &[], (0.0, 1.0, 101), (2.0, 0.005, 3)).unwrap();
        // period 2: returns to the initial shape
        assert!((w.u.last().unwrap()[50] - 1.0).abs() < 1e-2);
        assert!(wave(10.0, "x", &[], (0.0, 1.0, 101), (1.0, 0.01, 2)).is_err());
    }
}
