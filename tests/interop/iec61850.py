"""Browses and reads an IEC 61850 MMS device with py61850. That client has no write service.

cargo build -p fieldmock-cli
uv run -q --no-project --python 3.13 --with py61850==0.6.0 python tests/interop/iec61850.py target/debug/fieldmock
"""

import sys

try:
    from py61850 import MmsClient, decode_data_definition
except ImportError as error:
    print(f"skipped: py61850 is not available ({error})")
    sys.exit(0)

from simulator import free_port, simulator

LD = "FIELDMOCKLD0"


def fixed(value):
    return {"kind": "fixed", "value": value}


POINTS = [
    {"name": "Vendor", "at": "LD0/LLN0.NamPlt.vendor[DC]", "type": "string", "length": 16, "access": "r", "source": fixed("FieldMock")},
    {"name": "Power", "at": "LD0/MMXU1.TotW.mag.f[MX]", "type": "float32", "source": fixed(1.5)},
    {"name": "PowerQ", "at": "LD0/MMXU1.TotW.q[MX]", "type": "uint16", "source": fixed(2)},
    {"name": "PowerT", "at": "LD0/MMXU1.TotW.t[MX]", "type": "uint64", "source": fixed(1700000000500)},
    {"name": "Breaker", "at": "LD0/XCBR1.Pos.stVal[ST]", "type": "uint8", "source": fixed(2)},
    {"name": "Limit", "at": "LD0/PTOC1.OpCnt.setVal[SP]", "type": "int32", "scale": 0.1, "source": fixed(-30)},
    {"name": "Blocked", "at": "LD1/PTOC1.Blk.stVal[ST]", "type": "bool", "source": fixed(True)},
]


def main():
    port = free_port()
    device = {"id": "d1", "name": "IED", "map": "m", "protocol": "iec61850", "host": "127.0.0.1", "port": port}
    with simulator([{"id": "m", "name": "M", "family": "iec61850", "points": POINTS}], [device]):
        with MmsClient("127.0.0.1", port=port) as client:
            assert client.get_server_directory() == [LD, "FIELDMOCKLD1"]
            names = client.get_logical_device_directory(LD)
            assert [name for name in names if "$" not in name] == ["LLN0", "MMXU1", "PTOC1", "XCBR1"], names
            assert "MMXU1$MX$TotW$mag$f" in names and names == sorted(names), names
            expected = {
                "LLN0$DC$NamPlt$vendor": "FieldMock",
                "MMXU1$MX$TotW$mag$f": 1.5,
                "MMXU1$MX$TotW": [[1.5], "0100000000000", {"utc": 1700000000.5, "quality": 10}],
                "XCBR1$ST$Pos$stVal": "10",
                "PTOC1$SP$OpCnt$setVal": -300,
                "PTOC1$SP$Nope": {"error": "object-non-existent"},
            }
            for item, value in expected.items():
                got = client.read_value(LD, item)
                assert got == value, (item, got)
            assert client.read_value("FIELDMOCKLD1", "PTOC1$ST$Blk$stVal") is True
            layout = decode_data_definition(client.get_data_definition(LD, "MMXU1$MX$TotW"))["type"]["structure"]
            assert [(part["name"], part["type"]) for part in layout[1:]] == [("q", {"bit-string": -13}), ("t", "utc-time")], layout
    print("iec61850: py61850 browsed and read")


main()
