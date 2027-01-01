"""Reads and writes the server of the dlt698 package, a separate C++ implementation, with FieldMock's own client.

cargo build -p fieldmock-cli
uv run --no-project --python 3.13 --with dlt698==1.1.0 --with pyyaml==6.0.3 python tests/interop/dlt698_client.py target/debug/fieldmock
"""

import sys

# the folder has a script with the name of the package, so it must not come first
FOLDER = sys.path.pop(0)
try:
    from dlt698 import ConnectionProfile, Data, Device, Oad, Server, ServerOptions
    from dlt698.protocol.link import ServerAddress
    from dlt698.session import SessionOptions
except ImportError as error:
    if getattr(error, "name", None) != "dlt698" and "_native" not in str(error):
        raise
    print(f"skipped: dlt698 cannot be loaded here ({error})")
    sys.exit(0)
sys.path.insert(0, FOLDER)

from poller import Poller  # noqa: E402

ADDRESS = "201605190907"
POINTS = [
    {"name": "address", "at": "40010200", "type": "string", "length": 12, "access": "r"},
    {"name": "energy", "at": "00100201", "type": "uint32", "scale": 0.01, "access": "r"},
    {"name": "voltage-b", "at": "20000202", "type": "uint16", "scale": 0.1, "access": "r"},
    {"name": "limit", "at": "FFFF0200", "type": "uint16"},
    {"name": "level", "at": "FFFF0300", "type": "int32"},
    {"name": "locked", "at": "FFFF0400", "type": "uint16"},
    {"name": "missing", "at": "FFFF0500", "type": "uint16"},
]


def oad(text):
    raw = bytes.fromhex(text)
    return Oad(oi=int.from_bytes(raw[:2], "big"), attribute=raw[2], index=raw[3])


device = Device()
device.define_attribute(oad("40010200"), Data.octet_string(bytes.fromhex(ADDRESS)))
device.define_attribute(oad("00100200"), Data.array([Data.uint32(value) for value in (123456, 1, 2, 3, 4)]))
device.define_attribute(oad("20000200"), Data.array([Data.uint16(value) for value in (2301, 2312, 2323)]))
device.define_attribute(oad("FFFF0200"), Data.uint16(42), True)
device.define_attribute(oad("FFFF0300"), Data.int32(-1500), True)
device.define_attribute(oad("FFFF0400"), Data.uint16(7))

# this server refuses to read before CONNECT
session = SessionOptions()
session.server = ServerAddress(bytes=bytes.fromhex(ADDRESS)[::-1])
session.role = type(session.role).server
options = ServerOptions()
options.protocol = session
server = Server(device, options)
server.start_tcp("127.0.0.1", 0, ConnectionProfile.local_public)
try:
    poller = Poller({"family": "dlt698", "points": POINTS}, {"protocol": "dlt698", "port": server.local_port, "options": {"address": ADDRESS}})
    poller.expect({"address": ADDRESS, "energy": "1234.56", "voltage-b": "231.2", "limit": "42", "level": "-1500", "missing": None})
    poller.write({"limit": 500, "level": -70000, "locked": 9})
    assert device.get(oad("FFFF0200")).as_uint16() == 500
    assert device.get(oad("FFFF0300")).as_int32() == -70000
    assert device.get(oad("FFFF0400")).as_uint16() == 7
    poller.expect({"limit": "500", "level": "-70000"})
finally:
    server.close()
print("ok")
