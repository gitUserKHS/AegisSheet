//! Function provider registry: decouples `aegis-core` from optional packages (`stem`, `econ`,
//! `db`, `bi`, WASM packages and external process packages).
//!
//! - Core Excel-compatible functions live in [`CoreProvider`] (package `"core"`).
//! - Any other package implements [`FunctionProvider`] and registers itself into a
//!   [`FunctionRegistry`] (or into the process-wide default registry at startup).
//! - On a name collision, `"core"` always wins; otherwise the first provider registered for a
//!   name keeps it (re-registering the same package ID replaces its previous definition).
//! - Feature profiles control which packages are *visible* in menus, autocomplete and help
//!   listings; calculation is never blocked by visibility.

use super::eval::Evaluator;
use super::functions::{self, NAMES};
use super::parser::Expr;
use super::signatures::SIGNATURES;
use crate::value::Value;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt::{self, Display};
use std::sync::{Arc, OnceLock, RwLock};

thread_local! {
    static LAST_MSG: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Reason of the most recent provider function failure on this thread.
pub fn last_message() -> Option<String> {
    LAST_MSG.with(|l| l.borrow().clone())
}

/// Clears the thread-local provider diagnostic message before evaluating a formula.
pub fn clear_message() {
    LAST_MSG.with(|l| *l.borrow_mut() = None);
}

/// Stores a human-readable failure reason for the current thread (read by CLI, MCP and GUI).
pub fn set_message(msg: impl Display) {
    let text = msg.to_string();
    LAST_MSG.with(|l| *l.borrow_mut() = Some(text));
}

/// Metadata for a single spreadsheet or package function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FunctionInfo {
    /// Canonical uppercase function name (e.g. `"SUM"`, `"ODE.SOLVE"`, `"ECON.ARIMA"`).
    pub name: Cow<'static, str>,
    /// Owning package ID (`"core"`, `"stem"`, `"econ"`, `"db"`, `"bi"`, `"wasm:<id>"`, `"proc:<id>"`).
    pub package: Cow<'static, str>,
    /// Category used for grouping in help and MCP `list_functions`.
    pub category: Cow<'static, str>,
    /// Parameter list inside parentheses (e.g. `"A, B"` or `"숫자1, [숫자2], ..."`).
    pub params: Cow<'static, str>,
    /// Short one-line description.
    pub summary: Cow<'static, str>,
    /// Optional runnable example formula starting with `=`.
    pub example: Option<Cow<'static, str>>,
    /// Optional description of the returned value / spill shape.
    pub returns: Option<Cow<'static, str>>,
    /// True if deterministic & side-effect-free (false for volatile functions like `NOW`/`RAND`).
    pub pure: bool,
}

impl FunctionInfo {
    /// `NAME(params)` display signature.
    pub fn signature(&self) -> String {
        if self.params.is_empty() {
            format!("{}()", self.name)
        } else {
            format!("{}({})", self.name, self.params)
        }
    }

    /// One-line catalog line `NAME(params) summary`.
    pub fn catalog_line(&self) -> String {
        let sig = self.signature();
        if self.summary.is_empty() {
            sig
        } else {
            format!("{sig} {}", self.summary)
        }
    }
}

/// A package of formula functions (built-in core, STEM, Economics, DB, BI, WASM or external process).
pub trait FunctionProvider: Send + Sync {
    /// Package identifier (`"core"`, `"stem"`, `"econ"`, `"db"`, `"bi"`, `"wasm:<id>"`, `"proc:<id>"`).
    fn package(&self) -> &str;
    /// Metadata for every function provided by this provider.
    fn functions(&self) -> &[FunctionInfo];
    /// Evaluates `name` (uppercase) with unevaluated AST `args`, or returns `None` if unknown.
    fn call(&self, ev: &mut Evaluator, name: &str, args: &[Expr]) -> Option<Value>;
}

/// Built-in Excel-compatible spreadsheet functions (`package = "core"`).
pub struct CoreProvider {
    infos: Vec<FunctionInfo>,
}

