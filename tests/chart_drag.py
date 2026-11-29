"""Run on an interactive Windows desktop. Exercise real pointer input and verify Ctrl+S."""
import ctypes
from ctypes import wintypes
import json
from pathlib import Path
import subprocess
import tempfile
import time
from aegis_file_util import load_aegis_json  # v3 files are ZIP containers


# The live KPI bar (on by default) sits between the formula bar and the grid,
# so every grid coordinate below is shifted down by its height (DIPs).
GRID_DY = 26


def wait_for(check, timeout=8):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        result = check()
        if result:
            return result
        time.sleep(0.05)
    raise AssertionError("Timed out waiting for " + check.__name__)


def test_chart_drag():
    user = ctypes.windll.user32
    user.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
    old_cursor = wintypes.POINT()
    user.GetCursorPos(ctypes.byref(old_cursor))
    fixture = {"format": "AegisSheet-v1", "version": 2, "sheets": [{
        "name": "Drag", "columns": [{"name": c, "type": "Any", "width_px": 100} for c in "ABCDEF"],
        "charts": [{"type": 0, "title": "Drag test", "from": "A1", "to": "B2",
                    "anchor": "A1", "w": 240, "h": 160}],
    }]}
    exe = Path(__file__).resolve().parents[1] / "build" / "aegis_gui.exe"
    with tempfile.TemporaryDirectory() as folder:
        path = Path(folder) / "chart-drag.aegis"
        path.write_text(json.dumps(fixture), encoding="utf-8")
        app = subprocess.Popen([exe, path])
        try:
            def app_window():
                hwnd = user.FindWindowW("AegisSheetMainWindow", None)
                pid = wintypes.DWORD()
                user.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
                return hwnd if pid.value == app.pid else None

            hwnd = wait_for(app_window)
            user.ShowWindow(hwnd, 3)
            user.SetForegroundWindow(hwnd)
            wait_for(lambda: user.GetForegroundWindow() == hwnd)
            time.sleep(0.5)
            scale = user.GetDpiForWindow(hwnd) / 96

            def point(x, y):
                pos = wintypes.POINT(round(x * scale), round((y + GRID_DY) * scale))
                user.ClientToScreen(hwnd, ctypes.byref(pos))
                assert user.GetForegroundWindow() == hwnd, "Test window lost focus"
                assert user.SetCursorPos(pos.x, pos.y), "Interactive desktop unavailable"

            def drag(x, y, dx, dy):
                point(x, y)
                user.mouse_event(2, 0, 0, 0, 0)
                try:
                    time.sleep(0.12)
                    point(x + dx, y + dy)
                finally:
                    user.mouse_event(4, 0, 0, 0, 0)
                time.sleep(0.12)

            # Grid origin at (64, 140 + GRID_DY) DIPs, chart inset 4, row height 25.
            drag(90, 158, 100, 50)
            drag(168 + 240 - 5, 194 + 160 - 5, 45, 25)
            assert user.GetForegroundWindow() == hwnd
            user.keybd_event(0x11, 0, 0, 0)
            user.keybd_event(ord("S"), 0, 0, 0)
            user.keybd_event(ord("S"), 0, 2, 0)
            user.keybd_event(0x11, 0, 2, 0)

            def saved_chart():
                chart = load_aegis_json(path)["sheets"][0]["charts"][0]
                return chart if chart["anchor"] == "B3" else None

            chart = wait_for(saved_chart)
            assert abs(chart["w"] - 285) <= 1 and abs(chart["h"] - 185) <= 1, chart
            print(f"Saved chart at {chart['anchor']}, {chart['w']} x {chart['h']}")
        finally:
            app.terminate()
            app.wait(timeout=5)
            user.SetCursorPos(old_cursor.x, old_cursor.y)


if __name__ == "__main__":
    test_chart_drag()
