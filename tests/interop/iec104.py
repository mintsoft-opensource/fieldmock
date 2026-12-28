"""Reads and commands an IEC 60870-5-104 device with c104 (lib60870-C).

cargo build -p fieldmock-cli
uv run --no-project --python 3.13 --with c104==3.0.1 python tests/interop/iec104.py target/debug/fieldmock
"""

import sys
import time

from simulator import free_port, simulator

try:
    import c104
except ImportError as error:
    print(f"skipped: c104 is not available ({error})")
    sys.exit(0)

MAP = {
    "id": "rtu",
    "name": "RTU",
    "family": "iec104",
    "points": [
        {"name": "running", "at": "M_SP_NA_1:100", "type": "bool", "source": {"kind": "fixed", "value": True}},
        {"name": "breaker", "at": "M_DP_NA_1:200", "type": "bool", "source": {"kind": "fixed", "value": True}},
        {"name": "load", "at": "M_ME_NA_1:300", "type": "float32", "source": {"kind": "fixed", "value": -0.5}},
        {"name": "level", "at": "M_ME_NB_1:301", "type": "int16", "source": {"kind": "fixed", "value": -1234}},
        {"name": "flow", "at": "M_ME_NC_1:302", "type": "float32", "source": {"kind": "fixed", "value": 12.5}},
        {"name": "speed", "at": "M_ME_TF_1:6000", "type": "float32"},
        {"name": "wave", "at": "M_ME_TF_1:400", "type": "float32", "source": {"kind": "saw", "min": 0, "max": 100, "periodSec": 10}},
        {"name": "alarm", "at": "M_SP_TB_1:5000", "type": "bool"},
        {"name": "start", "at": "C_SC_NA_1:5000", "type": "bool"},
        {"name": "trip", "at": "C_DC_NA_1:5001", "type": "bool"},
        {"name": "speedSet", "at": "C_SE_NC_1:6000", "type": "float32"},
        {"name": "ratioSet", "at": "C_SE_NA_1:6001", "type": "float32"},
        {"name": "countSet", "at": "C_SE_NB_1:6002", "type": "int16"},
        {"name": "sealed", "at": "C_SC_NA_1:5002", "type": "bool", "access": "r"},
    ],
}
T = c104.Type
TIMED = (T.M_SP_TB_1, T.M_ME_TF_1)


def wait(what, check, seconds=8):
    end = time.monotonic() + seconds
    while not check():
        assert time.monotonic() < end, f"timed out: {what}"
        time.sleep(0.05)


def connect(port, points, init=c104.Init.NONE):
    client = c104.Client(tick_rate_ms=50, command_timeout_ms=3000)
    connection = client.add_connection(ip="127.0.0.1", port=port, init=init)
    # The device waits after k = 4 frames, so c104 has to acknowledge sooner than its default of w = 8.
    connection.protocol_parameters.receive_window_size = 2
    connection.protocol_parameters.confirm_interval = 1
    station = connection.add_station(common_address=7)
    made = {address: station.add_point(io_address=address, info=c104.Information.from_type(kind), timestamped=kind in TIMED) for address, kind in points.items()}
    client.start()
    wait("connection", lambda: connection.is_started)
    return client, connection, made


def main():
    port = free_port()
    device = {"id": "r1", "name": "R1", "map": "rtu", "protocol": "iec104", "port": port}
    # A small window and short timers, so that the acknowledgements of c104 and the idle test are exercised too.
    device["options"] = {"commonAddress": 7, "k": 4, "w": 2, "t1": 3, "t2": 1, "t3": 2}
    with simulator([MAP], [device]):
        monitored = {
            100: T.M_SP_NA_1, 200: T.M_DP_NA_1, 300: T.M_ME_NA_1, 301: T.M_ME_NB_1, 302: T.M_ME_NC_1,
            400: T.M_ME_TF_1, 5000: T.M_SP_TB_1, 6000: T.M_ME_TF_1,
        }  # fmt: skip
        watcher, watching, seen = connect(port, monitored, c104.Init.ALL)
        assert watching.interrogation(common_address=7, wait_for_response=True)
        wait("interrogation", lambda: seen[302].value == 12.5)
        assert seen[100].value is True, seen[100].info
        assert seen[200].value == c104.Double.ON, seen[200].info
        assert float(seen[300].value) == -0.5, seen[300].info
        assert int(seen[301].value) == -1234, seen[301].info
        assert watching.clock_sync(common_address=7, wait_for_response=True)
        assert seen[302].read() and seen[302].value == 12.5

        commands = {
            5000: T.C_SC_NA_1, 5001: T.C_DC_NA_1, 5002: T.C_SC_NA_1, 5999: T.C_SC_NA_1,
            6000: T.C_SE_NC_1, 6001: T.C_SE_NA_1, 6002: T.C_SE_NB_1,
        }  # fmt: skip
        operator, operating, made = connect(port, commands)

        def command(address, value):
            made[address].value = value
            return made[address].transmit(cause=c104.Cot.ACTIVATION)

        assert command(5000, True)
        assert command(5001, c104.Double.ON)
        assert command(6000, 41.5)
        assert command(6001, c104.NormalizedFloat(0.25))
        assert command(6002, c104.Int16(-77))
        assert not command(5002, True), "a read-only point took a command"
        assert not command(5999, True), "an unknown address took a command"
        # The other connection sees the feedback as spontaneous, time tagged data.
        wait("feedback", lambda: seen[5000].value is True and seen[6000].value == 41.5)
        assert abs(seen[6000].recorded_at.value.timestamp() - time.time()) < 60, seen[6000].recorded_at

        first = seen[400].value
        wait("a spontaneous change", lambda: seen[400].value != first)
        time.sleep(6)  # longer than t1 + t3: the links stay up only if every timer is served
        assert watching.is_started and operating.is_started
        watcher.stop()
        operator.stop()


main()
print("ok")
