"""Reads and writes an aiocoap server with FieldMock's own CoAP client.

uv run --no-project --python 3.13 --with aiocoap==0.4.18 --with pyyaml==6.0.3 python tests/interop/coap_client.py target/debug/fieldmock
"""

import asyncio
import json
import socket
import sys

try:
    import aiocoap
    from aiocoap import resource
except ImportError as error:
    print(f"skipped: aiocoap cannot be loaded: {error}")
    sys.exit(0)

from poller import Poller
from simulator import free_port

FIRST = {"temperature": "21.5", "count": "-7", "running": "true", "label": "pump"}
KINDS = {"temperature": "float32", "count": "int16", "running": "bool", "label": "string"}


class Value(resource.Resource):
    def __init__(self, text, kind):
        super().__init__()
        self.text, self.kind = text, kind

    async def render_get(self, _request):
        if self.kind == "int16":
            # Slow enough that the answer comes apart from its acknowledgement.
            await asyncio.sleep(0.5)
        if self.kind == "bool":
            # Larger than one datagram, so it comes in blocks.
            body = {"note": "x" * 3000, "value": self.text == "true"}
            return aiocoap.Message(payload=json.dumps(body).encode(), content_format=50)
        return aiocoap.Message(payload=self.text.encode(), content_format=0)

    async def render_put(self, request):
        assert request.opt.content_format == 0, request.opt
        self.text = request.payload.decode()
        return aiocoap.Message(code=aiocoap.CHANGED)


async def main():
    port = free_port(socket.SOCK_DGRAM)
    site = resource.Site()
    values = {name: Value(FIRST[name], kind) for name, kind in KINDS.items()}
    for name, value in values.items():
        site.add_resource(["라인", name], value)
    context = await aiocoap.Context.create_server_context(site, bind=("127.0.0.1", port))
    points = [{"name": name, "at": f"/라인/{name}", "type": kind, **({"length": 8} if kind == "string" else {})} for name, kind in KINDS.items()]
    points.append({"name": "missing", "at": "/missing", "type": "bool"})
    client = Poller({"family": "coap", "points": points}, {"protocol": "coap", "port": port})
    await asyncio.to_thread(client.expect, {**FIRST, "missing": None})
    wanted = {"temperature": "-0.25", "count": "300", "label": "valve"}
    await asyncio.to_thread(client.write, {**wanted, "running": "0"})
    assert {name: value.text for name, value in values.items()} == {**wanted, "running": "false"}
    await context.shutdown()


asyncio.run(main())
print("ok")
