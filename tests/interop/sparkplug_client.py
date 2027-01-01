"""Reads and writes an edge node made with pysparkplug through an aMQTT broker with FieldMock's own Sparkplug B client.
The node reports only what changes, so the client has to ask it for a rebirth.

uv run --no-project --python 3.13 --with pysparkplug==0.6.1 --with amqtt==0.12.2 --with pyyaml==6.0.3 python tests/interop/sparkplug_client.py target/debug/fieldmock
"""

import sys

from simulator import free_port

try:
    import amqtt  # noqa: F401
    import pysparkplug as spb
except ImportError as error:
    print(f"skipped: the Sparkplug packages are not available ({error})")
    sys.exit(0)

from mqtt import outside_broker, wait
from poller import Poller

KINDS = {
    "Line1/Temperature": ("float32", spb.DataType.FLOAT, 21.5),
    "Line1/Offset": ("int8", spb.DataType.INT8, -5),
    "Line1/Total": ("uint64", spb.DataType.UINT64, 2**63),
    "Line1/Running": ("bool", spb.DataType.BOOLEAN, True),
    "Line1/Label": ("string", spb.DataType.STRING, "펌프"),
}


def main():
    port = free_port()
    values = {name: value for name, (_, _, value) in KINDS.items()}
    commands, births = [], []

    def metrics(names):
        return [spb.Metric(timestamp=spb.get_current_timestamp(), name=name, datatype=KINDS[name][1], value=values[name]) for name in names]

    def on_command(node, message):
        if any(metric.name == "Node Control/Rebirth" and metric.value for metric in message.payload.metrics):
            # pysparkplug leaves the rebirth to the application
            birth = spb.NBirth(timestamp=spb.get_current_timestamp(), seq=0, metrics=(*metrics(KINDS), node._bd_seq_metric))
            topic = spb.Topic(message_type=spb.MessageType.NBIRTH, group_id="plant", edge_node_id="gw")
            node._client.publish(spb.Message(topic=topic, payload=birth, qos=spb.QoS.AT_MOST_ONCE, retain=False), include_dtypes=True)
            births.append(1)
        written = [metric for metric in message.payload.metrics if metric.name in KINDS]
        commands.extend(metric.name for metric in written)
        for metric in written:
            values[metric.name] = metric.value
        if written:
            node.update(metrics(metric.name for metric in written))

    with outside_broker(port):
        node = spb.EdgeNode("plant", "gw", metrics(KINDS), cmd_callback=on_command)
        node.connect("127.0.0.1", port=port)
        try:
            wait(lambda: node._connected, "the node")
            points = [{"name": name, "at": name, "type": kind, **({"length": 20} if kind == "string" else {})} for name, (kind, _, _) in KINDS.items()]
            points.append({"name": "missing", "at": "Line1/Missing", "type": "bool"})
            client = Poller({"family": "sparkplug", "points": points}, {"protocol": "sparkplug", "port": port, "options": {"group": "plant", "node": "gw"}})
            client.expect({"Line1/Temperature": "21.5", "Line1/Offset": "-5", "Line1/Total": str(2**63), "Line1/Running": "true", "Line1/Label": "펌프", "missing": None})
            assert births, "the node was not asked for a rebirth"
            client.write({"Line1/Temperature": "-3.25", "Line1/Offset": "-100", "Line1/Total": "7", "Line1/Running": "0", "Line1/Label": "valve"})
            assert commands == list(KINDS), commands
            assert values == {"Line1/Temperature": -3.25, "Line1/Offset": -100, "Line1/Total": 7, "Line1/Running": False, "Line1/Label": "valve"}, values
        finally:
            node.disconnect()


main()
print("ok")
