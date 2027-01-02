"""Reads workbooks made by openpyxl, xlwt (.xls) and odfpy (.ods), and opens exported workbooks with openpyxl.

uv run -q --no-project --python 3.13 --with openpyxl==3.1.5 --with xlwt==1.3.0 --with odfpy==1.4.1 python tests/interop/excel.py target/debug/fieldmock
"""

import base64
import io
import sys

try:
    import openpyxl
    import xlwt
    from odf.opendocument import OpenDocumentSpreadsheet
    from odf.table import Table, TableCell, TableRow
    from odf.text import P
except ImportError as error:
    print("skipped: a package is not available:", error)
    sys.exit(0)

from simulator import control, free_port, simulator

MAP = {
    "id": "plant",
    "name": "=Plant",
    "notation": "modicon",
    "unmapped": "zero",
    "order": "CDAB",
    "order16": "BA",
    "points": [
        {"name": "=SUM(A1:A9)", "area": "holding", "address": 0, "type": "uint16", "access": "r",
         "description": "line one\nline two", "bits": [{"name": "run", "bit": 0, "labels": {"0": "stop", "1": "go"}}, {"name": "mode", "bit": 3, "width": 2}],
         "source": {"kind": "sine", "min": 0, "max": 100, "periodSec": 60}},
        {"name": "first coil", "area": "coil", "address": 0, "type": "bool", "access": "rw", "source": {"kind": "fixed", "value": True}},
        {"name": "label", "area": "holding", "address": 9, "type": "string", "length": 7, "access": "rw", "source": {"kind": "fixed", "value": "007"}},
        {"name": "volt", "area": "input", "address": 1, "type": "int16", "scale": 0.1, "offset": -40, "unit": "V", "access": "r", "source": {"kind": "fixed", "value": 21.5}},
    ],
}


def datasheet():
    """A cover page, a hidden sheet, a table below two title rows, merged cells and numbers kept as floats."""
    book = openpyxl.Workbook()
    cover = book.active
    cover.title = "Cover"
    cover.append(["Inverter X", "Modbus manual"])
    hidden = book.create_sheet("Old")
    hidden.sheet_state = "hidden"
    hidden.append(["Address", "Name", "Type"])
    for row in range(50):
        hidden.append([40001 + row, f"old{row}", "UINT16"])
    small = book.create_sheet("Coils")
    small.append(["Address", "Name", "Type"])
    small.append([1, "start", "BOOL"])
    table = book.create_sheet("Registers")
    table.append(["Modbus register map, model X"])
    table.append(["Revision 2"])
    table.append([])
    table.append(["No", "Address", "Tag Name", "Data Type", "Scale", "Unit", "R/W", "Group"])
    table.append([1, 40001.0, "voltage", "UINT16", 0.1, "V", "R", "Grid"])
    table.append([2, 40002.0, "current", "INT16", 0.01, "A", "R", None])
    table.append([3, 40003.0, "power", "INT32", 1, "W", "R", None])
    table.append(["Settings"])
    table.append([4, 40010.0, "limit", "UINT16", None, "%", "R/W", "Control"])
    table.merge_cells("A1:H1")
    table.merge_cells("H5:H7")
    table.merge_cells("A8:H8")
    # One cell far away must not use up the memory
    table["IV1000000"] = "stray"
    return book


def encode(book):
    file = io.BytesIO()
    book.save(file)
    return base64.b64encode(file.getvalue()).decode()


