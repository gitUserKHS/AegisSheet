//! `.dta` files. Reading uses the `dta` crate (every release from 102 to 119); writing produces
//! release 118 here, including value labels.

use crate::dataset::{missing, missing_letter, Column, Dataset, Variable, MAX_OBS, MAX_VARS};
use dta::stata::dta::dta_reader::DtaReader;
use dta::stata::dta::long_string_table::LongStringTable;
use dta::stata::dta::value::Value as DtaValue;
use dta::stata::dta::value_label_table::ValueLabelTable;
use dta::stata::missing_value::MissingValue;
use dta::stata::stata_byte::StataByte;
use dta::stata::stata_double::StataDouble;
use dta::stata::stata_float::StataFloat;
use dta::stata::stata_int::StataInt;
use dta::stata::stata_long::StataLong;
use std::io::Cursor;

fn fail(e: impl std::fmt::Display) -> String {
    format!("cannot read the .dta file: {e}")
}

/// 0 for `.`, 1 for `.a` and so on.
fn letter_of(m: MissingValue) -> u8 {
    match m {
        MissingValue::System => 0,
        m => format!("{m:?}").bytes().next().map_or(0, |c| c.wrapping_sub(b'A') + 1),
    }
}

pub fn read(bytes: &[u8]) -> Result<Dataset, String> {
    // a damaged file must not take the program down
    std::panic::catch_unwind(|| read_inner(bytes)).unwrap_or_else(|_| Err("cannot read the .dta file: it is damaged".into()))
}

fn read_inner(bytes: &[u8]) -> Result<Dataset, String> {
    let mut characteristics = DtaReader::new().from_reader(Cursor::new(bytes)).read_header().map_err(fail)?.read_schema().map_err(fail)?;
    characteristics.skip_to_end().map_err(fail)?;
    let mut records = characteristics.into_record_reader().map_err(fail)?;
    let schema = records.schema().clone();
    let variables = schema.variables();
    if variables.len() > MAX_VARS {
        return Err(format!("the file has more than {MAX_VARS} variables"));
    }
    let mut columns: Vec<Column> = variables
        .iter()
        .map(|v| {
            use dta::stata::dta::variable_type::VariableType as T;
            match v.variable_type() {
                T::FixedString(_) | T::LongString => Column::Str(Vec::new()),
                _ => Column::Num(Vec::new()),
            }
        })
        .collect();
    // strL values are stored after the data: remember where each one goes
    let mut long = Vec::new();
    let mut n = 0usize;
    while let Some(record) = records.read_record().map_err(fail)? {
        if n >= MAX_OBS || n.saturating_mul(variables.len()) > 5_000_000 {
            return Err("the file is too large to load".into());
        }
        for (c, value) in record.values().iter().enumerate() {
            let number = match value {
                DtaValue::Byte(StataByte::Present(x)) => f64::from(*x),
                DtaValue::Int(StataInt::Present(x)) => f64::from(*x),
                DtaValue::Long(StataLong::Present(x)) => f64::from(*x),
                DtaValue::Float(StataFloat::Present(x)) => f64::from(*x),
                DtaValue::Double(StataDouble::Present(x)) => *x,
                DtaValue::String(s) => {
                    if let Column::Str(v) = &mut columns[c] {
                        v.push(s.to_string());
                    }
                    continue;
                }
                DtaValue::LongStringRef(r) => {
                    if let Column::Str(v) = &mut columns[c] {
                        long.push((c, n, *r));
                        v.push(String::new());
                    }
                    continue;
                }
                DtaValue::Byte(StataByte::Missing(m))
                | DtaValue::Int(StataInt::Missing(m))
                | DtaValue::Long(StataLong::Missing(m))
                | DtaValue::Float(StataFloat::Missing(m))
                | DtaValue::Double(StataDouble::Missing(m)) => missing(letter_of(*m)),
            };
            if let Column::Num(v) = &mut columns[c] {
                v.push(number);
            }
        }
        n += 1;
    }
    let mut strings = records.into_long_string_reader().map_err(fail)?;
    let mut table = LongStringTable::for_reading();
    strings.read_remaining_into(&mut table).map_err(fail)?;
    for (c, row, reference) in long {
        if let (Column::Str(v), Some(s)) = (&mut columns[c], table.get(&reference)) {
            v[row] = String::from_utf8_lossy(s.data()).trim_end_matches('\0').to_string();
        }
    }
    let mut labels_reader = strings.into_value_label_reader().map_err(fail)?;
    let mut labels = ValueLabelTable::new();
    labels_reader.read_remaining_into(&mut labels).map_err(fail)?;
    let mut out = Dataset { n, ..Dataset::default() };
    for set in labels.iter() {
        out.value_labels.insert(set.name().to_string(), set.entries().iter().map(|e| (i64::from(e.value()), e.label().to_string())).collect());
    }
    for (v, data) in variables.iter().zip(columns) {
        out.vars.push(Variable {
            name: v.name().to_string(),
            data,
            label: v.label().to_string(),
            value_label: v.value_label_name().to_string(),
            format: v.format().to_string(),
            column: None,
        });
    }
    Ok(out)
}

