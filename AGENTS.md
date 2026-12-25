# AGENTS.md — working on the AegisSheet code

This file is for AI coding agents (and people) new to this repository. If you want to *use*
AegisSheet through MCP rather than change its code, read [docs/AI_GUIDE.md](docs/AI_GUIDE.md)
instead (the MCP server also serves it as the tool `get_guide` and the resource `aegis://guide`).

## What this is

A Windows desktop spreadsheet (Excel-like) plus a command-line tool and an MCP server for AI
agents, all in Rust. Extras over Excel: exact Decimal128 arithmetic, units, AES-256-GCM
encrypted columns, Git-like history with branches and merges, AI edit drafts that a person
approves, a SHA-256 hash-chained audit log, 62 STEM functions (ODE/PDE, Monte Carlo,
matrices, optimization, option pricing, regression...), and packages for Access-style databases,
Stata-syntax statistics and MATLAB-syntax matrix scripts. User-facing docs and UI text are Korean;
code, comments and these agent docs are English.

## Crate map (`crates/`)

| Crate | Role | Start reading at |
|---|---|---|
| `aegis-stem` | numerical engine: expression parser, ODE/PDE, linear algebra, Monte Carlo, optimization, LP, FEM, statistics | `lib.rs`, `expr.rs` |
| `aegis-core` | std-only workbook model, `FunctionRegistry`/`FunctionProvider`, formula parser/evaluator, ~440 Excel functions, SQL, history, lineage, tidy data, WASM sandbox, shared JSON-RPC framing | `workbook.rs`, `formula/registry.rs`, `packages.rs` |
| `aegis-stem-fns` | built-in STEM `FunctionProvider` (62 functions + examples + STEM template), bridging `aegis-core` and `aegis-stem` | `lib.rs`, `bridge.rs` |
| `aegis-econ` | built-in Economics `FunctionProvider` (11 `ECON.*` functions: ARIMA, ADF/KPSS, HC/cluster OLS, 1/2-way FE panel, HP filter, lag/diff/ACF/PACF) | `lib.rs`, `engine.rs` |
| `aegis-db` | built-in database package (Access-style): in-memory SQLite engine (`engine.rs`), Access SQL translation (`compat.rs`), `.accdb/.mdb` and SQLite import/export, PK/FK schema in `Workbook.extensions["db"]`, draft-staged writes, forms and reports, 7 `DB.*` functions | `lib.rs`, `query.rs`, `write.rs` |
| `aegis-bi` | built-in BI `FunctionProvider` (6 `BI.*` functions), dashboard metadata in `Sheet.extensions["bi"]`, KPI cards, multi-chart slicers, reactive refresh | `lib.rs`, `dashboard.rs` |
| `aegis-stata` | built-in Stata-syntax statistics: command parser, dataset, estimation, `.dta` files, `STATA.RUN` | `lib.rs`, `run.rs`, `model.rs` |
| `aegis-matlab` | built-in MATLAB-syntax interpreter: lexer, parser, values, builtins, `.mat` files, `MATLAB.EVAL` | `lib.rs`, `interp.rs`, `builtins/` |
| `aegis-packages` | third-party package store (`%LOCALAPPDATA%\AegisSheet\packages`), ZIP bundle installer, Ed25519 signature verification & trust store, WASM function provider, external process JSON-RPC host & shared `FormSpec` | `store.rs`, `signing.rs`, `wasm_pkg.rs`, `process_pkg.rs` |
| `aegis-security` | key store, PII detection, OS crypto (Windows CNG / OpenSSL libcrypto), path guards | `keystore.rs` |
| `aegis-io` | `.aegis` (v2/v3 with `formula_cache`, `extensions`, `requires`), `.xlsx/.xlsm`, CSV, JSONL, ZIP/DEFLATE, XML, audit export | `aegis.rs`, `xlsx.rs` |
| `aegis-mcp` | MCP JSON-RPC server: `gatekeeper.rs` (capability token, redaction, injection scan, drafts, audit), `server.rs` (tool list and dispatch), `help.rs` (guide + installed package docs + registry-backed function help) | `server.rs` |
| `aegis-cli` | `aegis` command-line tool (`eval`, `template stem|db|bi`, `pkg`, `db`, `bi`, ...) | `main.rs`, `pkg_cmd.rs` |
| `aegis-gui` | Win32 + Direct2D/DirectWrite desktop app (ribbon, command search, feature profiles, shared `FormSpec` dialogs, BI canvas cards, package manager) | `win/mod.rs`, `win/paint.rs`, `win/ribbon.rs`, `win/packages_ui.rs` |

