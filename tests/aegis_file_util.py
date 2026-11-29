"""Reads an .aegis workbook as one JSON object for the GUI test scripts.

A v3 file is a ZIP container (workbook.json, sheets/<n>.json, history.json); a v2 file is one JSON
text. Both come back in the v2 shape: every sheet has its "columns", the top level its "commits".
"""

import json
import zipfile
from pathlib import Path


def load_aegis_json(path):
    path = Path(path)
    if not zipfile.is_zipfile(path):
        return json.loads(path.read_text(encoding="utf-8"))
    with zipfile.ZipFile(path) as z:
        root = json.loads(z.read("workbook.json").decode("utf-8"))
        for sheet in root.get("sheets", []):
            part = sheet.pop("columns_part", None)
            if part:
                sheet["columns"] = json.loads(z.read(part).decode("utf-8"))
        if "history.json" in z.namelist():
            root["commits"] = json.loads(z.read("history.json").decode("utf-8"))
    return root
