"""Reads and writes two DL/T 645-2007 meters on one port with the dlt645 package.

uv run -q --no-project --python 3.13 --with dlt645==3.2.0 python tests/interop/dlt645.py target/debug/fieldmock
"""

import os
import sys
import tempfile
from pathlib import Path

from simulator import free_port, simulator

# This file has the name of the package, so its folder must not be searched for it
sys.path.remove(str(Path(__file__).resolve().parent))
sys.modules.pop("dlt645", None)
sys.argv[1] = str(Path(sys.argv[1]).resolve())


def point(name, at, kind, scale, value, **more):
    return {"name": name, "at": at, "type": kind, "scale": scale, "source": {"kind": "fixed", "value": value}, **more}


MAP = {
    "id": "meter",
    "name": "Meter",
    "family": "dlt645",
    "points": [
        point("energy", "00010000", "uint32", 0.01, 1234.56),
        point("voltage", "02010100", "uint16", 0.1, 220.1),
        point("current", "02020100", "int32", 0.001, 5.123),
        point("power", "02030000", "int32", 0.0001, -1.2345),
        point("factor", "02060000", "int16", 0.001, 0.987),
        point("frequency", "02800002", "uint16", 0.01, 49.98),
        point("demand", "01010000", "uint32", 0.0001, 3.5),
        point("date", "04000101", "uint32", 1, 24010203),
        point("serial", "04000402", "uint64", 1, 987654321012, access="r"),
    ],
}


def main():
    try:
        from dlt645.service.clientsvc.client_service import MeterClientService
    except ImportError as error:
        print("skipped: dlt645 is not available:", error)
        return
    port = free_port()
    meters = ["000012345678", "000000000002"]
    devices = [
        {"id": f"m{n}", "name": "Meter", "map": "meter", "protocol": "dlt645", "host": "127.0.0.1", "port": port, "options": {"address": address}}
        for n, address in enumerate(meters)
    ]
    with simulator([MAP], devices):
        for address in meters:
            client = MeterClientService.new_tcp_client("127.0.0.1", port, timeout=3)
            assert client.connect()
            # The package sends the digits in the order given; the standard puts the lowest pair first
            assert client.set_address(bytes.fromhex(address)[::-1].hex())
            assert client.read_00(0x00010000).value == 1234.56
            for di, value in {0x02010100: 220.1, 0x02020100: 5.123, 0x02030000: -1.2345, 0x02060000: 0.987, 0x02800002: 49.98}.items():
                got = client.read_02(di).value
                assert abs(got - value) < 1e-9, (hex(di), got)
            # Only the value counts: the package reads the time of the demand in the opposite byte order
            assert client.read_01(0x01010000).value.value == 3.5
            assert client.read_04(0x04000101).value == "24010203"
            assert client.read_04(0x04000402).value == "987654321012"
            # The package returns None for a write whether or not it worked, so read it back
            client.write_04(0x04000101, "26122902", "02000000")
            assert client.read_04(0x04000101).value == "26122902"
            client.write_04(0x04000402, "111111111111", "02000000")
            assert client.read_04(0x04000402).value == "987654321012"
            assert client.read_02(0x02010200) is None
            client.disconnect()
        client = MeterClientService.new_tcp_client("127.0.0.1", port, timeout=3)
        assert client.connect()
        client.address = bytearray([0xAA] * 6)
        assert bytes(client.read_address().value.encode()) == bytes.fromhex(meters[0])[::-1].hex().encode()
        client.disconnect()
    print("dlt645 ok")


home = os.getcwd()
with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as folder:
    os.chdir(folder)
    try:
        main()
    finally:
        os.chdir(home)
