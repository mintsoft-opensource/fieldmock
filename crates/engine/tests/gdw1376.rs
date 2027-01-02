//! Q/GDW 1376.1 단말을 소켓으로 확인한다.

mod common;

use std::time::Duration;

use common::{bytes, call, free_tcp_port, running};
use fieldmock_engine::poll::Poll;
use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

fn map() -> Json {
    json!({"id": "terminal", "name": "Terminal", "family": "gdw1376", "points": [
        {"name": "power", "at": "0C.F25.P1.0", "type": "float32"},
        {"name": "voltage", "at": "0C.F25.P1.12", "type": "uint16", "scale": 0.1, "access": "r"},
        {"name": "energy", "at": "0C.F129.P2.0", "type": "uint32", "scale": 0.01}
    ]})
}

/// 4.3 의 표대로 손으로 만든 프레임. `body` 는 C 부터 CS 앞까지다.
fn frame(body: &str) -> Vec<u8> {
    let body = bytes(body);
    let length = body.len() * 4 + 2;
    let (low, high) = (length as u8, (length >> 8) as u8);
    let mut out = vec![0x68, low, high, low, high, 0x68];
    out.extend(&body);
    out.push(body.iter().fold(0, |sum, byte| sum.wrapping_add(*byte)));
    out.push(0x16);
    out
}

async fn read_frame(stream: &mut TcpStream) -> Vec<u8> {
    let mut head = [0u8; 6];
    let read = async {
        stream.read_exact(&mut head).await.unwrap();
        let mut rest = vec![0; usize::from(u16::from_le_bytes([head[1], head[2]]) >> 2) + 2];
        stream.read_exact(&mut rest).await.unwrap();
        [&head[..], &rest].concat()
    };
    timeout(Duration::from_secs(5), read).await.expect("no answer")
}

async fn ask(stream: &mut TcpStream, body: &str) -> Vec<u8> {
    stream.write_all(&frame(body)).await.unwrap();
    read_frame(stream).await
}

fn device(port: u16) -> Json {
    json!({"protocol": "gdw1376", "port": port, "options": {"transport": "tcp", "area": "4403", "terminal": 4}})
}

#[tokio::test]
async fn values_reach_the_master_in_the_standard_formats() {
    let port = free_tcp_port();
    let (_dir, engine) = running(map(), device(port)).await;
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    call(&engine, "write_point", json!({"device": "d1", "point": "power", "value": -12.5})).await;
    call(&engine, "write_point", json!({"device": "d1", "point": "voltage", "value": 230.1})).await;
    call(&engine, "write_point", json!({"device": "d1", "point": "energy", "value": 2412.95})).await;

    let reply = ask(&mut stream, "4B 03 44 04 00 02 0C 61 01 01 01 03").await;
    assert_eq!(reply[6..18], bytes("88 03 44 04 00 02 0C 61 01 01 01 03"));
    assert_eq!(reply.len(), 18 + 67 + 2);
    // A.9 의 -12.5 kW 와 A.7 의 230.1 V. 항목이 없는 값은 EE 다
    assert_eq!(reply[23..29], bytes("00 50 92 EE EE EE"));
    assert_eq!(reply[55..59], bytes("01 23 EE EE"));

    let reply = ask(&mut stream, "4B 03 44 04 00 02 0C 62 02 01 01 10").await;
    assert_eq!(reply[23..29], bytes("04 00 95 12 24 00"));

    // 항목이 없는 측정점과 파라미터 설정은 부인한다
    let denied = |seq: &str, control: &str| frame(&format!("{control} 03 44 04 00 02 00 {seq} 00 00 02 00"));
    assert_eq!(ask(&mut stream, "4B 03 44 04 00 02 0C 63 04 01 01 10").await, denied("63", "89"));
    assert_eq!(ask(&mut stream, "4A 03 44 04 00 02 04 64 00 00 01 00 05").await, denied("64", "88"));

    let text = call(&engine, "get_frames", json!({})).await.to_string();
    assert!(text.contains("AFN 0C F25.P1") && text.contains("AFN 0C F129.P2"), "{text}");
}

#[tokio::test]
async fn broken_input_is_dropped_and_the_next_request_is_answered() {
    let port = free_tcp_port();
    let (_dir, _engine) = running(map(), device(port)).await;
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut state = 0x2468_ace1u32;
    let noise: Vec<u8> = (0..1000)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        })
        .collect();
    let good = "4B 03 44 04 00 02 0C 61 01 01 01 03";
    let mut wrong_sum = frame(good);
    wrong_sum[18] ^= 1;
    let stranger = frame("4B 03 44 05 00 02 0C 61 01 01 01 03");
    let group = frame("4B 03 44 04 00 03 0C 61 01 01 01 03");
    let no_time = frame("4B 03 44 04 00 02 0C E1 01 01");
    let zero = bytes("68 02 00 02 00 68 00 16");
    let huge = bytes("68 FE FF FE FF 68");
    for part in [&noise, &wrong_sum, &stranger, &group, &no_time, &zero, &huge] {
        stream.write_all(part).await.unwrap();
    }
    let reply = ask(&mut stream, good).await;
    assert_eq!(reply[6..18], bytes("88 03 44 04 00 02 0C 61 01 01 01 03"));
}