// ---- writing -----------------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Kind {
    Byte,
    Int,
    Long,
    Double,
    Str(usize),
}

fn kind_of(v: &Variable) -> Kind {
    match &v.data {
        Column::Str(s) => Kind::Str(s.iter().map(String::len).max().unwrap_or(0).clamp(1, 2045)),
        Column::Num(x) => {
            let present = || x.iter().filter(|v| !v.is_nan());
            if !present().all(|v| v.fract() == 0.0) {
                Kind::Double
            } else if present().all(|v| (-127.0..=100.0).contains(v)) {
                Kind::Byte
            } else if present().all(|v| (-32_767.0..=32_740.0).contains(v)) {
                Kind::Int
            } else if present().all(|v| (-2_147_483_647.0..=2_147_483_620.0).contains(v)) {
                Kind::Long
            } else {
                Kind::Double
            }
        }
    }
}

/// `text` in a zero-terminated field of `width` bytes, cut at a character boundary.
fn field(out: &mut Vec<u8>, text: &str, width: usize) {
    let mut end = text.len().min(width - 1);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    out.extend_from_slice(&text.as_bytes()[..end]);
    out.resize(out.len() + width - end, 0);
}

fn tagged(out: &mut Vec<u8>, name: &str, body: impl FnOnce(&mut Vec<u8>)) {
    out.extend_from_slice(format!("<{name}>").as_bytes());
    body(out);
    out.extend_from_slice(format!("</{name}>").as_bytes());
}

