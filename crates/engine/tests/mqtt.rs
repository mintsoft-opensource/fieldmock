//! 소켓에 MQTT 3.1.1 바이트를 직접 써서 본다. 우리 코덱은 쓰지 않는다.

mod common;

use std::time::Duration;

use common::{call, free_tcp_port, running};
use fieldmock_engine::Engine;
use fieldmock_engine::client::Failure;
use fieldmock_engine::poll::Poll;
use rand::Rng;
use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

const HELLO: &[u8] = b"\x10\x0d\x00\x04MQTT\x04\x02\x00\x3c\x00\x01c";

fn map() -> Json {
    json!({"id": "line", "name": "Line", "family": "mqtt", "points": [
        {"name": "temperature", "at": "plant/temp", "type": "float32", "unit": "C", "source": {"kind": "fixed", "value": 21.5}},
        {"name": "serial", "at": "plant/serial", "type": "uint16", "access": "r", "source": {"kind": "fixed", "value": 7}}
    ]})
}

async fn broker(options: Json) -> (tempfile::TempDir, Engine, u16) {
    let port = free_tcp_port();
    let (dir, engine) = running(map(), json!({"protocol": "mqtt", "port": port, "options": options})).await;
    (dir, engine, port)
}

async fn packet(stream: &mut TcpStream) -> Vec<u8> {
    let read = async {
        let mut bytes = vec![stream.read_u8().await.unwrap()];
        let mut length = 0;
        for shift in [0, 7, 14, 21] {
            let byte = stream.read_u8().await.unwrap();
            bytes.push(byte);
            length |= usize::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                break;
            }
        }
        let start = bytes.len();
        bytes.resize(start + length, 0);
        stream.read_exact(&mut bytes[start..]).await.unwrap();
        bytes
    };
    timeout(Duration::from_secs(5), read).await.expect("no packet arrived")
}

/// 같은 값이 주기마다 다시 오므로 기다리는 패킷이 나올 때까지 넘긴다.
async fn until(stream: &mut TcpStream, expected: &[u8]) {
    for _ in 0..200 {
        if packet(stream).await == expected {
            return;
        }
    }
    panic!("{} never arrived", expected.escape_ascii());
}

async fn connect(port: u16, hello: &[u8]) -> TcpStream {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.write_all(hello).await.unwrap();
    assert_eq!(packet(&mut stream).await, [0x20, 2, 0, 0]);
    stream
}

async fn closed(stream: &mut TcpStream) {
    let mut rest = Vec::new();
    let _ = timeout(Duration::from_secs(5), stream.read_to_end(&mut rest))
        .await
        .expect("still open");
}

async fn summaries(engine: &Engine) -> String {
    call(engine, "get_frames", json!({"limit": 1000})).await.to_string()
}

#[tokio::test]
async fn the_built_in_broker_publishes_points_and_takes_writes() {
    let (_dir, engine, port) = broker(json!({"payload": "plain", "intervalMs": 100})).await;
    let mut stream = connect(port, HELLO).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    stream.write_all(b"\x82\x0f\x00\x01\x00\x0aplant/temp\x01").await.unwrap();
    assert_eq!(packet(&mut stream).await, b"\x90\x03\x00\x01\x01");
    assert_eq!(packet(&mut stream).await, b"\x31\x10\x00\x0aplant/temp21.5", "the retained value");
    assert_eq!(packet(&mut stream).await, b"\x30\x10\x00\x0aplant/temp21.5", "the next period");

    stream.write_all(b"\x32\x14\x00\x0eplant/temp/set\x00\x0930").await.unwrap();
    until(&mut stream, b"\x40\x02\x00\x09").await;
    until(&mut stream, b"\x30\x0e\x00\x0aplant/temp30").await;

    // 브로커가 스스로 보낸 것은 클라이언트로 세지 않는다
    let clients = call(&engine, "get_clients", json!({"id": "d1"})).await["clients"].take();
    let peers: Vec<_> = clients
        .as_array()
        .unwrap()
        .iter()
        .map(|client| client["peer"].as_str().unwrap())
        .collect();
    assert_eq!(peers, [stream.local_addr().unwrap().to_string()]);

    call(&engine, "write_point", json!({"device": "d1", "point": "temperature", "value": -4})).await;
    until(&mut stream, b"\x30\x0e\x00\x0aplant/temp-4").await;

    stream.write_all(b"\x82\x11\x00\x02\x00\x0cplant/serial\x00").await.unwrap();
    until(&mut stream, b"\x31\x0f\x00\x0cplant/serial7").await;
    stream.write_all(b"\x30\x13\x00\x10plant/serial/set8").await.unwrap();
    stream.write_all(b"\x30\x15\x00\x0eplant/temp/setabcde").await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let points = call(&engine, "read_points", json!({"id": "d1"})).await;
    assert_eq!(
        (&points["points"][0]["value"], &points["points"][1]["value"]),
        (&json!(-4.0), &json!(7))
    );
    let log = summaries(&engine).await;
    for expected in [
        "write temperature",
        "the point is read only",
        "the value does not fit the point",
        "SUBSCRIBE plant/temp",
    ] {
        assert!(log.contains(expected), "{expected}");
    }

    stream.write_all(b"\xc0\x00").await.unwrap();
    until(&mut stream, b"\xd0\x00").await;
    call(&engine, "stop_device", json!({"id": "d1"})).await;
    closed(&mut stream).await;
    call(&engine, "start_device", json!({"id": "d1"})).await;
}

