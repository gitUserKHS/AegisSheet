//! MATLAB `.mat` files, level 5 (the format of `save` before v7.3): numeric, logical and char
//! arrays of any number of dimensions, cell arrays and structs, with optional zlib-compressed elements.

use crate::nd;
use crate::value::{CellArray, Class, MValue, Matrix, StructArray, StructValue, MAX_ELEMENTS};

const MI_INT8: u32 = 1;
const MI_UINT8: u32 = 2;
const MI_INT16: u32 = 3;
const MI_UINT16: u32 = 4;
const MI_INT32: u32 = 5;
const MI_UINT32: u32 = 6;
const MI_SINGLE: u32 = 7;
const MI_DOUBLE: u32 = 9;
const MI_INT64: u32 = 12;
const MI_UINT64: u32 = 13;
const MI_MATRIX: u32 = 14;
const MI_COMPRESSED: u32 = 15;
const MI_UTF8: u32 = 16;
const MI_UTF16: u32 = 17;

const MX_CELL: u8 = 1;
const MX_STRUCT: u8 = 2;
const MX_CHAR: u8 = 4;
const MX_SPARSE: u8 = 5;
const MX_DOUBLE: u8 = 6;
const MX_UINT8: u8 = 9;

const FLAG_COMPLEX: u32 = 0x0800;
const FLAG_LOGICAL: u32 = 0x0200;

const MAX_BYTES: usize = 256 << 20;
const MAX_DEPTH: usize = 32;

// ---- reading ---------------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
    little: bool,
}

fn bad() -> String {
    "the .mat file is damaged".to_string()
}

impl<'a> Cursor<'a> {
    fn done(&self) -> bool {
        self.pos + 8 > self.data.len()
    }

