//! Indexing, indexed assignment and deletion on column-major storage.

use crate::value::{check_size, CellArray, Class, MValue, Matrix};

/// One subscript.
#[derive(Clone, Debug)]
pub enum Index {
    /// `:`
    All,
    /// zero-based positions, plus the shape of the subscript array
    List { pos: Vec<usize>, rows: usize, cols: usize, mask: bool },
}

impl Index {
    pub fn from_value(v: &MValue) -> Result<Index, String> {
        let m = v.num().map_err(|_| "subscripts must be numbers or logical values".to_string())?;
        if m.class == Class::Logical {
            let pos: Vec<usize> = (0..m.len()).filter(|&i| m.re[i] != 0.0).collect();
            let n = pos.len();
            let row = m.rows == 1;
            return Ok(Index::List { pos, rows: if row { 1 } else { n }, cols: if row { n } else { 1 }, mask: true });
        }
        let mut pos = Vec::with_capacity(m.len());
        for &x in &m.re {
            if !(x >= 1.0 && x.fract() == 0.0 && x <= 1e9) {
                return Err(format!("index {x} is not a positive whole number"));
            }
            pos.push(x as usize - 1);
        }
        Ok(Index::List { pos, rows: m.rows, cols: m.cols, mask: false })
    }

    fn positions(&self, extent: usize) -> Vec<usize> {
        match self {
            Index::All => (0..extent).collect(),
            Index::List { pos, .. } => pos.clone(),
        }
    }
}

fn out_of_bounds(i: usize, n: usize) -> String {
    format!("index {} is out of bounds (the array has {n})", i + 1)
}

/// Extra trailing subscripts are allowed only when they select the single page.
fn two(idx: &[Index]) -> Result<(), String> {
    for extra in idx.iter().skip(2) {
        if let Index::List { pos, .. } = extra {
            if pos.iter().any(|&p| p != 0) {
                return Err("arrays have at most two dimensions".into());
            }
        }
    }
    Ok(())
}

pub fn get<T: Clone>(data: &[T], rows: usize, cols: usize, idx: &[Index]) -> Result<(Vec<T>, usize, usize), String> {
    match idx.len() {
        0 => Ok((data.to_vec(), rows, cols)),
        1 => {
            let n = data.len();
            match &idx[0] {
                Index::All => Ok((data.to_vec(), n, usize::from(n > 0))),
                Index::List { pos, rows: ir, cols: ic, mask } => {
                    check_size(pos.len(), 1)?;
                    let mut out = Vec::with_capacity(pos.len());
                    for &p in pos {
                        out.push(data.get(p).ok_or_else(|| out_of_bounds(p, n))?.clone());
                    }
                    let count = out.len();
                    let index_is_vector = *ir == 1 || *ic == 1;
                    // a mask, or a vector indexed by a vector, keeps the source's orientation
                    let keeps_orientation = *mask || (index_is_vector && (rows == 1 || cols == 1));
                    let (r, c) = if !keeps_orientation {
                        (*ir, *ic)
                    } else if rows == 1 {
                        (1, count)
                    } else {
                        (count, 1)
                    };
                    Ok((out, r, c))
                }
            }
        }
        _ => {
            two(idx)?;
            let rs = idx[0].positions(rows);
            let cs = idx[1].positions(cols);
            let n = check_size(rs.len(), cs.len())?;
            if let Some(&r) = rs.iter().find(|&&r| r >= rows) {
                return Err(out_of_bounds(r, rows));
            }
            if let Some(&c) = cs.iter().find(|&&c| c >= cols) {
                return Err(out_of_bounds(c, cols));
            }
            let mut out = Vec::with_capacity(n);
            for &c in &cs {
                for &r in &rs {
                    out.push(data[c * rows + r].clone());
                }
            }
            Ok((out, rs.len(), cs.len()))
        }
    }
}

