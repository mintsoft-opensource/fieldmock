//! MQTT 와 protobuf 바이트를 직접 읽고 쓴다. 우리 코덱은 쓰지 않는다.

mod common;

use std::time::Duration;

use common::{call, free_tcp_port, running, workspace};
use fieldmock_engine::client::Failure;
use fieldmock_engine::poll::Poll;
use rand::Rng;
use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

fn map() -> Json {
    json!({"id": "line", "name": "Line", "family": "sparkplug", "points": [
        {"name": "speed", "at": "Motor/Speed", "type": "int16", "source": {"kind": "fixed", "value": -2}},
        {"name": "serial", "at": "Serial", "type": "uint16", "access": "r", "source": {"kind": "fixed", "value": 7}}
    ]})
}

/// (첫 바이트, 토픽, 토픽 뒤)
async fn packet(stream: &mut TcpStream) -> (u8, String, Vec<u8>) {
    let read = async {
        let head = stream.read_u8().await.unwrap();
        let mut length = 0;
        for shift in [0, 7, 14, 21] {
            let byte = stream.read_u8().await.unwrap();
            length |= usize::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                break;
            }
        }
        let mut body = vec![0; length];
        stream.read_exact(&mut body).await.unwrap();
        if head >> 4 != 3 {
            return (head, String::new(), body);
        }
        let end = 2 + usize::from(u16::from_be_bytes([body[0], body[1]]));
        (head, String::from_utf8(body[2..end].to_vec()).unwrap(), body[end..].to_vec())
    };
    timeout(Duration::from_secs(5), read).await.expect("no packet arrived")
}

fn publish(topic: &str, payload: &[u8]) -> Vec<u8> {
    let body = [&(topic.len() as u16).to_be_bytes()[..], topic.as_bytes(), payload].concat();
    assert!(body.len() < 128);
    [&[0x30, body.len() as u8][..], &body].concat()
}

#[derive(Debug, PartialEq, Clone)]
enum Field {
    Number(u64),
    Bytes(Vec<u8>),
}

fn fields(mut bytes: &[u8]) -> Vec<(u64, Field)> {
    fn varint(bytes: &mut &[u8]) -> u64 {
        let mut out = 0;
        for shift in (0..).step_by(7) {
            let byte = bytes[0];
            *bytes = &bytes[1..];
            out |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return out;
            }
        }
        unreachable!()
    }
    let mut out = Vec::new();
    while !bytes.is_empty() {
        let key = varint(&mut bytes);
        let value = match key & 7 {
            0 => Field::Number(varint(&mut bytes)),
            2 => {
                let length = varint(&mut bytes) as usize;
                let (head, rest) = bytes.split_at(length);
                bytes = rest;
                Field::Bytes(head.to_vec())
            }
            other => panic!("wire type {other}"),
        };
        out.push((key >> 3, value));
    }
    out
}

/// seq 와, 지표마다 (이름, 타입, 값 필드 번호, 값)
type Decoded = (Option<u64>, Vec<(String, Option<u64>, u64, u64)>);

fn decoded(payload: &[u8]) -> Decoded {
    let (mut seq, mut metrics) = (None, Vec::new());
    for field in fields(payload) {
        match field {
            (1, Field::Number(time)) => assert!(time > 1_700_000_000_000),
            (3, Field::Number(number)) => seq = Some(number),
            (2, Field::Bytes(metric)) => {
                let metric = fields(&metric);
                let number = |wanted: u64| {
                    metric.iter().find_map(|(tag, value)| match value {
                        Field::Number(value) if *tag == wanted => Some(*value),
                        _ => None,
                    })
                };
                let Some((1, Field::Bytes(name))) = metric.first().cloned() else {
                    panic!("no name")
                };
                let (tag, value) = (10..=14).find_map(|tag| Some((tag, number(tag)?))).unwrap();
                metrics.push((String::from_utf8(name).unwrap(), number(4), tag, value));
            }
            other => panic!("{other:?}"),
        }
    }
    (seq, metrics)
}

