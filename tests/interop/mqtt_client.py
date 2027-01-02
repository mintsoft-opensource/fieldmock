"""Reads and writes through an aMQTT broker with FieldMock's own MQTT client. paho-mqtt plays the device.

uv run --no-project --python 3.13 --with paho-mqtt==2.1.0 --with amqtt==0.12.2 --with pyyaml==6.0.3 python tests/interop/mqtt_client.py target/debug/fieldmock
"""

import asyncio
import json
import sys
import time

from simulator import free_port

try:
    import paho.mqtt.client as paho
    from amqtt.broker import Broker
except ImportError as error:
    print(f"skipped: the MQTT packages are not available ({error})")
    sys.exit(0)

from poller import Poller

FIRST = {"temperature": 21.5, "count": -7, "running": True, "label": "pump"}
KINDS = {"temperature": "float32", "count": "int16", "running": "bool", "label": "string"}


async def main():
    port = free_port()
    broker = Broker({"listeners": {"default": {"type": "tcp", "bind": f"127.0.0.1:{port}"}}, "plugins": {"amqtt.plugins.authentication.AnonymousAuthPlugin": {"allow_anonymous": True}}})
    await broker.start()
    got = {}
    device = paho.Client(paho.CallbackAPIVersion.VERSION2, client_id="device")

    def take(client, _data, message):
        got[message.topic] = json.loads(message.payload)["value"]
        # a write counts once the device reports the value, and this one keeps the label to itself
        if "label" not in message.topic:
            client.publish(message.topic.removesuffix("/set"), message.payload, 1, retain=True)

    device.on_message = take
    await asyncio.to_thread(device.connect, "127.0.0.1", port)
    device.loop_start()
    device.subscribe("plant/+/set", 1)
    for name, value in FIRST.items():
        device.publish(f"plant/{name}", json.dumps({"value": value}), 1, retain=True)
    await asyncio.sleep(1)
    points = [{"name": name, "at": f"plant/{name}", "type": kind, **({"length": 8} if kind == "string" else {})} for name, kind in KINDS.items()]
    points.append({"name": "silent", "at": "plant/silent", "type": "bool"})
    client = Poller({"family": "mqtt", "points": points}, {"protocol": "mqtt", "port": port})
    await asyncio.to_thread(client.expect, {"temperature": "21.5", "count": "-7", "running": "true", "label": "pump", "silent": None})
    shown = await asyncio.to_thread(client.write, {"temperature": "-0.25", "count": "300", "running": "0", "label": "valve"})
    assert shown.count("has not reported it back") == 1, shown
    end = time.monotonic() + 5
    while len(got) < 4 and time.monotonic() < end:
        await asyncio.sleep(0.1)
    assert got == {"plant/temperature/set": -0.25, "plant/count/set": 300, "plant/running/set": False, "plant/label/set": "valve"}, got
    device.loop_stop()
    device.disconnect()
    await broker.shutdown()


asyncio.run(main())
print("ok")