impl CoreProvider {
    pub fn new() -> CoreProvider {
        let sig_map: HashMap<&str, &str> = SIGNATURES.iter().copied().collect();
        let volatile = ["TODAY", "NOW", "RAND", "RANDBETWEEN", "RANDARRAY", "OFFSET", "INDIRECT"];
        let infos = NAMES
            .iter()
            .map(|&name| {
                let params = sig_map.get(name).copied().unwrap_or("...");
                FunctionInfo {
                    name: Cow::Borrowed(name),
                    package: Cow::Borrowed("core"),
                    category: Cow::Borrowed("spreadsheet (Excel-compatible)"),
                    params: Cow::Borrowed(params),
                    summary: Cow::Borrowed(
                        "Same arguments, in the same order, and result as the Microsoft Excel function of this name (parameter names are shown in Korean).",
                    ),
                    example: None,
                    returns: None,
                    pure: !volatile.contains(&name),
                }
            })
            .collect();
        CoreProvider { infos }
    }

    pub fn shared() -> Arc<CoreProvider> {
        static CORE: OnceLock<Arc<CoreProvider>> = OnceLock::new();
        CORE.get_or_init(|| Arc::new(CoreProvider::new())).clone()
    }
}

impl Default for CoreProvider {
    fn default() -> CoreProvider {
        CoreProvider::new()
    }
}

impl FunctionProvider for CoreProvider {
    fn package(&self) -> &str {
        "core"
    }

    fn functions(&self) -> &[FunctionInfo] {
        &self.infos
    }

    fn call(&self, ev: &mut Evaluator, name: &str, args: &[Expr]) -> Option<Value> {
        functions::call(ev, name, args)
    }
}

struct RegistryInner {
    providers: Vec<Arc<dyn FunctionProvider>>,
    /// UPPERCASE function name -> (provider index, info index in `infos`)
    by_name: HashMap<String, (usize, usize)>,
    /// Winning `FunctionInfo` entries in registration order
    infos: Vec<FunctionInfo>,
    /// Visible package IDs (`None` = all packages visible). Always includes `"core"` when `Some`.
    visible_packages: Option<HashSet<String>>,
}

impl RegistryInner {
    fn rebuild(providers: Vec<Arc<dyn FunctionProvider>>, visible_packages: Option<HashSet<String>>) -> RegistryInner {
        let mut by_name: HashMap<String, (usize, usize)> = HashMap::new();
        let mut infos: Vec<FunctionInfo> = Vec::new();
        for (pi, prov) in providers.iter().enumerate() {
            let pkg = prov.package();
            for info in prov.functions() {
                let key = info.name.to_ascii_uppercase();
                if let Some(&(existing_pi, existing_ii)) = by_name.get(&key) {
                    // Core always wins on collision; otherwise first-registered wins.
                    if pkg == "core" && providers[existing_pi].package() != "core" {
                        infos[existing_ii] = info.clone();
                        by_name.insert(key, (pi, existing_ii));
                    }
                    continue;
                }
                let ii = infos.len();
                infos.push(info.clone());
                by_name.insert(key, (pi, ii));
            }
        }
        RegistryInner { providers, by_name, infos, visible_packages }
    }
}

/// Immutable-snapshot, O(1)-cloneable function registry carried by every [`crate::Workbook`].
#[derive(Clone)]
pub struct FunctionRegistry {
    inner: Arc<RegistryInner>,
}

impl fmt::Debug for FunctionRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pkgs: Vec<&str> = self.inner.providers.iter().map(|p| p.package()).collect();
        f.debug_struct("FunctionRegistry")
            .field("packages", &pkgs)
            .field("functions", &self.inner.infos.len())
            .field("visible_packages", &self.inner.visible_packages)
            .finish()
    }
}

impl Default for FunctionRegistry {
    fn default() -> FunctionRegistry {
        default_registry()
    }
}

impl FunctionRegistry {
    /// A registry with only `"core"` spreadsheet functions (no optional packages).
    pub fn core_only() -> FunctionRegistry {
        static CORE_ONLY: OnceLock<FunctionRegistry> = OnceLock::new();
        CORE_ONLY.get_or_init(|| FunctionRegistry { inner: Arc::new(RegistryInner::rebuild(vec![CoreProvider::shared()], None)) }).clone()
    }

    /// Creates a registry containing core plus the given providers.
    pub fn with_providers(extra: impl IntoIterator<Item = Arc<dyn FunctionProvider>>) -> FunctionRegistry {
        let mut reg = FunctionRegistry::core_only();
        for p in extra {
            reg.register(p);
        }
        reg
    }

    /// Registers a provider (replacing any existing provider with the same `package()` ID).
    pub fn register(&mut self, provider: Arc<dyn FunctionProvider>) {
        let pkg = provider.package().to_string();
        let mut providers: Vec<Arc<dyn FunctionProvider>> = self.inner.providers.iter().filter(|p| p.package() != pkg).cloned().collect();
        if pkg == "core" {
            providers.insert(0, provider);
        } else {
            providers.push(provider);
        }
        self.inner = Arc::new(RegistryInner::rebuild(providers, self.inner.visible_packages.clone()));
    }

