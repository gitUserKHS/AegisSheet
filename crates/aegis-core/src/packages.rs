//! Package model, feature profiles, feature tagging (menus, inspector tabs, formats, MCP tools),
//! workbook package requirements and opaque extension storage (`extensions` slots).

use crate::json::Json;
use std::collections::{BTreeMap, HashSet};

/// Kind of package.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackageKind {
    /// Always present and always enabled (`"core"`).
    Core,
    /// Compiled into the binary, toggled in UI via feature profiles (`"ai"`, `"stem"`, `"econ"`, `"db"`, `"bi"`,
    /// `"stata"`, `"matlab"`).
    Builtin,
    /// Third-party pure calculation package running inside the fuel-metered WASM sandbox.
    Wasm,
    /// Third-party external process package communicating over stdio JSON-RPC.
    Process,
}

impl PackageKind {
    pub fn as_str(self) -> &'static str {
        match self {
            PackageKind::Core => "core",
            PackageKind::Builtin => "builtin",
            PackageKind::Wasm => "wasm",
            PackageKind::Process => "process",
        }
    }
}

/// Static description of a built-in package.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuiltinPackageMeta {
    pub id: &'static str,
    pub label_ko: &'static str,
    pub description_ko: &'static str,
    pub kind: PackageKind,
    /// True if the package cannot be hidden/turned off (`core`).
    pub always_on: bool,
}

/// Built-in packages in display order.
pub const BUILTIN_PACKAGES: &[BuiltinPackageMeta] = &[
    BuiltinPackageMeta {
        id: "core",
        label_ko: "코어 (Core)",
        description_ko: "스프레드시트, 엑셀 함수 약 230개, 차트, 서식, 암호화 열, 기록·브랜치, SQL 읽기, 보안 게이트키퍼 (항상 활성)",
        kind: PackageKind::Core,
        always_on: true,
    },
    BuiltinPackageMeta {
        id: "ai",
        label_ko: "AI 연결 (MCP)",
        description_ko: "MCP 서버, 라이브 파이프, AI 초안 검토 메뉴 (보안 게이트키퍼는 항상 코어에서 동작)",
        kind: PackageKind::Builtin,
        always_on: false,
    },
    BuiltinPackageMeta {
        id: "stem",
        label_ko: "과학·공학·금융 (STEM)",
        description_ko: "ODE/PDE, 선형대수, 몬테카를로, 최적화, 미적분, 민감도, 트러스, 옵션 가격·VaR·포트폴리오",
        kind: PackageKind::Builtin,
        always_on: false,
    },
    BuiltinPackageMeta {
        id: "econ",
        label_ko: "계량경제 (Economics)",
        description_ko: "ARIMA 시계열, ADF/KPSS 단위근 검정, 강건(HC)·군집 표준오차 회귀, 고정효과 패널 회귀, HP 필터, 래그·차분",
        kind: PackageKind::Builtin,
        always_on: false,
    },
    BuiltinPackageMeta {
        id: "db",
        label_ko: "데이터베이스 (Access 방식)",
        description_ko: "관계형 표·관계, SQL 쿼리(크로스탭·매개 변수·실행 쿼리), Access(.accdb/.mdb)·SQLite 가져오기/내보내기, 입력 폼, 보고서",
        kind: PackageKind::Builtin,
        always_on: false,
    },
    BuiltinPackageMeta {
        id: "bi",
        label_ko: "BI 대시보드 (BI)",
        description_ko: "대시보드 시트, KPI 카드, 다중 차트 슬라이서, 자동 새로 고침",
        kind: PackageKind::Builtin,
        always_on: false,
    },
    BuiltinPackageMeta {
        id: "stata",
        label_ko: "통계 (Stata 방식)",
        description_ko: "Stata 문법 명령 창과 do 파일: 데이터 관리, 회귀·로짓·패널·ARIMA, 사후 추정, 그래프, .dta",
        kind: PackageKind::Builtin,
        always_on: false,
    },
    BuiltinPackageMeta {
        id: "matlab",
        label_ko: "행렬 언어 (MATLAB 방식)",
        description_ko: "MATLAB 문법 명령 창과 .m 스크립트: 행렬·선형대수, 통계·피팅, FFT, ODE·최적화, 플롯, .mat",
        kind: PackageKind::Builtin,
        always_on: false,
    },
];

/// Returns metadata for a built-in package ID, if known.
pub fn builtin_meta(id: &str) -> Option<&'static BuiltinPackageMeta> {
    BUILTIN_PACKAGES.iter().find(|p| p.id.eq_ignore_ascii_case(id))
}

/// Human-readable Korean label for any package ID (built-in or third-party).
pub fn package_label(id: &str) -> String {
    if let Some(m) = builtin_meta(id) {
        return m.label_ko.to_string();
    }
    if let Some(rest) = id.strip_prefix("wasm:") {
        return format!("WASM 패키지 ({rest})");
    }
    if let Some(rest) = id.strip_prefix("proc:") {
        return format!("외부 프로세스 패키지 ({rest})");
    }
    id.to_string()
}