#[tokio::test]
async fn json_payloads_carry_the_name_and_unit() {
    let (_dir, _engine, port) = broker(json!({"intervalMs": 100})).await;
    let mut stream = connect(port, HELLO).await;
    stream.write_all(b"\x82\x0f\x00\x01\x00\x0aplant/temp\x00").await.unwrap();
    packet(&mut stream).await;
    let value = |bytes: Vec<u8>| serde_json::from_slice::<Json>(&bytes[14..]).unwrap();
    assert_eq!(
        value(packet(&mut stream).await),
        json!({"name": "temperature", "value": 21.5, "unit": "C"})
    );
    stream.write_all(b"\x30\x1b\x00\x0eplant/temp/set{\"value\":3}").await.unwrap();
    for _ in 0..50 {
        if value(packet(&mut stream).await)["value"] == 3.0 {
            return;
        }
    }
    panic!("the write did not come back");
}

#[tokio::test]
async fn clients_reach_each_other_with_wills_qos_1_and_takeover() {
    let (_dir, _engine, port) = broker(json!({"intervalMs": 3600000})).await;
    let mut watcher = connect(port, HELLO).await;
    watcher.write_all(b"\x82\x09\x00\x01\x00\x03x/#\x01\x00").await.unwrap();
    closed(&mut watcher).await;

    let mut watcher = connect(port, HELLO).await;
    watcher.write_all(b"\x82\x08\x00\x01\x00\x03x/#\x02").await.unwrap();
    assert_eq!(packet(&mut watcher).await, b"\x90\x03\x00\x01\x01", "QoS 2 is granted as 1");
    // 유언: x/w = "bye", QoS 1
    let mut other = connect(port, b"\x10\x17\x00\x04MQTT\x04\x0e\x00\x3c\x00\x01d\x00\x03x/w\x00\x03bye").await;
    other.write_all(b"\x32\x08\x00\x03x/a\x00\x05!").await.unwrap();
    assert_eq!(packet(&mut other).await, b"\x40\x02\x00\x05");
    assert_eq!(packet(&mut watcher).await, b"\x32\x08\x00\x03x/a\x00\x01!");
    watcher.write_all(b"\x40\x02\x00\x01").await.unwrap();
    drop(other);
    assert_eq!(packet(&mut watcher).await, b"\x32\x0a\x00\x03x/w\x00\x02bye");

    let mut same = connect(port, HELLO).await;
    closed(&mut watcher).await;
    same.write_all(b"\xc0\x00").await.unwrap();
    assert_eq!(packet(&mut same).await, b"\xd0\x00");
}

#[tokio::test]
async fn a_subscriber_that_never_reads_does_not_hold_up_the_others() {
    let (_dir, _engine, port) = broker(json!({"intervalMs": 100, "payload": "plain"})).await;
    let mut silent = connect(port, HELLO).await;
    silent.write_all(b"\x82\x06\x00\x01\x00\x01#\x00").await.unwrap();
    let mut noisy = connect(port, b"\x10\x0d\x00\x04MQTT\x04\x02\x00\x3c\x00\x01n").await;
    let mut healthy = connect(port, b"\x10\x0d\x00\x04MQTT\x04\x02\x00\x3c\x00\x01h").await;
    healthy.write_all(b"\x82\x0e\x00\x01\x00\x09big/after\x00").await.unwrap();
    packet(&mut healthy).await;
    // 50000 바이트씩 40 MB. 커널 버퍼와 대기열(4 MiB)을 모두 넘긴다
    let mut big = b"\x30\xd5\x86\x03\x00\x03big".to_vec();
    big.resize(4 + 50_005, b'x');
    big[1..4].copy_from_slice(&[0xd5, 0x86, 0x03]);
    let send = async {
        for _ in 0..800 {
            noisy.write_all(&big).await.unwrap();
        }
        noisy.write_all(b"\x30\x0d\x00\x09big/afterok").await.unwrap();
    };
    timeout(Duration::from_secs(20), send).await.expect("the broker stopped reading");
    assert_eq!(packet(&mut healthy).await, b"\x30\x0d\x00\x09big/afterok");
    let mut late = connect(port, b"\x10\x0d\x00\x04MQTT\x04\x02\x00\x3c\x00\x01l").await;
    late.write_all(b"\x82\x0f\x00\x01\x00\x0aplant/temp\x00").await.unwrap();
    until(&mut late, b"\x30\x10\x00\x0aplant/temp21.5").await;
}

