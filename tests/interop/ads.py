"""Reads and writes an ADS device with pyads, which brings Beckhoff's own AdsLib.

AdsLib always connects to TCP port 48898, so this is skipped when that port is taken.

cargo build -p fieldmock-cli
uv run --no-project --python 3.13 --with pyads==3.6.0 python tests/interop/ads.py target/debug/fieldmock
"""

import os
import socket
import sys

from simulator import simulator

try:
    import pyads
except Exception as error:
    print(f"skipped: pyads cannot be loaded: {error}")
    sys.exit(0)

if os.name == "nt":
    print("skipped: pyads needs an installed TwinCAT router on Windows")
    sys.exit(0)
with socket.socket() as probe:
    probe.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    try:
        probe.bind(("127.0.0.1", 48898))
    except OSError:
        print("skipped: TCP port 48898 is in use")
        sys.exit(0)


def fixed(name, at, kind, value, **more):
    return {"name": name, "at": at, "type": kind, "source": {"kind": "fixed", "value": value}, **more}


POINTS = [
    fixed("temperature", "MAIN.temperature", "float32", 21.5),
    fixed("level", "MAIN.level", "float64", -0.125),
    fixed("counter", "GVL.counter", "uint32", 0x01020304),
    fixed("small", "GVL.small", "int8", -5),
    fixed("running", "GVL.running", "bool", True),
    fixed("recipe", "GVL.recipe", "string", "batch-7", length=20),
    fixed("serial", "GVL.serial", "uint16", 4660, access="r"),
    fixed("raw", "0x4020:0x10", "int16", -300),
]


def refused(code, call):
    try:
        call()
    except pyads.ADSError as error:
        assert error.err_code == code, (hex(code), error)
    else:
        raise AssertionError(f"error {code:#x} was expected")


NET_ID = "127.0.0.1.1.1"
plc = {"id": "plc", "name": "PLC", "map": "plc", "protocol": "ads", "port": 48898, "options": {"netId": NET_ID}}
with simulator([{"id": "plc", "name": "PLC", "family": "ads", "points": POINTS}], [plc]):
    pyads.open_port()
    pyads.set_local_address("10.1.2.3.1.1")
    pyads.close_port()
    client = pyads.Connection(NET_ID, 851, "127.0.0.1")
    client.open()
    client.set_timeout(3000)
    name, version = client.read_device_info()
    assert name == "FieldMock", (name, version)
    assert client.read_state() == (pyads.ADSSTATE_RUN, 0)

    assert client.read_by_name("MAIN.temperature", pyads.PLCTYPE_REAL) == 21.5
    assert client.read_by_name("main.LEVEL", pyads.PLCTYPE_LREAL) == -0.125
    assert client.read_by_name("GVL.counter", pyads.PLCTYPE_UDINT) == 0x01020304
    assert client.read_by_name("GVL.small", pyads.PLCTYPE_SINT) == -5
    assert client.read_by_name("GVL.running", pyads.PLCTYPE_BOOL) is True
    assert client.read_by_name("GVL.recipe", pyads.PLCTYPE_STRING) == "batch-7"
    assert client.read(0x4020, 0x10, pyads.PLCTYPE_INT) == -300

    client.write_by_name("MAIN.temperature", -3.5, pyads.PLCTYPE_REAL)
    client.write_by_name("GVL.recipe", "x1", pyads.PLCTYPE_STRING)
    client.write_by_name("GVL.running", False, pyads.PLCTYPE_BOOL)
    client.write(0x4020, 0x10, 77, pyads.PLCTYPE_INT)
    # the type comes from the symbol information here
    assert client.read_by_name("MAIN.temperature") == -3.5
    assert client.read_by_name("GVL.recipe") == "x1"
    assert client.read_by_name("GVL.running") is False
    assert client.read(0x4020, 0x10, pyads.PLCTYPE_INT) == 77

    refused(0x710, lambda: client.read_by_name("MAIN.missing", pyads.PLCTYPE_INT))
    refused(0x704, lambda: client.write_by_name("GVL.serial", 1, pyads.PLCTYPE_UINT))
    refused(0x702, lambda: client.read(0x9999, 0, pyads.PLCTYPE_INT))
    refused(0x703, lambda: client.read(0x4020, 0x100, pyads.PLCTYPE_INT))
    refused(0x705, lambda: client.write_by_name("GVL.counter", 1, pyads.PLCTYPE_INT))

    names = ["MAIN.temperature", "GVL.counter", "GVL.recipe", "GVL.serial"]
    assert client.read_list_by_name(names) == dict(zip(names, [-3.5, 0x01020304, "x1", 4660]))
    result = client.write_list_by_name({"GVL.counter": 9, "GVL.serial": 1, "GVL.recipe": "abc"})
    print("sum write", result)
    assert result["GVL.counter"] == result["GVL.recipe"] == "no error" != result["GVL.serial"], result
    assert client.read_list_by_name(names[1:]) == dict(zip(names[1:], [9, "abc", 4660]))

    symbols = {symbol.name: symbol.symbol_type for symbol in client.get_all_symbols()}
    assert symbols["GVL.counter"] == "UDINT" and symbols["GVL.recipe"] == "STRING(20)" and len(symbols) == len(POINTS), symbols
    client.close()

    other = pyads.Connection(NET_ID, 852, "127.0.0.1")
    other.open()
    refused(6, other.read_state)
    other.close()
print("ok")