fn metric(name: &str, datatype: u64, tag: u64, value: u64) -> (String, Option<u64>, u64, u64) {
    (name.into(), Some(datatype), tag, value)
}

fn node_birth(bd_seq: u64) -> Decoded {
    (
        Some(0),
        vec![metric("bdSeq", 4, 11, bd_seq), metric("Node Control/Rebirth", 11, 14, 0)],
    )
}

/// 이름과 boolean 값 하나가 든 명령
fn command(name: &str, rest: &[u8]) -> Vec<u8> {
    let metric = [&[0x0a, name.len() as u8], name.as_bytes(), rest].concat();
    [&[0x12, metric.len() as u8][..], &metric].concat()
}

#[tokio::test]
async fn a_node_with_a_device_lives_through_birth_data_commands_and_death() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let options = json!({"transport": "client", "target": listener.local_addr().unwrap().to_string(),
        "group": "G", "node": "N", "device": "D", "intervalMs": 300, "dataTypes": "no"});
    let (_dir, engine) = running(map(), json!({"protocol": "sparkplug", "options": options})).await;
    for bd_seq in 0..2 {
        let (mut stream, _) = timeout(Duration::from_secs(5), listener.accept())
            .await
            .expect("no connection")
            .unwrap();
        let (head, _, body) = packet(&mut stream).await;
        // clean, 유언 QoS 1, 보존 안 함
        let start = b"\x00\x04MQTT\x04\x0e\x00\x1e\x00\x0cfieldmock-d1\x00\x12spBv1.0/G/NDEATH/N";
        assert_eq!((head, &body[..start.len()]), (0x10, &start[..]));
        assert_eq!(decoded(&body[start.len() + 2..]), (None, vec![metric("bdSeq", 4, 11, bd_seq)]));
        stream.write_all(&[0x20, 2, 0, 0]).await.unwrap();
        let (head, _, body) = packet(&mut stream).await;
        assert_eq!(
            (head, &body[2..]),
            (0x82, &b"\x00\x10spBv1.0/G/NCMD/N\x01\x00\x12spBv1.0/G/DCMD/N/D\x01"[..])
        );

        let speed = if bd_seq == 0 { 65534 } else { 5 };
        let points = vec![metric("Motor/Speed", 2, 10, speed), metric("Serial", 6, 10, 7)];
        let (head, topic, payload) = packet(&mut stream).await;
        assert_eq!(
            (head, topic.as_str(), decoded(&payload)),
            (0x30, "spBv1.0/G/NBIRTH/N", node_birth(bd_seq))
        );
        let (_, topic, payload) = packet(&mut stream).await;
        assert_eq!(
            (topic.as_str(), decoded(&payload)),
            ("spBv1.0/G/DBIRTH/N/D", (Some(1), points.clone()))
        );
        let untyped: Vec<_> = points.into_iter().map(|(name, _, tag, value)| (name, None, tag, value)).collect();
        for seq in 2..4 {
            let (_, topic, payload) = packet(&mut stream).await;
            assert_eq!(
                (topic.as_str(), decoded(&payload)),
                ("spBv1.0/G/DDATA/N/D", (Some(seq), untyped.clone()))
            );
        }

        // Motor/Speed = 5 (타입 Int32), 읽기 전용 Serial = 9
        let write = [command("Motor/Speed", &[0x20, 3, 0x50, 5]), command("Serial", &[0x50, 9])].concat();
        stream.write_all(&publish("spBv1.0/G/DCMD/N/D", &write)).await.unwrap();
        let (_, _, payload) = packet(&mut stream).await;
        assert_eq!(decoded(&payload), (Some(4), vec![("Motor/Speed".into(), None, 10, 5)]));
        stream.write_all(&publish("spBv1.0/G/NCMD/N", b"\xff\xff")).await.unwrap();
        stream
            .write_all(&publish("spBv1.0/G/NCMD/N", &command("Node Control/Rebirth", &[0x20, 11, 0x70, 1])))
            .await
            .unwrap();
        let mut next = packet(&mut stream).await;
        if next.1.contains("DDATA") {
            next = packet(&mut stream).await;
        }
        assert_eq!((next.1.as_str(), decoded(&next.2)), ("spBv1.0/G/NBIRTH/N", node_birth(bd_seq)));
        assert_eq!(decoded(&packet(&mut stream).await.2).0, Some(1));
    }
    let log = call(&engine, "get_frames", json!({"limit": 1000})).await.to_string();
    for expected in [
        "write Motor/Speed",
        "refused Serial: the point is read only",
        "not a Sparkplug B payload",
        "rebirth",
    ] {
        assert!(log.contains(expected), "{expected}");
    }
}

