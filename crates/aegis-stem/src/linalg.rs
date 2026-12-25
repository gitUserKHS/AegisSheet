//! Dense linear algebra: LU / Cholesky / QR, inverse, determinant, least squares, symmetric
//! (Jacobi) and general (Hessenberg + Francis QR) eigenvalues, SVD (one-sided Jacobi), matrix
//! exponential, plus the applied models built on them: Markov chains and Leontief input-output.

use std::fmt;

#[derive(Clone, PartialEq)]
pub struct Matrix {
    pub rows: usize,
    pub cols: usize,
    pub data: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LinalgError {
    Shape(String),
    Singular,
    NotPositiveDefinite,
    NoConvergence,
    Invalid(String),
}

impl fmt::Display for LinalgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LinalgError::Shape(s) => write!(f, "shape error: {s}"),
            LinalgError::Singular => write!(f, "matrix is singular"),
            LinalgError::NotPositiveDefinite => write!(f, "matrix is not symmetric positive definite"),
            LinalgError::NoConvergence => write!(f, "iteration did not converge"),
            LinalgError::Invalid(s) => write!(f, "{s}"),
        }
    }
}

impl std::error::Error for LinalgError {}

pub type Result<T> = std::result::Result<T, LinalgError>;

impl fmt::Debug for Matrix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "Matrix {}x{}", self.rows, self.cols)?;
        for r in 0..self.rows {
            let row: Vec<String> = (0..self.cols).map(|c| format!("{:>12.6}", self[(r, c)])).collect();
            writeln!(f, "[{}]", row.join(" "))?;
        }
        Ok(())
    }
}

impl std::ops::Index<(usize, usize)> for Matrix {
    type Output = f64;
    #[inline]
    fn index(&self, (r, c): (usize, usize)) -> &f64 {
        &self.data[r * self.cols + c]
    }
}

impl std::ops::IndexMut<(usize, usize)> for Matrix {
    #[inline]
    fn index_mut(&mut self, (r, c): (usize, usize)) -> &mut f64 {
        &mut self.data[r * self.cols + c]
    }
}

impl Matrix {
    pub fn zeros(rows: usize, cols: usize) -> Matrix {
        Matrix { rows, cols, data: vec![0.0; rows * cols] }
    }

    pub fn identity(n: usize) -> Matrix {
        let mut m = Matrix::zeros(n, n);
        for i in 0..n {
            m[(i, i)] = 1.0;
        }
        m
    }

    pub fn from_vec(rows: usize, cols: usize, data: Vec<f64>) -> Result<Matrix> {
        if data.len() != rows * cols {
            return Err(LinalgError::Shape(format!("{} values for a {rows}x{cols} matrix", data.len())));
        }
        Ok(Matrix { rows, cols, data })
    }

    pub fn from_rows(rows: &[Vec<f64>]) -> Result<Matrix> {
        let r = rows.len();
        let c = rows.first().map_or(0, |x| x.len());
        if rows.iter().any(|x| x.len() != c) {
            return Err(LinalgError::Shape("rows have different lengths".into()));
        }
        Ok(Matrix { rows: r, cols: c, data: rows.concat() })
    }

    pub fn column(v: &[f64]) -> Matrix {
        Matrix { rows: v.len(), cols: 1, data: v.to_vec() }
    }

    pub fn diag(v: &[f64]) -> Matrix {
        let mut m = Matrix::zeros(v.len(), v.len());
        for (i, x) in v.iter().enumerate() {
            m[(i, i)] = *x;
        }
        m
    }

    pub fn is_square(&self) -> bool {
        self.rows == self.cols
    }

    pub fn row(&self, r: usize) -> &[f64] {
        &self.data[r * self.cols..(r + 1) * self.cols]
    }

    pub fn col(&self, c: usize) -> Vec<f64> {
        (0..self.rows).map(|r| self[(r, c)]).collect()
    }

    pub fn to_rows(&self) -> Vec<Vec<f64>> {
        (0..self.rows).map(|r| self.row(r).to_vec()).collect()
    }

    pub fn transpose(&self) -> Matrix {
        let mut t = Matrix::zeros(self.cols, self.rows);
        for r in 0..self.rows {
            for c in 0..self.cols {
                t[(c, r)] = self[(r, c)];
            }
        }
        t
    }

    pub fn mul(&self, b: &Matrix) -> Result<Matrix> {
        if self.cols != b.rows {
            return Err(LinalgError::Shape(format!("{}x{} times {}x{}", self.rows, self.cols, b.rows, b.cols)));
        }
        let mut out = Matrix::zeros(self.rows, b.cols);
        for i in 0..self.rows {
            for k in 0..self.cols {
                let a = self[(i, k)];
                if a == 0.0 {
                    continue;
                }
                let brow = b.row(k);
                let orow = &mut out.data[i * b.cols..(i + 1) * b.cols];
                for (o, bv) in orow.iter_mut().zip(brow) {
                    *o += a * bv;
                }
            }
        }
        Ok(out)
    }

    pub fn mul_vec(&self, x: &[f64]) -> Result<Vec<f64>> {
        if self.cols != x.len() {
            return Err(LinalgError::Shape(format!("{}x{} times vector of {}", self.rows, self.cols, x.len())));
        }
        Ok((0..self.rows).map(|r| self.row(r).iter().zip(x).map(|(a, b)| a * b).sum()).collect())
    }

    fn zip_with(&self, b: &Matrix, f: impl Fn(f64, f64) -> f64) -> Result<Matrix> {
        if self.rows != b.rows || self.cols != b.cols {
            return Err(LinalgError::Shape("matrices differ in size".into()));
        }
        Ok(Matrix { rows: self.rows, cols: self.cols, data: self.data.iter().zip(&b.data).map(|(x, y)| f(*x, *y)).collect() })
    }

