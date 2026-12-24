//! `containers.Map`: values looked up by a text or a number. As in MATLAB it is a handle, so every
//! copy of a map, also one passed to a function, is the same map.

use crate::builtins::{arg, Handled, Outputs};
use crate::strings;
use crate::value::{CellArray, Class, MValue, Matrix, MAX_ELEMENTS};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

pub type MapHandle = Rc<RefCell<MapValue>>;

#[derive(Clone, Debug, PartialEq)]
pub enum MapKey {
    Num(f64),
    Text(String),
}

impl Eq for MapKey {}

impl Ord for MapKey {
    fn cmp(&self, other: &MapKey) -> std::cmp::Ordering {
        match (self, other) {
            (MapKey::Num(a), MapKey::Num(b)) => a.total_cmp(b),
            (MapKey::Text(a), MapKey::Text(b)) => a.cmp(b),
            (MapKey::Num(_), MapKey::Text(_)) => std::cmp::Ordering::Less,
            (MapKey::Text(_), MapKey::Num(_)) => std::cmp::Ordering::Greater,
        }
    }
}

impl PartialOrd for MapKey {
    fn partial_cmp(&self, other: &MapKey) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl MapKey {
    pub fn value(&self) -> MValue {
        match self {
            MapKey::Num(x) => MValue::scalar(*x),
            MapKey::Text(t) => MValue::string(t),
        }
    }

    fn describe(&self) -> String {
        match self {
            MapKey::Num(x) => crate::format::num2str(*x),
            MapKey::Text(t) => format!("'{t}'"),
        }
    }
}

const NUMERIC: &[&str] = &["double", "single", "int8", "uint8", "int16", "uint16", "int32", "uint32", "int64", "uint64"];

#[derive(Debug)]
pub struct MapValue {
    pub key_type: String,
    pub value_type: String,
    pub items: BTreeMap<MapKey, MValue>,
}

impl Default for MapValue {
    fn default() -> MapValue {
        MapValue { key_type: "char".into(), value_type: "any".into(), items: BTreeMap::new() }
    }
}

/// Maps may hold each other in long chains, which must not use up the stack when they go.
impl Drop for MapValue {
    fn drop(&mut self) {
        let mut pending: Vec<MValue> = std::mem::take(&mut self.items).into_values().collect();
        while let Some(v) = pending.pop() {
            match v {
                MValue::Map(m) => {
                    if let Ok(m) = Rc::try_unwrap(m) {
                        pending.extend(std::mem::take(&mut m.borrow_mut().items).into_values());
                    }
                }
                MValue::Cell(c) => pending.extend(c.data),
                MValue::Struct(s) => pending.extend(s.fields.into_iter().map(|f| f.1)),
                MValue::Structs(a) => pending.extend(a.data.into_iter().flatten()),
                _ => {}
            }
        }
    }
}

impl MapValue {
    fn key(&self, v: &MValue) -> Result<MapKey, String> {
        let text = self.key_type == "char";
        if text && (v.is_text() || v.is_char()) {
            return v.to_text().map(MapKey::Text);
        }
        match v {
            MValue::Num(m) if !text && m.class != Class::Char && m.is_scalar() && !m.re[0].is_nan() => Ok(MapKey::Num(m.re[0] + 0.0)),
            _ => Err(format!("the keys of this map are {}, not a {}", if text { "texts" } else { "single numbers" }, v.class_name())),
        }
    }

    pub fn get(&self, key: &MValue) -> Result<MValue, String> {
        let key = self.key(key)?;
        self.items.get(&key).cloned().ok_or_else(|| missing(&key))
    }

    pub fn has(&self, key: &MValue) -> bool {
        self.key(key).is_ok_and(|k| self.items.contains_key(&k))
    }