#[tokio::test]
async fn the_built_in_broker_serves_a_host_and_the_sequence_wraps() {
    let port = free_tcp_port();
    let options = json!({"group": "G", "node": "N", "intervalMs": 20});
    let (_dir, engine) = running(map(), json!({"protocol": "sparkplug", "port": port, "options": options})).await;
    let mut host = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    host.write_all(b"\x10\x0d\x00\x04MQTT\x04\x02\x00\x3c\x00\x01h").await.unwrap();
    assert_eq!(packet(&mut host).await.0, 0x20);
    host.write_all(b"\x82\x10\x00\x01\x00\x0bspBv1.0/G/#\x01").await.unwrap();
    assert_eq!(packet(&mut host).await, (0x90, String::new(), vec![0, 1, 1]));
    host.write_all(&publish("spBv1.0/G/NCMD/N", &command("Node Control/Rebirth", &[0x70, 1])))
        .await
        .unwrap();
    loop {
        let (_, topic, payload) = packet(&mut host).await;
        if topic == "spBv1.0/G/NBIRTH/N" {
            let (seq, metrics) = decoded(&payload);
            assert_eq!((seq, metrics.len()), (Some(0), 4), "the points belong to the node");
            break;
        }
    }
    for seq in 1..=257u64 {
        let (_, topic, payload) = packet(&mut host).await;
        assert_eq!((topic.as_str(), decoded(&payload).0), ("spBv1.0/G/NDATA/N", Some(seq % 256)));
    }

    for _ in 0..1000 {
        let mut noise = vec![0u8; 30];
        rand::rng().fill(&mut noise[..]);
        host.write_all(&publish("spBv1.0/G/NCMD/N", &noise)).await.unwrap();
    }
    call(&engine, "write_point", json!({"device": "d1", "point": "speed", "value": 33})).await;
    let seen = async {
        loop {
            let (_, topic, payload) = packet(&mut host).await;
            if topic.contains("NDATA") && decoded(&payload).1.contains(&metric("Motor/Speed", 2, 10, 33)) {
                break;
            }
        }
    };
    timeout(Duration::from_secs(5), seen)
        .await
        .expect("the held value was not published");

    // 맵이 바뀌면 다시 태어난다
    let mut changed = map();
    changed["points"].as_array_mut().unwrap().pop();
    let rev = call(&engine, "get_map", json!({"id": "line"})).await["rev"].clone();
    call(&engine, "save_map", json!({"map": changed, "expectedRev": rev})).await;
    loop {
        let (_, topic, payload) = packet(&mut host).await;
        if topic.contains("NBIRTH") && decoded(&payload).1.len() == 3 {
            break;
        }
    }
}

#[tokio::test]
async fn names_are_checked() {
    let (_dir, engine) = workspace(map()).await;
    for (at, good) in [("Line 1/Temp", true), ("bdSeq", false), ("Node Control/Rebirth", false)] {
        let map = json!({"id": "m", "name": "M", "family": "sparkplug", "points": [{"name": "p", "at": at, "type": "uint16"}]});
        let issues = call(&engine, "check_map", json!({"map": map})).await;
        assert_eq!(issues["issues"].as_array().unwrap().is_empty(), good, "{at}");
    }
    let device =
        json!({"id": "d", "name": "D", "map": "line", "protocol": "sparkplug", "port": free_tcp_port(), "options": {"group": "a/b"}});
    call(&engine, "save_device", json!({"create": true, "device": device})).await;
    let error = engine
        .call("start_device", json!({"id": "d"}), fieldmock_engine::Origin::App)
        .await
        .unwrap_err();
    assert!(error.contains("a/b"), "{error}");
}

