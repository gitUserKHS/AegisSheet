"""Windows desktop regression: a rejected entry stays in the editor, and Ctrl+S saves an entry
that is still being typed. The test switches the app's IME to alphanumeric mode and restores it."""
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
IMC_GETCONVERSIONMODE = 0x0001
IMC_SETCONVERSIONMODE = 0x0002

VK = {"=": (0xBB, False), "(": (0x39, True), ")": (0x30, True), ":": (0xBA, True)}


def type_text(text):
    for ch in text:
        if ch in VK:
            vk, shifted = VK[ch]
        else:
            vk, shifted = ord(ch.upper()), False
        if shifted:
            user.keybd_event(0x10, 0, 0, 0)
        user.keybd_event(vk, 0, 0, 0)
        user.keybd_event(vk, 0, 2, 0)
        if shifted:
            user.keybd_event(0x10, 0, 2, 0)
        time.sleep(0.04)


def key(vk, ctrl=False):
    if ctrl:
        user.keybd_event(0x11, 0, 0, 0)
    user.keybd_event(vk, 0, 0, 0)
    user.keybd_event(vk, 0, 2, 0)
    if ctrl:
        user.keybd_event(0x11, 0, 2, 0)
    time.sleep(0.15)


def test_edit_recovery():
    user.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
    columns = [{"name": c, "type": "Any", "width_px": 100, "values": [[0, "5"]] if c == "A" else []} for c in "ABC"]
    exe = Path(__file__).resolve().parents[1] / "build" / "aegis_gui.exe"
    with tempfile.TemporaryDirectory() as folder:
        path = Path(folder) / "edit.aegis"
        path.write_text(json.dumps({"format": "AegisSheet-v1", "version": 2, "sheets": [{"name": "E", "columns": columns}]}),
                        encoding="utf-8")
        app = subprocess.Popen([exe, path])
        ime_wnd = None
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
            ime_wnd = imm.ImmGetDefaultIMEWnd(hwnd)
            if ime_wnd:
                old_mode = user.SendMessageW(ime_wnd, WM_IME_CONTROL, IMC_GETCONVERSIONMODE, 0)
                user.SendMessageW(ime_wnd, WM_IME_CONTROL, IMC_SETCONVERSIONMODE, 0)  # alphanumeric
            scale = user.GetDpiForWindow(hwnd) / 96
            pos = round(214 * scale) | (round((152 + GRID_DY) * scale) << 16)       # B1
            user.SendMessageW(hwnd, 0x0201, 1, pos)
            user.SendMessageW(hwnd, 0x0202, 0, pos)
            time.sleep(0.2)

            type_text("=SUM(A1")      # missing ')'
            key(0x0D)                 # rejected: the editor must keep the text
            type_text(")")
            key(0x0D)                 # now accepted, selection moves to B2
            type_text("123")          # typed into B2, not committed yet
            key(ord("S"), ctrl=True)  # Ctrl+S commits the entry and saves

            # Regression: typing a single digit and clicking away (or pressing Down arrow) must commit it!
            pos_c1 = round(314 * scale) | (round((152 + GRID_DY) * scale) << 16)    # C1
            pos_c2 = round(314 * scale) | (round((177 + GRID_DY) * scale) << 16)    # C2
            user.SendMessageW(hwnd, 0x0201, 1, pos_c1)
            user.SendMessageW(hwnd, 0x0202, 0, pos_c1)
            time.sleep(0.15)
            type_text("7")            # single digit in C1
            user.SendMessageW(hwnd, 0x0201, 1, pos_c2)  # click away to C2 without Enter
            user.SendMessageW(hwnd, 0x0202, 0, pos_c2)
            time.sleep(0.15)
            type_text("9")            # single digit in C2
            key(0x28)                 # Down arrow commits C2 and moves to C3
            key(ord("S"), ctrl=True)

            def cols():
                return load_aegis_json(path)["sheets"][0]["columns"]
            def saved():
                c = cols()
                c2_vals = dict(c[2].get("values", []))
                return c if (dict(c[1].get("values", [])).get(1) == "123" and
                             c2_vals.get(0) == "7" and c2_vals.get(1) == "9") else None
            try:
                c = wait_for(saved)
            except AssertionError as error:
                raise AssertionError(cols()) from error
            assert str(dict(c[1].get("formulas", [])).get(0, "")).upper() == "=SUM(A1)", c[1]
            print("Verified: rejected formula recovery, Ctrl+S pending commit, and single-digit click-away/arrow-key commit")
        finally:
            if ime_wnd and old_mode is not None:
                user.SendMessageW(ime_wnd, WM_IME_CONTROL, IMC_SETCONVERSIONMODE, old_mode)
            app.terminate()
            app.wait(timeout=10)


if __name__ == "__main__":
    test_edit_recovery()