    /// Removes a package by ID (`"core"` cannot be removed).
    pub fn unregister_package(&mut self, package_id: &str) -> bool {
        if package_id == "core" {
            return false;
        }
        let before = self.inner.providers.len();
        let providers: Vec<Arc<dyn FunctionProvider>> = self.inner.providers.iter().filter(|p| p.package() != package_id).cloned().collect();
        if providers.len() == before {
            return false;
        }
        self.inner = Arc::new(RegistryInner::rebuild(providers, self.inner.visible_packages.clone()));
        true
    }

    /// Sets the visible package IDs for UI/help/autocomplete filtering (`None` = show all).
    /// Calculation is never blocked by this filter.
    pub fn set_visible_packages(&mut self, visible: Option<HashSet<String>>) {
        let visible = visible.map(|mut set| {
            set.insert("core".to_string());
            set
        });
        self.inner = Arc::new(RegistryInner::rebuild(self.inner.providers.clone(), visible));
    }

    /// Returns true if `package_id` is visible under the current profile filter.
    pub fn is_package_visible(&self, package_id: &str) -> bool {
        if package_id == "core" {
            return true;
        }
        match &self.inner.visible_packages {
            None => true,
            Some(set) => set.contains(package_id),
        }
    }

    /// Returns true if a provider for `package_id` is registered (available to evaluate).
    pub fn has_package(&self, package_id: &str) -> bool {
        self.inner.providers.iter().any(|p| p.package() == package_id)
    }

    /// Registered package IDs in order.
    pub fn packages(&self) -> Vec<&str> {
        self.inner.providers.iter().map(|p| p.package()).collect()
    }

    /// Dispatches a function call. Never blocked by `visible_packages`.
    /// Core aliases not listed in `NAMES` (such as legacy `NORMDIST`) still resolve through `"core"`.
    pub fn call(&self, ev: &mut Evaluator, name: &str, args: &[Expr]) -> Option<Value> {
        if let Some(&(pi, _)) = self.inner.by_name.get(name).or_else(|| self.inner.by_name.get(&name.to_ascii_uppercase())) {
            return self.inner.providers[pi].call(ev, name, args);
        }
        if let Some(core) = self.inner.providers.iter().find(|p| p.package() == "core") {
            return core.call(ev, name, args);
        }
        None
    }

    /// Looks up metadata for `name` (case-insensitive, stripping leading `=` and trailing `(`).
    pub fn info(&self, name: &str) -> Option<&FunctionInfo> {
        let key = normalize_name(name);
        let &(_, ii) = self.inner.by_name.get(&key)?;
        self.inner.infos.get(ii)
    }

    /// Returns the package ID owning `name`, if registered.
    pub fn package_of(&self, name: &str) -> Option<&str> {
        self.info(name).map(|i| i.package.as_ref())
    }

    /// True if `name` is registered AND its package is currently hidden by the active profile.
    pub fn is_hidden_function(&self, name: &str) -> bool {
        self.package_of(name).is_some_and(|pkg| !self.is_package_visible(pkg))
    }

    /// All registered functions regardless of profile visibility.
    pub fn all_functions(&self) -> &[FunctionInfo] {
        &self.inner.infos
    }

    /// Registered functions whose package is visible in the current profile.
    pub fn visible_functions(&self) -> Vec<&FunctionInfo> {
        self.inner.infos.iter().filter(|f| self.is_package_visible(&f.package)).collect()
    }

    /// Sorted function names (optionally filtered to visible packages only).
    pub fn names(&self, visible_only: bool) -> Vec<String> {
        let mut out: Vec<String> =
            self.inner.infos.iter().filter(|f| !visible_only || self.is_package_visible(&f.package)).map(|f| f.name.to_string()).collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Distinct categories of non-core functions in registration order.
    pub fn package_categories(&self, visible_only: bool) -> Vec<String> {
        let mut out = Vec::new();
        for f in &self.inner.infos {
            if f.package == "core" {
                continue;
            }
            if visible_only && !self.is_package_visible(&f.package) {
                continue;
            }
            if !out.iter().any(|c: &String| c.eq_ignore_ascii_case(&f.category)) {
                out.push(f.category.to_string());
            }
        }
        out
    }
}

pub(crate) fn normalize_name(name: &str) -> String {
    name.trim().trim_start_matches('=').trim_end_matches('(').to_ascii_uppercase()
}

// ---- Process-wide default registry ------------------------------------------------------------

fn global_lock() -> &'static RwLock<FunctionRegistry> {
    static GLOBAL: OnceLock<RwLock<FunctionRegistry>> = OnceLock::new();
    GLOBAL.get_or_init(|| RwLock::new(FunctionRegistry::core_only()))
}

