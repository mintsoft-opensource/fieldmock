"""Reads and writes a simulated DL/T 698.45 meter with the dlt698 package, a separate C++ implementation.

    uv run --no-project --python 3.13 --with dlt698==1.1.0 python tests/interop/dlt698.py target/debug/fieldmock
"""

import sys

# this script has the name of the package, so its own folder must not come first
FOLDER = sys.path.pop(0)
try:
    import dlt698
    from dlt698 import Client, ClientOptions, ConnectionProfile, Data, Oad
    from dlt698.protocol.apdu import SetAttribute
    from dlt698.protocol.link import ServerAddress
    from dlt698.session import SessionOptions
except ImportError as error:
    if getattr(error, "name", None) != "dlt698" and "_native" not in str(error):
        raise
    print(f"skipped: dlt698 cannot be loaded here ({error})")
    sys.exit(0)
sys.path.insert(0, FOLDER)

from simulator import free_port, simulator  # noqa: E402


def fixed(value):
    return {"kind": "fixed", "value": value}


METER = {
    "id": "meter",
    "name": "Meter",
    "family": "dlt698",
    "points": [
        {"name": "address", "at": "40010200", "type": "string", "length": 12, "access": "r", "source": fixed("201605190907")},
        {"name": "clock", "at": "40000200", "type": "string", "length": 19, "source": fixed("2016-01-20 16:27:11")},
        {"name": "energy", "at": "00100201", "type": "uint32", "scale": 0.01, "access": "r", "source": fixed(1234.56)},
        *(
            {"name": f"voltage-{phase}", "at": f"2000020{phase}", "type": "uint16", "scale": 0.1, "source": fixed(230 + phase)}
            for phase in (1, 2, 3)
        ),
        {"name": "power", "at": "20040201", "type": "int32", "source": fixed(-1500)},
        {"name": "limit", "at": "FFFF0200", "type": "uint16", "source": fixed(42)},
        {"name": "ratio", "at": "FFFF0300", "type": "float32", "source": fixed(1.5)},
        {"name": "note", "at": "FFFF0400", "type": "string", "length": 20, "source": fixed("line 1")},
    ],
}


def oad(text):
    raw = bytes.fromhex(text)
    return Oad(oi=int.from_bytes(raw[:2], "big"), attribute=raw[2], index=raw[3])


def client(address):
    server = ServerAddress(bytes=bytes.fromhex(address)[::-1])
    return Client(ClientOptions(protocol=SessionOptions(server=server)))


def check(port, address, profile):
    with client(address) as meter:
        meter.connect_tcp("127.0.0.1", port, profile)
        get = lambda text: meter.get(oad(text)).require_data()  # noqa: E731
        assert get("00100201").as_uint32() == 123456
        assert get("20040201").as_int32() == -1500
        assert get("FFFF0300").as_float32() == 1.5
        assert [item.as_uint16() for item in get("20000200").value] == [2310, 2320, 2330]
        assert bytes(get("40010200").as_octet_string()) == bytes.fromhex("201605190907")
        assert get("FFFF0400").as_visible_string() == "line 1"

        wanted = ["20000201", "00200200", "20040201"]
        listed = meter.get_list([oad(text) for text in wanted])
        results = [item.result for item in listed.attributes]
        assert (results[0].as_uint16(), results[1], results[2].as_int32()) == (2310, 4, -1500), results

        assert meter.set(oad("FFFF0200"), Data.uint16(500)) == 0
        assert get("FFFF0200").as_uint16() == 500
        written = meter.set_list(
            [SetAttribute(attribute=oad("FFFF0200"), value=Data.uint16(42)), SetAttribute(attribute=oad("00100201"), value=Data.uint32(1))]
        )
        assert [item.dar for item in written.attributes] == [0, 3], written.attributes
        assert get("FFFF0200").as_uint16() == 42
        # read-only, no such object, wrong type
        assert meter.set(oad("00100201"), Data.uint32(1)) == 3
        assert meter.get(oad("00200200")).dar == 4
        assert meter.set(oad("FFFF0200"), Data.uint32(1)) == 7


plain, login = free_port(), free_port()
devices = [
    {"id": "a", "name": "A", "map": "meter", "protocol": "dlt698", "port": plain, "options": {"address": "201605190907"}},
    {"id": "b", "name": "B", "map": "meter", "protocol": "dlt698", "port": login, "options": {"address": "000000000002", "login": True}},
]
with simulator([METER], devices, freeze=True):
    check(plain, "201605190907", ConnectionProfile.local_public)
    # this profile waits for the meter's LINK login before it connects
    check(login, "000000000002", ConnectionProfile.remote_public)
print(f"dlt698 {dlt698.__version__}: CONNECT, GET, GET list, SET, SET list and LINK login work")
