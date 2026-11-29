"""Windows desktop regression: Korean typed straight onto a selected cell (no F2).

Needs an interactive desktop with the Korean IME (Microsoft IME, 2-beolsik) installed. The test
opens the IME of the app window in Hangul mode for the duration of the test and restores it.
"""
import ctypes
from ctypes import wintypes
import json
from pathlib import Path
import subprocess
import tempfile
import time

from chart_drag import GRID_DY, wait_for
from aegis_file_util import load_aegis_json  # v3 files are ZIP containers

user = ctypes.windll.user32
imm = ctypes.windll.imm32
imm.ImmGetDefaultIMEWnd.restype = wintypes.HWND
imm.ImmGetDefaultIMEWnd.argtypes = [wintypes.HWND]

WM_IME_CONTROL = 0x0283
IMC_GETOPENSTATUS = 0x0005
IMC_SETOPENSTATUS = 0x0006
IMC_GETCONVERSIONMODE = 0x0001
IMC_SETCONVERSIONMODE = 0x0002
IME_CMODE_HANGUL = 0x0001
KOREAN_LANGID = 0x0412


def type_keys(keys):
    for vk in keys:
        user.keybd_event(vk, 0, 0, 0)
        user.keybd_event(vk, 0, 2, 0)
        time.sleep(0.05)


def test_ime_input():
    user.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
    columns = [{"name": c, "type": "Any", "width_px": 100} for c in "ABC"]
    sheet = {"name": "Ime", "columns": columns}
    exe = Path(__file__).resolve().parents[1] / "build" / "aegis_gui.exe"
    with tempfile.TemporaryDirectory() as folder:
        path = Path(folder) / "ime.aegis"
        path.write_text(json.dumps({"format": "AegisSheet-v1", "version": 2, "sheets": [sheet]}), encoding="utf-8")
        app = subprocess.Popen([exe, path])
        ime_wnd = None
        old_open = None
        old_mode = None
        try:
            def window():
                w = user.FindWindowW("AegisSheetMainWindow", None)
                pid = wintypes.DWORD()
                user.GetWindowThreadProcessId(w, ctypes.byref(pid))
                return w if pid.value == app.pid else None
            hwnd = wait_for(window)
            user.ShowWindow(hwnd, 3)
            user.SetForegroundWindow(hwnd)
            wait_for(lambda: user.GetForegroundWindow() == hwnd)
            time.sleep(0.5)
            thread = user.GetWindowThreadProcessId(hwnd, None)
            layout = user.GetKeyboardLayout(thread) & 0xFFFF
            if layout != KOREAN_LANGID:
                print(f"SKIP: the app thread uses keyboard layout 0x{layout:04X}, not Korean")
                return
            ime_wnd = imm.ImmGetDefaultIMEWnd(hwnd)
            assert ime_wnd, "no IME window"
            old_open = user.SendMessageW(ime_wnd, WM_IME_CONTROL, IMC_GETOPENSTATUS, 0)
            user.SendMessageW(ime_wnd, WM_IME_CONTROL, IMC_SETOPENSTATUS, 1)
            old_mode = user.SendMessageW(ime_wnd, WM_IME_CONTROL, IMC_GETCONVERSIONMODE, 0)
            user.SendMessageW(ime_wnd, WM_IME_CONTROL, IMC_SETCONVERSIONMODE, old_mode | IME_CMODE_HANGUL)

            scale = user.GetDpiForWindow(hwnd) / 96
            def click(x, y):
                pos = round(x * scale) | (round((y + GRID_DY) * scale) << 16)
                user.SendMessageW(hwnd, 0x0201, 1, pos)
                user.SendMessageW(hwnd, 0x0202, 0, pos)
                time.sleep(0.1)

            click(100, 152)                                      # A1
            type_keys([ord(c) for c in "GKSRMF"] + [0x0D])     # 한글 + Enter -> A2
            type_keys([ord("R"), ord("K"), 0x0D])               # 가 + Enter (single syllable)
            type_keys([ord(c) for c in "DKSSUD"] + [0x09])     # 안녕 + Tab -> B3
            type_keys([0x31, 0x32, 0x0D])                       # digits are not composed: 12
            user.keybd_event(0x11, 0, 0, 0)
            user.keybd_event(ord("S"), 0, 0, 0)
            user.keybd_event(ord("S"), 0, 2, 0)
            user.keybd_event(0x11, 0, 2, 0)

            def values():
                cols = load_aegis_json(path)["sheets"][0]["columns"]
                return {(r, ci): v for ci, c in enumerate(cols) for r, v, *_ in c.get("values", [])}
            def saved():
                v = values()
                return v if v.get((2, 0)) == "안녕" else None
            try:
                got = wait_for(saved)
            except AssertionError as error:
                raise AssertionError(values()) from error
            assert got.get((0, 0)) == "한글", got
            assert got.get((1, 0)) == "가", got
            assert got.get((2, 1)) == "12", got
            print("Verified Korean IME input on a selected cell: 한글, 가, 안녕 committed with Enter/Tab")
        finally:
            if ime_wnd and old_mode is not None:
                user.SendMessageW(ime_wnd, WM_IME_CONTROL, IMC_SETCONVERSIONMODE, old_mode)
            if ime_wnd and old_open is not None:
                user.SendMessageW(ime_wnd, WM_IME_CONTROL, IMC_SETOPENSTATUS, old_open)
            app.terminate()
            app.wait(timeout=10)


if __name__ == "__main__":
    test_ime_input()
