"""Reads and writes FieldMock as a Sparkplug B host application, with whichever of the two clients is installed.
They need different protobuf versions, so run the script once for each.

cargo build -p fieldmock-cli
uv run --no-project --python 3.10 --with mqtt-spb-wrapper==2.1.2 python tests/interop/sparkplug.py target/debug/fieldmock
uv run --no-project --python 3.13 --with pysparkplug==0.6.1 --with amqtt==0.12.2 python tests/interop/sparkplug.py target/debug/fieldmock
"""

import sys
from contextlib import ExitStack, nullcontext

from simulator import free_port, simulator

MAP = {
    "id": "line",
    "name": "Line",
    "family": "sparkplug",
    "points": [
        {"name": "temperature", "at": "Line1/Temperature", "type": "float32", "source": {"kind": "fixed", "value": 21.5}},
        {"name": "offset", "at": "Line1/Offset", "type": "int8", "source": {"kind": "fixed", "value": -5}},
        {"name": "total", "at": "Line1/Total", "type": "uint64", "source": {"kind": "fixed", "value": 2**63}},
        {"name": "level", "at": "Line1/Level", "type": "uint16", "scale": 0.1, "source": {"kind": "fixed", "value": 12.5}},
        {"name": "running", "at": "Line1/Running", "type": "bool", "source": {"kind": "fixed", "value": True}},
        {"name": "label", "at": "Line1/Label", "type": "string", "length": 20, "source": {"kind": "fixed", "value": "펌프"}},
        {"name": "serial", "at": "Serial", "type": "uint32", "access": "r", "source": {"kind": "fixed", "value": 7}},
    ],
}
VALUES = {
    "Line1/Temperature": 21.5,
    "Line1/Offset": -5,
    "Line1/Total": 2**63,
    "Line1/Level": 12.5,
    "Line1/Running": True,
    "Line1/Label": "펌프",
    "Serial": 7,
}
WRITES = {"Line1/Temperature": -3.25, "Line1/Offset": -100, "Line1/Level": 40.5, "Line1/Running": False, "Line1/Label": "valve"}


def device(port, **options):
    options = {"group": "plant", "node": "gw", "device": "line1", "intervalMs": 200, **options}
    return {"id": "d1", "name": "D1", "map": "line", "protocol": "sparkplug", "port": port, "options": options}


def with_wrapper():
    from mqtt import wait
    from mqtt_spb_wrapper import MqttSpbEntityScada

    port = free_port()
    with simulator([MAP], [device(port)]):
        births, data = {}, {}
        host = MqttSpbEntityScada("plant", "scada")

        def on_birth(topic, payload):
            births[topic.eon_device_name] = payload

        def on_data(topic, payload):
            data.update({metric["name"]: metric["value"] for metric in payload["metrics"]})

        host.callback_birth, host.callback_data = on_birth, on_data
        assert host.connect("127.0.0.1", port)
        try:
            host.send_command("Node Control/Rebirth", True, "gw")
            wait(lambda: "line1" in births, "the births")
            assert {metric["name"] for metric in births[None]["metrics"]} == {"bdSeq", "Node Control/Rebirth"}
            born = {metric["name"]: metric["value"] for metric in births["line1"]["metrics"]}
            assert born == VALUES, born
            wait(lambda: data == VALUES, f"DDATA: {data}")
            assert host.send_commands({**WRITES, "Serial": 1}, "gw", "line1")
            wait(lambda: data == {**VALUES, **WRITES}, f"the writes: {data}")
        finally:
            host.disconnect()