#[tokio::test]
async fn a_user_name_on_the_device_is_asked_of_every_client() {
    let (_dir, engine, port) = broker(json!({"username": "u", "password": "secret", "payload": "plain"})).await;
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.write_all(HELLO).await.unwrap();
    assert_eq!(packet(&mut stream).await, [0x20, 2, 0, 4]);
    closed(&mut stream).await;
    let mut stream = connect(port, b"\x10\x18\x00\x04MQTT\x04\xc2\x00\x3c\x00\x01c\x00\x01u\x00\x06secret").await;
    stream.write_all(b"\x82\x0f\x00\x01\x00\x0aplant/temp\x00").await.unwrap();
    packet(&mut stream).await;
    let value = packet(&mut stream).await;
    assert!(value.ends_with(b"plant/temp21.5"), "the device itself logs in as well");
    assert!(
        !summaries(&engine).await.contains("73 65 63 72 65 74"),
        "the password is not logged"
    );
}

#[tokio::test]
async fn damaged_input_closes_only_its_own_connection() {
    let (_dir, engine, port) = broker(json!({"intervalMs": 100})).await;
    let send = async |bytes: &[u8]| {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let _ = stream.write_all(bytes).await;
        let _ = stream.shutdown().await;
        closed(&mut stream).await;
    };
    for bad in [
        &b""[..],
        b"\x10",
        b"\x10\x00",
        b"\x10\xff\xff\xff\x7f",
        b"\x10\xff\xff\xff\xff\xff",
        b"\xc0\x00",
        b"GET / HTTP/1.1\r\n\r\n",
    ] {
        send(bad).await;
    }
    for bad in [
        &b"\x00\x00"[..],
        b"\xf0\x00",
        b"\x30\x00",
        b"\x82\x02\x00\x01",
        b"\x34\x07\x00\x03x/a\x00\x05",
        b"\x20\x02\x00\x00",
    ] {
        send(&[HELLO, bad].concat()).await;
    }
    for round in 0..1000 {
        let mut noise = vec![0u8; 40];
        rand::rng().fill(&mut noise[..]);
        send(&if round % 2 == 0 { noise } else { [HELLO, &noise].concat() }).await;
    }
    let mut five = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    five.write_all(b"\x10\x0e\x00\x04MQTT\x05\x02\x00\x3c\x00\x00\x01c").await.unwrap();
    assert_eq!(packet(&mut five).await, [0x20, 2, 0, 1], "MQTT 5 is refused");
    let mut stream = connect(port, HELLO).await;
    stream.write_all(b"\xc0\x00").await.unwrap();
    assert_eq!(packet(&mut stream).await, b"\xd0\x00");
    assert!(summaries(&engine).await.contains("malformed"));
}

