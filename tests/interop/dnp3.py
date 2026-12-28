"""Polls and controls a DNP3 outstation with dnp3py, a pure Python master (its module is named dnp3).

The bindings of opendnp3 have no wheel for macOS and current Python versions, so they are not used here.

cargo build -p fieldmock-cli
uv run --no-project --python 3.13 --with dnp3py==0.6.0 python tests/interop/dnp3.py target/debug/fieldmock
"""

import asyncio
import sys

# This script has the name of the module it tests; keep its folder at the end of the search path.
sys.path.append(sys.path.pop(0))

from simulator import free_port, simulator  # noqa: E402

try:
    from dnp3.application.builder import build_range_request
    from dnp3.core.enums import FunctionCode
    from dnp3.master import CommandBuilder, DefaultSOEHandler, Master, MasterConfig, MasterTcpRunner
except ImportError as error:
    print(f"skipped: dnp3py is not available ({error})")
    sys.exit(0)


def fixed(name, at, kind, value, **extra):
    return {"name": name, "at": at, "type": kind, "source": {"kind": "fixed", "value": value}, **extra}


MAP = {
    "id": "rtu",
    "name": "RTU",
    "family": "dnp3",
    "points": [
        fixed("level", "AI:0", "float32", 12.5),
        fixed("depth", "AI:1", "int16", -1234),
        fixed("volume", "AI:2", "int32", 1_000_000),
        fixed("precise", "AI:3", "float64", 0.1),
        fixed("running", "BI:0", "bool", True),
        fixed("fault", "BI:1", "bool", False),
        fixed("total", "CTR:0", "uint32", 4_000_000_000),
        fixed("relay", "BO:2", "bool", False),
        fixed("sealed", "BO:3", "bool", False, access="r"),
        fixed("setpoint", "AO:1", "int32", 5),
        *(fixed(f"spare{index}", f"AI:{index}", "float32", index) for index in range(100, 1100)),
    ],
}


async def poll(port):
    handler = DefaultSOEHandler()
    master = Master(handler=handler, config=MasterConfig(address=3, outstation_address=10))
    async with MasterTcpRunner(master=master, host="127.0.0.1", port=port, response_timeout=5) as runner:
        fragments = await runner.integrity_poll()
        assert len(fragments) > 1 and fragments[-1].fin and all(part.truncation is None for part in fragments), fragments
        analog = {index: point.value for index, point in handler.analog_inputs.items()}
        assert len(analog) == 1004 and analog[1099] == 1099, len(analog)
        assert (analog[0], analog[1], analog[2], analog[3]) == (12.5, -1234, 1_000_000, 0.1), analog
        assert {index: point.value for index, point in handler.binary_inputs.items()} == {0: True, 1: False}
        assert {index: point.value for index, point in handler.binary_outputs.items()} == {2: False, 3: False}
        assert handler.counters[0].value == 4_000_000_000 and handler.analog_outputs[1].value == 5
        for group, variations in {1: (1, 2), 30: (1, 2, 3, 4, 5, 6)}.items():
            for variation in variations:
                handler.clear()
                await runner.request(build_range_request(FunctionCode.READ, group, variation, 0, 1, master.next_request_sequence()))
                if group == 1:
                    assert [handler.binary_inputs[index].value for index in (0, 1)] == [True, False], variation
                else:
                    assert handler.analog_inputs[1].value == -1234, (variation, handler.analog_inputs)


class Operator(Master):
    """Keeps the last response, because dnp3py does not report the status of a control object."""

    def process_response(self, data):
        self.last = bytes(data)
        return super().process_response(data)


async def control(port):
    handler = DefaultSOEHandler()
    master = Operator(handler=handler, config=MasterConfig(address=4, outstation_address=10))
    async with MasterTcpRunner(master=master, host="127.0.0.1", port=port, response_timeout=5) as runner:

        async def status(request):
            """The status of the one control object: its last byte, and the last byte of the response."""
            (info,) = await runner.request(request)
            assert not info.iin & 0xFF00, info.iin
            return master.last[-1]

        async def outputs(group, index):
            handler.clear()
            await runner.request(build_range_request(FunctionCode.READ, group, 0, index, index, master.next_request_sequence()))
            return (handler.binary_outputs if group == 10 else handler.analog_outputs)[index].value

        latch = CommandBuilder().latch_on(2)
        assert await status(master.build_select(latch.build_select())) == 0
        assert await outputs(10, 2) is False, "SELECT must not operate"
        assert await status(master.build_operate(latch.build_operate())) == 2, "the read came between SELECT and OPERATE"
        assert await status(master.build_select(latch.build_select())) == 0
        assert await status(master.build_operate(latch.build_operate())) == 0
        assert await outputs(10, 2) is True
        assert await status(master.build_direct_operate(CommandBuilder().latch_off(2).build_direct_operate())) == 0
        assert await outputs(10, 2) is False
        assert await status(master.build_direct_operate(CommandBuilder().latch_on(3).build_direct_operate())) == 9, "read-only"
        assert await status(master.build_direct_operate(CommandBuilder().latch_on(77).build_direct_operate())) == 4, "unknown index"
        assert await status(master.build_direct_operate(CommandBuilder().add_analog(1, -70_000).build_direct_operate())) == 0
        assert await outputs(40, 1) == -70_000


outstation = free_port()
with simulator([MAP], [{"id": "r1", "name": "R1", "map": "rtu", "protocol": "dnp3", "port": outstation}]):
    asyncio.run(asyncio.wait_for(poll(outstation), 25))
    asyncio.run(asyncio.wait_for(control(outstation), 25))
print("ok")
