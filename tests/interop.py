"""Reads FieldMock with pymodbus and the official MCP client, so our own client is not the only judge.

cargo build -p fieldmock-cli
uv run --no-project --with pymodbus --with mcp python tests/interop.py target/debug/fieldmock
"""

import asyncio
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

from mcp import ClientSession, StdioServerParameters
from mcp.client.stdio import stdio_client
from pymodbus.client import ModbusTcpClient

BINARY = str(Path(sys.argv[1]).with_suffix(".exe" if os.name == "nt" else "").resolve())


def field(value, *names):
    """The MCP SDK renamed its fields from camelCase to snake_case."""
    return next(getattr(value, name) for name in names if hasattr(value, name))


def near(actual, expected):
    assert abs(actual - expected) <= abs(expected) * 1e-6 + 1e-9, (actual, expected)


def main(folder: Path):
    env = {**os.environ, "FIELDMOCK_HOME": str(folder / "home")}
    plant = str(folder / "plant")

    def cli(*args):
        done = subprocess.run([BINARY, *args], env=env, capture_output=True, text=True, encoding="utf-8", timeout=30)
        return done.returncode, done.stdout + done.stderr

    assert cli("init", plant)[0] == 0
    assert cli("validate", plant)[0] == 0
    code, text = cli("verify", plant, "--reader", "power-meter")
    assert code == 0, text
    assert cli("verify", plant, "--reader", "power-meter", "--device", "temp-sensor-1")[0] == 1

    readings = folder / "readings.csv"
    readings.write_text("device,point,value\npower-meter-1,status,0\n")
    assert cli("verify", plant, "--readings", str(readings))[0] == 2, "nothing is running"

    engine = subprocess.Popen([BINARY, "run", plant, "--freeze"], env=env, stdout=subprocess.PIPE, text=True, encoding="utf-8")
    try:
        while "Running" not in (line := engine.stdout.readline()):
            assert line, "the engine stopped"
        read_with_pymodbus(cli, plant, readings)
        asyncio.run(asyncio.wait_for(use_mcp(env, plant), 60))
    finally:
        engine.terminate()
        engine.wait(10)


def read_with_pymodbus(cli, plant, readings):
    client = ModbusTcpClient("127.0.0.1", port=5020)
    assert client.connect()
    kind = client.DATATYPE

    def holding(address, count, kind):
        return client.convert_from_registers(client.read_holding_registers(address, count=count, device_id=1).registers, kind)

    voltage = holding(0, 1, kind.UINT16) * 0.1
    assert 218 <= voltage <= 222, voltage
    assert not client.write_register(10, 5, device_id=1).isError()
    assert not client.write_coil(0, True, device_id=1).isError()
    assert client.read_coils(0, count=1, device_id=1).bits[0]
    refused = client.write_register(0, 5, device_id=1)
    assert refused.isError() and refused.exception_code == 2, refused
    swapped = client.read_input_registers(2, count=2, device_id=2).registers
    rows = {
        "power-meter-1": {
            "voltage": round(voltage, 1),
            "current": holding(2, 2, kind.FLOAT32),
            "power": holding(4, 2, kind.INT32),
            "energy": holding(6, 4, kind.UINT64) * 0.01,
            "status": 5,
            "relay": "true",
        },
    }
    dew_point = client.convert_from_registers(swapped, kind.FLOAT32, word_order="little")
    assert -40 < dew_point < 60, dew_point
    client.close()
    lines = [f"{device},{point},{value}" for device, points in rows.items() for point, value in points.items()]
    readings.write_text("\n".join(["device,point,value", *lines]))
    code, text = cli("verify", plant, "--readings", str(readings))
    assert code == 0, text
    code, text = cli("run", plant)
    assert code == 2 and "already open" in text, text


async def use_mcp(env, plant):
    server = StdioServerParameters(command=BINARY, args=["mcp", "--workspace", plant], env=env)
    async with stdio_client(server) as (read, write), ClientSession(read, write) as session:
        await session.initialize()
        names = {tool.name for tool in (await session.list_tools()).tools}
        assert {"create_map", "create_variants", "verify"} <= names and not any("delete" in name for name in names), names

        async def tool(name, /, fails=False, **arguments):
            result = await session.call_tool(name, arguments)
            assert bool(field(result, "is_error", "isError")) == fails, (name, result)
            text = result.content[0].text
            return text if fails else json.loads(text)

        flow = {"name": "flow", "area": "holding", "address": 0, "type": "float32", "source": {"kind": "fixed", "value": 3.5}}
        await tool("create_map", map={"id": "ai", "name": "AI", "points": [flow]})
        await tool("create_device", id="ai1", name="AI 1", map="ai", port=5021)
        await tool("create_device", id="ai2", name="AI 2", map="ai", port=5021, unitId=2, host="0.0.0.0", fails=True)
        axes = [[{"op": "order", "to": "CDAB"}]]
        await tool("create_variants", base="ai", axes=axes, devices={"port": 5021, "start": True})
        report = await tool("verify", reader="ai")
        assert [device["passed"] for device in report["devices"]] == [True, False], report
        assert report["devices"][1]["rows"][0]["causes"][0]["kind"] == "order", report
        assert "abc" in await tool("write_point", device="ai1", point="flow", value="abc", fails=True)
        near((await tool("read_points", id="ai1"))["points"][0]["value"], 3.5)


with tempfile.TemporaryDirectory() as directory:
    main(Path(directory))
print("ok")
