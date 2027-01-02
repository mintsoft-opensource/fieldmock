"""Reads and writes a pymodbus server with FieldMock's own Modbus ASCII client (fieldmock poll).

uv run --no-project --python 3.13 --with pymodbus==3.17.0 --with pyyaml==6.0.3 python tests/interop/modbus_ascii_client.py target/debug/fieldmock
"""

import asyncio
import sys
import threading
import time

from poller import Poller
from simulator import free_port

try:
    from pymodbus import FramerType
    from pymodbus.server import StartAsyncTcpServer
    from pymodbus.simulator import DataType, SimData, SimDevice
except ImportError as error:
    print("skipped: pymodbus is not available:", error)
    sys.exit(0)

POINTS = [
    {"name": "level", "area": "input", "address": 0, "type": "uint16"},
    {"name": "ready", "area": "discrete", "address": 3, "type": "bool"},
    {"name": "speed", "area": "holding", "address": 10, "type": "int16", "access": "rw"},
    {"name": "total", "area": "holding", "address": 11, "type": "uint32", "access": "rw"},
    {"name": "pump", "area": "coil", "address": 5, "type": "bool", "access": "rw"},
    {"name": "gone", "area": "holding", "address": 900, "type": "uint16"},
]


def serve(port):
    bits = lambda *on: [n in on for n in range(16)]
    device = SimDevice(
        1,
        simdata=(
            [SimData(0, values=bits(4), datatype=DataType.BITS)],
            [SimData(0, values=bits(3), datatype=DataType.BITS)],
            [SimData(0, values=[0] * 10 + [0xFFF9, 1, 0x86A0] + [0] * 7, datatype=DataType.REGISTERS)],
            [SimData(0, values=[777, 0], datatype=DataType.REGISTERS)],
        ),
    )
    asyncio.run(StartAsyncTcpServer(device, framer=FramerType.ASCII, address=("127.0.0.1", port)))


port = free_port()
threading.Thread(target=serve, args=(port,), daemon=True).start()
time.sleep(1)

client = Poller({"points": POINTS}, {"protocol": "modbus-ascii", "port": port})
client.expect({"level": "777", "ready": "true", "speed": "-7", "total": "100000", "pump": "false", "gone": None})
values = {"speed": "1234", "total": "4000000000", "pump": "true"}
client.write(values)
client.expect(values)
print("ok")
