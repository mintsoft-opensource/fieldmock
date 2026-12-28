"""Reads, writes and observes FieldMock with aiocoap.

cargo build -p fieldmock-cli
uv run --no-project --python 3.13 --with aiocoap==0.4.18 python tests/interop/coap.py target/debug/fieldmock
"""

import asyncio
import json
import socket
import sys

try:
    import aiocoap
    from aiocoap import CHANGED, CONTENT, GET, METHOD_NOT_ALLOWED, NOT_FOUND, PUT, Message
except ImportError as error:
    print(f"coap: skipped, aiocoap cannot be loaded: {error}")
    sys.exit(0)

from simulator import free_port, simulator

MAP = {
    "id": "line",
    "name": "Line",
    "family": "coap",
    "points": [
        {"name": "temperature", "at": "/line1/temperature", "type": "float32", "unit": "C", "source": {"kind": "fixed", "value": 21.5}},
        {"name": "label", "at": "/line1/라벨", "type": "string", "length": 20, "source": {"kind": "fixed", "value": "펌프"}},
        {"name": "serial", "at": "/serial", "type": "uint16", "access": "r", "source": {"kind": "fixed", "value": 7}},
        # 목록이 한 데이터그램을 넘게 한다
        *({"name": f"extra {index}", "at": f"/extra/{index}", "type": "uint16"} for index in range(60)),
    ],
}


async def main(port):
    context = await aiocoap.Context.create_client_context()
    base = f"coap://127.0.0.1:{port}"

    async def send(code, path, **more):
        return await asyncio.wait_for(context.request(Message(code=code, uri=base + path, **more)).response, 10)

    answer = await send(GET, "/line1/temperature")
    assert (answer.code, answer.payload) == (CONTENT, b"21.5"), answer
    answer = await send(GET, "/line1/temperature", accept=50, transport_tuning=aiocoap.Unreliable)
    assert json.loads(answer.payload) == {"name": "temperature", "value": 21.5, "unit": "C"}, answer
    assert (await send(GET, "/line1/%EB%9D%BC%EB%B2%A8")).payload.decode() == "펌프"
    links = (await send(GET, "/.well-known/core")).payload.decode()
    assert len(links) > 1024 and links.count("</") == len(MAP["points"]), links

    watch = context.request(Message(code=GET, uri=base + "/line1/temperature", observe=0))
    assert (await asyncio.wait_for(watch.response, 10)).payload == b"21.5"
    seen = aiter(watch.observation)
    for value in (b"-3.25", b"8"):
        assert (await send(PUT, "/line1/temperature", payload=value)).code == CHANGED
        assert (await asyncio.wait_for(anext(seen), 10)).payload == value
    watch.observation.cancel()

    assert (await send(PUT, "/line1/temperature", payload=b'{"value": 5}', content_format=50)).code == CHANGED
    assert (await send(GET, "/line1/temperature")).payload == b"5"
    assert (await send(PUT, "/serial", payload=b"8")).code == METHOD_NOT_ALLOWED
    assert (await send(GET, "/missing")).code == NOT_FOUND
    await context.shutdown()


port = free_port(socket.SOCK_DGRAM)
with simulator([MAP], [{"id": "d1", "name": "D1", "map": "line", "protocol": "coap", "port": port}]):
    asyncio.run(main(port))
print("coap: aiocoap read, wrote and observed")
