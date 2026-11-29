"""Windows desktop regression for visible-row fill, paste and formula editing."""
import ctypes
from ctypes import wintypes
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from chart_drag import GRID_DY, wait_for
from aegis_file_util import load_aegis_json  # v3 files are ZIP containers


def test_grid_interaction():
    user = ctypes.windll.user32
    user.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
    columns = [{"name": c, "type": "Any", "width_px": 100} for c in "ABCDE"]
    columns[0]["values"] = [[0, "수량"], [1, "10"], [2, "20"], [3, "999"]]
    columns[2]["values"] = [[i, "표시" if i != 3 else "숨김"] for i in range(7)]
    sheet = {"name": "Grid", "columns": columns, "styles": [[1, 0, {"b": True}]],
             "filter": {"header_row": 0, "c0": 0, "c1": 2, "criteria": [[2, "표시"]]}}
    exe = Path(__file__).resolve().parents[1] / "build" / "aegis_gui.exe"
    old_cursor = wintypes.POINT()
    physical = "--pointer" in sys.argv
    if physical:
        user.GetCursorPos(ctypes.byref(old_cursor))
    with tempfile.TemporaryDirectory() as folder:
        path = Path(folder) / "grid.aegis"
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
                return "grid.aegis" in title.value and user.IsWindowVisible(hwnd)
            wait_for(loaded)
            user.ShowWindow(hwnd, 3)
            scale = user.GetDpiForWindow(hwnd) / 96
            # Deliver the native input messages to this process only. This keeps the
            # regression deterministic even when another desktop window owns focus.
            thread = user.GetWindowThreadProcessId(hwnd, None)
            current = ctypes.windll.kernel32.GetCurrentThreadId()
            assert user.AttachThreadInput(current, thread, True)
            time.sleep(.3)

            def drag(x, y, end_x, end_y):
                def pos(xx, yy):
                    return round(xx*scale) | (round((yy + GRID_DY)*scale) << 16)
                user.SendMessageW(hwnd, 0x0201, 1, pos(x, y))
                user.SendMessageW(hwnd, 0x0200, 1, pos(end_x, end_y))
                user.SendMessageW(hwnd, 0x0202, 0, pos(end_x, end_y))
                user.RedrawWindow(hwnd, None, 0, 0x101)
                time.sleep(.04)

            def click(x, y):
                drag(x, y, x, y)

            def keys(*codes):
                state = (ctypes.c_ubyte * 256)()
                user.GetKeyboardState(state)
                changed = (ctypes.c_ubyte * 256).from_buffer_copy(state)
                for key in codes[:-1]:
                    changed[key] = 0x80
                user.SetKeyboardState(changed)
                try:
                    child = user.GetFocus()
                    dest = child if child and user.IsChild(hwnd, child) else hwnd
                    user.SendMessageW(dest, 0x0100, codes[-1], 0)
                    user.SendMessageW(dest, 0x0101, codes[-1], 0)
                finally:
                    user.SetKeyboardState(state)
                user.RedrawWindow(hwnd, None, 0, 0x101)
                time.sleep(.06)

            def read():
                return load_aegis_json(path)["sheets"][0]

            # Two seed rows. A4 is filtered out between A3 and A5.
            def pointer_drag(x, y, end_x, end_y):
                def move(xx, yy):
                    p = wintypes.POINT(round(xx*scale),round((yy + GRID_DY)*scale))
                    user.ClientToScreen(hwnd, ctypes.byref(p))
                    assert user.GetForegroundWindow() == hwnd
                    assert user.SetCursorPos(p.x, p.y)
                    time.sleep(.1)
                move(x, y)
                user.mouse_event(2, 0, 0, 0, 0)
                try:
                    time.sleep(.1)
                    move(end_x, end_y)
                finally:
                    user.mouse_event(4, 0, 0, 0, 0)
                time.sleep(.15)
            if physical:
                user.SetForegroundWindow(hwnd)
                wait_for(lambda: user.GetForegroundWindow() == hwnd)
            fill_drag = pointer_drag if physical else drag
            fill_drag(100, 177, 100, 202)
            fill_drag(164, 215, 130, 251)
            keys(17, ord("S"))
            def filled():
                values = dict(read()["columns"][0]["values"])
                return values.get(5) == "40" and values.get(4) == "30" and values.get(3) == "999"
            try:
                wait_for(filled)
                assert any(r == 4 and c == 0 and style.get("b") for r, c, style in read()["styles"])
            except AssertionError as error:
                raise AssertionError(read()) from error

            # F2, typed function prefix, autocomplete, pointer range, F4, Enter.
            click(214, 177)
            keys(0x71)
            edit = user.FindWindowExW(hwnd, 0, "EDIT", None)
            for ch in "=SU":
                user.SendMessageW(edit, 0x0102, ord(ch), 0)
            suggestions = user.FindWindowExW(hwnd, 0, "LISTBOX", None)
            assert suggestions and user.IsWindowVisible(suggestions), "Function list missing"
            # Pick SUM explicitly since several functions start with SU.
            index = user.SendMessageW(suggestions, 0x1A2, -1, ctypes.c_wchar_p("SUM"))
            assert index >= 0
            user.SendMessageW(suggestions, 0x186, index, 0)
            keys(9)
            drag(103, 177, 103, 202)
            keys(0x73)
            user.SendMessageW(edit, 0x0102, ord(")"), 0)
            keys(13)
            keys(17, ord("S"))
            def formula():
                return dict(read()["columns"][1].get("formulas", [])).get(1) == "=SUM($A$2:$A$3)"
            wait_for(formula)

            click(214, 177)
            keys(17, ord("C"))
            click(414, 177)
            keys(17, 16, ord("V"))
            keys(17, ord("S"))
            wait_for(lambda: dict(read()["columns"][3]["values"]).get(1) == "30")
            # Clear only visible values and undo the edit in one step.
            drag(100, 177, 100, 251)
            keys(0x2e)
            keys(17, ord("S"))
            wait_for(lambda: dict(read()["columns"][0]["values"]) == {0: "수량", 3: "999"})
            keys(17, ord("Z"))
            keys(17, ord("S"))
            wait_for(filled)
            # Double-click B2's handle: the adjacent A column supplies the visible extent.
            click(214,177)
            user.SendMessageW(hwnd,0x0203,1,round(264*scale) | (round((190 + GRID_DY)*scale)<<16))
            user.SendMessageW(hwnd,0x0111,1003,0)
            formulas = dict(read()["columns"][1]["formulas"])
            assert 3 not in formulas and formulas.get(5) == "=SUM($A$2:$A$3)", formulas
            # Drag the expanded range back inside it to clear its tail.
            drag(264,265,211,201)
            user.SendMessageW(hwnd,0x0111,1003,0)
            assert set(dict(read()["columns"][1]["formulas"])) == {1,2}
            user.SendMessageW(hwnd,0x0111,1101,0)
            user.SendMessageW(hwnd,0x0111,1101,0)
            # Ctrl+Shift+Down selects the visible data block in A. Copying excludes A4.
            click(103,177)
            keys(17,16,0x28)
            keys(17,ord("C"))
            click(514,177)
            keys(17,ord("V"))
            keys(17,ord("S"))
            assert dict(read()["columns"][4]["values"]) == {1:"10",2:"20",4:"30",5:"40"}
            user.SendMessageW(hwnd,0x0111,1101,0)

            # Find/Replace is modeless. Exercise the real dialog controls.
            keys(17, ord("H"))
            def owned_dialog():
                w = 0
                while True:
                    w = user.FindWindowExW(0, w, "#32770", None)
                    if not w or user.GetWindow(w, 4) == hwnd:
                        return w
            dialog = wait_for(owned_dialog)
            user.SendDlgItemMessageW(dialog, 0x480, 0x000C, 0, ctypes.c_wchar_p("수량"))
            user.SendDlgItemMessageW(dialog, 0x481, 0x000C, 0, ctypes.c_wchar_p("개수"))
            user.SendDlgItemMessageW(dialog, 0x401, 0x00F5, 0, 0)
            assert user.IsWindow(dialog)
            user.SendMessageW(dialog, 0x0010, 0, 0)
            user.SendMessageW(hwnd, 0x0111, 1003, 0)
            wait_for(lambda: dict(read()["columns"][0]["values"]).get(0) == "개수")

            # Freeze above and left of B2; the output contains both splits.
            click(215, 177)
            user.SendMessageW(hwnd, 0x0111, 1481, 0)
            user.SendMessageW(hwnd, 0x0111, 1003, 0)
            assert read()["frozen_rows"] == read()["frozen_cols"] == 1, (read()["frozen_rows"], read()["frozen_cols"])
            # Use the filter dropdown on C1 and choose all distinct values.
            user.PostMessageW(hwnd, 0x0201, 1, round(352*scale) | (round((152 + GRID_DY)*scale)<<16))
            checklist = wait_for(lambda: user.FindWindowW("AegisFilterChecklist", None))
            assert user.FindWindowExW(checklist, 0, "SysListView32", None)
            user.SendMessageW(checklist, 0x0111, 10, 0)
            user.SendMessageW(checklist, 0x0111, 1, 0)
            user.PostMessageW(checklist, 0, 0, 0)
            wait_for(lambda: not user.IsWindow(checklist))
            user.SendMessageW(hwnd, 0x0111, 1003, 0)
            assert read()["filter"]["criteria"] == []
            # AutoFit can be undone without disturbing the pane or edited cells.
            user.SendMessageW(hwnd, 0x0203, 1, round(164*scale) | (round((124 + GRID_DY)*scale)<<16))
            user.SendMessageW(hwnd, 0x0111, 1003, 0)
            assert read()["columns"][0]["width_px"] != 100
            user.SendMessageW(hwnd, 0x0111, 1101, 0)
            user.SendMessageW(hwnd, 0x0111, 1003, 0)
            assert read()["columns"][0]["width_px"] == 100
            # A live MCP client honors changes to the user's approval menu immediately.
            user.SendMessageW(hwnd, 0x0111, 1401, 0)
            def propose(value):
                request = {"jsonrpc":"2.0", "id":1, "method":"tools/call", "params":{
                    "name":"propose_batch_patch", "arguments":{"description":"GUI approval test",
                    "patches":[{"sheet":"Grid","cell":"E1","value":value}]}}}
                response = subprocess.run([exe.with_name("aegis_mcp_server.exe"), "--connect-live", str(app.pid)],
                    input=json.dumps(request)+"\n", capture_output=True, encoding="utf-8", timeout=8, check=True)
                reply = json.loads(response.stdout)
                assert "result" in reply, reply
                return json.loads(reply["result"]["content"][0]["text"])["status"]
            assert propose("11") == "pending_human_approval"
            user.SendMessageW(hwnd, 0x0111, 1405, 0)
            assert propose("22") == "applied"
            user.SendMessageW(hwnd, 0x0111, 1003, 0)
            assert dict(read()["columns"][4]["values"])[0] == "22"
            user.SendMessageW(hwnd, 0x0111, 1405, 0)
            assert propose("33") == "pending_human_approval"
            user.SendMessageW(hwnd, 0x0111, 1101, 0)
            user.SendMessageW(hwnd, 0x0111, 1003, 0)
            assert read()["columns"][4]["values"] == []
            print("Verified grid editing, find/replace, freeze panes, checklist, AutoFit, and live MCP approval toggle")
        finally:
            if "current" in locals():
                user.AttachThreadInput(current, thread, False)
            app.terminate()
            app.wait(timeout=5)
            if physical:
                user.SetCursorPos(old_cursor.x, old_cursor.y)


if __name__ == "__main__":
    test_grid_interaction()