#[tokio::test]
async fn as_a_client_it_publishes_to_another_broker_and_comes_back() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = listener.local_addr().unwrap().to_string();
    let options = json!({"transport": "client", "target": target, "clientId": "dev", "username": "u", "password": "p",
        "payload": "plain", "intervalMs": 200, "qos": "1"});
    let (_dir, engine) = running(map(), json!({"protocol": "mqtt", "options": options})).await;
    for round in 0..2 {
        let (mut stream, _) = timeout(Duration::from_secs(5), listener.accept())
            .await
            .expect("it did not connect")
            .unwrap();
        assert_eq!(
            packet(&mut stream).await,
            b"\x10\x15\x00\x04MQTT\x04\xc2\x00\x1e\x00\x03dev\x00\x01u\x00\x01p"
        );
        stream.write_all(&[0x20, 2, 0, 0]).await.unwrap();
        assert_eq!(
            packet(&mut stream).await,
            b"\x82\x26\x00\x01\x00\x0eplant/temp/set\x01\x00\x10plant/serial/set\x01"
        );
        stream.write_all(b"\x90\x04\x00\x01\x01\x01").await.unwrap();
        let first = if round == 0 { "21.5" } else { "19.5" };
        let expected = [&b"\x33\x12\x00\x0aplant/temp\x00\x02"[..], first.as_bytes()].concat();
        assert_eq!(packet(&mut stream).await, expected);
        assert_eq!(packet(&mut stream).await, b"\x33\x11\x00\x0cplant/serial\x00\x037");
        // 확인이 없으면 다음 주기를 보내지 않는다
        assert!(timeout(Duration::from_millis(500), stream.read_u8()).await.is_err());
        // 보존된 예전 명령은 무시하고 새 명령만 따른다
        stream.write_all(b"\x31\x12\x00\x0eplant/temp/set99").await.unwrap();
        stream.write_all(b"\x32\x16\x00\x0eplant/temp/set\x00\x0719.5").await.unwrap();
        assert_eq!(packet(&mut stream).await, b"\x40\x02\x00\x07");
        assert_eq!(packet(&mut stream).await, b"\x33\x12\x00\x0aplant/temp\x00\x0419.5");
        stream.write_all(b"\x40\x02\x00\x02\x40\x02\x00\x03\x40\x02\x00\x04").await.unwrap();
        assert_eq!(packet(&mut stream).await, b"\x33\x12\x00\x0aplant/temp\x00\x0519.5");
    }
    drop(listener);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let log = summaries(&engine).await;
    assert!(
        log.contains("ignored a retained write") && log.contains("no connection to"),
        "{log}"
    );
}

#[tokio::test]
async fn topics_are_checked() {
    let (_dir, engine) = common::workspace(map()).await;
    for (at, good) in [("a/b", true), ("a/+", false), ("#", false), ("a/set", false), ("$SYS/x", false)] {
        let map = json!({"id": "m", "name": "M", "family": "mqtt", "points": [{"name": "p", "at": at, "type": "uint16"}]});
        let issues = call(&engine, "check_map", json!({"map": map})).await;
        assert_eq!(issues["issues"].as_array().unwrap().is_empty(), good, "{at}");
    }
}

#[tokio::test]
async fn the_built_in_client_reads_and_writes() {
    for payload in ["json", "plain"] {
        let port = free_tcp_port();
        let map = json!({"id": "line", "name": "Line", "family": "mqtt", "points": [
            {"name": "temperature", "at": "plant/temp", "type": "float32", "source": {"kind": "fixed", "value": 21.5}},
            {"name": "speed", "at": "plant/speed", "type": "int16", "scale": 0.1, "source": {"kind": "fixed", "value": -45.6}},
            {"name": "total", "at": "plant/total", "type": "uint64", "source": {"kind": "fixed", "value": 18_446_744_073_709_551_615_u64}},
            {"name": "running", "at": "plant/running", "type": "bool", "source": {"kind": "fixed", "value": true}},
            {"name": "label", "at": "plant/label", "type": "string", "length": 12, "source": {"kind": "fixed", "value": "펌프 1"}}
        ]});
        let options = json!({"payload": payload, "username": "me", "password": "secret"});
        let (dir, engine) = running(map, json!({"protocol": "mqtt", "port": port, "options": options})).await;
        let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
        let first = [
            ("temperature", "21.5"),
            ("speed", "-45.6"),
            ("total", "18446744073709551615"),
            ("running", "true"),
            ("label", "펌프 1"),
        ];
        let then = [
            ("temperature", "-3.25"),
            ("speed", "12.3"),
            ("total", "7"),
            ("running", "false"),
            ("label", "ab"),
        ];
        for (name, value) in first {
            let index = poll.find(name).unwrap();
            assert_eq!(poll.read(index).await.unwrap().value.to_string(), value, "{name} {payload}");
        }
        for (name, value) in then {
            let index = poll.find(name).unwrap();
            let raw = poll.encode(index, value).unwrap();
            poll.write(index, raw).await.unwrap();
            assert_eq!(poll.read(index).await.unwrap().value.to_string(), value, "{name} {payload}");
        }
        call(&engine, "stop_device", json!({"id": "d1"})).await;
        assert!(poll.read(0).await.is_err());
        call(&engine, "start_device", json!({"id": "d1"})).await;
        assert!(poll.read(0).await.is_ok());
    }
    let (_dir, _engine, port) = broker(json!({"username": "me", "password": "secret"})).await;
    let device = serde_json::from_value(
        json!({"id": "d", "name": "D", "map": "m", "port": port, "protocol": "mqtt", "options": {"username": "me", "password": "no"}}),
    )
    .unwrap();
    let mut client = fieldmock_engine::client::Client::mqtt(([127, 0, 0, 1], port).into(), &device, Duration::from_secs(2));
    assert!(matches!(client.connect().await, Err(Failure::Exception(4 | 5))));
}