pub fn write(data: &Dataset) -> Result<Vec<u8>, String> {
    let kinds: Vec<Kind> = data.vars.iter().map(kind_of).collect();
    let k = u16::try_from(data.vars.len()).map_err(|_| "too many variables")?;
    let mut out = Vec::new();
    let mut map = [0u64; 14];
    out.extend_from_slice(b"<stata_dta>");
    tagged(&mut out, "header", |o| {
        tagged(o, "release", |o| o.extend_from_slice(b"118"));
        tagged(o, "byteorder", |o| o.extend_from_slice(b"LSF"));
        tagged(o, "K", |o| o.extend_from_slice(&k.to_le_bytes()));
        tagged(o, "N", |o| o.extend_from_slice(&(data.n as u64).to_le_bytes()));
        tagged(o, "label", |o| o.extend_from_slice(&0u16.to_le_bytes()));
        tagged(o, "timestamp", |o| o.push(0));
    });
    map[1] = out.len() as u64;
    out.extend_from_slice(b"<map>");
    let map_at = out.len();
    out.resize(map_at + 14 * 8, 0);
    out.extend_from_slice(b"</map>");
    map[2] = out.len() as u64;
    tagged(&mut out, "variable_types", |o| {
        for kind in &kinds {
            let code: u16 = match kind {
                Kind::Byte => 65530,
                Kind::Int => 65529,
                Kind::Long => 65528,
                Kind::Double => 65526,
                Kind::Str(w) => *w as u16,
            };
            o.extend_from_slice(&code.to_le_bytes());
        }
    });
    map[3] = out.len() as u64;
    tagged(&mut out, "varnames", |o| data.vars.iter().for_each(|v| field(o, &v.name, 129)));
    map[4] = out.len() as u64;
    tagged(&mut out, "sortlist", |o| o.resize(o.len() + (usize::from(k) + 1) * 2, 0));
    map[5] = out.len() as u64;
    tagged(&mut out, "formats", |o| {
        for (v, kind) in data.vars.iter().zip(&kinds) {
            let default = match kind {
                Kind::Byte | Kind::Int => "%8.0g".to_string(),
                Kind::Long => "%12.0g".to_string(),
                Kind::Double => "%10.0g".to_string(),
                Kind::Str(w) => format!("%{w}s"),
            };
            field(o, if v.format.is_empty() { &default } else { &v.format }, 57);
        }
    });
    map[6] = out.len() as u64;
    tagged(&mut out, "value_label_names", |o| data.vars.iter().for_each(|v| field(o, &v.value_label, 129)));
    map[7] = out.len() as u64;
    tagged(&mut out, "variable_labels", |o| data.vars.iter().for_each(|v| field(o, &v.label, 321)));
    map[8] = out.len() as u64;
    tagged(&mut out, "characteristics", |_| {});
    map[9] = out.len() as u64;
    tagged(&mut out, "data", |o| {
        for r in 0..data.n {
            for (v, kind) in data.vars.iter().zip(&kinds) {
                match (&v.data, kind) {
                    (Column::Str(s), Kind::Str(w)) => {
                        let text = &s[r];
                        let mut end = text.len().min(*w);
                        while !text.is_char_boundary(end) {
                            end -= 1;
                        }
                        o.extend_from_slice(&text.as_bytes()[..end]);
                        o.resize(o.len() + w - end, 0);
                    }
                    (Column::Num(x), kind) => {
                        let x = x[r];
                        match kind {
                            Kind::Byte => o.push(if x.is_nan() { 101u8 + missing_letter(x) } else { x as i8 as u8 }),
                            Kind::Int => o.extend_from_slice(&(if x.is_nan() { 32_741i16 + i16::from(missing_letter(x)) } else { x as i16 }).to_le_bytes()),
                            Kind::Long => {
                                o.extend_from_slice(&(if x.is_nan() { 2_147_483_621i32 + i32::from(missing_letter(x)) } else { x as i32 }).to_le_bytes())
                            }
                            _ => o.extend_from_slice(
                                &(if x.is_nan() { 0x7fe0_0000_0000_0000u64 + (u64::from(missing_letter(x)) << 40) } else { x.to_bits() }).to_le_bytes(),
                            ),
                        }
                    }
                    _ => {}
                }
            }
        }
    });
    map[10] = out.len() as u64;
    tagged(&mut out, "strls", |_| {});
    map[11] = out.len() as u64;
    tagged(&mut out, "value_labels", |o| {
        for (name, entries) in &data.value_labels {
            let entries: Vec<(i32, &str)> = entries.iter().filter_map(|(v, l)| Some((i32::try_from(*v).ok()?, l.as_str()))).collect();
            let mut text = Vec::new();
            let mut offsets = Vec::with_capacity(entries.len());
            for (_, label) in &entries {
                offsets.push(text.len() as i32);
                text.extend_from_slice(label.as_bytes());
                text.push(0);
            }
            tagged(o, "lbl", |o| {
                let length = 8 + entries.len() * 8 + text.len();
                o.extend_from_slice(&(length as i32).to_le_bytes());
                field(o, name, 129);
                o.extend_from_slice(&[0; 3]);
                o.extend_from_slice(&(entries.len() as i32).to_le_bytes());
                o.extend_from_slice(&(text.len() as i32).to_le_bytes());
                offsets.iter().for_each(|v| o.extend_from_slice(&v.to_le_bytes()));
                entries.iter().for_each(|(v, _)| o.extend_from_slice(&v.to_le_bytes()));
                o.extend_from_slice(&text);
            });
        }
    });
    map[12] = out.len() as u64;
    out.extend_from_slice(b"</stata_dta>");
    map[13] = out.len() as u64;
    for (i, offset) in map.iter().enumerate() {
        out[map_at + i * 8..map_at + i * 8 + 8].copy_from_slice(&offset.to_le_bytes());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_through_the_dta_reader() {
        let mut d = Dataset { n: 3, ..Dataset::default() };
        d.add(Variable::new("id", Column::Num(vec![1.0, 2.0, f64::NAN]))).unwrap();
        d.add(Variable::new("big", Column::Num(vec![1e6, -40_000.0, 7.0]))).unwrap();
        d.add(Variable::new("x", Column::Num(vec![0.5, missing(3), -2.25]))).unwrap();
        let mut city = Variable::new("city", Column::Str(vec!["서울".into(), String::new(), "Busan".into()]));
        city.label = "도시".into();
        d.add(city).unwrap();
        d.vars[0].value_label = "yn".into();
        d.value_labels.insert("yn".into(), [(1, "yes".to_string()), (2, "no".to_string())].into());
        let bytes = write(&d).unwrap();
        let back = read(&bytes).unwrap();
        assert_eq!(back.n, 3);
        assert_eq!(back.vars.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["id", "big", "x", "city"]);
        assert!(back.vars[0].numbers().unwrap()[2].is_nan());
        assert_eq!(back.vars[1].numbers().unwrap(), [1e6, -40_000.0, 7.0]);
        assert_eq!(back.vars[2].numbers().unwrap()[0], 0.5);
        assert_eq!((back.display(2, 1), back.display(0, 2)), (".c".into(), ".".into()));
        assert_eq!(back.display(3, 0), "서울");
        assert_eq!(back.vars[3].label, "도시");
        assert_eq!(back.display(0, 1), "no");
        for cut in (0..bytes.len()).step_by(7) {
            let _ = read(&bytes[..cut]);
        }
    }
}
