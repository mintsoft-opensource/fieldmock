mod common;

use fieldmock_engine::client::Failure;
use fieldmock_engine::poll::Poll;
use std::time::{Duration, Instant};

use common::{call, free_udp_port, running, workspace};
use fieldmock_engine::Engine;
use rand::Rng;
use serde_json::{Value as Json, json};
use tokio::net::UdpSocket;
use tokio::time::timeout;

fn map() -> Json {
    json!({"id": "line", "name": "Line", "family": "coap", "points": [
        {"name": "temperature", "at": "/s/temp", "type": "float32", "unit": "C", "source": {"kind": "fixed", "value": 21.5}},
        {"name": "serial", "at": "/id", "type": "uint16", "access": "r", "source": {"kind": "fixed", "value": 7}}
    ]})
}

async fn device(map: Json) -> (tempfile::TempDir, Engine, UdpSocket) {
    let port = free_udp_port();
    let (dir, engine) = running(map, json!({"protocol": "coap", "port": port})).await;
    (dir, engine, client(port).await)
}

async fn client(port: u16) -> UdpSocket {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    socket.connect(("127.0.0.1", port)).await.unwrap();
    socket
}

async fn receive(socket: &UdpSocket) -> Vec<u8> {
    let mut buffer = [0; 2048];
    let size = timeout(Duration::from_secs(5), socket.recv(&mut buffer))
        .await
        .expect("no answer")
        .unwrap();
    buffer[..size].to_vec()
}

async fn ask(socket: &UdpSocket, request: &[u8]) -> Vec<u8> {
    socket.send(request).await.unwrap();
    receive(socket).await
}

#[tokio::test]
async fn resources_are_read_and_written() {
    let (_dir, engine, socket) = device(map()).await;
    // 요청: CON, 토큰 AB. 옵션 11(Uri-Path) "s", "temp"
    assert_eq!(
        ask(&socket, b"\x41\x01\x00\x01\xab\xb1s\x04temp").await,
        b"\x61\x45\x00\x01\xab\xc0\xff21.5"
    );
    // Accept 50 (17 - 11 = 6)
    let json = ask(&socket, b"\x40\x01\x00\x02\xb1s\x04temp\x61\x32").await;
    assert_eq!(
        json,
        [
            &b"\x60\x45\x00\x02\xc1\x32\xff"[..],
            br#"{"name":"temperature","unit":"C","value":21.5}"#
        ]
        .concat()
    );
    assert_eq!(ask(&socket, b"\x40\x03\x00\x03\xb1s\x04temp\xff-4.25").await, b"\x60\x44\x00\x03");
    assert_eq!(
        ask(&socket, b"\x40\x01\x00\x04\xb1s\x04temp").await,
        b"\x60\x45\x00\x04\xc0\xff-4.25"
    );
    // Content-Format 50
    assert_eq!(
        ask(&socket, b"\x40\x03\x00\x05\xb1s\x04temp\x11\x32\xff{\"value\":3}").await,
        b"\x60\x44\x00\x05"
    );
    call(&engine, "write_point", json!({"device": "d1", "point": "temperature", "value": 9})).await;
    let non = ask(&socket, b"\x51\x01\x00\x06\x01\xb1s\x04temp").await;
    assert_eq!(
        (non[..2].to_vec(), &non[4..]),
        (vec![0x51, 0x45], &b"\x01\xc0\xff9"[..]),
        "NON gets NON"
    );

    let links = ask(&socket, b"\x40\x01\x00\x07\xbb.well-known\x04core").await;
    let text = r#"</s/temp>;ct="0 50";obs;title="temperature",</id>;ct="0 50";obs;title="serial""#;
    assert_eq!(links, [&b"\x60\x45\x00\x07\xc1\x28\xff"[..], text.as_bytes()].concat());

    for (request, code) in [
        (&b"\x40\x03\x00\x08\xb2id\xff8"[..], 0x85),
        (b"\x40\x01\x00\x08\xb2no", 0x84),
        (b"\x40\x01\x00\x08", 0x84),
        (b"\x40\x03\x00\x08\xb1s\x04temp\xffhot", 0x80),
        (b"\x40\x03\x00\x08\xb1s\x04temp", 0x80),
        (b"\x40\x02\x00\x08\xb1s\x04temp\xff1", 0x85),
        (b"\x40\x04\x00\x08\xb1s\x04temp", 0x85),
        // Accept 60, Content-Format 60, 모르는 중요 옵션 9, Block1(27), If-None-Match, Proxy-Uri
        (b"\x40\x01\x00\x08\xb1s\x04temp\x61\x3c", 0x86),
        (b"\x40\x03\x00\x08\xb1s\x04temp\x11\x3c\xff1", 0x8f),
        (b"\x40\x01\x00\x08\x90\x21s\x04temp", 0x82),
        (b"\x40\x03\x00\x08\xb1s\x04temp\xd1\x03\x08\xff1", 0x82),
        (b"\x40\x03\x00\x08\x50\x61s\x04temp\xff1", 0x8c),
        (b"\x40\x01\x00\x08\xd1\x16x", 0xa5),
    ] {
        let answer = ask(&socket, request).await;
        assert_eq!(answer[..4], [0x60, code, 0, 8], "{}", request.escape_ascii());
    }
    let mut large = b"\x40\x03\x00\x08\xb1s\x04temp\xff".to_vec();
    large.resize(1200, b'1');
    assert_eq!(ask(&socket, &large).await[1], 0x8d);
    let points = call(&engine, "read_points", json!({"id": "d1"})).await;
    assert_eq!(
        (&points["points"][0]["value"], &points["points"][1]["value"]),
        (&json!(9.0), &json!(7))
    );
    let log = call(&engine, "get_frames", json!({})).await.to_string();
    assert!(log.contains("GET /s/temp → 2.05") && log.contains("PUT /id → 4.05"), "{log}");
}

