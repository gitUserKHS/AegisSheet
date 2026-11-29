"""Windows desktop regression for the roadmap UI: format painter, borders, decimal buttons,
arrow-key references in a formula, hidden rows, sheet duplication and Ctrl+click selections.

Commands are sent as WM_COMMAND with the ids read from gui_main.cpp, clicks and keys as window
messages (like grid_interaction.py), and the result is checked in the saved .aegis file.
"""
import ctypes
from ctypes import wintypes
import json
from pathlib import Path
import re
import subprocess
import tempfile
import time

from chart_drag import GRID_DY, wait_for
from aegis_file_util import load_aegis_json

ROOT = Path(__file__).resolve().parents[1]


def command_ids():
    src = (ROOT / "src" / "gui" / "gui_main.cpp").read_text(encoding="utf-8")
    body = src[src.index("enum MenuCmd {") + len("enum MenuCmd {"):]
    body = body[: body.index("};")]
    body = "\n".join(line.split("//")[0] for line in body.splitlines())
    ids, value = {}, -1
    for item in body.split(","):
        item = item.strip()
        if not item:
            continue
        if "=" in item:
            name, number = (part.strip() for part in item.split("="))
            value = int(number)
        else:
            name, value = item, value + 1
        ids[name] = value
    return ids


def test_roadmap_ui():
    cmd = command_ids()
    user = ctypes.windll.user32
    user.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
    columns = [{"name": c, "type": "Any", "width_px": 100} for c in "ABCDE"]
    columns[0]["values"] = [[0, "1.5"], [1, "2"], [2, "3"], [3, "4"]]
    sheet = {"name": "Grid", "columns": columns}
    exe = ROOT / "build" / "aegis_gui.exe"
    with tempfile.TemporaryDirectory() as folder:
        path = Path(folder) / "roadmap.aegis"
        path.write_text(json.dumps({"format": "AegisSheet-v1", "version": 2, "sheets": [sheet]}), encoding="utf-8")
        app = subprocess.Popen([exe, path])
        try:
            def window():
                w = user.FindWindowW("AegisSheetMainWindow", None)
                pid = wintypes.DWORD()
                user.GetWindowThreadProcessId(w, ctypes.byref(pid))
                return w if pid.value == app.pid else None
            hwnd = wait_for(window)

            def loaded():
                title = ctypes.create_unicode_buffer(512)
                user.GetWindowTextW(hwnd, title, 512)
                return "roadmap.aegis" in title.value and user.IsWindowVisible(hwnd)
            wait_for(loaded)
            user.ShowWindow(hwnd, 3)
            scale = user.GetDpiForWindow(hwnd) / 96
            thread = user.GetWindowThreadProcessId(hwnd, None)
            current = ctypes.windll.kernel32.GetCurrentThreadId()
            assert user.AttachThreadInput(current, thread, True)
            time.sleep(.3)

            def pos(x, y):
                return round(x * scale) | (round((y + GRID_DY) * scale) << 16)

            def with_keys(held, action):
                state = (ctypes.c_ubyte * 256)()
                user.GetKeyboardState(state)
                changed = (ctypes.c_ubyte * 256).from_buffer_copy(state)
                for key in held:
                    changed[key] = 0x80
                user.SetKeyboardState(changed)
                try:
                    action()
                finally:
                    user.SetKeyboardState(state)
                user.RedrawWindow(hwnd, None, 0, 0x101)
                time.sleep(.06)

            def click_cell(row, col, held=()):
                x, y = 110 + 100 * col, 152 + 25 * row
                def press():
                    user.SendMessageW(hwnd, 0x0201, 1, pos(x, y))
                    user.SendMessageW(hwnd, 0x0202, 0, pos(x, y))
                with_keys(held, press)

            def keys(*codes):
                def press():
                    child = user.GetFocus()
                    dest = child if child and user.IsChild(hwnd, child) else hwnd
                    user.SendMessageW(dest, 0x0100, codes[-1], 0)
                    user.SendMessageW(dest, 0x0101, codes[-1], 0)
                with_keys(codes[:-1], press)

            def command(name):
                user.SendMessageW(hwnd, 0x0111, cmd[name], 0)
                user.RedrawWindow(hwnd, None, 0, 0x101)
                time.sleep(.06)

            # Format painter: A1 bold, copied onto C3
            click_cell(0, 0)
            keys(17, ord("B"))
            command("CMD_FMT_PAINTER")
            click_cell(2, 2)
            # Borders on A2; one more decimal place on A1
            click_cell(1, 0)
            command("CMD_BORDER_ALL")
            click_cell(0, 0)
            user.SendMessageW(hwnd, 0x0111, cmd["CMD_TB_BASE"] + hit_id("HIT_DEC_INC"), 0)
            time.sleep(.06)
            # Ctrl+click: A4 and C4 together, then Delete clears both
            click_cell(3, 0)
            click_cell(3, 2, held=(17,))
            keys(0x2E)
            # Point mode: in B1 type "=" and press Down, Enter -> =B2
            click_cell(0, 1)
            user.SendMessageW(hwnd, 0x0102, ord("="), 0)
            time.sleep(.1)
            keys(0x28)
            keys(13)
            # Single-digit click-away and arrow-key commit regression: D1='7' (click away), D2='9' (Down arrow)
            click_cell(0, 3)
            user.SendMessageW(hwnd, 0x0102, ord("7"), 0)
            time.sleep(.06)
            click_cell(1, 3)
            user.SendMessageW(hwnd, 0x0102, ord("9"), 0)
            time.sleep(.06)
            keys(0x28)
            # Hide row 3, then duplicate the sheet (the copy becomes active)
            click_cell(2, 0)
            command("CMD_ROW_HIDE")
            command("CMD_SHEET_DUPLICATE")
            keys(17, ord("S"))

            def saved():
                doc = load_aegis_json(path)
                return doc if len(doc.get("sheets", [])) == 2 else None
            doc = wait_for(saved)
            grid = doc["sheets"][0]
            styles = {(r, c): st for r, c, st in grid.get("styles", [])}
            try:
                assert styles.get((2, 2), {}).get("b"), "format painter did not copy bold to C3"
                assert styles.get((1, 0), {}).get("borders") == 15, "borders missing on A2"
                assert styles.get((0, 0), {}).get("nf") == "0.0", "decimal button did not add a place"
                assert dict(grid["columns"][1].get("formulas", [])).get(0) == "=B2", "arrow key did not pick B2"
                values = dict(grid["columns"][0].get("values", []))
                assert 3 not in values, "Ctrl+click range was not cleared"
                assert grid.get("hidden_rows") == [2], "row 3 not hidden"
                d_vals = dict(grid["columns"][3].get("values", []))
                assert d_vals.get(0) == "7", f"single-digit click-away lost on D1: {d_vals}"
                assert d_vals.get(1) == "9", f"single-digit arrow-key commit lost on D2: {d_vals}"
                assert doc["sheets"][1]["name"] == "Grid (2)", "sheet not duplicated"
            except AssertionError as error:
                raise AssertionError(json.dumps(grid, ensure_ascii=False)[:2000]) from error
        finally:
            user.PostMessageW(hwnd, 0x0010, 0, 0) if 'hwnd' in locals() else None
            try:
                app.wait(timeout=10)
            except subprocess.TimeoutExpired:
                app.kill()
    print("Verified format painter, borders, decimals, Ctrl+click clear, arrow-key reference, hidden row and sheet copy")


def hit_id(name):
    src = (ROOT / "src" / "gui" / "gui_main.cpp").read_text(encoding="utf-8")
    body = src[src.index("enum HitId {") + len("enum HitId {"):]
    body = body[: body.index("};")]
    body = "\n".join(line.split("//")[0] for line in body.splitlines())
    value = -1
    for item in body.split(","):
        item = item.strip()
        if not item:
            continue
        if "=" in item:
            n, number = (part.strip() for part in item.split("="))
            value = int(number)
        else:
            n, value = item, value + 1
        if n == name:
            return value
    raise KeyError(name)


if __name__ == "__main__":
    test_roadmap_ui()
