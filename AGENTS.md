# AGENTS.md — working on the AegisSheet code

This file is for AI coding agents (and people) new to this repository. If you want to *use*
AegisSheet through MCP rather than change its code, read [docs/AI_GUIDE.md](docs/AI_GUIDE.md)
instead (the MCP server also serves it as the tool `get_guide` and the resource `aegis://guide`).

## What this is

A Windows desktop spreadsheet (Excel-like) plus a command-line tool and an MCP server for AI
agents, all in Rust. Extras over Excel: exact Decimal128 arithmetic, units, AES-256-GCM
encrypted columns, Git-like history with branches and merges, AI edit drafts that a person
approves, a SHA-256 hash-chained audit log, and 62 STEM functions (ODE/PDE, Monte Carlo,
matrices, optimization, option pricing, regression...). User-facing docs and UI text are Korean;
code, comments and these agent docs are English.

## Crate map (`crates/`)

| Crate | Role | Start reading at |
|---|---|---|
| `aegis-stem` | numerical engine: expression parser, ODE/PDE, linear algebra, Monte Carlo, optimization, LP, FEM, statistics | `lib.rs`, `expr.rs` |
| `aegis-core` | workbook model, formula parser/evaluator, ~230 Excel functions, STEM bridge, SQL, history, lineage, tidy data | `workbook.rs`, `formula/` |
| `aegis-security` | key store, PII detection, OS crypto (Windows CNG / OpenSSL libcrypto), path guards | `keystore.rs` |
| `aegis-io` | `.aegis` (v2/v3), `.xlsx/.xlsm`, CSV, JSONL, ZIP/DEFLATE, XML, audit export | `aegis.rs`, `xlsx.rs` |
| `aegis-mcp` | MCP JSON-RPC server: `gatekeeper.rs` (capability token, redaction, injection scan, drafts, audit), `server.rs` (tool list and dispatch), `help.rs` (guide and function help) | `server.rs` |
| `aegis-cli` | `aegis` command-line tool | `main.rs` (the `HELP` text lists every command) |
| `aegis-gui` | Win32 + Direct2D/DirectWrite desktop app | `win/mod.rs` (state `App`, message loop), `win/paint.rs` |

Formula pipeline: `formula/parser.rs` (text → `Expr`) → `formula/eval.rs` (`Evaluator`) →
`formula/functions.rs` (Excel functions, `NAMES`) or `formula/stem.rs` (STEM functions,
`CATALOG`, calling into `aegis-stem`). `formula/guide.rs` holds a tested example per STEM function;
`formula/signatures.rs` holds the argument hints (Korean parameter names) for the editor.

More: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) (trust boundaries, file formats),
[docs/STEM.md](docs/STEM.md) (STEM functions, Korean), [docs/RUST_MIGRATION.md](docs/RUST_MIGRATION.md)
(the C++ → Rust port and the 1.x feature mapping).

## Build and check (what CI runs)

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --workspace --all-targets --locked --target x86_64-unknown-linux-gnu -- -D warnings   # from Windows, if the target is installed
cargo test --workspace --locked
cargo build --release --locked
```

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
```

Do not use SendKeys, SetForegroundWindow or anything else that moves focus or the mouse.

## Rules

- **Dependencies:** the core crates use the Rust standard library only. The single external
  crate is Microsoft's `windows` (0.58), in `aegis-gui` only. Do not add crates.
- **Toolchain:** MSRV 1.80 (`rust-version` in `Cargo.toml`): avoid newer std APIs such as
  `Option::is_none_or` (1.82). rustfmt `max_width = 160`. Files are UTF-8 without BOM, LF.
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
2. In `aegis-core/src/formula/stem.rs`: add `("NAME", "NAME(args, [optional]) short description")`
   to `CATALOG` and a match arm in `call`. Report bad input with `num_err`/`val_err` and a reason.
3. In `formula/guide.rs`: add a `StemDoc` with category, a runnable example and the result shape.
   The test `every_stem_function_has_a_working_example` fails until every catalogued function has
   one that evaluates without an error cell.
4. Document it in `docs/STEM.md` (Korean) and, if it is a new category, in `docs/AI_GUIDE.md`.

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
`with(|a| ...)`); menus in `win/menus.rs`; commands in `win/extra.rs` and `win/screen.rs`; the
right-hand inspector panel in `win/inspect.rs`; editor autocomplete in `win/assist.rs`. Extend
`--smoke-test` (`smoke_screen` in `win/mod.rs`) for new behaviour.

## Release

Commit and push only when the person you work for asks. A release is: bump the workspace
version, `git tag -a vX.Y.Z`, push the tag; `.github/workflows/release.yml` builds the Inno Setup
installer, the portable ZIP and SHA256SUMS and publishes the GitHub release.
