"""Reads and writes the test server of pyads with FieldMock's own ADS client.

uv run --no-project --python 3.13 --with pyads==3.6.0 --with pyyaml==6.0.3 python tests/interop/ads_client.py target/debug/fieldmock
"""

import struct
import sys

from simulator import free_port

try:
    from pyads import constants
    from pyads.testserver import AdsTestServer, AdvancedHandler, PLCVariable
except Exception as error:
    print("skipped: pyads cannot be loaded:", error)
    sys.exit(0)

from poller import Poller

handler = AdvancedHandler()
variables = {}
for name, value, kind, text, *index in [
    ("MAIN.temperature", struct.pack("<f", 12.5), constants.ADST_REAL32, "REAL"),
    ("MAIN.count", struct.pack("<h", -7), constants.ADST_INT16, "INT"),
    ("GVL.total", struct.pack("<I", 100000), constants.ADST_UINT32, "UDINT"),
    ("GVL.run", b"\1", constants.ADST_BIT, "BOOL"),
    ("GVL.small", b"\xc8", constants.ADST_UINT8, "BYTE"),
    ("GVL.text", b"hello\0", constants.ADST_STRING, "STRING(5)"),
    ("raw", struct.pack("<d", -0.125), constants.ADST_REAL64, "LREAL", 0x4020, 0x10),
]:
    variables[name] = PLCVariable(name, value, kind, text, *index)
    handler.add_variable(variables[name])

port = free_port()
server = AdsTestServer(handler=handler, ip_address="127.0.0.1", port=port, logging=False)
server.start()

points = [
    {"name": "temperature", "at": "MAIN.temperature", "type": "float32"},
    {"name": "count", "at": "MAIN.count", "type": "int16"},
    {"name": "total", "at": "GVL.total", "type": "uint32"},
    {"name": "run", "at": "GVL.run", "type": "bool"},
    {"name": "small", "at": "GVL.small", "type": "uint8"},
    {"name": "text", "at": "GVL.text", "type": "string", "length": 5},
    {"name": "raw", "at": "0x4020:0x10", "type": "float64"},
]
client = Poller({"family": "ads", "points": points}, {"protocol": "ads", "port": port})
client.expect({"temperature": "12.5", "count": "-7", "total": "100000", "run": "true", "small": "200", "text": "hello", "raw": "-0.125"})
client.write({"temperature": "-3.25", "count": "1234", "total": "4000000000", "run": "0", "small": "9", "text": "abc", "raw": "2.5"})
wanted = {
    "MAIN.temperature": struct.pack("<f", -3.25),
    "MAIN.count": struct.pack("<h", 1234),
    "GVL.total": struct.pack("<I", 4000000000),
    "GVL.run": b"\0",
    "GVL.small": b"\x09",
    "GVL.text": b"abc\0\0\0",
    "raw": struct.pack("<d", 2.5),
}
for name, value in wanted.items():
    assert variables[name].value == value, (name, variables[name].value)
server.stop()
print("ok")
