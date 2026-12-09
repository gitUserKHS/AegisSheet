//! Finite element analysis of 2-D pin-jointed trusses: global stiffness assembly, supports,
//! nodal loads, displacements, reactions, member axial forces and stresses.

use crate::linalg::{Lu, Matrix};

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub x: f64,
    pub y: f64,
    /// fixed in x / y
    pub fix_x: bool,
    pub fix_y: bool,
    pub load_x: f64,
    pub load_y: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    pub a: usize,
    pub b: usize,
    /// Young's modulus (Pa)
    pub e: f64,
    /// cross-section area (m²)
    pub area: f64,
}

#[derive(Debug, Clone)]
pub struct TrussResult {
    /// (ux, uy) per node
    pub displacements: Vec<(f64, f64)>,
    /// (rx, ry) per node (zero for free directions)
    pub reactions: Vec<(f64, f64)>,
    /// axial force per member (tension positive)
    pub forces: Vec<f64>,
    pub stresses: Vec<f64>,
}

pub fn solve_truss(nodes: &[Node], members: &[Member]) -> Result<TrussResult, String> {
    let n = nodes.len();
    if n < 2 || members.is_empty() {
        return Err("a truss needs at least 2 nodes and 1 member".into());
    }
    if n > 5000 {
        return Err("too many nodes (limit 5000)".into());
    }
    let dof = 2 * n;
    let mut k = Matrix::zeros(dof, dof);
    let mut geo = Vec::with_capacity(members.len());
    for (i, m) in members.iter().enumerate() {
        if m.a >= n || m.b >= n || m.a == m.b {
            return Err(format!("member {} connects invalid nodes", i + 1));
        }
        if !(m.e > 0.0 && m.area > 0.0) {
            return Err(format!("member {} needs E > 0 and A > 0", i + 1));
        }
        let (pa, pb) = (&nodes[m.a], &nodes[m.b]);
        let (dx, dy) = (pb.x - pa.x, pb.y - pa.y);
        let l = dx.hypot(dy);
        if l == 0.0 {
            return Err(format!("member {} has zero length", i + 1));
        }
        let (c, s) = (dx / l, dy / l);
        let kk = m.e * m.area / l;
        let local = [[c * c, c * s, -c * c, -c * s], [c * s, s * s, -c * s, -s * s], [-c * c, -c * s, c * c, c * s], [-c * s, -s * s, c * s, s * s]];
        let idx = [2 * m.a, 2 * m.a + 1, 2 * m.b, 2 * m.b + 1];
        for r in 0..4 {
            for q in 0..4 {
                k[(idx[r], idx[q])] += kk * local[r][q];
            }
        }
        geo.push((c, s, l));
    }
    let free: Vec<usize> = (0..dof).filter(|&d| if d % 2 == 0 { !nodes[d / 2].fix_x } else { !nodes[d / 2].fix_y }).collect();
    if free.is_empty() {
        return Err("every degree of freedom is fixed".into());
    }
    let mut kf = Matrix::zeros(free.len(), free.len());
    for (i, &r) in free.iter().enumerate() {
        for (j, &c) in free.iter().enumerate() {
            kf[(i, j)] = k[(r, c)];
        }
    }
    let f: Vec<f64> = free.iter().map(|&d| if d % 2 == 0 { nodes[d / 2].load_x } else { nodes[d / 2].load_y }).collect();
    let uf = Lu::new(&kf).and_then(|lu| lu.solve(&f)).map_err(|_| "the structure is a mechanism (unstable): add supports or members".to_string())?;
    let mut u = vec![0.0; dof];
    for (i, &d) in free.iter().enumerate() {
        u[d] = uf[i];
    }
    let ku = k.mul_vec(&u).map_err(|e| e.to_string())?;
    let reactions: Vec<(f64, f64)> = (0..n)
        .map(|i| {
            let rx = if nodes[i].fix_x { ku[2 * i] - nodes[i].load_x } else { 0.0 };
            let ry = if nodes[i].fix_y { ku[2 * i + 1] - nodes[i].load_y } else { 0.0 };
            (rx, ry)
        })
        .collect();
    let mut forces = Vec::with_capacity(members.len());
    let mut stresses = Vec::with_capacity(members.len());
    for (m, (c, s, l)) in members.iter().zip(&geo) {
        let elong = c * (u[2 * m.b] - u[2 * m.a]) + s * (u[2 * m.b + 1] - u[2 * m.a + 1]);
        let force = m.e * m.area / l * elong;
        forces.push(force);
        stresses.push(force / m.area);
    }
    Ok(TrussResult { displacements: (0..n).map(|i| (u[2 * i], u[2 * i + 1])).collect(), reactions, forces, stresses })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_bar_truss() {
        // Symmetric V: supports at (0,0) and (2,0), apex (1,1) loaded downward by 10 kN.
        // Each bar carries -10/(2 sin45) = -7.071 kN (compression).
        let node = |x, y, fx, fy, ly| Node { x, y, fix_x: fx, fix_y: fy, load_x: 0.0, load_y: ly };
        let nodes = vec![node(0.0, 0.0, true, true, 0.0), node(2.0, 0.0, true, true, 0.0), node(1.0, 1.0, false, false, -10_000.0)];
        let members = vec![Member { a: 0, b: 2, e: 200e9, area: 1e-4 }, Member { a: 1, b: 2, e: 200e9, area: 1e-4 }];
        let r = solve_truss(&nodes, &members).unwrap();
        let want = -10_000.0 / (2.0 * std::f64::consts::FRAC_1_SQRT_2);
        assert!((r.forces[0] - want).abs() < 1e-6 && (r.forces[1] - want).abs() < 1e-6);
        assert!((r.reactions[0].1 - 5_000.0).abs() < 1e-6);
        assert!(r.displacements[2].1 < 0.0);
        // mechanism
        let bad = vec![node(0.0, 0.0, false, false, 0.0), node(1.0, 0.0, false, false, 1.0)];
        assert!(solve_truss(&bad, &[Member { a: 0, b: 1, e: 1.0, area: 1.0 }]).is_err());
    }
}