/// Snapshot of the process-wide default registry (O(1) Arc clone).
pub fn default_registry() -> FunctionRegistry {
    global_lock().read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Registers a provider into the process-wide default registry (called at CLI/MCP/GUI startup).
pub fn register_default_provider(provider: Arc<dyn FunctionProvider>) {
    let mut g = global_lock().write().unwrap_or_else(|e| e.into_inner());
    g.register(provider);
}

/// Removes a provider from the process-wide default registry.
pub fn unregister_default_package(package_id: &str) -> bool {
    let mut g = global_lock().write().unwrap_or_else(|e| e.into_inner());
    g.unregister_package(package_id)
}

/// Updates visibility on the process-wide default registry.
pub fn set_default_visible_packages(visible: Option<HashSet<String>>) {
    let mut g = global_lock().write().unwrap_or_else(|e| e.into_inner());
    g.set_visible_packages(visible);
}

/// Lists installed third-party package IDs (`wasm:*` / `proc:*`) registered in the default registry.
pub fn default_third_party_package_ids() -> Vec<String> {
    default_registry().packages().into_iter().filter(|p| p.starts_with("wasm:") || p.starts_with("proc:")).map(str::to_string).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Workbook;

    struct DummyPkg {
        pkg: &'static str,
        infos: Vec<FunctionInfo>,
    }

    impl FunctionProvider for DummyPkg {
        fn package(&self) -> &str {
            self.pkg
        }
        fn functions(&self) -> &[FunctionInfo] {
            &self.infos
        }
        fn call(&self, ev: &mut Evaluator, name: &str, args: &[Expr]) -> Option<Value> {
            match name {
                "SUM" => Some(Value::int(999_999)),
                "PKG.DOUBLE" => {
                    let x = ev.number(args.first()?).ok()?;
                    Some(Value::num(x * 2.0))
                }
                _ => None,
            }
        }
    }

    #[test]
    fn core_wins_collision_and_hidden_package_still_evaluates() {
        let mut reg = FunctionRegistry::core_only();
        let pkg = Arc::new(DummyPkg {
            pkg: "dummy",
            infos: vec![
                FunctionInfo {
                    name: Cow::Borrowed("SUM"),
                    package: Cow::Borrowed("dummy"),
                    category: Cow::Borrowed("test"),
                    params: Cow::Borrowed("x"),
                    summary: Cow::Borrowed("colliding"),
                    example: None,
                    returns: None,
                    pure: true,
                },
                FunctionInfo {
                    name: Cow::Borrowed("PKG.DOUBLE"),
                    package: Cow::Borrowed("dummy"),
                    category: Cow::Borrowed("test"),
                    params: Cow::Borrowed("x"),
                    summary: Cow::Borrowed("doubles x"),
                    example: Some(Cow::Borrowed("=PKG.DOUBLE(21)")),
                    returns: Some(Cow::Borrowed("number")),
                    pure: true,
                },
            ],
        });
        reg.register(pkg);
        assert_eq!(reg.package_of("SUM"), Some("core"), "core must win collision");
        assert_eq!(reg.package_of("PKG.DOUBLE"), Some("dummy"));

        // Hide "dummy": autocomplete hides it, but evaluation still works!
        reg.set_visible_packages(Some(HashSet::from(["core".to_string()])));
        assert!(!reg.is_package_visible("dummy"));
        assert!(reg.is_hidden_function("PKG.DOUBLE"));
        assert!(!reg.names(true).iter().any(|n| n == "PKG.DOUBLE"));
        assert!(reg.names(false).iter().any(|n| n == "PKG.DOUBLE"));

        let mut wb = Workbook::with_registry(reg);
        wb.set_a1("Sheet1", "A1", "=SUM(1,2,3)").unwrap();
        wb.set_a1("Sheet1", "A2", "=PKG.DOUBLE(21)").unwrap();
        wb.recalc();
        assert_eq!(wb.value_a1("Sheet1", "A1").display(), "6");
        assert_eq!(wb.value_a1("Sheet1", "A2").display(), "42");
    }
}