def with_pysparkplug(outside):
    import pysparkplug as spb
    from mqtt import outside_broker, wait

    port = free_port()
    options = {"transport": "client", "target": f"127.0.0.1:{port}"} if outside else {}
    births, data, deaths, seqs = {}, {}, [], []
    host = spb.Client("host")

    def on_message(_client, message):
        payload, kind = message.payload, message.topic.message_type
        if kind in (spb.MessageType.NBIRTH, spb.MessageType.DBIRTH):
            births[kind] = {metric.name: metric.value for metric in payload.metrics}
        elif kind == spb.MessageType.DDATA:
            data.update({metric.name: metric.value for metric in payload.metrics})
        elif kind == spb.MessageType.NDEATH:
            deaths.append(payload.bd_seq_metric.value)
        if kind != spb.MessageType.NDEATH:
            seqs.append(payload.seq)

    def send(topic, payload):
        host.publish(spb.Message(topic=topic, payload=payload, qos=spb.QoS.AT_MOST_ONCE, retain=False), include_dtypes=True)

    def metric(name, datatype, value):
        return spb.Metric(timestamp=spb.get_current_timestamp(), name=name, datatype=datatype, value=value)

    with outside_broker(port) if outside else nullcontext(), ExitStack() as running:
        # 타입이 빠진 DDATA 는 탄생의 타입으로 읽힌다
        running.enter_context(simulator([MAP], [device(port, dataTypes="no", **options)]))
        host.connect("127.0.0.1", port=port)
        try:
            kinds = [spb.MessageType.NBIRTH, spb.MessageType.NDEATH]
            topics = [spb.Topic(group_id="plant", message_type=kind, edge_node_id="gw") for kind in kinds]
            kinds = [spb.MessageType.DBIRTH]
            topics += [spb.Topic(group_id="plant", message_type=kind, edge_node_id="gw", device_id="line1") for kind in kinds]
            for topic in topics:
                host.subscribe(topic, spb.QoS.AT_LEAST_ONCE, on_message)
            rebirth = spb.NCmd(timestamp=1, metrics=(metric("Node Control/Rebirth", spb.DataType.BOOLEAN, True),))
            send(spb.Topic(group_id="plant", message_type=spb.MessageType.NCMD, edge_node_id="gw"), rebirth)
            wait(lambda: births.get(spb.MessageType.DBIRTH), "the births")
            assert births[spb.MessageType.DBIRTH] == VALUES, births
            node = births[spb.MessageType.NBIRTH]
            assert node["Node Control/Rebirth"] is False and seqs[:2] == [0, 1], (node, seqs)

            place = dict(group_id="plant", edge_node_id="gw", device_id="line1")
            host.subscribe(spb.Topic(message_type=spb.MessageType.DDATA, **place), spb.QoS.AT_LEAST_ONCE, on_message)
            wait(lambda: data == VALUES, "DDATA")
            types = dict(zip(WRITES, [spb.DataType.FLOAT, spb.DataType.INT8, spb.DataType.DOUBLE, spb.DataType.BOOLEAN, spb.DataType.STRING]))
            metrics = tuple(metric(name, types[name], value) for name, value in WRITES.items())
            send(spb.Topic(message_type=spb.MessageType.DCMD, **place), spb.DCmd(timestamp=1, metrics=metrics))
            wait(lambda: data == {**VALUES, **WRITES}, f"the writes: {data}")
            if outside:
                running.close()
                wait(lambda: deaths, "NDEATH after the simulator stopped")
                assert deaths == [node["bdSeq"]], (deaths, node)
        finally:
            host.disconnect()


def main():
    done = []
    try:
        import mqtt_spb_wrapper  # noqa: F401
    except ImportError:
        pass
    else:
        with_wrapper()
        done.append("mqtt-spb-wrapper read and wrote through the built-in broker")
    try:
        import pysparkplug  # noqa: F401
    except ImportError:
        pass
    else:
        with_pysparkplug(outside=False)
        done.append("pysparkplug read and wrote through the built-in broker")
        try:
            import amqtt  # noqa: F401
        except ImportError:
            pass
        else:
            with_pysparkplug(outside=True)
            done.append("pysparkplug read and wrote through an aMQTT broker and saw the NDEATH")
    print("sparkplug:", "; ".join(done) or "skipped, neither mqtt-spb-wrapper nor pysparkplug can be loaded")


if __name__ == "__main__":
    sys.exit(main())