    pub fn set(&mut self, key: &MValue, value: MValue) -> Result<(), String> {
        let key = self.key(key)?;
        let value = match self.value_type.as_str() {
            "any" => value,
            "char" => MValue::string(&value.to_text().map_err(|_| format!("the values of this map are texts, not a {}", value.class_name()))?),
            kind => {
                let x = value.to_scalar().map_err(|_| format!("the values of this map are single numbers ({kind}), not a {}", value.class_name()))?;
                if kind == "logical" {
                    MValue::boolean(x != 0.0)
                } else {
                    MValue::scalar(if kind == "double" || kind == "single" { x } else { x.round() })
                }
            }
        };
        if self.items.len() >= MAX_ELEMENTS {
            return Err("the map is too large".into());
        }
        self.items.insert(key, value);
        Ok(())
    }

    fn remove(&mut self, key: &MValue) -> Result<(), String> {
        let key = self.key(key)?;
        self.items.remove(&key).map(|_| ()).ok_or_else(|| missing(&key))
    }

    pub fn property(&self, name: &str) -> Option<MValue> {
        Some(match name {
            "Count" => MValue::scalar(self.items.len() as f64),
            "KeyType" => MValue::string(&self.key_type),
            "ValueType" => MValue::string(&self.value_type),
            _ => return None,
        })
    }
}

fn missing(key: &MapKey) -> String {
    format!("the key {} is not in the map (isKey(m, key) tells beforehand)", key.describe())
}

/// Several keys or values: the cells of a cell array, the elements of an array, or one thing alone.
fn several(v: &MValue) -> Vec<MValue> {
    match strings::to_list(v) {
        MValue::Cell(c) => c.data,
        MValue::Num(m) if m.class != Class::Char => {
            (0..m.len()).map(|i| MValue::Num(Matrix { rows: 1, cols: 1, re: vec![m.re[i]], im: m.im.as_ref().map(|im| vec![im[i]]), class: m.class })).collect()
        }
        other => vec![other],
    }
}

/// `containers.Map`, `containers.Map(keys, values)`, `containers.Map('KeyType', k, 'ValueType', v)`
pub fn create(args: &[MValue]) -> Outputs {
    let word = |i: usize| args.get(i).filter(|a| a.is_text()).and_then(|a| a.to_text().ok()).unwrap_or_default().to_ascii_lowercase();
    let mut map = MapValue::default();
    let mut from = 0;
    // two arguments are a key and its value unless they can only be an option
    let options = match word(0).as_str() {
        "keytype" | "valuetype" => args.len() > 2 || matches!(word(1).as_str(), "char" | "any" | "logical") || NUMERIC.contains(&word(1).as_str()),
        "uniformvalues" => true,
        _ => false,
    };
    if !args.is_empty() && !options {
        let one = !matches!(args[0], MValue::Cell(_)) && args[0].is_text() || matches!(&args[0], MValue::Num(m) if m.is_scalar());
        let keys = several(&args[0]);
        let numeric = keys.first().is_some_and(|k| !k.is_text());
        map.key_type = if numeric { "double" } else { "char" }.into();
        from = args.len().min(2);
        let values = match args.get(1) {
            // one key keeps its value as it is, also when that is an array
            Some(v) if one => vec![v.clone()],
            Some(v) => {
                if let MValue::Num(m) = v {
                    map.value_type = match m.class {
                        Class::Double => "double",
                        Class::Logical => "logical",
                        _ => "any",
                    }
                    .into();
                }
                several(v)
            }
            None => vec![MValue::empty(); keys.len()],
        };
        if values.len() != keys.len() {
            return Err(format!("containers.Map: {} keys and {} values", keys.len(), values.len()));
        }
        for (k, v) in keys.iter().zip(values) {
            map.set(k, v)?;
        }
    }
    for pair in args[from..].chunks(2) {
        let (name, value) = (pair[0].to_text()?.to_ascii_lowercase(), pair.get(1).ok_or("containers.Map: an option without its value")?);
        match name.as_str() {
            "keytype" | "valuetype" => {
                let kind = value.to_text()?;
                let fits = NUMERIC.contains(&kind.as_str()) || kind == "char" || name == "valuetype" && matches!(kind.as_str(), "any" | "logical");
                if !fits {
                    return Err(format!("containers.Map: '{kind}' is not a {}", if name == "keytype" { "KeyType" } else { "ValueType" }));
                }
                if name == "keytype" {
                    map.key_type = kind;
                } else {
                    map.value_type = kind;
                }
            }
            "uniformvalues" => {
                if !value.num()?.truthy() {
                    map.value_type = "any".into();
                }
            }
            other => return Err(format!("containers.Map: unknown option '{other}'")),
        }
    }
    Ok(vec![MValue::Map(Rc::new(RefCell::new(map)))])
}

/// `[m1; m2]`: a new map with the pairs of all; the later ones win.
pub fn join(items: &[MValue]) -> Result<MValue, String> {
    let mut all = MapValue::default();
    for (i, v) in items.iter().enumerate() {
        let MValue::Map(m) = v else { return Err(format!("a containers.Map and a {} cannot be joined", v.class_name())) };
        let m = m.borrow();
        if i == 0 {
            all.key_type.clone_from(&m.key_type);
            all.value_type.clone_from(&m.value_type);
        } else {
            if (all.key_type == "char") != (m.key_type == "char") {
                return Err("maps with text keys and maps with number keys cannot be joined".into());
            }
            if all.value_type != m.value_type {
                all.value_type = "any".into();
            }
        }
        all.items.extend(m.items.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    Ok(MValue::Map(Rc::new(RefCell::new(all))))
}

fn row(data: Vec<MValue>) -> MValue {
    // no keys are a 1x0 cell array
    MValue::Cell(CellArray { rows: 1, cols: data.len(), data })
}

/// The functions of a map, also written `m.keys()`.
pub fn call(name: &str, args: &[MValue]) -> Handled {
    let Some(MValue::Map(handle)) = args.first() else { return None };
    Some(match name {
        "keys" => Ok(vec![row(handle.borrow().items.keys().map(MapKey::value).collect())]),
        "values" => match args.get(1) {
            None => Ok(vec![row(handle.borrow().items.values().cloned().collect())]),
            Some(wanted) => several(wanted).iter().map(|k| handle.borrow().get(k)).collect::<Result<Vec<_>, _>>().map(|v| vec![row(v)]),
        },
        "isKey" => arg(args, 1).map(|k| {
            let map = handle.borrow();
            vec![match k {
                MValue::Cell(c) => Matrix::new(c.rows, c.cols, c.data.iter().map(|k| f64::from(u8::from(map.has(k)))).collect()).into_logical().into(),
                MValue::Num(m) if m.class != Class::Char && m.len() > 1 => {
                    Matrix::new(m.rows, m.cols, m.re.iter().map(|&k| f64::from(u8::from(map.has(&MValue::scalar(k))))).collect()).into_logical().into()
                }
                other => MValue::boolean(map.has(other)),
            }]
        }),
        "remove" => arg(args, 1).and_then(|k| {
            for key in several(k) {
                handle.borrow_mut().remove(&key)?;
            }
            Ok(vec![args[0].clone()])
        }),
        "isobject" => Ok(vec![MValue::boolean(true)]),
        "isa" => arg(args, 1).and_then(MValue::to_text).map(|t| vec![MValue::boolean(t == "containers.Map" || t == "handle")]),
        _ => return None,
    })
}

/// The same keys with values that `same` finds equal.
pub fn equal(a: &MapHandle, b: &MapHandle, same: &mut dyn FnMut(&MValue, &MValue) -> bool) -> bool {
    if Rc::ptr_eq(a, b) {
        return true;
    }
    let (a, b) = (a.borrow(), b.borrow());
    a.items.len() == b.items.len() && a.items.iter().zip(&b.items).all(|(x, y)| x.0 == y.0 && same(x.1, y.1))
}
