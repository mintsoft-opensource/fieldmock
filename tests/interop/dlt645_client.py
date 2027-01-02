"""Reads and writes a meter of the dlt645 package with FieldMock's own DL/T 645 client.

uv run -q --no-project --python 3.13 --with dlt645==3.2.0 --with pyyaml==6.0.3 python tests/interop/dlt645_client.py target/debug/fieldmock
"""

import sys

# dlt645.py of this folder has the name of the package; keep the folder at the end of the search path.
sys.path.append(sys.path.pop(0))

from poller import Poller  # noqa: E402
from simulator import free_port  # noqa: E402

try:
    from dlt645.service.serversvc.server_service import MeterServerService
except ImportError as error:
    print(f"skipped: dlt645 is not available ({error})")
    sys.exit(0)

port = free_port()
meter = MeterServerService.new_tcp_server("127.0.0.1", port)
meter.set_address(bytes.fromhex("000012345678")[::-1].hex())
assert meter.set_00(0x00010000, 1234.56)
assert meter.set_02(0x02010100, 220.1)
assert meter.set_02(0x02030000, -1.2345)
assert meter.set_04(0x04000101, "24010203")
# PA, P0, P1, P2: the level, then the password from its lowest pair
assert meter.password_manager.set_password(bytearray.fromhex("02563412"))
assert meter.start()

points = [
    {"name": "energy", "at": "00010000", "type": "uint32", "scale": 0.01},
    {"name": "voltage", "at": "02010100", "type": "uint16", "scale": 0.1},
    {"name": "power", "at": "02030000", "type": "int32", "scale": 0.0001},
    {"name": "date", "at": "04000101", "type": "uint32"},
    {"name": "missing", "at": "0e0f0e00", "type": "uint32"},
]
options = {"address": "12345678", "password": "02123456"}
client = Poller({"family": "dlt645", "points": points}, {"protocol": "dlt645", "port": port, "options": options})
client.expect({"energy": "1234.56", "voltage": "220.1", "power": "-1.2345", "date": "24010203", "missing": None})
client.write({"date": "26123104"})
got = meter.get_data_item(0x04000101).value
assert got == "26123104", got
meter.server.stop()
print("ok")