fn resize<T: Clone>(data: &mut Vec<T>, rows: &mut usize, cols: &mut usize, new_rows: usize, new_cols: usize, fill: &T) -> Result<(), String> {
    if new_rows == *rows && new_cols == *cols {
        return Ok(());
    }
    let n = check_size(new_rows, new_cols)?;
    let mut out = vec![fill.clone(); n];
    for c in 0..(*cols).min(new_cols) {
        for r in 0..(*rows).min(new_rows) {
            out[c * new_rows + r] = data[c * *rows + r].clone();
        }
    }
    *data = out;
    *rows = new_rows;
    *cols = new_cols;
    Ok(())
}

pub fn set<T: Clone>(data: &mut Vec<T>, rows: &mut usize, cols: &mut usize, idx: &[Index], src: &[T], fill: T) -> Result<(), String> {
    match idx.len() {
        0 => Err("missing subscript".into()),
        1 => {
            let pos = idx[0].positions(data.len());
            if src.len() != 1 && src.len() != pos.len() {
                return Err(format!("cannot assign {} values to {} elements", src.len(), pos.len()));
            }
            if let Some(&max) = pos.iter().max() {
                if max >= data.len() {
                    let (nr, nc) = if *rows == 1 || (*rows == 0 && *cols == 0) {
                        (1, max + 1)
                    } else if *cols == 1 {
                        (max + 1, 1)
                    } else {
                        return Err("a linear index cannot grow a matrix; use row and column subscripts".into());
                    };
                    resize(data, rows, cols, nr, nc, &fill)?;
                }
            }
            for (k, &p) in pos.iter().enumerate() {
                data[p] = src[if src.len() == 1 { 0 } else { k }].clone();
            }
            Ok(())
        }
        _ => {
            two(idx)?;
            // `:` on an empty array takes its length from the values being assigned
            let rs = match &idx[0] {
                Index::All if *rows == 0 => (0..match &idx[1] {
                    Index::List { pos, .. } if !pos.is_empty() => src.len() / pos.len(),
                    _ => src.len(),
                })
                    .collect(),
                other => other.positions(*rows),
            };
            let cs = match &idx[1] {
                Index::All if *cols == 0 => (0..if rs.is_empty() { 0 } else { src.len() / rs.len() }).collect(),
                other => other.positions(*cols),
            };
            let count = check_size(rs.len(), cs.len())?;
            if src.len() != 1 && src.len() != count {
                return Err(format!("cannot assign {} values to a {}x{} block", src.len(), rs.len(), cs.len()));
            }
            let nr = rs.iter().max().map_or(*rows, |m| (*rows).max(m + 1));
            let nc = cs.iter().max().map_or(*cols, |m| (*cols).max(m + 1));
            resize(data, rows, cols, nr, nc, &fill)?;
            let mut k = 0;
            for &c in &cs {
                for &r in &rs {
                    data[c * *rows + r] = src[if src.len() == 1 { 0 } else { k }].clone();
                    k += 1;
                }
            }
            Ok(())
        }
    }
}

pub fn delete<T: Clone>(data: &mut Vec<T>, rows: &mut usize, cols: &mut usize, idx: &[Index]) -> Result<(), String> {
    match idx.len() {
        1 => {
            if matches!(idx[0], Index::All) {
                data.clear();
                *rows = 0;
                *cols = 0;
                return Ok(());
            }
            let drop: std::collections::HashSet<usize> = idx[0].positions(data.len()).into_iter().collect();
            if let Some(&p) = drop.iter().find(|&&p| p >= data.len()) {
                return Err(out_of_bounds(p, data.len()));
            }
            let column = *cols == 1 && *rows != 1;
            let kept: Vec<T> = data.iter().enumerate().filter(|(i, _)| !drop.contains(i)).map(|(_, v)| v.clone()).collect();
            let n = kept.len();
            *data = kept;
            (*rows, *cols) = if column { (n, 1) } else { (1, n) };
            Ok(())
        }
        2 => {
            let covers = |i: &Index, extent: usize| match i {
                Index::All => true,
                Index::List { pos, .. } => (0..extent).all(|k| pos.contains(&k)),
            };
            let (r0, c0) = (*rows, *cols);
            if covers(&idx[0], r0) {
                let drop = idx[1].positions(c0);
                let keep: Vec<usize> = (0..c0).filter(|c| !drop.contains(c)).collect();
                let mut out = Vec::with_capacity(r0 * keep.len());
                for &c in &keep {
                    out.extend_from_slice(&data[c * r0..(c + 1) * r0]);
                }
                *data = out;
                *cols = keep.len();
                Ok(())
            } else if covers(&idx[1], c0) {
                let drop = idx[0].positions(r0);
                let keep: Vec<usize> = (0..r0).filter(|r| !drop.contains(r)).collect();
                let mut out = Vec::with_capacity(keep.len() * c0);
                for c in 0..c0 {
                    for &r in &keep {
                        out.push(data[c * r0 + r].clone());
                    }
                }
                *data = out;
                *rows = keep.len();
                Ok(())
            } else {
                Err("only whole rows or columns can be deleted".into())
            }
        }
        _ => Err("only whole rows or columns can be deleted".into()),
    }
}

