"""Reads and writes a FieldMock EtherNet/IP device with pylogix and pycomm3, two independent clients.

    uv run --no-project --python 3.13 --with pylogix==1.1.8 --with pycomm3==1.2.16 \
        python tests/interop/enip.py target/debug/fieldmock

pycomm3 is checked without a tag upload (init_tags=False) and with one, which it needs before it can read a tag by name.
"""

import sys

from simulator import free_port, simulator

try:
    import pylogix
except ImportError as error:
    pylogix = None
    print(f"skipped pylogix: {error}")
try:
    import pycomm3
except ImportError as error:
    pycomm3 = None
    print(f"skipped pycomm3: {error}")
if not (pylogix or pycomm3):
    sys.exit(0)


def fixed(name, kind, value, **more):
    return {"name": name, "at": name, "type": kind, "source": {"kind": "fixed", "value": value}, **more}


VALUES = {
    "Run": ("bool", True),
    "Tiny": ("int8", -5),
    "Line1_Speed": ("int16", -1200),
    "Total": ("int32", 305419896),
    "Energy": ("int64", -(2**40)),
    "Flow": ("float32", 12.5),
    "Precise": ("float64", -0.1),
    "Program:Main.Counter": ("int32", 77),
}
PLC = {
    "id": "plc", "name": "PLC", "family": "cip",
    "points": [
        *[fixed(name, kind, value) for name, (kind, value) in VALUES.items()],
        fixed("Serial", "int32", 9, access="r"),
        fixed("Level", "int16", 12.5, scale=0.1),
        *[fixed(f"Recipe[{n}]", "int32", n * 3) for n in range(2000)],
        *[fixed(f"Station_{n:03}", "int16", n) for n in range(300)],
    ],
}


def check_pylogix(port, size):
    with pylogix.PLC("127.0.0.1", port=port, timeout=5) as plc:
        plc.ConnectionSize = size

        def read(tag, *count):
            answer = plc.Read(tag, *count)
            assert answer.Status == "Success", answer
            return answer.Value

        for name, (_, value) in VALUES.items():
            assert read(name) == value, name
        assert read("Level") == 125
        assert read("Total.3") is bool(305419896 >> 3 & 1)
        assert read("Recipe[7]") == 21
        # Larger than one packet, so this goes through Read Tag Fragmented
        assert read("Recipe[0]", 2000) == [n * 3 for n in range(2000)]
        several = plc.Read(list(VALUES))
        assert [answer.Value for answer in several] == [value for _, value in VALUES.values()], several

        def write(tag, value):
            answer = plc.Write(tag, value)
            assert answer.Status == "Success", answer

        write("Run", False)
        write("Line1_Speed", 321)
        write("Flow", -2.5)
        write("Program:Main.Counter", 78)
        write("Recipe[10]", [n + 1 for n in range(1500)])
        write("Total", 0)
        write("Total.4", True)
        assert [read(tag) for tag in ("Run", "Line1_Speed", "Flow", "Program:Main.Counter", "Total")] == [False, 321, -2.5, 78, 16]
        assert read("Recipe[9]", 3) == [27, 1, 2] and read("Recipe[1509]", 2) == [1500, 4530]

        assert plc.Read("Missing").Status == "Path segment error"
        assert plc.Write("Serial", 1).Status != "Success"
        assert read("Serial") == 9
        tags = {tag.TagName: tag.DataType for tag in plc.GetTagList().Value}
        assert tags["Line1_Speed"] == "INT" and tags["Program:Main.Counter"] == "DINT", tags
        assert sum(name.startswith("Station_") for name in tags) == 300
        for name, (_, value) in VALUES.items():
            write(name, value)
        write("Recipe[0]", [n * 3 for n in range(2000)])


def check_pycomm3(port):
    path = f"127.0.0.1:{port}"
    identity = pycomm3.CIPDriver.list_identity(path)
    assert identity and identity["product_name"] == "1756-L83E/B", identity
    with pycomm3.LogixDriver(path, init_tags=False) as plc:
        assert plc.info["keyswitch"] == "REMOTE RUN" and plc.name == "FieldMock", plc.info
        # Read Tag through the generic service. Total is the fourth symbol
        answer = plc.generic_message(
            service=0x4C, class_code=0x6B, instance=4, request_data=b"\1\0", connected=True, data_type=None
        )
        assert answer and answer.value == b"\xc4\0" + (305419896).to_bytes(4, "little"), answer
    with pycomm3.LogixDriver(path) as plc:
        answers = plc.read(*VALUES)
        assert all(answers), answers
        assert [answer.value for answer in answers] == [value for _, value in VALUES.values()]
        before = plc.read("Recipe{2000}").value
        assert len(before) == 2000 and before[1999] == 5997
        assert plc.write(("Line1_Speed", 55), ("Run", False), ("Flow", 0.25), ("Program:Main.Counter", 5))
        assert plc.write("Total.4", False) and plc.read("Total").value == 305419896 & ~16
        answer = plc.write("Recipe[0]{1500}", list(range(1500)))
        assert answer, answer
        assert plc.read("Recipe{2000}").value == [*range(1500), *before[1500:]]
        assert [answer.value for answer in plc.read("Line1_Speed", "Run", "Flow", "Program:Main.Counter")] == [55, False, 0.25, 5]
        assert not plc.write("Serial", 1) and plc.read("Serial").value == 9
        assert len(plc.tags) == len(VALUES) + 2 + 1 + 300, len(plc.tags)


port = free_port()
with simulator([PLC], [{"id": "plc", "name": "PLC", "map": "plc", "protocol": "enip", "port": port}]):
    if pylogix:
        for size in (508, 4002):
            check_pylogix(port, size)
            print(f"enip pylogix, {size} byte connection: ok")
    if pycomm3:
        check_pycomm3(port)
        print("enip pycomm3: ok")