Formula pipeline: `formula/parser.rs` (text → `Expr`) → `formula/eval.rs` (`Evaluator`) →
`FunctionRegistry` (`formula/registry.rs`, core wins collisions; visibility profile hides UI/help
without ever blocking calculation) → `CoreProvider` (`formula/functions.rs`, `NAMES`), built-in
providers (`aegis-stem-fns`, `aegis-econ`, `aegis-db`, `aegis-bi`, `aegis-stata`,
`aegis-matlab`), or third-party providers
(`WasmPackageProvider`, `ProcessPackageHost`). `aegis-core` has zero dependency on `aegis-stem`
(`cargo tree -p aegis-core` must remain std-only).

More: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) (trust boundaries, file formats),
[docs/PACKAGES.md](docs/PACKAGES.md) (feature profiles, file preservation, WASM/process protocols,
official packages, Korean), [docs/STEM.md](docs/STEM.md) (STEM functions, Korean),
[docs/RUST_MIGRATION.md](docs/RUST_MIGRATION.md) (the C++ → Rust port and the 1.x feature mapping).

## Build and check (what CI runs)

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --workspace --all-targets --locked --target x86_64-unknown-linux-gnu -- -D warnings   # from Windows, if the target is installed
cargo test --workspace --locked
cargo build --release --locked
```

The bundled SQLite in `aegis-db` is C code, so a C compiler is needed (MSVC Build Tools on
Windows, gcc/clang elsewhere); cross-clippy for Linux from Windows also needs a Linux C compiler.

Try things without the GUI:

```sh
target/release/aegis eval '=ODE.FINAL("dx/dt = -k*x", "x=1", 5, 0.1, "RK4", "k=0.5")'
target/release/aegis function MC.SIM          # signature + tested example + its result
target/release/aegis functions STEM
target/release/aegis book examples/stem_demo.txt
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"tools/list"}' | target/release/aegis-mcp --demo
```

GUI checks never open a visible window and never take focus (someone may be using the machine):

```sh
target/release/aegis-gui --smoke-test          # hidden window; exit code 0 = pass
target/release/aegis-gui --snapshot out.png    # renders the screen to a PNG without a window
target/release/aegis-gui --snapshot out.png book.xlsx --dark --width=700 --tab=3 --select=A1:C9
target/release/aegis-gui --snapshot out.png --show=palette --type=정렬   # also filter, find, start, edit, fill, panel, numbers, ...
target/release/aegis-gui --paint-times book.xlsx   # ms per frame while scrolling, moving and selecting (hidden window)
```

Do not use SendKeys, SetForegroundWindow or anything else that moves focus or the mouse.

## Rules

- **Dependencies:** `aegis-core`, `aegis-stem`, `aegis-stem-fns`, `aegis-econ`, `aegis-security`,
  and `aegis-io` use the Rust standard library only (`cargo tree -p aegis-core` has zero crates).
  Approved external crates: Microsoft's `windows` (`0.58`, `aegis-gui`), `ed25519-dalek`
  (`=2.1.1`, `aegis-packages`), `rusqlite` (bundled SQLite) and `jetdb` (`aegis-db`), `dta` and
  `regex` (`aegis-stata`), `rustfft`, `num-complex` and `regex` (`aegis-matlab`). Do not add other
  crates without approval; when the dependency tree changes, update `THIRD_PARTY_NOTICES.md`.
- **Scripts and queries:** script engines never mutate a workbook. They return a
  `aegis_core::changes::ScriptOutcome` and the host applies, saves or drafts it. Only the command
  line passes `FileAccess::Within`; formulas, the desktop and MCP pass `FileAccess::None`.
- **Titles:** never assume that row 1 holds a table's titles. CSV and JSONL imports keep them in
  the column names, and row 1 is a record. Ask `Sheet::titled_by_names` (a block),
  `Sheet::names_are_titles` (a sheet) or read a formula argument with `Evaluator::table`.
- **Toolchain:** MSRV 1.87 (`rust-version` in `Cargo.toml`, required by the dependencies above).
  rustfmt `max_width = 160`. Files are UTF-8 without BOM, LF.
- **Secrets:** passphrases come only from the `AEGIS_PASSPHRASE` environment variable or
  `--pass-env NAME`, never from a command-line argument. Encrypted column values never leave as
  plaintext through MCP, SQL, statistics, export or logs (`****` / `<REDACTED:ENCRYPTED>`).
- **Agents edit through drafts:** MCP edits go through `Gatekeeper::propose_batch_patch` and
  become `draft/...` branches unless the host chose auto-approve. Every call is audited.
- **File compatibility:** `.aegis` files written by 2.x must stay readable by 1.x and vice versa
  (see `aegis-io/src/aegis.rs` and the version notes in ARCHITECTURE.md).
- **Version:** one workspace version in the root `Cargo.toml` (`[workspace.package]`); update
  `Cargo.lock` with it.

## Common changes

**Add a STEM function**
1. Implement the numerics in `aegis-stem` (with unit tests).
2. In `crates/aegis-stem-fns/src/bridge.rs`: add `("NAME", "NAME(args, [optional]) short description")`
   to `CATALOG` and a match arm in `call`. Report bad input with `num_err`/`val_err` and a reason.
3. In `crates/aegis-stem-fns/src/lib.rs`: add the function's `StemDoc` (category, runnable example,
   result shape). `every_stem_function_has_a_working_example` fails until every catalogued function
   evaluates without an error cell.
4. Document it in `docs/STEM.md` (Korean) and, if it is a new category, in `docs/AI_GUIDE.md`.
5. Add its one-line Korean description to `crates/aegis-gui/src/about.rs` (a test fails without it;
   the same goes for Excel functions and functions of built-in packages).

**Add a built-in package / `FunctionProvider`**
1. Create a crate `crates/aegis-<id>` implementing `aegis_core::formula::registry::FunctionProvider`
   with `package() -> "<id>"` and dot-prefixed function names (e.g. `ECON.*`, `DB.*`, `BI.*`).
   Persist any workbook/sheet package data under `Workbook.extensions["<id>"]` or
   `Sheet.extensions["<id>"]` via `ExtensionSlot` so hosts without the package preserve it verbatim.
2. Add unit tests verifying every exported `FunctionInfo::example` evaluates without errors AND
   every function survives odd-arity fuzzing without panicking.
3. Register the provider at startup in `aegis-mcp/src/help.rs`, `aegis-cli/src/main.rs`, and
   `aegis-gui/src/main.rs`, and add package metadata to `BUILTIN_PACKAGES` in
   `aegis-core/src/packages.rs`. Tag GUI menu commands in `win/menus.rs` / `win/packages_ui.rs`
   so Feature Profiles hide/show them without blocking calculation.
4. Document the package in `docs/PACKAGES.md` (Korean) and `docs/AI_GUIDE.md`.

**Add an Excel function:** implement it in `formula/functions.rs`, add the name to `NAMES`
(`aegis-core/tests/arity.rs` calls every function with odd argument counts and must not panic) and the Korean hint to `formula/signatures.rs`.

**Add an MCP tool**
1. Logic in `gatekeeper.rs` (anything touching the workbook: token checks, redaction, audit)
   or `help.rs` (no workbook access).
2. Schema in `server.rs::tools_list` (describe arguments precisely: agents only see this text)
   and dispatch in `McpServer::call_tool`.
3. Update the tool count in `aegis-mcp/tests/mcp.rs`, the tool table in `docs/AI_GUIDE.md` and
   the tool list in `README.md`.

**Change the desktop app:** state lives in `App` (`win/mod.rs`, thread-local, reach it with
`with(|a| ...)`); menus in `win/menus.rs` (the ribbon's … button, Alt+letter and the command search
all read them, so a new command goes there first); buttons in `win/ribbon.rs::buttons`; lists that
open over the sheet in `win/pop.rs`; formula bar, scroll bars, sheet tabs, status bar and tooltips in
`win/frame.rs`; search row in `win/findbar.rs`; start screen in `win/start.rs`; colours (light and
dark, checked for contrast by tests) and native-control theming in `win/theme.rs`; commands in `win/extra.rs`, `win/screen.rs` and
`win/packages_ui.rs`; the Stata/MATLAB/SQL command window in `win/console.rs`; database
commands in `win/database_ui.rs`; shared declarative forms in `win/form.rs::run_form_spec`; the right-hand
inspector panel in `win/inspect.rs`; editor autocomplete in `win/assist.rs`. Painting
registers what can be clicked with `self.ui.hit(..., Hit::...)`; the last one drawn wins. Native edit
boxes are only visible while someone types, and pictures draw their text themselves. Extend
`--smoke-test` (`smoke_screen` / `smoke_packages` in `win/mod.rs`, `smoke` in `pop.rs`,
`findbar.rs` and `frame.rs`) for new behaviour.

## Release

Commit and push only when the person you work for asks. A release is: bump the workspace
version, `git tag -a vX.Y.Z`, push the tag; `.github/workflows/release.yml` builds the Inno Setup
installer, the portable ZIP and SHA256SUMS and publishes the GitHub release.