// ---- on values ---------------------------------------------------------------------------------

pub fn index_value(v: &MValue, idx: &[Index]) -> Result<MValue, String> {
    match v {
        MValue::Num(m) => {
            let (re, r, c) = get(&m.re, m.rows, m.cols, idx)?;
            let im = match &m.im {
                Some(im) => Some(get(im, m.rows, m.cols, idx)?.0),
                None => None,
            };
            Ok(MValue::Num(Matrix { rows: r, cols: c, re, im, class: m.class }))
        }
        MValue::Cell(a) => {
            let (data, rows, cols) = get(&a.data, a.rows, a.cols, idx)?;
            Ok(MValue::Cell(CellArray { rows, cols, data }))
        }
        other => {
            let all_first =
                idx.iter().all(|i| matches!(i, Index::List { pos, .. } if pos.iter().all(|&p| p == 0) && pos.len() == 1) || matches!(i, Index::All));
            if all_first {
                Ok(other.clone())
            } else {
                Err(format!("a {} is a single value and cannot be indexed like an array", other.class_name()))
            }
        }
    }
}

/// `target(idx) = value` for numeric and cell arrays.
pub fn assign_value(target: &mut MValue, idx: &[Index], value: &MValue) -> Result<(), String> {
    // an empty [] target takes the type of what is stored in it
    if matches!(target, MValue::Num(m) if m.is_empty() && m.class == Class::Double) {
        match value {
            MValue::Cell(_) => *target = MValue::Cell(CellArray { rows: 0, cols: 0, data: Vec::new() }),
            MValue::Num(v) => {
                if let MValue::Num(m) = target {
                    m.class = v.class;
                }
            }
            _ => {}
        }
    }
    match (target, value) {
        (MValue::Num(m), MValue::Num(v)) => {
            if m.class != v.class {
                m.class = Class::Double;
            }
            if v.im.is_some() && m.im.is_none() {
                m.im = Some(vec![0.0; m.len()]);
            }
            if let Some(im) = &mut m.im {
                let (mut r, mut c) = (m.rows, m.cols);
                let src = v.im.clone().unwrap_or_else(|| vec![0.0; v.len()]);
                set(im, &mut r, &mut c, idx, &src, 0.0)?;
            }
            set(&mut m.re, &mut m.rows, &mut m.cols, idx, &v.re, 0.0)
        }
        (MValue::Cell(a), MValue::Cell(v)) => set(&mut a.data, &mut a.rows, &mut a.cols, idx, &v.data, MValue::empty()),
        (MValue::Cell(a), v) => set(&mut a.data, &mut a.rows, &mut a.cols, idx, std::slice::from_ref(v), MValue::empty()),
        (t, v) => Err(format!("cannot store a {} in a {}", v.class_name(), t.class_name())),
    }
}

pub fn delete_value(target: &mut MValue, idx: &[Index]) -> Result<(), String> {
    match target {
        MValue::Num(m) => {
            if let Some(im) = &mut m.im {
                let (mut r, mut c) = (m.rows, m.cols);
                delete(im, &mut r, &mut c, idx)?;
            }
            delete(&mut m.re, &mut m.rows, &mut m.cols, idx)
        }
        MValue::Cell(a) => delete(&mut a.data, &mut a.rows, &mut a.cols, idx),
        other => Err(format!("cannot delete elements of a {}", other.class_name())),
    }
}
