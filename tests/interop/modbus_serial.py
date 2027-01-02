"""Reads and writes the Modbus RTU and ASCII devices with pymodbus over TCP.

uv run -q --no-project --python 3.13 --with pymodbus==3.17.0 python tests/interop/modbus_serial.py target/debug/fieldmock
"""

import sys

try:
    from pymodbus import FramerType
    from pymodbus.client import ModbusTcpClient
except ImportError as error:
    print("skipped: pymodbus is not available:", error)
    sys.exit(0)

from simulator import free_port, simulator

MAP = {
    "id": "plant",
    "name": "Plant",
    "points": [
        {"name": "level", "area": "input", "address": 0, "type": "uint16", "source": {"kind": "fixed", "value": 777}},
        {"name": "ready", "area": "discrete", "address": 3, "type": "bool"},
        {"name": "locked", "area": "holding", "address": 200, "type": "uint16", "access": "r"},
        *({"name": f"r{n}", "area": "holding", "address": n, "type": "uint16"} for n in range(123)),
        *({"name": f"c{n}", "area": "coil", "address": n, "type": "bool"} for n in range(20)),
    ],
}


def check(framer, port):
    client = ModbusTcpClient("127.0.0.1", port=port, framer=framer, timeout=3)
    assert client.connect()
    for unit in (1, 2):
        # Function code 17 (0x11) as a value and as an address must not confuse the framing
        words = [(n * 257 + unit) & 0xFFFF for n in range(123)]
        assert not client.write_registers(0, words, device_id=unit).isError()
        assert client.read_holding_registers(0, count=123, device_id=unit).registers == words
        assert not client.write_register(17, 0x1103, device_id=unit).isError()
        assert client.read_holding_registers(17, count=1, device_id=unit).registers == [0x1103]
        bits = [n % 3 == 0 for n in range(20)]
        assert not client.write_coils(0, bits, device_id=unit).isError()
        assert client.read_coils(0, count=20, device_id=unit).bits[:20] == bits
        assert not client.write_coil(1, True, device_id=unit).isError()
        assert client.read_coils(1, count=1, device_id=unit).bits[0]
        assert client.read_input_registers(0, count=1, device_id=unit).registers == [777]
        assert client.read_discrete_inputs(3, count=1, device_id=unit).bits[0] is False
        assert client.write_register(200, 1, device_id=unit).exception_code == 2
        assert client.read_holding_registers(500, count=1, device_id=unit).exception_code == 2
    client.close()


def main():
    framers = {"modbus-rtu": FramerType.RTU, "modbus-ascii": FramerType.ASCII}
    ports = {protocol: free_port() for protocol in framers}
    devices = [
        {"id": f"{protocol}-{unit}", "name": protocol, "map": "plant", "protocol": protocol, "host": "127.0.0.1", "port": ports[protocol], "unitId": unit}
        for protocol in framers
        for unit in (1, 2)
    ]
    with simulator([MAP], devices):
        for protocol, framer in framers.items():
            check(framer, ports[protocol])
            print(protocol, "ok")


main()