#[tokio::test]
async fn observers_are_told_about_changes_until_they_leave() {
    let (_dir, engine, socket) = device(map()).await;
    // Observe 0 (옵션 6, 길이 0)
    let first = ask(&socket, b"\x41\x01\x00\x01\x05\x60\x51s\x04temp").await;
    assert_eq!(first, b"\x61\x45\x00\x01\x05\x61\x01\x60\xff21.5");
    let write = json!({"device": "d1", "point": "temperature", "value": 30});
    call(&engine, "write_point", write).await;
    let note = receive(&socket).await;
    assert_eq!((note[0], note[1], &note[4..]), (0x41, 0x45, &b"\x05\x61\x02\x60\xff30"[..]));
    // 확인할 때까지는 같은 알림만 다시 온다
    call(&engine, "write_point", json!({"device": "d1", "point": "temperature", "value": 31})).await;
    let sent = Instant::now();
    assert_eq!(receive(&socket).await, note);
    assert!(sent.elapsed() > Duration::from_secs(2));
    socket.send(&[0x60, 0, note[2], note[3]]).await.unwrap();
    let next = receive(&socket).await;
    assert_eq!(&next[4..], b"\x05\x61\x03\x60\xff31");
    // RST 로 그만둔다
    socket.send(&[0x70, 0, next[2], next[3]]).await.unwrap();
    call(&engine, "write_point", json!({"device": "d1", "point": "temperature", "value": 32})).await;
    let quiet = |socket: UdpSocket| async move {
        let mut buffer = [0; 100];
        assert!(timeout(Duration::from_millis(3000), socket.recv(&mut buffer)).await.is_err());
        socket
    };
    let socket = quiet(socket).await;
    // Observe 1 로 그만둔다
    ask(&socket, b"\x41\x01\x00\x02\x05\x60\x51s\x04temp").await;
    let last = ask(&socket, b"\x41\x01\x00\x03\x05\x61\x01\x51s\x04temp").await;
    assert_eq!(last, b"\x61\x45\x00\x03\x05\xc0\xff32");
    call(&engine, "write_point", json!({"device": "d1", "point": "temperature", "value": 33})).await;
    quiet(socket).await;
}

#[tokio::test]
async fn long_answers_come_in_blocks() {
    let points: Vec<Json> = (0..100)
        .map(|index| json!({"name": format!("p{index}"), "at": format!("/p/{index}"), "type": "uint16"}))
        .collect();
    let (_dir, _engine, socket) = device(json!({"id": "big", "name": "Big", "family": "coap", "points": points})).await;
    let first = ask(&socket, b"\x40\x01\x00\x01\xbb.well-known\x04core").await;
    // Content-Format 40, Block2 0/1/1024
    assert_eq!(
        (first.len(), &first[..10]),
        (9 + 1024, &b"\x60\x45\x00\x01\xc1\x28\xb1\x0e\xff<"[..])
    );
    let mut all = Vec::new();
    // 256바이트씩(지수 4). 23 - 11 = 12
    for number in 0u8.. {
        let request = [
            &b"\x40\x01\x00\x02\xbb.well-known\x04core"[..],
            &[0xc2, number >> 4, number << 4 | 4],
        ]
        .concat();
        let part = ask(&socket, &request).await;
        let marker = part.iter().position(|byte| *byte == 0xff).unwrap();
        all.extend_from_slice(&part[marker + 1..]);
        if part[marker - 1] & 8 == 0 {
            break;
        }
    }
    let text = String::from_utf8(all).unwrap();
    assert_eq!((text.matches("</p/").count(), text.ends_with("title=\"p99\"")), (100, true));
    let beyond = ask(&socket, b"\x40\x01\x00\x03\xbb.well-known\x04core\xc2\x7f\xf4").await;
    assert_eq!(beyond[1], 0x80);
    let reserved = ask(&socket, b"\x40\x01\x00\x03\xbb.well-known\x04core\xc1\x07").await;
    assert_eq!(reserved[1], 0x80);
}

