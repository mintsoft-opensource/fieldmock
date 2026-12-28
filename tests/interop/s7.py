"""Reads and writes an S7 device with python-snap7 (2.0.2 carries the native Snap7 library).

cargo build -p fieldmock-cli
uv run --no-project --python 3.12 --with python-snap7==2.0.2 python tests/interop/s7.py target/debug/fieldmock
"""

import ctypes
import struct
import sys

from simulator import free_port, simulator

try:
    import snap7
    from snap7.type import Areas, S7DataItem, WordLen

    snap7.client.Client()
except Exception as error:
    print(f"skipped: python-snap7 cannot be loaded: {error}")
    sys.exit(0)


def fixed(name, at, kind, value, **more):
    return {"name": name, "at": at, "type": kind, "source": {"kind": "fixed", "value": value}, **more}


POINTS = [
    fixed("speed", "DB1.DBD0", "float32", 12.5),
    fixed("count", "DB1.DBW4", "int16", -7),
    fixed("run", "DB1.DBX6.0", "bool", True),
    fixed("alarm", "DB1.DBX6.5", "bool", False, access="r"),
    fixed("total", "DB1.DBD8", "uint32", 100000),
    fixed("serial", "DB1.DBW12", "uint16", 4660, access="r"),
    fixed("mode", "MW10", "uint16", 3),
    fixed("lamp", "Q0.1", "bool", True),
    *(fixed(f"text{n}", f"DB2.DBB{n * 225}", "string", "x" * 225, length=225) for n in range(4)),
]


def refused(call):
    try:
        call()
    except Exception:
        return True
    return False


def items(*specs):
    out = (S7DataItem * len(specs))()
    buffers = []
    for item, (area, db, start, size, data) in zip(out, specs):
        buffer = (ctypes.c_uint8 * size)(*data)
        buffers.append(buffer)
        item.Area, item.WordLen, item.DBNumber, item.Start, item.Amount = area.value, WordLen.Byte.value, db, start, size
        item.pData = ctypes.cast(buffer, ctypes.POINTER(ctypes.c_uint8))
    return out, buffers


port = free_port()
plc = {"id": "plc", "name": "Press 1", "map": "plc", "protocol": "s7", "port": port}
with simulator([{"id": "plc", "name": "PLC", "family": "s7", "points": POINTS}], [plc]):
    client = snap7.client.Client()
    client.connect("127.0.0.1", 0, 2, port)
    assert client.get_connected() and client.get_pdu_length() == 480, client.get_pdu_length()

    assert struct.unpack(">fhB", client.db_read(1, 0, 7)) == (12.5, -7, 1)
    assert client.read_area(Areas.PA, 0, 0, 1)[0] == 2
    # longer than one PDU: the client splits it
    assert bytes(client.db_read(2, 0, 900)) == b"x" * 900
    client.db_write(2, 0, bytearray(b"y" * 900))
    assert bytes(client.db_read(2, 0, 900)) == b"y" * 900

    client.db_write(1, 0, bytearray(struct.pack(">fh", -3.25, 1234)))
    assert struct.unpack(">fh", client.db_read(1, 0, 6)) == (-3.25, 1234)
    client.write_area(Areas.MK, 0, 10, bytearray(b"\x01\x02"))
    assert bytes(client.read_area(Areas.MK, 0, 10, 2)) == b"\x01\x02"

    assert refused(lambda: client.db_write(1, 12, bytearray(2))), "a read-only point took a write"
    assert refused(lambda: client.db_read(9, 0, 2)), "a missing DB was read"
    assert refused(lambda: client.db_read(1, 500, 2)), "a missing address was read"
    assert bytes(client.db_read(1, 12, 2)) == b"\x12\x34"

    wanted, buffers = items(
        (Areas.DB, 1, 8, 4, bytes(4)), (Areas.MK, 0, 10, 2, bytes(2)), (Areas.DB, 9, 0, 2, bytes(2)), (Areas.DB, 1, 500, 2, bytes(2))
    )
    result = client.read_multi_vars(wanted)
    got = result[1] if isinstance(result, tuple) else wanted
    print("multi read results", [hex(item.Result) for item in got])
    assert [item.Result == 0 for item in got] == [True, True, False, False]
    assert bytes(got[0].pData[:4]) == struct.pack(">I", 100000) and bytes(got[1].pData[:2]) == b"\x01\x02"

    writes, buffers = items((Areas.DB, 1, 8, 4, b"\0\0\0\x05"), (Areas.DB, 1, 12, 2, b"\0\0"), (Areas.MK, 0, 10, 2, b"\0\x09"))
    client.write_multi_vars(list(writes))
    assert bytes(client.db_read(1, 8, 4)) == b"\0\0\0\x05" and bytes(client.read_area(Areas.MK, 0, 10, 2)) == b"\0\x09"
    assert bytes(client.db_read(1, 12, 2)) == b"\x12\x34"

    # single bits: DB1.DBX6.0 takes the write, the read-only DB1.DBX6.5 keeps its value
    for bit, on, expected in ((0, 0, 0), (5, 1, 0), (0, 1, 1)):
        writes, buffers = items((Areas.DB, 1, 6 * 8 + bit, 1, bytes([on])))
        writes[0].WordLen = WordLen.Bit.value
        client.write_multi_vars(list(writes))
        assert client.db_read(1, 6, 1)[0] == expected, (bit, on)

    info = client.get_cpu_info()
    print("cpu", info.ModuleTypeName, info.ASName, client.get_cpu_state())
    assert info.ModuleTypeName == b"CPU 315-2 PN/DP" and info.ASName == b"Press 1", info
    assert "Run" in str(client.get_cpu_state())
    client.disconnect()
print("ok")
