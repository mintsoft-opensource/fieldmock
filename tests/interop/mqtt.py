"""Reads and writes FieldMock over MQTT with paho-mqtt, first through the built-in broker,
then with FieldMock as a client of an aMQTT broker.

cargo build -p fieldmock-cli
uv run --no-project --python 3.13 --with paho-mqtt==2.1.0 --with amqtt==0.12.2 python tests/interop/mqtt.py target/debug/fieldmock
"""

import asyncio
import json
import logging
import sys
import threading
import time
from contextlib import contextmanager

try:
    import paho.mqtt.client as paho
except ImportError as error:
    print(f"mqtt: skipped, paho-mqtt cannot be loaded: {error}")
    sys.exit(0)

from simulator import free_port, simulator

MAP = {
    "id": "line",
    "name": "Line",
    "family": "mqtt",
    "points": [
        {"name": "temperature", "at": "plant/line1/temperature", "type": "float32", "unit": "C", "source": {"kind": "fixed", "value": 21.5}},
        {"name": "running", "at": "plant/line1/running", "type": "bool", "source": {"kind": "fixed", "value": True}},
        {"name": "serial", "at": "plant/line1/serial", "type": "uint64", "access": "r", "source": {"kind": "fixed", "value": 2**63}},
        {"name": "label", "at": "plant/line1/label", "type": "string", "length": 20, "source": {"kind": "fixed", "value": "펌프"}},
    ],
}


def wait(condition, what, seconds=10):
    end = time.monotonic() + seconds
    while not condition():
        assert time.monotonic() < end, f"timed out: {what}"
        time.sleep(0.02)


def read_and_write(port, qos, **login):
    seen, retained, acknowledged, connected = {}, set(), [], []
    client = paho.Client(paho.CallbackAPIVersion.VERSION2, client_id="reader", protocol=paho.MQTTv311)
    if login:
        client.username_pw_set(**login)

    def on_connect(client, _data, _flags, code, _properties):
        connected.append(code)
        client.subscribe("plant/+/#", qos)

    def on_message(_client, _data, message):
        if not message.topic.endswith("/set"):
            seen[message.topic] = (json.loads(message.payload)["value"], message.qos)
            if message.retain:
                retained.add(message.topic)

    client.on_connect, client.on_message = on_connect, on_message
    client.on_publish = lambda _c, _d, mid, *_: acknowledged.append(mid)
    client.connect("127.0.0.1", port, keepalive=5)
    client.loop_start()
    try:
        wait(lambda: connected, "CONNACK")
        assert not connected[0].is_failure, connected
        wait(lambda: len(seen) == 4, "every point")
        assert {topic.rsplit("/", 1)[1]: value for topic, (value, _) in seen.items()} == {
            "temperature": 21.5,
            "running": True,
            "serial": 2**63,
            "label": "펌프",
        }, seen
        assert {got for _, got in seen.values()} == {qos}, seen

        writes = {"temperature": "-3.25", "running": '{"value": false}', "serial": "1", "label": '"valve"'}
        sent = [client.publish(f"plant/line1/{name}/set", payload, qos=1).mid for name, payload in writes.items()]
        wait(lambda: set(sent) <= set(acknowledged), "PUBACK")
        value = lambda name: seen[f"plant/line1/{name}"][0]
        wait(lambda: value("temperature") == -3.25 and value("running") is False and value("label") == "valve", f"the writes: {seen}")
        assert value("serial") == 2**63, "a read-only point was written"
        # 핑이 오가는 동안 접속이 유지된다
        time.sleep(6)
        assert client.is_connected() and len(connected) == 1
    finally:
        client.disconnect()
        client.loop_stop()
    return retained


@contextmanager
def outside_broker(port):
    """An aMQTT broker on its own thread."""
    from amqtt.broker import Broker

    logging.disable(logging.CRITICAL)
    loop = asyncio.new_event_loop()
    config = {
        "listeners": {"default": {"type": "tcp", "bind": f"127.0.0.1:{port}"}},
        "plugins": {"amqtt.plugins.authentication.AnonymousAuthPlugin": {"allow_anonymous": True}},
    }

    async def start():
        broker = Broker(config)
        await broker.start()
        return broker

    broker = loop.run_until_complete(start())
    thread = threading.Thread(target=loop.run_forever, daemon=True)
    thread.start()
    try:
        yield
    finally:
        asyncio.run_coroutine_threadsafe(broker.shutdown(), loop).result(10)
        loop.call_soon_threadsafe(loop.stop)
        thread.join(5)


def main():
    port = free_port()
    login = {"username": "scada", "password": "pw"}
    device = {"id": "d1", "name": "D1", "map": "line", "protocol": "mqtt", "port": port, "options": {"qos": "1", "intervalMs": 200, **login}}
    with simulator([MAP], [device]):
        retained = read_and_write(port, 1, **login)
        assert retained, "a new subscriber did not get retained values"
    print("mqtt: paho-mqtt read and wrote through the built-in broker")

    try:
        import amqtt  # noqa: F401
    except ImportError as error:
        print(f"mqtt: skipped the outside broker, aMQTT cannot be loaded: {error}")
        return

    port = free_port()
    options = {"transport": "client", "target": f"127.0.0.1:{port}", "qos": "1", "intervalMs": 200}
    device = {"id": "d1", "name": "D1", "map": "line", "protocol": "mqtt", "options": options}
    with outside_broker(port), simulator([MAP], [device]):
        read_and_write(port, 1)
    print("mqtt: paho-mqtt read and wrote FieldMock through an aMQTT broker")


if __name__ == "__main__":
    main()