/// Named preset profiles offered in Settings and the installer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeatureProfile {
    /// Core only (lightest menus & autocomplete)
    Basic,
    /// Core + STEM + Economics + Stata + MATLAB
    Research,
    /// Core + DB + BI
    Office,
    /// Everything enabled (default, preserves 2.0.2 UX)
    All,
}

impl FeatureProfile {
    pub const ALL: [FeatureProfile; 4] = [FeatureProfile::Basic, FeatureProfile::Research, FeatureProfile::Office, FeatureProfile::All];

    pub fn id(self) -> &'static str {
        match self {
            FeatureProfile::Basic => "basic",
            FeatureProfile::Research => "research",
            FeatureProfile::Office => "office",
            FeatureProfile::All => "all",
        }
    }

    pub fn label_ko(self) -> &'static str {
        match self {
            FeatureProfile::Basic => "기본 (Core만)",
            FeatureProfile::Research => "연구 (Core + STEM + 계량경제 + Stata + MATLAB)",
            FeatureProfile::Office => "사무 (Core + DB + BI)",
            FeatureProfile::All => "전체 (모든 내장 패키지)",
        }
    }

    pub fn parse(s: &str) -> Option<FeatureProfile> {
        match s.trim().to_ascii_lowercase().as_str() {
            "basic" | "기본" | "core" => Some(FeatureProfile::Basic),
            "research" | "연구" | "stem" => Some(FeatureProfile::Research),
            "office" | "사무" => Some(FeatureProfile::Office),
            "all" | "전체" | "full" => Some(FeatureProfile::All),
            _ => None,
        }
    }

    pub fn package_set(self) -> PackageSet {
        let ids: &[&str] = match self {
            FeatureProfile::Basic => &["core"],
            FeatureProfile::Research => &["core", "stem", "econ", "stata", "matlab"],
            FeatureProfile::Office => &["core", "db", "bi"],
            FeatureProfile::All => &["core", "ai", "stem", "econ", "db", "bi", "stata", "matlab"],
        };
        PackageSet::from_ids(ids.iter().copied())
    }
}

/// Set of enabled (visible) package IDs persisted as `packages=core,stem,...` in `settings.txt`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageSet {
    ids: Vec<String>,
}

impl Default for PackageSet {
    /// Default profile is "전체" (All), matching 2.0.2 behavior out of the box.
    fn default() -> PackageSet {
        FeatureProfile::All.package_set()
    }
}

impl PackageSet {
    pub fn from_ids<'a>(ids: impl IntoIterator<Item = &'a str>) -> PackageSet {
        let mut out = vec!["core".to_string()];
        for raw in ids {
            let id = raw.trim().to_ascii_lowercase();
            if !id.is_empty() && !out.iter().any(|x| x == &id) {
                out.push(id);
            }
        }
        PackageSet { ids: out }
    }

    /// Parses the comma-separated value after `packages=` in `settings.txt`.
    pub fn parse(spec: &str) -> PackageSet {
        if let Some(p) = FeatureProfile::parse(spec) {
            return p.package_set();
        }
        Self::from_ids(spec.split(','))
    }

    /// Serializes as `core,ai,stem,...` for `settings.txt`.
    pub fn to_setting_value(&self) -> String {
        self.ids.join(",")
    }

    pub fn is_enabled(&self, id: &str) -> bool {
        if id.eq_ignore_ascii_case("core") {
            return true;
        }
        self.ids.iter().any(|x| x.eq_ignore_ascii_case(id))
    }

    pub fn set_enabled(&mut self, id: &str, on: bool) {
        let low = id.trim().to_ascii_lowercase();
        if low.is_empty() || low == "core" {
            return;
        }
        if on {
            if !self.ids.iter().any(|x| x == &low) {
                self.ids.push(low);
            }
        } else {
            self.ids.retain(|x| x != &low);
        }
    }

    pub fn ids(&self) -> &[String] {
        &self.ids
    }

    /// Converts to a `HashSet<String>` suitable for `FunctionRegistry::set_visible_packages`.
    /// Third-party packages (`wasm:*`, `proc:*`) not explicitly disabled remain visible if `extra_visible` includes them.
    pub fn to_visible_set(&self, extra_packages: impl IntoIterator<Item = String>) -> HashSet<String> {
        let mut set: HashSet<String> = self.ids.iter().cloned().collect();
        set.insert("core".to_string());
        for ext in extra_packages {
            if !ext.is_empty() {
                set.insert(ext);
            }
        }
        set
    }

    /// Detects if this set matches one of the standard preset profiles.
    pub fn matching_profile(&self) -> Option<FeatureProfile> {
        let mine: HashSet<&str> = self.ids.iter().filter(|id| builtin_meta(id).is_some()).map(String::as_str).collect();
        FeatureProfile::ALL.into_iter().find(|p| {
            let preset = p.package_set();
            let theirs: HashSet<&str> = preset.ids.iter().map(String::as_str).collect();
            mine == theirs
        })
    }
}

