# AegisSheet

**AegisSheet** is a high-performance, security-hardened, AI-native Windows desktop spreadsheet built with **C++20 + Windows 11 SDK (Direct2D / DirectWrite / CNG AES-256-GCM / Named Pipe Protected DACL)**.

## Quick Start (User Guide)

Launch the desktop spreadsheet directly via **`AegisSheet.bat`** (or `.\build\aegis_gui.exe [optional_file.aegis|csv]`).

### Everyday Spreadsheet Features
- **Clean Startup & Persistence (`.aegis` / `.csv`)**: Starts with a blank `Sheet1` ready for editing. Open/Save `.aegis` files (`Ctrl+O` / `Ctrl+S`), drag & drop `.aegis` or `.csv` files onto the window, or import/export CSV cleanly.
- **Native Korean IME & Excel Clipboard**: Formula bar & SQL editor use native Windows `EDIT` controls with full Korean IME composition (`한글`). Copy/Cut/Paste (`Ctrl+C` / `Ctrl+X` / `Ctrl+V`) uses standard TSV clipboard format for direct interoperability with Excel.
- **Multi-Cell Selection & Live Stats**: Drag or `Shift+Arrow` to select ranges and inspect live `Count / Sum / Avg` in the status bar.
- **Undo/Redo, Find, Go To, Sort & Rows**: `Ctrl+Z` / `Ctrl+Y`, `Ctrl+F` Find, `Ctrl+G` Go To (supports `E1500000` or row numbers), right-click context menus for row insertion/deletion, and column sorting.
- **Resizable Columns & Strong Schema**: Drag column header dividers to resize, or double-click any column header to configure **Name**, **Strong Type** (`Any`, `Int64`, `Double`, `Decimal128`, `String`, `ISO-Date`, `Bool`), **Physical/Currency Unit** (`kg`, `g`, `m`, `km`, `s`, `h`, `m/s`, `KRW`, `USD`, `KRW/kg`, `%`, etc.), and **AES-256-GCM Column Encryption**.
- **5-Tab Collapsible Inspector**:
  1. **DAG**: Visual dependency graph + bytecode VM step-by-step debugger.
  2. **History**: Git-style commit log per cell with one-click time-travel rollback.
  3. **AI Diff**: Review AI-proposed edits + cascaded formula impacts and **Approve & Merge** or **Reject**.
  4. **SQL**: Run `SELECT / JOIN / WHERE / GROUP BY / ORDER BY / LIMIT` queries and materialize into sheets.
  5. **Audit**: SHA-256 hash-chained audit log, live Named Pipe MCP toggle (`\\.\pipe\AegisSheet_Live`), and one-click **Copy Antigravity MCP Config**.
- **Showcase & 2M-Row Benchmark**: Available anytime under the **Samples** menu (`Load Showcase Workbook`, `Generate 2,000,000-Row SIMD Benchmark Sheet`, `Simulate AI Patch Proposal`).

## Building & Running Tests

```powershell
powershell -ExecutionPolicy Bypass -File scripts/build.ps1 -RunTests
```

### Executables in `build/`
- `build\aegis_gui.exe` — Production Direct2D desktop spreadsheet (`--smoke-test` supported)
- `build\aegis_tests.exe` — 17-suite automated verification suite
- `build\aegis_cli.exe --bench` — 2,000,000-row AVX2 SIMD benchmark & feature demo
- `build\aegis_mcp_server.exe` — Standalone MCP JSON-RPC 2.0 server (`--stdio` or `--pipe <name>`, `--file <path.aegis>`, `--demo`, `--csv <sheet>:<path>`)

## Connecting Antigravity to Your Real Workbook

In `aegis_gui.exe`, open the **Audit** tab (or **AI / MCP -> Copy Antigravity MCP Config JSON**) to copy a ready-to-use config pointing to `aegis_mcp_server.exe --stdio --file <your_workbook.aegis>`. Or configure manually:

```json
{
  "mcpServers": {
    "aegissheet": {
      "command": "c:\\프로그래밍_프로젝트\\엑셀_업그레이드\\build\\aegis_mcp_server.exe",
      "args": ["--stdio", "--file", "C:\\path\\to\\your_data.aegis", "--max-cells", "50", "--allow-wasm"]
    }
  }
}
```
