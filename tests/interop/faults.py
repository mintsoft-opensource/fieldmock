"""Meets every fault with pymodbus over TCP and RTU framing, as collecting software would.

uv run -q --no-project --python 3.13 --with pymodbus==3.17.0 python tests/interop/faults.py target/debug/fieldmock
"""

import sys
import time

try:
    from pymodbus import FramerType, ModbusException
    from pymodbus.client import ModbusTcpClient
except ImportError as error:
    print("skipped: pymodbus is not available:", error)
    sys.exit(0)

from simulator import control, free_port, simulator

MAP = {"id": "plant", "name": "Plant", "points": [{"name": "level", "area": "holding", "address": 0, "type": "uint16", "source": {"kind": "fixed", "value": 777}}]}


def check(call, protocol, framer, port):
    client = ModbusTcpClient("127.0.0.1", port=port, framer=framer, timeout=1.5, retries=0)
    assert client.connect()
    read = lambda unit=1: client.read_holding_registers(0, count=1, device_id=unit)
    value = lambda: call("read_points", id=f"{protocol}-1")["points"][0]["value"]
    fault = lambda **fields: call("set_fault", device=f"{protocol}-1", fault=fields or None)
    assert read().registers == [777]

    fault(kind="delay", seconds=0.5)
    start = time.monotonic()
    assert read().registers == [777]
    assert time.monotonic() - start >= 0.5

    for code in (4, 6):
        fault(kind="refuse", code=code)
        assert read().exception_code == code
        assert client.write_register(0, 5, device_id=1).exception_code == code
        assert value() == 777, "a refused write changed the value"

    for kind in ("silent", "close"):
        fault(kind=kind)
        try:
            reply = read()
        except ModbusException:
            pass
        else:
            raise AssertionError(f"{protocol} {kind}: {reply}")
        # The other unit on the same port is healthy
        client.close()
        assert client.connect() and read(2).registers == [777], f"{protocol} {kind}: unit 2 failed too"

    fault()
    assert read().registers == [777]
    client.close()


framers = {"modbus-tcp": FramerType.SOCKET, "modbus-rtu": FramerType.RTU}
ports = {protocol: free_port() for protocol in framers}
devices = [
    {"id": f"{protocol}-{unit}", "name": protocol, "map": "plant", "protocol": protocol, "host": "127.0.0.1", "port": ports[protocol], "unitId": unit}
    for protocol in framers
    for unit in (1, 2)
]
with simulator([MAP], devices) as engine:
    call = control(engine)
    for protocol, framer in framers.items():
        check(call, protocol, framer, ports[protocol])
print("ok")
