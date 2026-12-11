//! Declarative modal form specification (`FormSpec`) shared across external process packages
//! (`form/describe`), official packages (DB input forms, BI dashboard/slicer editors) and the
//! desktop GUI (`win/form.rs`). Packages never create OS windows or steal focus; they send a
//! `FormSpec` JSON and the host renders it with consistent theme, DPI scaling and accessibility.

use aegis_core::json::Json;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FormField {
    Info { text: String },
    Text { key: String, label: String, default: String, password: bool },
    Check { key: String, label: String, default: bool },
    Choice { key: String, label: String, items: Vec<String>, default: usize },
    List { key: String, label: String, items: Vec<(String, bool)> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormSpec {
    pub title: String,
    pub ok_label: String,
    pub fields: Vec<FormField>,
}

/// Values returned after the user submits a `FormSpec`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FormSubmission {
    pub values: BTreeMap<String, Json>,
}

impl FormSubmission {
    pub fn to_json(&self) -> Json {
        Json::Obj(self.values.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
    }

    pub fn str_of(&self, key: &str) -> Option<&str> {
        self.values.get(key).and_then(Json::as_str)
    }

    pub fn bool_of(&self, key: &str) -> Option<bool> {
        self.values.get(key).and_then(Json::as_bool)
    }

    pub fn int_of(&self, key: &str) -> Option<i64> {
        self.values.get(key).and_then(Json::as_i64)
    }
}

impl FormSpec {
    pub fn to_json(&self) -> Json {
        let s = |v: &str| Json::Str(v.to_string());
        let fields: Vec<Json> = self
            .fields
            .iter()
            .map(|f| match f {
                FormField::Info { text } => Json::Obj(vec![("type".into(), s("info")), ("text".into(), s(text))]),
                FormField::Text { key, label, default, password } => Json::Obj(vec![
                    ("type".into(), s(if *password { "password" } else { "text" })),
                    ("key".into(), s(key)),
                    ("label".into(), s(label)),
                    ("default".into(), s(default)),
                ]),
                FormField::Check { key, label, default } => {
                    Json::Obj(vec![("type".into(), s("check")), ("key".into(), s(key)), ("label".into(), s(label)), ("default".into(), Json::Bool(*default))])
                }
                FormField::Choice { key, label, items, default } => Json::Obj(vec![
                    ("type".into(), s("choice")),
                    ("key".into(), s(key)),
                    ("label".into(), s(label)),
                    ("items".into(), Json::Arr(items.iter().map(|x| s(x)).collect())),
                    ("default".into(), Json::Int(*default as i64)),
                ]),
                FormField::List { key, label, items } => Json::Obj(vec![
                    ("type".into(), s("list")),
                    ("key".into(), s(key)),
                    ("label".into(), s(label)),
                    (
                        "items".into(),
                        Json::Arr(items.iter().map(|(t, on)| Json::Obj(vec![("label".into(), s(t)), ("checked".into(), Json::Bool(*on))])).collect()),
                    ),
                ]),
            })
            .collect();
        Json::Obj(vec![("title".into(), s(&self.title)), ("ok_label".into(), s(&self.ok_label)), ("fields".into(), Json::Arr(fields))])
    }

    pub fn from_json(j: &Json) -> Result<FormSpec, String> {
        let title = j.str_of("title").unwrap_or("패키지 입력").to_string();
        let ok_label = j.str_of("ok_label").unwrap_or("확인").to_string();
        let arr = j.get("fields").and_then(Json::as_arr).ok_or("FormSpec missing 'fields' array")?;
        let mut fields = Vec::with_capacity(arr.len());
        for (idx, f) in arr.iter().enumerate() {
            let ty = f.str_of("type").ok_or("FormField missing 'type'")?;
            let key = f.str_of("key").map(str::to_string).unwrap_or_else(|| format!("field_{idx}"));
            let label = f.str_of("label").unwrap_or(&key).to_string();
            match ty {
                "info" => fields.push(FormField::Info { text: f.str_of("text").unwrap_or(&label).to_string() }),
                "text" | "password" => fields.push(FormField::Text {
                    key,
                    label,
                    default: f.str_of("default").unwrap_or("").to_string(),
                    password: ty == "password" || f.get("password").and_then(Json::as_bool).unwrap_or(false),
                }),
                "check" => fields.push(FormField::Check { key, label, default: f.get("default").and_then(Json::as_bool).unwrap_or(false) }),
                "choice" => {
                    let items: Vec<String> = f.get("items").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(Json::as_str).map(str::to_string).collect();
                    let default = f.get("default").and_then(Json::as_i64).unwrap_or(0).max(0) as usize;
                    fields.push(FormField::Choice { key, label, items, default });
                }
                "list" => {
                    let items: Vec<(String, bool)> = f
                        .get("items")
                        .and_then(Json::as_arr)
                        .unwrap_or(&[])
                        .iter()
                        .filter_map(|it| {
                            if let Some(lbl) = it.as_str() {
                                Some((lbl.to_string(), true))
                            } else {
                                Some((it.str_of("label")?.to_string(), it.get("checked").and_then(Json::as_bool).unwrap_or(false)))
                            }
                        })
                        .collect();
                    fields.push(FormField::List { key, label, items });
                }
                other => return Err(format!("unknown FormField type '{other}'")),
            }
        }
        Ok(FormSpec { title, ok_label, fields })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_spec_json_round_trip() {
        let spec = FormSpec {
            title: "외부 도구".into(),
            ok_label: "실행".into(),
            fields: vec![
                FormField::Info { text: "설명".into() },
                FormField::Text { key: "query".into(), label: "질의".into(), default: "SELECT 1".into(), password: false },
                FormField::Check { key: "dry".into(), label: "미리 보기".into(), default: true },
                FormField::Choice { key: "fmt".into(), label: "형식".into(), items: vec!["CSV".into(), "JSON".into()], default: 1 },
                FormField::List { key: "cols".into(), label: "열".into(), items: vec![("A".into(), true), ("B".into(), false)] },
            ],
        };
        let back = FormSpec::from_json(&spec.to_json()).unwrap();
        assert_eq!(back, spec);
    }
}
