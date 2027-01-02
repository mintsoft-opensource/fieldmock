"""Reads and controls an outstation of dnp3py with FieldMock's own DNP3 master.

uv run --no-project --python 3.13 --with dnp3py==0.6.0 --with pyyaml==6.0.3 python tests/interop/dnp3_client.py target/debug/fieldmock
"""

import asyncio
import sys

# dnp3.py of this folder has the name of the module; keep the folder at the end of the search path.
sys.path.append(sys.path.pop(0))

from poller import Poller  # noqa: E402
from simulator import free_port  # noqa: E402

try:
    from dnp3.core.flags import AnalogQuality, BinaryQuality, CounterQuality
    from dnp3.database import Database
    from dnp3.outstation import Outstation, OutstationConfig, OutstationTcpRunner
    from dnp3.outstation.handler import CommandResult, DefaultCommandHandler
except ImportError as error:
    print(f"skipped: dnp3py is not available ({error})")
    sys.exit(0)

got = {}


class Handler(DefaultCommandHandler):
    def direct_operate_binary_output(self, index, code, count, on_time, off_time):
        got["BO", index] = (int(code), count)
        return CommandResult.success()

    def direct_operate_analog_output(self, index, value):
        got["AO", index] = value
        return CommandResult.success()


async def main():
    port = free_port()
    database = Database()
    database.add_analog_input(0, value=125, quality=AnalogQuality.ONLINE)
    database.add_analog_input(300, value=-1234, quality=AnalogQuality.ONLINE)
    # the library marks a new point as restarted, not online
    database.add_analog_input(8, value=5)
    database.add_binary_input(7, value=True, quality=BinaryQuality.ONLINE)
    database.add_counter(0, value=4_000_000_000, quality=CounterQuality.ONLINE)
    database.add_binary_output(2, value=True, quality=BinaryQuality.ONLINE)
    for index in range(1, 5):
        database.add_analog_output(index, value=index, quality=AnalogQuality.ONLINE)
    outstation = Outstation(config=OutstationConfig(address=10), database=database, handler=Handler())
    runner = OutstationTcpRunner(outstation=outstation, host="127.0.0.1", port=port)
    task = asyncio.create_task(runner.run())
    await asyncio.sleep(0.5)
    points = [
        {"name": "level", "at": "AI:0", "type": "float32", "scale": 0.1},
        {"name": "depth", "at": "AI:300", "type": "int16"},
        {"name": "alarm", "at": "BI:7", "type": "bool"},
        {"name": "count", "at": "CTR:0", "type": "uint32"},
        {"name": "relay", "at": "BO:2", "type": "bool"},
        {"name": "small", "at": "AO:1", "type": "int16"},
        {"name": "wide", "at": "AO:2", "type": "int32"},
        {"name": "single", "at": "AO:3", "type": "float32"},
        {"name": "double", "at": "AO:4", "type": "float64"},
        {"name": "restarted", "at": "AI:8", "type": "int16"},
        {"name": "missing", "at": "AI:9", "type": "int16"},
    ]
    client = Poller({"family": "dnp3", "points": points}, {"protocol": "dnp3", "port": port, "options": {"address": 10}})
    wanted = {"level": "12.5", "depth": "-1234", "alarm": "true", "count": "4000000000", "relay": "true", "small": "1", "restarted": None, "missing": None}
    await asyncio.to_thread(client.expect, wanted)
    await asyncio.to_thread(client.write, {"relay": "0", "small": "-300", "wide": "-70000", "single": "7.75", "double": "0.123456789"})
    assert got == {("BO", 2): (4, 1), ("AO", 1): -300, ("AO", 2): -70000, ("AO", 3): 7.75, ("AO", 4): 0.123456789}, got
    await runner.stop()
    task.cancel()


asyncio.run(main())
print("ok")