    pub fn add(&self, b: &Matrix) -> Result<Matrix> {
        self.zip_with(b, |x, y| x + y)
    }

    pub fn sub(&self, b: &Matrix) -> Result<Matrix> {
        self.zip_with(b, |x, y| x - y)
    }

    pub fn scale(&self, s: f64) -> Matrix {
        Matrix { rows: self.rows, cols: self.cols, data: self.data.iter().map(|x| x * s).collect() }
    }

    pub fn norm_fro(&self) -> f64 {
        self.data.iter().map(|x| x * x).sum::<f64>().sqrt()
    }

    pub fn norm_1(&self) -> f64 {
        (0..self.cols).map(|c| (0..self.rows).map(|r| self[(r, c)].abs()).sum::<f64>()).fold(0.0, f64::max)
    }

    pub fn norm_inf(&self) -> f64 {
        (0..self.rows).map(|r| self.row(r).iter().map(|x| x.abs()).sum::<f64>()).fold(0.0, f64::max)
    }

    pub fn trace(&self) -> f64 {
        (0..self.rows.min(self.cols)).map(|i| self[(i, i)]).sum()
    }

    pub fn is_symmetric(&self, tol: f64) -> bool {
        if !self.is_square() {
            return false;
        }
        let scale = self.data.iter().fold(0.0f64, |m, x| m.max(x.abs())).max(1.0);
        for r in 0..self.rows {
            for c in r + 1..self.cols {
                if (self[(r, c)] - self[(c, r)]).abs() > tol * scale {
                    return false;
                }
            }
        }
        true
    }

    fn require_square(&self, what: &str) -> Result<()> {
        if !self.is_square() {
            return Err(LinalgError::Shape(format!("{what} needs a square matrix, got {}x{}", self.rows, self.cols)));
        }
        Ok(())
    }

    pub fn lu(&self) -> Result<Lu> {
        Lu::new(self)
    }

    pub fn det(&self) -> Result<f64> {
        self.require_square("determinant")?;
        match Lu::new(self) {
            Ok(lu) => Ok(lu.det()),
            Err(LinalgError::Singular) => Ok(0.0),
            Err(e) => Err(e),
        }
    }

    pub fn inverse(&self) -> Result<Matrix> {
        self.require_square("inverse")?;
        let lu = Lu::new(self)?;
        lu.solve_matrix(&Matrix::identity(self.rows))
    }

    /// Solves A x = b (square A) or the least-squares problem (tall A).
    pub fn solve(&self, b: &[f64]) -> Result<Vec<f64>> {
        if self.rows != b.len() {
            return Err(LinalgError::Shape(format!("A has {} rows, b has {}", self.rows, b.len())));
        }
        if self.is_square() {
            Lu::new(self)?.solve(b)
        } else if self.rows > self.cols {
            Qr::new(self).least_squares(b)
        } else {
            // Minimum-norm solution of an underdetermined system: x = A^T (A A^T)^-1 b
            let at = self.transpose();
            let aat = self.mul(&at)?;
            let y = Lu::new(&aat)?.solve(b)?;
            at.mul_vec(&y)
        }
    }

    pub fn cholesky(&self) -> Result<Matrix> {
        self.require_square("Cholesky")?;
        let n = self.rows;
        let mut l = Matrix::zeros(n, n);
        for j in 0..n {
            let mut d = self[(j, j)];
            for k in 0..j {
                d -= l[(j, k)] * l[(j, k)];
            }
            if d <= 0.0 || !d.is_finite() {
                return Err(LinalgError::NotPositiveDefinite);
            }
            let djj = d.sqrt();
            l[(j, j)] = djj;
            for i in j + 1..n {
                let mut s = self[(i, j)];
                for k in 0..j {
                    s -= l[(i, k)] * l[(j, k)];
                }
                l[(i, j)] = s / djj;
            }
        }
        Ok(l)
    }

    pub fn qr(&self) -> Qr {
        Qr::new(self)
    }

    pub fn pow(&self, mut k: u64) -> Result<Matrix> {
        self.require_square("matrix power")?;
        let mut base = self.clone();
        let mut acc = Matrix::identity(self.rows);
        while k > 0 {
            if k & 1 == 1 {
                acc = acc.mul(&base)?;
            }
            base = base.mul(&base)?;
            k >>= 1;
        }
        Ok(acc)
    }

    /// Matrix exponential e^A (scaling and squaring with a [6/6] Padé approximant).
    pub fn expm(&self) -> Result<Matrix> {
        self.require_square("matrix exponential")?;
        let n = self.rows;
        let norm = self.norm_inf();
        let s = if norm > 0.5 { (norm / 0.5).log2().ceil().max(0.0) as i32 + 1 } else { 0 };
        let a = self.scale(0.5f64.powi(s));
        const C: [f64; 7] = [1.0, 0.5, 5.0 / 44.0, 1.0 / 66.0, 1.0 / 792.0, 1.0 / 15840.0, 1.0 / 665280.0];
        let mut x = Matrix::identity(n);
        let mut num = Matrix::identity(n);
        let mut den = Matrix::identity(n);
        for (k, c) in C.iter().enumerate().skip(1) {
            x = a.mul(&x)?;
            let term = x.scale(*c);
            num = num.add(&term)?;
            den = if k % 2 == 0 { den.add(&term)? } else { den.sub(&term)? };
        }
        let mut e = Lu::new(&den)?.solve_matrix(&num)?;
        for _ in 0..s {
            e = e.mul(&e)?;
        }
        Ok(e)
    }

    pub fn svd(&self) -> Result<Svd> {
        Svd::new(self)
    }

    pub fn rank(&self) -> Result<usize> {
        let s = Svd::new(self)?;
        let tol = s.s.first().copied().unwrap_or(0.0) * (self.rows.max(self.cols) as f64) * f64::EPSILON;
        Ok(s.s.iter().filter(|&&x| x > tol).count())
    }