#[tokio::test]
async fn damaged_messages_get_a_reset_or_silence() {
    let (_dir, engine, socket) = device(map()).await;
    assert_eq!(ask(&socket, b"\x40\x00\x12\x34").await, b"\x70\x00\x12\x34", "ping");
    assert_eq!(ask(&socket, b"\x40\x01\x12\x35\xff").await, b"\x70\x00\x12\x35");
    assert_eq!(
        ask(&socket, b"\x40\x45\x12\x36\xff1").await,
        b"\x70\x00\x12\x36",
        "a response nobody asked for"
    );
    for silent in [
        &b""[..],
        b"\x40",
        b"\x00\x01\x00\x01",
        b"\x50\x01\x00\x01\xff",
        b"\x60\x00\x00\x01",
        b"\x70\x00\x00\x01",
    ] {
        socket.send(silent).await.unwrap();
    }
    assert_eq!(
        ask(&socket, b"\x40\x00\x00\x02").await,
        b"\x70\x00\x00\x02",
        "nothing was sent before this"
    );
    let noise = client(socket.peer_addr().unwrap().port()).await;
    for _ in 0..1000 {
        let mut bytes = vec![0u8; 40];
        rand::rng().fill(&mut bytes[..]);
        bytes[0] = bytes[0] & 0x3f | 0x40;
        noise.send(&bytes).await.unwrap();
    }
    assert!(
        ask(&socket, b"\x40\x01\x00\x03\xb1s\x04temp")
            .await
            .starts_with(b"\x60\x45\x00\x03")
    );
    assert!(
        call(&engine, "get_frames", json!({"limit": 1000}))
            .await
            .to_string()
            .contains("malformed")
    );
}

#[tokio::test]
async fn paths_are_checked() {
    let (_dir, engine) = workspace(map()).await;
    let long = format!("/{}", "a".repeat(256));
    for (at, good) in [("/a/b", true), ("a", false), ("/.well-known/core", false), (&long, false)] {
        let map = json!({"id": "m", "name": "M", "family": "coap", "points": [{"name": "p", "at": at, "type": "uint16"}]});
        let issues = call(&engine, "check_map", json!({"map": map})).await;
        assert_eq!(issues["issues"].as_array().unwrap().is_empty(), good, "{at}");
    }
}

#[tokio::test]
async fn the_built_in_client_reads_and_writes() {
    let fixed = |value: Json| json!({"kind": "fixed", "value": value});
    for payload in ["plain", "json"] {
        let port = free_udp_port();
        let long = "가".repeat(80);
        let map = json!({"id": "line", "name": "Line", "family": "coap", "points": [
            {"name": "temperature", "at": "/line/온도", "type": "float32", "source": fixed(json!(21.5))},
            {"name": "speed", "at": "/speed", "type": "int16", "scale": 0.1, "source": fixed(json!(-45.6))},
            {"name": "total", "at": "/total", "type": "uint64", "source": fixed(json!(u64::MAX))},
            {"name": "running", "at": "/running", "type": "bool", "source": fixed(json!(true))},
            {"name": "label", "at": "/label", "type": "string", "length": 240, "source": fixed(json!(long))},
            {"name": "sealed", "at": "/sealed", "type": "uint16", "access": "r"}
        ]});
        let (dir, engine) = running(map, json!({"protocol": "coap", "port": port, "options": {"payload": payload}})).await;
        let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
        for (name, value) in [
            ("temperature", "21.5"),
            ("speed", "-45.6"),
            ("total", "18446744073709551615"),
            ("running", "true"),
            ("label", long.as_str()),
        ] {
            let index = poll.find(name).unwrap();
            assert_eq!(poll.read(index).await.unwrap().value.to_string(), value, "{name}");
        }
        for (name, value) in [
            ("temperature", "-3.25"),
            ("speed", "12.3"),
            ("total", "7"),
            ("running", "false"),
            ("label", "ab"),
        ] {
            let index = poll.find(name).unwrap();
            let raw = poll.encode(index, value).unwrap();
            poll.write(index, raw).await.unwrap();
            assert_eq!(poll.read(index).await.unwrap().value.to_string(), value, "{name}");
        }
        let sealed = poll.find("sealed").unwrap();
        assert_eq!(poll.write(sealed, vec![1]).await.err(), Some(Failure::Status("4.05".into())));
        call(&engine, "stop_device", json!({"id": "d1"})).await;
        assert!(poll.read(0).await.is_err());
        call(&engine, "start_device", json!({"id": "d1"})).await;
        assert!(poll.read(0).await.is_ok());
    }
}
