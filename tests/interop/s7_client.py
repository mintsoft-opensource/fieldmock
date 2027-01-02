"""Reads and writes a Snap7 server with FieldMock's own S7 client (fieldmock poll).

cargo build -p fieldmock-cli
uv run --no-project --python 3.12 --with python-snap7==2.0.2 --with pyyaml==6.0.3 python tests/interop/s7_client.py target/debug/fieldmock
"""

import ctypes
import struct
import sys

from poller import Poller
from simulator import free_port

try:
    from snap7.server import Server
    from snap7.type import SrvArea

    server = Server(log=False)
except Exception as error:
    print(f"skipped: python-snap7 cannot be loaded: {error}")
    sys.exit(0)

POINTS = [
    {"name": "speed", "at": "DB1.DBD0", "type": "float32"},
    {"name": "count", "at": "DB1.DBW4", "type": "int16"},
    {"name": "run", "at": "DB1.DBX6.3", "type": "bool"},
    {"name": "small", "at": "DB1.DBB7", "type": "uint8"},
    {"name": "total", "at": "DB1.DBD8", "type": "uint32"},
    {"name": "text", "at": "DB1.DBB12", "type": "string", "length": 5},
    {"name": "flag", "at": "MW2", "type": "uint16"},
    {"name": "gone", "at": "DB9.DBW0", "type": "uint16"},
]

data, flags = (ctypes.c_uint8 * 64)(), (ctypes.c_uint8 * 16)()
data[:17] = struct.pack(">fhBBI5s", 12.5, -7, 0b1000, 200, 100000, b"hello")
flags[2:4] = b"\x01\x02"
server.register_area(SrvArea.DB, 1, data)
server.register_area(SrvArea.MK, 0, flags)
port = free_port()
server.start(tcp_port=port)

client = Poller({"family": "s7", "points": POINTS}, {"protocol": "s7", "port": port})
client.expect({"speed": "12.5", "count": "-7", "run": "true", "small": "200", "total": "100000", "text": "hello", "flag": "258", "gone": None})
client.write({"speed": "-3.25", "count": "1234", "run": "0", "small": "9", "total": "5", "text": "abc", "flag": "7"})
assert bytes(data[:17]) == struct.pack(">fhBBI5s", -3.25, 1234, 0, 9, 5, b"abc"), bytes(data[:17])
assert bytes(flags[2:4]) == b"\0\x07"
server.stop()
print("ok")