#[tokio::test]
async fn in_client_mode_the_terminal_logs_in_sends_heartbeats_and_answers() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = listener.local_addr().unwrap().to_string();
    let options = json!({"target": target, "area": "4403", "terminal": 4, "heartbeatSec": 5});
    let (_dir, _engine) = running(map(), json!({"protocol": "gdw1376", "options": options})).await;
    let (mut stream, _) = timeout(Duration::from_secs(5), listener.accept()).await.unwrap().unwrap();

    // 공개된 376.1 해설의 로그인, 확인, 심박 프레임 그대로다
    let login = bytes("68 32 00 32 00 68 C9 03 44 04 00 00 02 71 00 00 01 00 88 16");
    assert_eq!(read_frame(&mut stream).await, login);
    let confirm = bytes("68 32 00 32 00 68 0B 03 44 04 00 00 00 61 00 00 01 00 B8 16");
    stream.write_all(&confirm).await.unwrap();
    let reply = ask(&mut stream, "4B 03 44 04 00 02 0C 61 01 01 01 03").await;
    assert_eq!(reply[6..18], bytes("88 03 44 04 00 02 0C 61 01 01 01 03"));

    let heartbeat = bytes("68 32 00 32 00 68 C9 03 44 04 00 00 02 72 00 00 04 00 8C 16");
    let mut got = vec![0; heartbeat.len()];
    timeout(Duration::from_secs(8), stream.read_exact(&mut got)).await.unwrap().unwrap();
    assert_eq!(got, heartbeat);
}

#[tokio::test]
async fn bad_settings_are_refused() {
    let (_dir, engine) = common::workspace(map()).await;
    for options in [
        json!({"area": "11"}),
        json!({"area": "11a0"}),
        json!({"terminal": 0}),
        json!({"terminal": 70000}),
    ] {
        let device = json!({"id": "d", "name": "D", "map": "terminal", "protocol": "gdw1376", "options": options});
        let saved = engine
            .call(
                "save_device",
                json!({"create": true, "device": device}),
                fieldmock_engine::Origin::App,
            )
            .await;
        assert!(saved.is_err(), "{options}");
    }
}

#[tokio::test]
async fn the_built_in_client_waits_for_the_terminal_and_reads() {
    let target = format!("127.0.0.1:{}", free_tcp_port());
    let mut serving = device(free_tcp_port());
    serving["options"]["tariffs"] = json!(1);
    let dialing = json!({"protocol": "gdw1376", "options": {"target": target, "area": "4403", "terminal": 4, "heartbeatSec": 5}});
    for device in [serving, dialing] {
        let (dir, engine) = running(map(), device.clone()).await;
        for (point, value) in [("power", -12.5), ("voltage", 230.1), ("energy", 2412.95)] {
            call(&engine, "write_point", json!({"device": "d1", "point": point, "value": value})).await;
        }
        let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
        for (index, want) in ["-12.5", "230.1", "2412.95"].into_iter().enumerate() {
            let read = poll.read(index).await.map(|read| read.value.to_string());
            assert_eq!(read.as_deref(), Ok(want), "{device}");
            assert!(!poll.unlockable(&poll.points()[index]));
        }
        let clients = call(&engine, "get_clients", json!({"id": "d1"})).await;
        assert_eq!(clients["clients"][0]["requests"].as_u64(), Some(3), "{clients}");
        call(&engine, "stop_device", json!({"id": "d1"})).await;
        assert!(poll.read(0).await.is_err());
        call(&engine, "start_device", json!({"id": "d1"})).await;
        assert!(poll.read(0).await.is_ok(), "{device}");
    }
}

/// 맵마다 접속할 곳의 기본값이 같아 단말 둘이 한 포트로 온다
#[tokio::test]
async fn two_terminals_that_dial_the_same_address_are_told_apart() {
    let target = format!("127.0.0.1:{}", free_tcp_port());
    let options = |terminal: u16| json!({"target": target, "area": "4403", "terminal": terminal});
    let (dir, engine) = running(map(), json!({"protocol": "gdw1376", "options": options(4)})).await;
    let mut other = map();
    other["id"] = json!("other");
    call(&engine, "save_map", json!({"create": true, "map": other})).await;
    let second = json!({"id": "d2", "name": "D2", "map": "other", "protocol": "gdw1376", "options": options(5)});
    call(&engine, "save_device", json!({"create": true, "device": second})).await;
    call(&engine, "start_device", json!({"id": "d2"})).await;
    for (device, value) in [("d1", 1.5), ("d2", 2.5)] {
        call(&engine, "write_point", json!({"device": device, "point": "power", "value": value})).await;
    }
    let mut one = Poll::open(dir.path(), "d1", None).unwrap();
    let mut two = Poll::open(dir.path(), "d2", None).unwrap();
    let (first, second) = tokio::join!(one.read(0), two.read(0));
    assert_eq!(first.map(|read| read.value.to_string()), Ok("1.5".into()));
    assert_eq!(second.map(|read| read.value.to_string()), Ok("2.5".into()));
}