    fn u32(&self, at: usize) -> Result<u32, String> {
        let b: [u8; 4] = self.data.get(at..at + 4).ok_or_else(bad)?.try_into().map_err(|_| bad())?;
        Ok(if self.little { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    }

    /// The next data element: its type and payload.
    fn element(&mut self) -> Result<(u32, &'a [u8]), String> {
        let first = self.u32(self.pos)?;
        let (kind, size, start, next) = if first >> 16 != 0 {
            // small element: type and size share the tag
            let size = (first >> 16) as usize;
            if size > 4 {
                return Err(bad());
            }
            (first & 0xFFFF, size, self.pos + 4, self.pos + 8)
        } else {
            let size = self.u32(self.pos + 4)? as usize;
            let start = self.pos + 8;
            let padded = if first == MI_COMPRESSED { size } else { size.checked_add(7).ok_or_else(bad)? / 8 * 8 };
            (first, size, start, start.checked_add(padded).ok_or_else(bad)?)
        };
        let payload = self.data.get(start..start.checked_add(size).ok_or_else(bad)?).ok_or_else(bad)?;
        self.pos = next.min(self.data.len());
        Ok((kind, payload))
    }

    fn numbers(&self, kind: u32, bytes: &[u8]) -> Result<Vec<f64>, String> {
        let width = match kind {
            MI_INT8 | MI_UINT8 | MI_UTF8 => 1,
            MI_INT16 | MI_UINT16 | MI_UTF16 => 2,
            MI_INT32 | MI_UINT32 | MI_SINGLE => 4,
            MI_DOUBLE | MI_INT64 | MI_UINT64 => 8,
            _ => return Err(format!("unsupported data type {kind} in the .mat file")),
        };
        if bytes.len() / width > MAX_ELEMENTS {
            return Err("an array in the file is too large".into());
        }
        let little = self.little;
        Ok(bytes
            .chunks_exact(width)
            .map(|c| {
                let mut b = [0u8; 8];
                if little {
                    b[..width].copy_from_slice(c);
                } else {
                    for (i, v) in c.iter().rev().enumerate() {
                        b[i] = *v;
                    }
                }
                let u = u64::from_le_bytes(b);
                match kind {
                    MI_INT8 => f64::from(u as u8 as i8),
                    MI_INT16 => f64::from(u as u16 as i16),
                    MI_INT32 => f64::from(u as u32 as i32),
                    MI_INT64 => u as i64 as f64,
                    MI_SINGLE => f64::from(f32::from_bits(u as u32)),
                    MI_DOUBLE => f64::from_bits(u),
                    _ => u as f64,
                }
            })
            .collect())
    }
}

fn read_matrix(data: &[u8], little: bool, depth: usize) -> Result<(String, MValue), String> {
    if depth > MAX_DEPTH {
        return Err("the .mat file is nested too deeply".into());
    }
    if data.is_empty() {
        return Ok((String::new(), MValue::empty()));
    }
    let mut c = Cursor { data, pos: 0, little };
    let (_, flag_bytes) = c.element()?;
    let flags = c.numbers(MI_UINT32, flag_bytes)?;
    let flags = *flags.first().ok_or_else(bad)? as u32;
    let class = (flags & 0xFF) as u8;
    let (kind, dim_bytes) = c.element()?;
    let dims: Vec<usize> = c.numbers(kind, dim_bytes)?.iter().map(|&d| d.max(0.0) as usize).collect();
    if dims.len() < 2 {
        return Err(bad());
    }
    let n = nd::count(&dims)?;
    let (rows, cols) = (1, n);
    let (_, name_bytes) = c.element()?;
    let name = String::from_utf8_lossy(name_bytes).into_owned();
    let value = match class {
        MX_CELL => {
            let mut items = Vec::with_capacity(n.min(1024));
            for _ in 0..n {
                let (_, payload) = c.element()?;
                items.push(read_matrix(payload, little, depth + 1)?.1);
            }
            MValue::Cell(CellArray { rows, cols, data: items })
        }
        MX_STRUCT => {
            let (kind, len_bytes) = c.element()?;
            let width = c.numbers(kind, len_bytes)?.first().copied().unwrap_or(0.0) as usize;
            let (_, names) = c.element()?;
            let fields: Vec<String> = if width == 0 {
                Vec::new()
            } else {
                names.chunks_exact(width).map(|f| String::from_utf8_lossy(f.split(|&b| b == 0).next().unwrap_or(f)).into_owned()).collect()
            };
            // a damaged count of structs without fields must not take up all the memory
            if fields.is_empty() && n > 1_000_000 {
                return Err(bad());
            }
            let mut data = Vec::with_capacity(n.min(1024));
            for _ in 0..n {
                let mut row = Vec::with_capacity(fields.len());
                for _ in &fields {
                    let (_, payload) = c.element()?;
                    row.push(read_matrix(payload, little, depth + 1)?.1);
                }
                data.push(row);
            }
            let mut keys: Vec<String> = Vec::with_capacity(fields.len());
            for f in fields {
                if keys.contains(&f) {
                    return Err(bad());
                }
                keys.push(f);
            }
            StructArray { rows, cols, keys, data }.into_value()
        }
        MX_SPARSE => return Err(format!("'{name}' is a sparse matrix, which is not supported (use full() before saving)")),
        MX_CHAR | MX_DOUBLE..=15 => {
            let (kind, payload) = if n == 0 && c.done() { (MI_DOUBLE, &[][..]) } else { c.element()? };
            let re = if class == MX_CHAR && kind == MI_UTF8 {
                String::from_utf8_lossy(payload).chars().map(|ch| f64::from(u32::from(ch))).collect()
            } else {
                c.numbers(kind, payload)?
            };
            if re.len() != n {
                return Err(bad());
            }
            let im = if flags & FLAG_COMPLEX != 0 {
                let (kind, payload) = c.element()?;
                let im = c.numbers(kind, payload)?;
                if im.len() != n {
                    return Err(bad());
                }
                Some(im)
            } else {
                None
            };
            let class = if class == MX_CHAR {
                Class::Char
            } else if flags & FLAG_LOGICAL != 0 {
                Class::Logical
            } else {
                Class::Double
            };
            MValue::Num(Matrix { rows, cols, re, im, class })
        }
        other => return Err(format!("'{name}' has an unsupported array class ({other})")),
    };
    let value = nd::shaped(value, dims)?;
    Ok((name, value))
}

pub fn read(bytes: &[u8]) -> Result<Vec<(String, MValue)>, String> {
    if bytes.len() > MAX_BYTES {
        return Err("the .mat file is too large".into());
    }
    if bytes.starts_with(b"MATLAB 7.3") {
        return Err("this is a v7.3 (HDF5) .mat file; save it with '-v7' in MATLAB".into());
    }
    if bytes.len() < 128 || !bytes.starts_with(b"MATLAB 5.0") {
        return Err("not a level-5 .mat file".into());
    }
    let little = match &bytes[126..128] {
        b"IM" => true,
        b"MI" => false,
        _ => return Err(bad()),
    };
    let mut c = Cursor { data: &bytes[128..], pos: 0, little };
    let mut out = Vec::new();
    let mut budget = MAX_BYTES;
    while !c.done() {
        let (kind, payload) = c.element()?;
        match kind {
            MI_MATRIX => out.push(read_matrix(payload, little, 0)?),
            MI_COMPRESSED => {
                // zlib: 2 header bytes, deflate data, 4 checksum bytes
                if payload.len() < 6 || payload[0] & 0x0F != 8 {
                    return Err(bad());
                }
                let inflated = aegis_io::deflate::inflate(&payload[2..], budget)?;
                budget = budget.saturating_sub(inflated.len());
                let mut inner = Cursor { data: &inflated, pos: 0, little };
                let (kind, payload) = inner.element()?;
                if kind != MI_MATRIX {
                    return Err(bad());
                }
                out.push(read_matrix(payload, little, 0)?);
            }
            _ => {}
        }
    }
    Ok(out)
}

// ---- writing ---------------------------------------------------------------------------------

fn element(out: &mut Vec<u8>, kind: u32, payload: &[u8]) {
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out.resize(out.len().div_ceil(8) * 8, 0);
}

fn matrix_element(name: &str, value: &MValue) -> Result<Vec<u8>, String> {
    if matches!(value, MValue::Str(_)) {
        // strings are kept as character arrays, which every version reads
        return matrix_element(name, &crate::strings::to_plain(value));
    }
    // a table is kept as a struct with a field for each column, which every version reads
    let size: Vec<usize> = if matches!(value, MValue::Struct(_)) { vec![1, 1] } else { value.size() };
    let value = nd::flat(value);
    let (class, flags) = match value {
        MValue::Num(m) => match m.class {
            Class::Char => (MX_CHAR, 0),
            Class::Logical => (MX_UINT8, FLAG_LOGICAL),
            Class::Double => (MX_DOUBLE, if m.is_complex() { FLAG_COMPLEX } else { 0 }),
            Class::Datetime | Class::Duration | Class::Months => {
                return Err(format!("'{name}' is a {} and cannot be saved in a .mat file; save string({name}) or its numbers instead", value.class_name()))
            }
        },
        MValue::Cell(_) => (MX_CELL, 0),
        MValue::Struct(_) | MValue::Structs(_) => (MX_STRUCT, 0),
        MValue::Func(_) | MValue::Str(_) | MValue::Map(_) | MValue::Nd(_) => return Err(format!("'{name}' is a {} and cannot be saved", value.class_name())),
    };
    let mut body = Vec::new();
    let mut head = Vec::new();
    head.extend_from_slice(&(flags | u32::from(class)).to_le_bytes());
    head.extend_from_slice(&0u32.to_le_bytes());
    element(&mut body, MI_UINT32, &head);
    let dims: Vec<u8> = size.iter().flat_map(|&d| (d as i32).to_le_bytes()).collect();
    element(&mut body, MI_INT32, &dims);
    element(&mut body, MI_INT8, name.as_bytes());
    let doubles = |v: &[f64]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    match value {
        MValue::Num(m) => match m.class {
            Class::Char => {
                let units: Vec<u8> = m.re.iter().flat_map(|&c| (c as u32 as u16).to_le_bytes()).collect();
                element(&mut body, MI_UINT16, &units);
            }
            Class::Logical => element(&mut body, MI_UINT8, &m.re.iter().map(|&x| u8::from(x != 0.0)).collect::<Vec<u8>>()),
            _ => {
                element(&mut body, MI_DOUBLE, &doubles(&m.re));
                if let Some(im) = &m.im {
                    element(&mut body, MI_DOUBLE, &doubles(im));
                }
            }
        },
        MValue::Cell(c) => {
            for item in &c.data {
                let inner = matrix_element("", item)?;
                element(&mut body, MI_MATRIX, &inner);
            }
        }
        MValue::Struct(_) | MValue::Structs(_) => {
            const WIDTH: usize = 64;
            let a = match value {
                MValue::Struct(s) => StructArray::single(StructValue { table: false, ..(**s).clone() }),
                other => StructArray::of(other).unwrap_or_default(),
            };
            element(&mut body, MI_INT32, &(WIDTH as i32).to_le_bytes());
            let mut names = vec![0u8; WIDTH * a.keys.len()];
            for (i, field) in a.keys.iter().enumerate() {
                let n = field.len().min(WIDTH - 1);
                names[i * WIDTH..i * WIDTH + n].copy_from_slice(&field.as_bytes()[..n]);
            }
            element(&mut body, MI_INT8, &names);
            for item in a.data.iter().flatten() {
                let inner = matrix_element("", item)?;
                element(&mut body, MI_MATRIX, &inner);
            }
        }
        MValue::Func(_) | MValue::Str(_) | MValue::Map(_) | MValue::Nd(_) => {}
    }
    if body.len() > MAX_BYTES {
        return Err(format!("'{name}' is too large to save"));
    }
    Ok(body)
}

pub fn write(variables: &[(String, MValue)]) -> Result<Vec<u8>, String> {
    let mut out = vec![b' '; 116];
    let text = b"MATLAB 5.0 MAT-file, written by AegisSheet";
    out[..text.len()].copy_from_slice(text);
    out.extend_from_slice(&[0u8; 8]);
    out.extend_from_slice(&0x0100u16.to_le_bytes());
    out.extend_from_slice(b"IM");
    for (name, value) in variables {
        let body = matrix_element(name, value)?;
        element(&mut out, MI_MATRIX, &body);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let mut s = StructValue::default();
        s.set("name", MValue::string("서울"));
        s.set("flag", MValue::boolean(true));
        let vars = vec![
            ("a".to_string(), MValue::Num(Matrix::new(2, 2, vec![1.0, 2.0, 3.0, 4.5]))),
            ("z".to_string(), MValue::Num(Matrix::from_complex(1, 1, vec![num_complex::Complex64::new(1.0, -2.0)]))),
            ("c".to_string(), MValue::Cell(CellArray::row(vec![MValue::string("hi"), MValue::empty()]))),
            ("s".to_string(), MValue::Struct(Box::new(s))),
        ];
        let bytes = write(&vars).unwrap();
        let back = read(&bytes).unwrap();
        assert_eq!(back.len(), 4);
        let a = back[0].1.num().unwrap();
        assert_eq!((a.rows, a.cols, a.re.clone()), (2, 2, vec![1.0, 2.0, 3.0, 4.5]));
        assert_eq!(back[1].1.num().unwrap().im, Some(vec![-2.0]));
        let MValue::Cell(c) = &back[2].1 else { panic!("cell") };
        assert_eq!(c.data[0].to_text().unwrap(), "hi");
        let MValue::Struct(s) = &back[3].1 else { panic!("struct") };
        assert_eq!(s.get("name").unwrap().to_text().unwrap(), "서울");
        assert_eq!(s.get("flag").unwrap().class_name(), "logical");
        // damaged input must not panic
        for cut in 0..bytes.len() {
            let _ = read(&bytes[..cut]);
        }
        for i in (128..bytes.len()).step_by(3) {
            let mut broken = bytes.clone();
            broken[i] ^= 0xFF;
            let _ = read(&broken);
        }
    }
}