/// Package requirement recorded on a workbook (`requires: [{"id":"stem","min":"2.1"}]`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageRequirement {
    pub id: String,
    pub min: String,
}

impl PackageRequirement {
    pub fn new(id: impl Into<String>, min: impl Into<String>) -> PackageRequirement {
        PackageRequirement { id: id.into(), min: min.into() }
    }

    pub fn to_json(&self) -> Json {
        Json::Obj(vec![("id".into(), Json::Str(self.id.clone())), ("min".into(), Json::Str(self.min.clone()))])
    }

    pub fn from_json(j: &Json) -> Option<PackageRequirement> {
        let id = j.str_of("id")?.trim();
        if id.is_empty() {
            return None;
        }
        let min = j.str_of("min").unwrap_or("2.1").to_string();
        Some(PackageRequirement { id: id.to_string(), min })
    }
}

/// Opaque package-owned data preserved across load/save even when the package is absent.
/// Stored as `extensions: { "<pkg-id>": { "version": "...", "data": <json> } }`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionSlot {
    pub version: String,
    /// Raw JSON representation of `"data"`.
    pub data: String,
}

impl ExtensionSlot {
    pub fn new(version: impl Into<String>, data: Json) -> ExtensionSlot {
        ExtensionSlot { version: version.into(), data: data.dump() }
    }

    pub fn data_json(&self) -> Result<Json, String> {
        Json::parse(&self.data)
    }

    pub fn to_json(&self) -> Json {
        Json::Obj(vec![("version".into(), Json::Str(self.version.clone())), ("data".into(), Json::Raw(self.data.clone()))])
    }

    pub fn from_json(j: &Json) -> Option<ExtensionSlot> {
        let version = j.str_of("version").unwrap_or("1").to_string();
        let data = j.get("data")?.dump();
        Some(ExtensionSlot { version, data })
    }
}

pub type ExtensionMap = BTreeMap<String, ExtensionSlot>;

/// Serializes an `ExtensionMap` as a JSON object.
pub fn extensions_to_json(map: &ExtensionMap) -> Json {
    Json::Obj(map.iter().map(|(k, v)| (k.clone(), v.to_json())).collect())
}

/// Parses an `ExtensionMap` from a JSON object.
pub fn extensions_from_json(j: &Json) -> ExtensionMap {
    let mut out = BTreeMap::new();
    for (k, v) in j.as_obj().unwrap_or(&[]) {
        if let Some(slot) = ExtensionSlot::from_json(v) {
            out.insert(k.clone(), slot);
        }
    }
    out
}

/// Compares simple dot-separated semver strings (`"2.1"` vs `"2.1.0"`).
/// Returns true if `installed >= required`.
pub fn version_satisfies(installed: &str, required: &str) -> bool {
    let parse = |s: &str| -> Vec<u64> {
        let s = s.trim().trim_start_matches(['v', 'V', '>', '=']);
        s.split('.').map(|p| p.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse::<u64>().unwrap_or(0)).collect()
    };
    let a = parse(installed);
    let b = parse(required);
    let n = a.len().max(b.len());
    for i in 0..n {
        let av = a.get(i).copied().unwrap_or(0);
        let bv = b.get(i).copied().unwrap_or(0);
        if av != bv {
            return av > bv;
        }
    }
    true
}

/// Non-function feature registration tag (menus, inspector tabs, formats, MCP tools).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeatureKind {
    MenuCommand,
    InspectorTab,
    FileFormat,
    McpTool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeatureDescriptor {
    pub id: String,
    pub package: String,
    pub kind: FeatureKind,
    pub label: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_and_setting_round_trip() {
        let all = PackageSet::default();
        assert_eq!(all.matching_profile(), Some(FeatureProfile::All));
        assert!(all.is_enabled("core") && all.is_enabled("stem") && all.is_enabled("econ") && all.is_enabled("db") && all.is_enabled("bi"));

        let mut p = PackageSet::parse("core,stem");
        assert!(p.is_enabled("core") && p.is_enabled("stem") && !p.is_enabled("db"));
        p.set_enabled("core", false);
        assert!(p.is_enabled("core"), "core cannot be disabled");
        for id in ["econ", "stata", "matlab"] {
            p.set_enabled(id, true);
        }
        assert_eq!(p.matching_profile(), Some(FeatureProfile::Research));
        assert_eq!(PackageSet::parse(&p.to_setting_value()), p);
    }

    #[test]
    fn extension_slot_and_version_check() {
        let mut map = ExtensionMap::new();
        map.insert("db".into(), ExtensionSlot::new("1.0", Json::Obj(vec![("pk".into(), Json::Str("id".into()))])));
        let j = extensions_to_json(&map);
        let back = extensions_from_json(&j);
        assert_eq!(back, map);
        assert!(version_satisfies("2.1.0", "2.1"));
        assert!(version_satisfies("2.2", "2.1.3"));
        assert!(!version_satisfies("2.0.2", "2.1"));
    }
}