    /// 2-norm condition number σ_max / σ_min.
    pub fn cond(&self) -> Result<f64> {
        let s = Svd::new(self)?;
        let min = s.s.last().copied().unwrap_or(0.0);
        Ok(if min == 0.0 { f64::INFINITY } else { s.s[0] / min })
    }

    /// Moore-Penrose pseudo-inverse.
    pub fn pinv(&self) -> Result<Matrix> {
        let s = Svd::new(self)?;
        let tol = s.s.first().copied().unwrap_or(0.0) * (self.rows.max(self.cols) as f64) * f64::EPSILON;
        // A = U S V^T -> A+ = V S+ U^T
        let k = s.s.len();
        let mut out = Matrix::zeros(self.cols, self.rows);
        for i in 0..self.cols {
            for j in 0..self.rows {
                let mut acc = 0.0;
                for t in 0..k {
                    if s.s[t] > tol {
                        acc += s.v[(i, t)] * s.u[(j, t)] / s.s[t];
                    }
                }
                out[(i, j)] = acc;
            }
        }
        Ok(out)
    }

    /// Eigen-decomposition of a symmetric matrix: eigenvalues descending with eigenvectors as
    /// columns of the returned matrix.
    pub fn eig_symmetric(&self) -> Result<(Vec<f64>, Matrix)> {
        self.require_square("eigenvalues")?;
        jacobi_eigen(self)
    }

    /// All eigenvalues of a general real matrix as (re, im) pairs, sorted by descending
    /// modulus (then real part).
    pub fn eigenvalues(&self) -> Result<Vec<(f64, f64)>> {
        self.require_square("eigenvalues")?;
        if self.is_symmetric(1e-12) {
            return Ok(jacobi_eigen(self)?.0.into_iter().map(|v| (v, 0.0)).collect());
        }
        let mut h = self.clone();
        hessenberg(&mut h);
        let mut ev = hqr(&mut h)?;
        ev.sort_by(|a, b| {
            let ma = a.0.hypot(a.1);
            let mb = b.0.hypot(b.1);
            mb.partial_cmp(&ma)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal))
                .then(b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal))
        });
        Ok(ev)
    }

    /// Eigenvector for a real eigenvalue by inverse iteration (unit 2-norm, largest component
    /// positive).
    pub fn eigenvector(&self, lambda: f64) -> Result<Vec<f64>> {
        self.require_square("eigenvector")?;
        let n = self.rows;
        let scale = self.norm_inf().max(1.0);
        let mut shift = lambda + scale * 1e-10;
        let mut lu = None;
        for _ in 0..8 {
            let mut m = self.clone();
            for i in 0..n {
                m[(i, i)] -= shift;
            }
            match Lu::new(&m) {
                Ok(l) => {
                    lu = Some(l);
                    break;
                }
                Err(_) => shift += scale * 1e-8,
            }
        }
        let lu = lu.ok_or(LinalgError::NoConvergence)?;
        let mut v: Vec<f64> = (0..n).map(|i| 1.0 + 0.1 * i as f64).collect();
        for _ in 0..50 {
            let w = lu.solve(&v)?;
            let nrm = w.iter().map(|x| x * x).sum::<f64>().sqrt();
            if nrm == 0.0 || !nrm.is_finite() {
                return Err(LinalgError::NoConvergence);
            }
            let nv: Vec<f64> = w.iter().map(|x| x / nrm).collect();
            let diff = nv.iter().zip(&v).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max);
            let diff2 = nv.iter().zip(&v).map(|(a, b)| (a + b).abs()).fold(0.0, f64::max);
            v = nv;
            if diff.min(diff2) < 1e-14 {
                break;
            }
        }
        normalize_sign(&mut v);
        Ok(v)
    }
}

fn normalize_sign(v: &mut [f64]) {
    let mut big = 0.0f64;
    for x in v.iter() {
        if x.abs() > big.abs() + 1e-12 {
            big = *x;
        }
    }
    if big < 0.0 {
        v.iter_mut().for_each(|x| *x = -*x);
    }
}

// ---------------------------------------------------------------------------------------------
// LU with partial pivoting
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Lu {
    lu: Matrix,
    piv: Vec<usize>,
    sign: f64,
}

impl Lu {
    pub fn new(a: &Matrix) -> Result<Lu> {
        a.require_square("LU")?;
        let n = a.rows;
        let mut lu = a.clone();
        let mut piv: Vec<usize> = (0..n).collect();
        let mut sign = 1.0;
        let scale = a.data.iter().fold(0.0f64, |m, x| m.max(x.abs()));
        let tiny = scale * f64::EPSILON * n as f64;
        for k in 0..n {
            let mut p = k;
            let mut best = lu[(k, k)].abs();
            for i in k + 1..n {
                let v = lu[(i, k)].abs();
                if v > best {
                    best = v;
                    p = i;
                }
            }
            if best <= tiny || !best.is_finite() {
                return Err(LinalgError::Singular);
            }
            if p != k {
                for c in 0..n {
                    lu.data.swap(k * n + c, p * n + c);
                }
                piv.swap(k, p);
                sign = -sign;
            }
            let d = lu[(k, k)];
            for i in k + 1..n {
                let f = lu[(i, k)] / d;
                lu[(i, k)] = f;
                if f != 0.0 {
                    for c in k + 1..n {
                        lu.data[i * n + c] -= f * lu.data[k * n + c];
                    }
                }
            }
        }
        Ok(Lu { lu, piv, sign })
    }

    pub fn det(&self) -> f64 {
        (0..self.lu.rows).map(|i| self.lu[(i, i)]).product::<f64>() * self.sign
    }

