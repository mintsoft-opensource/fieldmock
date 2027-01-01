"""Reads and commands a c104 (lib60870-C) station with FieldMock's own IEC 60870-5-104 client.

uv run --no-project --python 3.13 --with c104==3.0.1 --with pyyaml==6.0.3 python tests/interop/iec104_client.py target/debug/fieldmock
"""

import sys

from simulator import free_port

try:
    import c104
except ImportError as error:
    print(f"skipped: c104 is not available ({error})")
    sys.exit(0)

from poller import Poller

T = c104.Type
port = free_port()
server = c104.Server(ip="127.0.0.1", port=port, tick_rate_ms=50)
station = server.add_station(common_address=7)
monitored = {
    100: (T.M_SP_NA_1, c104.SingleInfo(True)),
    101: (T.M_DP_NA_1, c104.DoubleInfo(c104.Double.ON)),
    102: (T.M_ME_NA_1, c104.NormalizedInfo(c104.NormalizedFloat(-0.5))),
    103: (T.M_ME_NB_1, c104.ScaledInfo(c104.Int16(-1234))),
    104: (T.M_ME_NC_1, c104.ShortInfo(12.5)),
}
for address, (kind, info) in monitored.items():
    station.add_point(io_address=address, info=info)
got = {}


def commanded(point: c104.Point, previous_info: c104.Information, message: c104.IncomingMessage) -> c104.ResponseState:
    got[point.io_address] = point.value
    return c104.ResponseState.SUCCESS


commands = {200: T.C_SC_NA_1, 201: T.C_DC_NA_1, 202: T.C_SE_NA_1, 203: T.C_SE_NB_1, 204: T.C_SE_NC_1}
for address, kind in commands.items():
    station.add_point(io_address=address, info=c104.Information.from_type(kind)).on_receive(callable=commanded)
server.start()

points = [
    {"name": "running", "at": "M_SP_NA_1:100", "type": "bool"},
    {"name": "breaker", "at": "M_DP_NA_1:101", "type": "bool"},
    {"name": "load", "at": "M_ME_NA_1:102", "type": "float32"},
    {"name": "level", "at": "M_ME_NB_1:103", "type": "int16"},
    {"name": "flow", "at": "M_ME_NC_1:104", "type": "float32"},
    {"name": "missing", "at": "M_ME_NC_1:999", "type": "float32"},
    {"name": "start", "at": "C_SC_NA_1:200", "type": "bool"},
    {"name": "trip", "at": "C_DC_NA_1:201", "type": "bool"},
    {"name": "ratio", "at": "C_SE_NA_1:202", "type": "float32"},
    {"name": "count", "at": "C_SE_NB_1:203", "type": "int16"},
    {"name": "speed", "at": "C_SE_NC_1:204", "type": "float32"},
]
client = Poller({"family": "iec104", "points": points}, {"protocol": "iec104", "port": port, "options": {"commonAddress": 7}})
client.expect({"running": "true", "breaker": "true", "load": "-0.5", "level": "-1234", "flow": "12.5", "missing": None})
client.write({"start": "1", "trip": "1", "ratio": "0.25", "count": "-300", "speed": "7.75"})
assert got[200] is True and got[201] == c104.Double.ON, got
assert (float(got[202]), int(got[203]), float(got[204])) == (0.25, -300, 7.75), got
server.stop()
print("ok")