def reads_a_datasheet(call):
    data = encode(datasheet())
    first = call("import_file", data=data, options={})
    assert first["sheets"] == ["Cover", "Coils", "Registers"], first["sheets"]
    assert (first["sheet"], first["header"], first["points"]) == ("Registers", 4, []), first
    read = call("import_file", data=data, options={"notation": "modicon", "columns": {**first["columns"], "description": 7}})
    seen = [(p["name"], p["address"], p["type"], p.get("scale", 1), p["access"], p.get("description")) for p in read["points"]]
    assert seen == [
        ("voltage", 0, "uint16", 0.1, "r", "Grid"),
        ("current", 1, "int16", 0.01, "r", "Grid"),
        ("power", 2, "int32", 1, "r", "Grid"),
        ("limit", 9, "uint16", 1, "rw", "Control"),
    ], seen
    assert [row["line"] for row in read["skipped"]] == [8, 1000000], read["skipped"]
    coils = call("import_file", data=data, options={"notation": "modicon", "sheet": "Coils"})
    assert [(p["name"], p["area"], p["address"]) for p in coils["points"]] == [("start", "coil", 0)], coils


def reads_older_and_open_formats(call):
    lines = [["Inverter"], ["Address", "Name", "Type", "Scale"], [40001, "voltage", "UINT16", 0.1], [40002, "전류", "INT16", 0.01]]
    old = xlwt.Workbook()
    sheet = old.add_sheet("Map")
    for row, line in enumerate(lines):
        for column, value in enumerate(line):
            sheet.write(row, column, value)
    opened = OpenDocumentSpreadsheet()
    table = Table(name="Map")
    for line in lines:
        row = TableRow()
        for value in line:
            number = not isinstance(value, str)
            cell = TableCell(valuetype="float", value=value) if number else TableCell(valuetype="string")
            cell.addElement(P(text=str(value)))
            row.addElement(cell)
        table.addElement(row)
    opened.spreadsheet.addElement(table)
    for name, book in (("xls", old), ("ods", opened)):
        read = call("import_file", data=encode(book), options={"notation": "modicon"})
        seen = [(p["name"], p["address"], p["type"], p["scale"]) for p in read["points"]]
        assert seen == [("voltage", 0, "uint16", 0.1), ("전류", 1, "int16", 0.01)], (name, read)
        assert (read["header"], read["sheets"]) == (2, ["Map"]), (name, read)


def opens_an_export(call):
    for korean in (False, True):
        data = call("export_map", map=MAP, format="xlsx", korean=korean)["data"]
        book = openpyxl.load_workbook(io.BytesIO(base64.b64decode(data)))
        table, about = book.worksheets
        assert [cell.value for cell in table[1]][:4] == (["주소", "이름", "영역", "타입"] if korean else ["Address", "Name", "Area", "Type"])
        assert table.freeze_panes == "C2" and table.auto_filter.ref == "A1:N5", (table.freeze_panes, table.auto_filter.ref)
        rows = [[cell.value for cell in row] for row in table.iter_rows(min_row=2)]
        assert rows[0][:2] == ["40001", "=SUM(A1:A9)"] and rows[1][0] == "00001", rows
        assert table["B2"].data_type == "s", "the name became a formula"
        assert (rows[3][7], rows[3][8], rows[3][13]) == (0.1, -40, 21.5) and rows[0][11] == "line one\nline two", rows[0]
        assert rows[0][12] == "0 run: 0=stop, 1=go\n3-4 mode" and rows[0][13] == "sine(0, 100, 60)", rows[0]
        assert about["A1"].value == "FieldMock"
        # A person edits it in another program and imports it again
        table["B3"] = "renamed coil"
        back = call("import_file", data=encode(book), options={})
        wanted = [dict(point) for point in MAP["points"]]
        wanted[1]["name"] = "renamed coil"
        assert back["points"] == wanted, (back["points"], wanted)
        settings = {key: back["settings"][key] for key in ("name", "notation", "unmapped", "order", "order16")}
        assert settings == {key: MAP[key] for key in settings}, settings
        assert back["sheets"] == [table.title] and back["skipped"] == []


device = {"id": "d", "name": "D", "map": "plant", "host": "127.0.0.1", "port": free_port(), "unitId": 1}
with simulator([MAP], [device]) as engine:
    call = control(engine)
    reads_a_datasheet(call)
    reads_older_and_open_formats(call)
    opens_an_export(call)
print("ok")