#[tokio::test]
async fn the_built_in_client_reads_and_writes() {
    let map = json!({"id": "line", "name": "Line", "family": "sparkplug", "points": [
        {"name": "temperature", "at": "Line1/Temperature", "type": "float32", "source": {"kind": "fixed", "value": 21.5}},
        {"name": "offset", "at": "Line1/Offset", "type": "int8", "source": {"kind": "fixed", "value": -5}},
        {"name": "total", "at": "Line1/Total", "type": "uint64", "source": {"kind": "fixed", "value": 18_446_744_073_709_551_615_u64}},
        {"name": "level", "at": "Line1/Level", "type": "uint16", "scale": 0.1, "source": {"kind": "fixed", "value": 12.5}},
        {"name": "running", "at": "Line1/Running", "type": "bool", "source": {"kind": "fixed", "value": true}},
        {"name": "label", "at": "Line1/Label", "type": "string", "length": 12, "source": {"kind": "fixed", "value": "펌프 1"}}
    ]});
    // 주기가 길면 값이 오지 않으므로 다시 태어나게 해서 읽는다
    for options in [
        json!({"intervalMs": 50, "dataTypes": "no"}),
        json!({"intervalMs": 60000, "device": "line1", "group": "plant", "node": "gw"}),
    ] {
        let port = free_tcp_port();
        let device = json!({"protocol": "sparkplug", "port": port, "options": options});
        let (dir, engine) = running(map.clone(), device).await;
        let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
        for (index, want) in ["21.5", "-5", "18446744073709551615", "12.5", "true", "펌프 1"]
            .into_iter()
            .enumerate()
        {
            let read = poll.read(index).await.map(|read| read.value.to_string());
            assert_eq!(read.as_deref(), Ok(want), "{options}");
        }
        for (index, value) in [(0, "-3.25"), (1, "-100"), (2, "7"), (3, "40.5"), (4, "false"), (5, "ab")] {
            let raw = poll.encode(index, value).unwrap();
            poll.write(index, raw).await.unwrap();
            assert_eq!(poll.read(index).await.unwrap().value.to_string(), value, "{options}");
        }
        // 기기가 다른 값을 계속 알리면 쓰지 못한 것이다
        call(&engine, "write_point", json!({"device": "d1", "point": "offset", "value": 1})).await;
        let mut other = map.clone();
        other["points"][1]["access"] = json!("r");
        call(&engine, "save_map", json!({"map": other})).await;
        let raw = poll.encode(1, "9").unwrap();
        assert_eq!(poll.write(1, raw).await.err(), Some(Failure::Timeout));
        call(&engine, "stop_device", json!({"id": "d1"})).await;
        assert!(poll.read(0).await.is_err());
        call(&engine, "start_device", json!({"id": "d1"})).await;
        assert!(poll.read(0).await.is_ok());
    }
}

#[tokio::test]
async fn a_node_with_thousands_of_metrics_can_be_read() {
    let points: Vec<Json> = (0..4000)
        .map(|index| json!({"name": format!("p{index}"), "at": format!("Line/Cabinet/Metric{index}"), "type": "uint16", "source": {"kind": "fixed", "value": index}}))
        .collect();
    let map = json!({"id": "line", "name": "Line", "family": "sparkplug", "points": points});
    let (dir, _engine) = running(map, json!({"protocol": "sparkplug", "port": free_tcp_port()})).await;
    let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
    for index in [0, 3999] {
        assert_eq!(poll.read(index).await.unwrap().value.to_string(), index.to_string());
    }
}
