"""Reads and writes a FieldMock MC device with pymcprotocol, an independent client.

    uv run --no-project --python 3.13 --with pymcprotocol==0.3.0 python tests/interop/mc.py target/debug/fieldmock
"""

import struct
import sys

from simulator import free_port, simulator

try:
    import pymcprotocol
except ImportError as error:
    print(f"skipped: {error}")
    sys.exit(0)


def fixed(name, at, kind, value, **more):
    return {"name": name, "at": at, "type": kind, "source": {"kind": "fixed", "value": value}, **more}


PLC = {
    "id": "plc", "name": "PLC", "family": "mc", "order": "CDAB", "order16": "BA",
    "points": [
        fixed("speed", "D100", "int16", -1200, order="AB"),
        fixed("total", "D102", "uint32", 305419896),
        fixed("flow", "D104", "float32", 12.5),
        fixed("label", "D110", "string", "ABCD", length=4),
        fixed("link", "W120", "uint16", 77, order="AB"),
        fixed("file", "R7", "uint16", 78, order="AB"),
        fixed("serial", "D200", "uint16", 9, order="AB", access="r"),
        *[fixed(f"m{n}", f"M{n}", "bool", n % 3 == 0) for n in range(10, 42)],
        *[fixed(f"x{n}", f"X{n:X}", "bool", n in (0x1F, 0x21)) for n in range(0x1E, 0x24)],
        fixed("y", "Y20", "bool", False),
    ],
}


def refused(code, call, *args):
    try:
        call(*args)
    except pymcprotocol.mcprotocolerror.MCProtocolError as error:
        assert error.errorcode == code, error
    else:
        raise AssertionError(f"{args} was accepted")


def check(kind, frame, port):
    def at(device, number):
        """pymcprotocol 0.3.0 writes X, Y and W numbers in decimal in ASCII frames, while the SLMP manual (5.2,
        "Head device No.") asks for hexadecimal digits. This gives it the number whose decimal digits are right."""
        return f"{device}0{int(number):X}" if frame == "ascii" else f"{device}{number}"

    plc = pymcprotocol.Type3E(plctype=kind)
    plc.setaccessopt(commtype=frame)
    plc.connect("127.0.0.1", port)
    try:
        assert plc.read_cputype() == ("Q03UDECPU", "0268")
        assert plc.batchread_wordunits("D100", 1) == [-1200]
        words = struct.pack("<4h", *plc.batchread_wordunits("D102", 4))
        assert struct.unpack("<If", words) == (305419896, 12.5)
        assert struct.pack("<2h", *plc.batchread_wordunits("D110", 2)) == b"ABCD"
        assert plc.batchread_wordunits(at("W", "120"), 1) == [77]
        assert plc.batchread_bitunits(at("X", "20"), 4) == [0, 1, 0, 0]
        assert plc.batchread_bitunits("M10", 32) == [int(n % 3 == 0) for n in range(10, 42)]
        low = sum((n % 3 == 0) << (n - 10) for n in range(10, 26))
        assert plc.batchread_wordunits("M10", 1)[0] & 0xFFFF == low
        assert plc.randomread(["D100", "R7"], ["D102"]) == ([-1200, 78], [305419896])

        plc.batchwrite_wordunits("D100", [321])
        plc.randomwrite([at("W", "120")], [5], ["D102"], [-2])
        assert plc.randomread(["D100", at("W", "120")], ["D102"]) == ([321, 5], [-2])
        plc.batchwrite_bitunits("M10", [1, 1, 0, 1, 0])
        assert plc.batchread_bitunits("M10", 5) == [1, 1, 0, 1, 0]
        plc.randomwrite_bitunits([at("Y", "20"), at("X", "20")], [1, 1])
        assert plc.batchread_bitunits(at("Y", "20"), 1) == [1]
        assert plc.batchread_bitunits(at("X", "20"), 2) == [1, 1]
        if frame == "binary":
            assert plc.batchread_bitunits("X1E", 2) == [0, 1]

        refused("0xC056", plc.batchread_wordunits, "D9000", 1)
        refused("0xC05B", plc.batchwrite_wordunits, "D200", [1])
        assert plc.batchread_wordunits("D200", 1) == [9]
    finally:
        plc.close()


CASES = [("Q", "binary"), ("Q", "ascii"), ("iQ-R", "binary"), ("iQ-R", "ascii")]
ports = [free_port() for _ in CASES]
devices = [
    {"id": f"plc-{n}", "name": f"PLC {n}", "map": "plc", "protocol": "mc", "port": port, "options": {"frame": f"3e-{frame}"}}
    for n, (port, (_, frame)) in enumerate(zip(ports, CASES))
]
with simulator([PLC], devices):
    for port, (kind, frame) in zip(ports, CASES):
        check(kind, frame, port)
        print(f"mc {kind} {frame}: ok")