    pub fn solve(&self, b: &[f64]) -> Result<Vec<f64>> {
        let n = self.lu.rows;
        if b.len() != n {
            return Err(LinalgError::Shape("right-hand side length".into()));
        }
        let mut x: Vec<f64> = self.piv.iter().map(|&p| b[p]).collect();
        for i in 0..n {
            let mut s = x[i];
            for k in 0..i {
                s -= self.lu[(i, k)] * x[k];
            }
            x[i] = s;
        }
        for i in (0..n).rev() {
            let mut s = x[i];
            for k in i + 1..n {
                s -= self.lu[(i, k)] * x[k];
            }
            x[i] = s / self.lu[(i, i)];
        }
        Ok(x)
    }

    pub fn solve_matrix(&self, b: &Matrix) -> Result<Matrix> {
        let mut out = Matrix::zeros(b.rows, b.cols);
        for c in 0..b.cols {
            let x = self.solve(&b.col(c))?;
            for r in 0..b.rows {
                out[(r, c)] = x[r];
            }
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------------------------------
// Householder QR
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Qr {
    qr: Matrix,
    rdiag: Vec<f64>,
}

impl Qr {
    pub fn new(a: &Matrix) -> Qr {
        let (m, n) = (a.rows, a.cols);
        let mut qr = a.clone();
        let mut rdiag = vec![0.0; n];
        for k in 0..n.min(m) {
            let mut nrm = 0.0f64;
            for i in k..m {
                nrm = nrm.hypot(qr[(i, k)]);
            }
            if nrm != 0.0 {
                if qr[(k, k)] < 0.0 {
                    nrm = -nrm;
                }
                for i in k..m {
                    qr[(i, k)] /= nrm;
                }
                qr[(k, k)] += 1.0;
                for j in k + 1..n {
                    let mut s = 0.0;
                    for i in k..m {
                        s += qr[(i, k)] * qr[(i, j)];
                    }
                    s = -s / qr[(k, k)];
                    for i in k..m {
                        let v = qr[(i, k)];
                        qr[(i, j)] += s * v;
                    }
                }
            }
            rdiag[k] = -nrm;
        }
        Qr { qr, rdiag }
    }

    pub fn is_full_rank(&self) -> bool {
        let scale = self.rdiag.iter().fold(0.0f64, |m, x| m.max(x.abs()));
        self.rdiag.iter().all(|d| d.abs() > scale * 1e-13)
    }

    /// Thin R (min(m, n) x n).
    pub fn r(&self) -> Matrix {
        let n = self.qr.cols;
        let k = self.qr.rows.min(n);
        let mut r = Matrix::zeros(k, n);
        for i in 0..k {
            for j in i..n {
                r[(i, j)] = if i == j { self.rdiag[i] } else { self.qr[(i, j)] };
            }
        }
        r
    }

    /// Thin Q (m x min(m, n)).
    pub fn q(&self) -> Matrix {
        let (m, n) = (self.qr.rows, self.qr.cols.min(self.qr.rows));
        let mut q = Matrix::zeros(m, n);
        for k in (0..n).rev() {
            q[(k, k)] = 1.0;
            for j in k..n {
                if self.qr[(k, k)] != 0.0 {
                    let mut s = 0.0;
                    for i in k..m {
                        s += self.qr[(i, k)] * q[(i, j)];
                    }
                    s = -s / self.qr[(k, k)];
                    for i in k..m {
                        q[(i, j)] += s * self.qr[(i, k)];
                    }
                }
            }
        }
        q
    }

    pub fn least_squares(&self, b: &[f64]) -> Result<Vec<f64>> {
        let (m, n) = (self.qr.rows, self.qr.cols);
        if b.len() != m {
            return Err(LinalgError::Shape("right-hand side length".into()));
        }
        if !self.is_full_rank() {
            return Err(LinalgError::Singular);
        }
        let mut x = b.to_vec();
        for k in 0..n {
            let mut s = 0.0;
            for i in k..m {
                s += self.qr[(i, k)] * x[i];
            }
            s = -s / self.qr[(k, k)];
            for i in k..m {
                x[i] += s * self.qr[(i, k)];
            }
        }
        for k in (0..n).rev() {
            x[k] /= self.rdiag[k];
            for i in 0..k {
                x[i] -= x[k] * self.qr[(i, k)];
            }
        }
        x.truncate(n);
        Ok(x)
    }
}

// ---------------------------------------------------------------------------------------------
// Eigenvalues
// ---------------------------------------------------------------------------------------------

fn jacobi_eigen(a: &Matrix) -> Result<(Vec<f64>, Matrix)> {
    let n = a.rows;
    let mut m = a.clone();
    // Symmetrize (average) to be robust to round-off asymmetry
    for r in 0..n {
        for c in r + 1..n {
            let v = 0.5 * (m[(r, c)] + m[(c, r)]);
            m[(r, c)] = v;
            m[(c, r)] = v;
        }
    }
    let mut v = Matrix::identity(n);
    for _sweep in 0..100 {
        let off: f64 = (0..n).flat_map(|r| (r + 1..n).map(move |c| (r, c))).map(|(r, c)| m[(r, c)] * m[(r, c)]).sum();
        let total = m.norm_fro();
        if off.sqrt() <= f64::EPSILON * total.max(f64::MIN_POSITIVE) {
            let mut idx: Vec<usize> = (0..n).collect();
            idx.sort_by(|&i, &j| m[(j, j)].partial_cmp(&m[(i, i)]).unwrap_or(std::cmp::Ordering::Equal));
            let vals: Vec<f64> = idx.iter().map(|&i| m[(i, i)]).collect();
            let mut vecs = Matrix::zeros(n, n);
            for (newc, &oldc) in idx.iter().enumerate() {
                let mut col = v.col(oldc);
                normalize_sign(&mut col);
                for r in 0..n {
                    vecs[(r, newc)] = col[r];
                }
            }
            return Ok((vals, vecs));
        }
        for p in 0..n {
            for q in p + 1..n {
                let apq = m[(p, q)];
                if apq.abs() < f64::MIN_POSITIVE {
                    continue;
                }
                let theta = (m[(q, q)] - m[(p, p)]) / (2.0 * apq);
                let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
                let t = if theta == 0.0 { 1.0 } else { t };
                let c = 1.0 / (t * t + 1.0).sqrt();
                let s = t * c;
                for k in 0..n {
                    let mkp = m[(k, p)];
                    let mkq = m[(k, q)];
                    m[(k, p)] = c * mkp - s * mkq;
                    m[(k, q)] = s * mkp + c * mkq;
                }
                for k in 0..n {
                    let mpk = m[(p, k)];
                    let mqk = m[(q, k)];
                    m[(p, k)] = c * mpk - s * mqk;
                    m[(q, k)] = s * mpk + c * mqk;
                }
                for k in 0..n {
                    let vkp = v[(k, p)];
                    let vkq = v[(k, q)];
                    v[(k, p)] = c * vkp - s * vkq;
                    v[(k, q)] = s * vkp + c * vkq;
                }
            }
        }
    }
    Err(LinalgError::NoConvergence)
}

/// Reduces to upper Hessenberg form in place (Gaussian elimination with pivoting).
fn hessenberg(a: &mut Matrix) {
    let n = a.rows;
    for m in 1..n.saturating_sub(1) {
        let mut x: f64 = 0.0;
        let mut i = m;
        for j in m..n {
            if a[(j, m - 1)].abs() > x.abs() {
                x = a[(j, m - 1)];
                i = j;
            }
        }
        if i != m {
            for j in m - 1..n {
                let t = a[(i, j)];
                a[(i, j)] = a[(m, j)];
                a[(m, j)] = t;
            }
            for j in 0..n {
                let t = a[(j, i)];
                a[(j, i)] = a[(j, m)];
                a[(j, m)] = t;
            }
        }
        if x != 0.0 {
            for i in m + 1..n {
                let mut y = a[(i, m - 1)];
                if y != 0.0 {
                    y /= x;
                    a[(i, m - 1)] = y;
                    for j in m..n {
                        let v = a[(m, j)];
                        a[(i, j)] -= y * v;
                    }
                    for j in 0..n {
                        let v = a[(j, i)];
                        a[(j, m)] += y * v;
                    }
                }
            }
        }
    }
    for i in 2..n {
        for j in 0..i - 1 {
            a[(i, j)] = 0.0;
        }
    }
}

/// Eigenvalues of an upper Hessenberg matrix (Francis double-shift QR, after EISPACK hqr).
fn hqr(a: &mut Matrix) -> Result<Vec<(f64, f64)>> {
    let n = a.rows;
    let mut wr = vec![0.0; n];
    let mut wi = vec![0.0; n];
    let mut anorm = 0.0;
    for i in 0..n {
        for j in i.saturating_sub(1)..n {
            anorm += a[(i, j)].abs();
        }
    }
    let mut nn = n as isize - 1;
    let mut t = 0.0;
    while nn >= 0 {
        let mut its = 0;
        loop {
            let mut l = nn;
            while l >= 1 {
                let s = a[(l as usize - 1, l as usize - 1)].abs() + a[(l as usize, l as usize)].abs();
                let s = if s == 0.0 { anorm } else { s };
                if a[(l as usize, l as usize - 1)].abs() + s == s {
                    a[(l as usize, l as usize - 1)] = 0.0;
                    break;
                }
                l -= 1;
            }
            let nnu = nn as usize;
            let x = a[(nnu, nnu)];
            if l == nn {
                wr[nnu] = x + t;
                wi[nnu] = 0.0;
                nn -= 1;
                break;
            }
            let y = a[(nnu - 1, nnu - 1)];
            let w = a[(nnu, nnu - 1)] * a[(nnu - 1, nnu)];
            if l == nn - 1 {
                let p = 0.5 * (y - x);
                let q = p * p + w;
                let z = q.abs().sqrt();
                let x = x + t;
                if q >= 0.0 {
                    let z = p + if p >= 0.0 { z.abs() } else { -z.abs() };
                    wr[nnu - 1] = x + z;
                    wr[nnu] = if z != 0.0 { x - w / z } else { x + z };
                    wi[nnu - 1] = 0.0;
                    wi[nnu] = 0.0;
                } else {
                    wr[nnu - 1] = x + p;
                    wr[nnu] = x + p;
                    wi[nnu - 1] = -z;
                    wi[nnu] = z;
                }
                nn -= 2;
                break;
            }
            if its == 60 {
                return Err(LinalgError::NoConvergence);
            }
            let (mut x, mut y, mut w) = (x, y, w);
            if its == 10 || its == 20 {
                t += x;
                for i in 0..=nnu {
                    a[(i, i)] -= x;
                }
                let s = a[(nnu, nnu - 1)].abs() + a[(nnu - 1, nnu - 2)].abs();
                x = 0.75 * s;
                y = x;
                w = -0.4375 * s * s;
            }
            its += 1;
            let mut m = nn - 2;
            let (mut p, mut q, mut r);
            loop {
                let mu = m as usize;
                let z = a[(mu, mu)];
                let rr = x - z;
                let ss = y - z;
                p = (rr * ss - w) / a[(mu + 1, mu)] + a[(mu, mu + 1)];
                q = a[(mu + 1, mu + 1)] - z - rr - ss;
                r = a[(mu + 2, mu + 1)];
                let s = p.abs() + q.abs() + r.abs();
                p /= s;
                q /= s;
                r /= s;
                if m == l {
                    break;
                }
                let u = a[(mu, mu - 1)].abs() * (q.abs() + r.abs());
                let v = p.abs() * (a[(mu - 1, mu - 1)].abs() + z.abs() + a[(mu + 1, mu + 1)].abs());
                if u + v == v {
                    break;
                }
                m -= 1;
            }
            let mu = m as usize;
            for i in mu + 2..=nnu {
                a[(i, i - 2)] = 0.0;
                if i != mu + 2 {
                    a[(i, i - 3)] = 0.0;
                }
            }
            let mut k = mu;
            while k < nnu {
                if k != mu {
                    p = a[(k, k - 1)];
                    q = a[(k + 1, k - 1)];
                    r = 0.0;
                    if k + 1 != nnu {
                        r = a[(k + 2, k - 1)];
                    }
                    x = p.abs() + q.abs() + r.abs();
                    if x != 0.0 {
                        p /= x;
                        q /= x;
                        r /= x;
                    }
                }
                let s0 = (p * p + q * q + r * r).sqrt();
                let s = if p >= 0.0 { s0 } else { -s0 };
                if s != 0.0 {
                    if k == mu {
                        if l != m {
                            a[(k, k - 1)] = -a[(k, k - 1)];
                        }
                    } else {
                        a[(k, k - 1)] = -s * x;
                    }
                    p += s;
                    x = p / s;
                    y = q / s;
                    let z = r / s;
                    q /= p;
                    r /= p;
                    for j in k..=nnu {
                        let mut pp = a[(k, j)] + q * a[(k + 1, j)];
                        if k + 1 != nnu {
                            pp += r * a[(k + 2, j)];
                            a[(k + 2, j)] -= pp * z;
                        }
                        a[(k + 1, j)] -= pp * y;
                        a[(k, j)] -= pp * x;
                    }
                    let mmin = if nnu < k + 3 { nnu } else { k + 3 };
                    for i in l as usize..=mmin {
                        let mut pp = x * a[(i, k)] + y * a[(i, k + 1)];
                        if k + 1 != nnu {
                            pp += z * a[(i, k + 2)];
                            a[(i, k + 2)] -= pp * r;
                        }
                        a[(i, k + 1)] -= pp * q;
                        a[(i, k)] -= pp;
                    }
                }
                k += 1;
            }
            if l >= nn - 1 {
                break;
            }
        }
    }
    Ok(wr.into_iter().zip(wi).collect())
}

// ---------------------------------------------------------------------------------------------
// SVD (one-sided Jacobi)
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Svd {
    /// m x k left singular vectors
    pub u: Matrix,
    /// singular values, descending (k = min(m, n))
    pub s: Vec<f64>,
    /// n x k right singular vectors
    pub v: Matrix,
}

impl Svd {
    pub fn new(a: &Matrix) -> Result<Svd> {
        // Work on the tall orientation
        if a.rows < a.cols {
            let t = Svd::new(&a.transpose())?;
            return Ok(Svd { u: t.v, s: t.s, v: t.u });
        }
        let (m, n) = (a.rows, a.cols);
        let mut u = a.clone();
        let mut v = Matrix::identity(n);
        for _sweep in 0..80 {
            let mut rotated = false;
            for p in 0..n {
                for q in p + 1..n {
                    let (mut alpha, mut beta, mut gamma) = (0.0, 0.0, 0.0);
                    for i in 0..m {
                        let up = u[(i, p)];
                        let uq = u[(i, q)];
                        alpha += up * up;
                        beta += uq * uq;
                        gamma += up * uq;
                    }
                    if gamma.abs() <= f64::EPSILON * (alpha * beta).sqrt() || gamma == 0.0 {
                        continue;
                    }
                    rotated = true;
                    let zeta = (beta - alpha) / (2.0 * gamma);
                    let t = zeta.signum() / (zeta.abs() + (1.0 + zeta * zeta).sqrt());
                    let t = if zeta == 0.0 { 1.0 } else { t };
                    let c = 1.0 / (1.0 + t * t).sqrt();
                    let s = c * t;
                    for i in 0..m {
                        let up = u[(i, p)];
                        let uq = u[(i, q)];
                        u[(i, p)] = c * up - s * uq;
                        u[(i, q)] = s * up + c * uq;
                    }
                    for i in 0..n {
                        let vp = v[(i, p)];
                        let vq = v[(i, q)];
                        v[(i, p)] = c * vp - s * vq;
                        v[(i, q)] = s * vp + c * vq;
                    }
                }
            }
            if !rotated {
                let mut sv: Vec<(f64, usize)> = (0..n).map(|j| ((0..m).map(|i| u[(i, j)] * u[(i, j)]).sum::<f64>().sqrt(), j)).collect();
                sv.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
                let mut uo = Matrix::zeros(m, n);
                let mut vo = Matrix::zeros(n, n);
                let mut s = Vec::with_capacity(n);
                for (k, (sig, j)) in sv.iter().enumerate() {
                    s.push(*sig);
                    for i in 0..m {
                        uo[(i, k)] = if *sig > 0.0 { u[(i, *j)] / sig } else { 0.0 };
                    }
                    for i in 0..n {
                        vo[(i, k)] = v[(i, *j)];
                    }
                }
                return Ok(Svd { u: uo, s, v: vo });
            }
        }
        Err(LinalgError::NoConvergence)
    }
}

// ---------------------------------------------------------------------------------------------
// Applied models
// ---------------------------------------------------------------------------------------------

/// Validates a row-stochastic transition matrix (rows sum to 1, entries in [0, 1]).
pub fn check_stochastic(p: &Matrix) -> Result<()> {
    p.require_square("Markov chain")?;
    for r in 0..p.rows {
        let row = p.row(r);
        if row.iter().any(|x| *x < -1e-12 || *x > 1.0 + 1e-12 || !x.is_finite()) {
            return Err(LinalgError::Invalid(format!("row {} has a probability outside [0, 1]", r + 1)));
        }
        let s: f64 = row.iter().sum();
        if (s - 1.0).abs() > 1e-9 {
            return Err(LinalgError::Invalid(format!("row {} sums to {s}, not 1", r + 1)));
        }
    }
    Ok(())
}

/// Stationary distribution π of a Markov chain (π P = π, Σπ = 1).
pub fn markov_stationary(p: &Matrix) -> Result<Vec<f64>> {
    check_stochastic(p)?;
    let n = p.rows;
    // (P^T - I) π = 0 with the last equation replaced by Σπ = 1
    let mut a = p.transpose();
    for i in 0..n {
        a[(i, i)] -= 1.0;
    }
    for c in 0..n {
        a[(n - 1, c)] = 1.0;
    }
    let mut b = vec![0.0; n];
    b[n - 1] = 1.0;
    a.solve(&b).map_err(|_| LinalgError::Invalid("the chain has no unique stationary distribution (reducible)".into()))
}

/// Distribution after `steps` transitions from `start`.
pub fn markov_distribution(p: &Matrix, start: &[f64], steps: u64) -> Result<Vec<f64>> {
    check_stochastic(p)?;
    if start.len() != p.rows {
        return Err(LinalgError::Shape("start distribution length".into()));
    }
    let pk = p.pow(steps)?;
    Ok((0..p.cols).map(|c| (0..p.rows).map(|r| start[r] * pk[(r, c)]).sum()).collect())
}

/// Absorbing chain analysis: for transient states, expected steps to absorption and the
/// absorption probability matrix B = N R (N = (I - Q)^-1).
pub fn markov_absorbing(p: &Matrix) -> Result<(Vec<usize>, Vec<usize>, Vec<f64>, Matrix)> {
    check_stochastic(p)?;
    let n = p.rows;
    let absorbing: Vec<usize> = (0..n).filter(|&i| (p[(i, i)] - 1.0).abs() < 1e-12).collect();
    let transient: Vec<usize> = (0..n).filter(|i| !absorbing.contains(i)).collect();
    if absorbing.is_empty() {
        return Err(LinalgError::Invalid("the chain has no absorbing state".into()));
    }
    let t = transient.len();
    let mut i_q = Matrix::identity(t);
    for (a, &i) in transient.iter().enumerate() {
        for (b, &j) in transient.iter().enumerate() {
            i_q[(a, b)] -= p[(i, j)];
        }
    }
    let nmat = i_q.inverse()?;
    let steps: Vec<f64> = (0..t).map(|r| nmat.row(r).iter().sum()).collect();
    let mut r = Matrix::zeros(t, absorbing.len());
    for (a, &i) in transient.iter().enumerate() {
        for (b, &j) in absorbing.iter().enumerate() {
            r[(a, b)] = p[(i, j)];
        }
    }
    Ok((transient, absorbing, steps, nmat.mul(&r)?))
}

/// Leontief input-output model: total output x = (I - A)^-1 d. Returns (x, Leontief inverse).
pub fn leontief(a: &Matrix, demand: &[f64]) -> Result<(Vec<f64>, Matrix)> {
    a.require_square("Leontief model")?;
    if demand.len() != a.rows {
        return Err(LinalgError::Shape("final demand length must equal the number of sectors".into()));
    }
    let mut i_a = Matrix::identity(a.rows);
    for i in 0..a.rows {
        for j in 0..a.cols {
            i_a[(i, j)] -= a[(i, j)];
        }
    }
    let inv = i_a.inverse()?;
    let x = inv.mul_vec(demand)?;
    if x.iter().any(|v| *v < -1e-9) {
        return Err(LinalgError::Invalid("the technology matrix is not productive (negative output)".into()));
    }
    Ok((x, inv))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol * (1.0 + b.abs())
    }

    #[test]
    fn qr_of_any_shape() {
        for rows in [
            vec![vec![1.0, 2.0, 3.0, 4.0], vec![2.0, 1.0, 0.0, 5.0]],
            vec![vec![1.0, 2.0], vec![3.0, 4.0], vec![5.0, 7.0]],
            vec![vec![2.0, 1.0], vec![1.0, 3.0]],
            vec![vec![3.0, 4.0, 5.0]],
        ] {
            let a = Matrix::from_rows(&rows).unwrap();
            let qr = a.qr();
            let back = qr.q().mul(&qr.r()).unwrap();
            for (i, row) in rows.iter().enumerate() {
                for (j, v) in row.iter().enumerate() {
                    assert!(close(back[(i, j)], *v, 1e-12), "{rows:?}");
                }
            }
        }
    }

    #[test]
    fn lu_solve_inverse_det() {
        let a = Matrix::from_rows(&[vec![2.0, 1.0, 1.0], vec![4.0, -6.0, 0.0], vec![-2.0, 7.0, 2.0]]).unwrap();
        let x = a.solve(&[5.0, -2.0, 9.0]).unwrap();
        assert!(close(x[0], 1.0, 1e-12) && close(x[1], 1.0, 1e-12) && close(x[2], 2.0, 1e-12));
        assert!(close(a.det().unwrap(), -16.0, 1e-12));
        let inv = a.inverse().unwrap();
        let id = a.mul(&inv).unwrap();
        for r in 0..3 {
            for c in 0..3 {
                assert!((id[(r, c)] - if r == c { 1.0 } else { 0.0 }).abs() < 1e-12);
            }
        }
        let s = Matrix::from_rows(&[vec![1.0, 2.0], vec![2.0, 4.0]]).unwrap();
        assert_eq!(s.det().unwrap(), 0.0);
        assert_eq!(s.inverse().unwrap_err(), LinalgError::Singular);
    }

    #[test]
    fn least_squares_line() {
        // y = 1 + 2x exactly
        let a = Matrix::from_rows(&[vec![1.0, 0.0], vec![1.0, 1.0], vec![1.0, 2.0], vec![1.0, 3.0]]).unwrap();
        let x = a.solve(&[1.0, 3.0, 5.0, 7.0]).unwrap();
        assert!(close(x[0], 1.0, 1e-12) && close(x[1], 2.0, 1e-12));
        let q = a.qr().q();
        let r = a.qr().r();
        let back = q.mul(&r).unwrap();
        assert!(back.sub(&a).unwrap().norm_fro() < 1e-12);
    }

    #[test]
    fn cholesky_roundtrip() {
        let a = Matrix::from_rows(&[vec![4.0, 12.0, -16.0], vec![12.0, 37.0, -43.0], vec![-16.0, -43.0, 98.0]]).unwrap();
        let l = a.cholesky().unwrap();
        assert!(close(l[(0, 0)], 2.0, 1e-12) && close(l[(1, 0)], 6.0, 1e-12) && close(l[(2, 2)], 3.0, 1e-12));
        assert!(Matrix::from_rows(&[vec![1.0, 2.0], vec![2.0, 1.0]]).unwrap().cholesky().is_err());
    }

    #[test]
    fn eigen_symmetric_and_general() {
        let a = Matrix::from_rows(&[vec![2.0, 1.0], vec![1.0, 2.0]]).unwrap();
        let (vals, vecs) = a.eig_symmetric().unwrap();
        assert!(close(vals[0], 3.0, 1e-13) && close(vals[1], 1.0, 1e-13));
        assert!(close(f64::abs(vecs[(0, 0)]), std::f64::consts::FRAC_1_SQRT_2, 1e-12));

        // Rotation-like matrix: eigenvalues 1 ± 2i
        let b = Matrix::from_rows(&[vec![1.0, -2.0], vec![2.0, 1.0]]).unwrap();
        let ev = b.eigenvalues().unwrap();
        assert!(ev.iter().all(|(re, im)| close(*re, 1.0, 1e-12) && close(im.abs(), 2.0, 1e-12)));

        // Companion matrix of (x-1)(x-2)(x-3) = x^3 - 6x^2 + 11x - 6
        let c = Matrix::from_rows(&[vec![6.0, -11.0, 6.0], vec![1.0, 0.0, 0.0], vec![0.0, 1.0, 0.0]]).unwrap();
        let ev = c.eigenvalues().unwrap();
        let re: Vec<f64> = ev.iter().map(|e| e.0).collect();
        assert!(close(re[0], 3.0, 1e-10) && close(re[1], 2.0, 1e-10) && close(re[2], 1.0, 1e-10));
        let v = c.eigenvector(2.0).unwrap();
        let cv = c.mul_vec(&v).unwrap();
        for i in 0..3 {
            assert!((cv[i] - 2.0 * v[i]).abs() < 1e-9);
        }
    }

    #[test]
    fn svd_rank_pinv_expm() {
        let a = Matrix::from_rows(&[vec![3.0, 2.0, 2.0], vec![2.0, 3.0, -2.0]]).unwrap();
        let s = a.svd().unwrap();
        assert!(close(s.s[0], 5.0, 1e-12) && close(s.s[1], 3.0, 1e-12));
        let r = Matrix::from_rows(&[vec![1.0, 2.0], vec![2.0, 4.0], vec![3.0, 6.0]]).unwrap();
        assert_eq!(r.rank().unwrap(), 1);
        let p = a.pinv().unwrap();
        let apa = a.mul(&p).unwrap().mul(&a).unwrap();
        assert!(apa.sub(&a).unwrap().norm_fro() < 1e-12);
        // exp([[0,1],[-1,0]] t) is a rotation
        let rot = Matrix::from_rows(&[vec![0.0, 1.0], vec![-1.0, 0.0]]).unwrap().expm().unwrap();
        assert!(close(rot[(0, 0)], 1f64.cos(), 1e-13) && close(rot[(0, 1)], 1f64.sin(), 1e-13));
        assert!(close(Matrix::diag(&[2.0]).expm().unwrap()[(0, 0)], 2f64.exp(), 1e-14));
    }

    #[test]
    fn markov_and_leontief() {
        let p = Matrix::from_rows(&[vec![0.9, 0.1], vec![0.5, 0.5]]).unwrap();
        let pi = markov_stationary(&p).unwrap();
        assert!(close(pi[0], 5.0 / 6.0, 1e-13) && close(pi[1], 1.0 / 6.0, 1e-13));
        let d = markov_distribution(&p, &[1.0, 0.0], 1).unwrap();
        assert!(close(d[0], 0.9, 1e-15));
        assert!(markov_stationary(&Matrix::from_rows(&[vec![0.5, 0.6], vec![0.5, 0.5]]).unwrap()).is_err());

        // Gambler's ruin with 3 states (0 and 2 absorbing)
        let g = Matrix::from_rows(&[vec![1.0, 0.0, 0.0], vec![0.5, 0.0, 0.5], vec![0.0, 0.0, 1.0]]).unwrap();
        let (tr, ab, steps, b) = markov_absorbing(&g).unwrap();
        assert_eq!(tr, vec![1]);
        assert_eq!(ab, vec![0, 2]);
        assert!(close(steps[0], 1.0, 1e-12) && close(b[(0, 0)], 0.5, 1e-12));

        let a = Matrix::from_rows(&[vec![0.2, 0.3], vec![0.4, 0.1]]).unwrap();
        let (x, _) = leontief(&a, &[100.0, 200.0]).unwrap();
        // (I-A) x = d
        assert!(close(0.8 * x[0] - 0.3 * x[1], 100.0, 1e-12));
        assert!(close(-0.4 * x[0] + 0.9 * x[1], 200.0, 1e-12));
    }
}
