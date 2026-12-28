//! Modbus RTU·ASCII 를 TCP 로 띄워 소켓으로 바이트를 주고받는다.

mod common;

use std::time::Duration;

use common::{bytes, call, free_tcp_port, running};
use fieldmock_engine::Engine;
use serde_json::{Value as Json, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

async fn start(protocol: &str) -> (TempDir, Engine, u16) {
    let map = json!({"id": "plant", "name": "Plant", "points": [
        {"name": "speed", "area": "holding", "address": 0, "type": "uint16"},
        {"name": "limit", "area": "holding", "address": 1, "type": "uint16"},
        {"name": "serial", "area": "holding", "address": 2, "type": "uint16", "access": "r"},
        {"name": "level", "area": "input", "address": 0, "type": "uint16"},
        {"name": "pump", "area": "coil", "address": 0, "type": "bool"}
    ]});
    let port = free_tcp_port();
    let (dir, engine) = running(map, json!({"protocol": protocol, "port": port, "unitId": 1})).await;
    call(&engine, "write_point", json!({"device": "d1", "point": "speed", "value": 0x1234})).await;
    (dir, engine, port)
}

async fn connect(port: u16) -> TcpStream {
    TcpStream::connect(("127.0.0.1", port)).await.unwrap()
}

async fn expect(stream: &mut TcpStream, want: &[u8]) {
    let mut got = vec![0; want.len()];
    timeout(Duration::from_secs(3), stream.read_exact(&mut got))
        .await
        .expect("no reply")
        .unwrap();
    assert_eq!(got, want);
}

async fn silent(stream: &mut TcpStream) {
    let mut one = [0];
    assert!(
        timeout(Duration::from_millis(250), stream.read(&mut one)).await.is_err(),
        "unexpected reply"
    );
}

async fn frames(engine: &Engine) -> Vec<Json> {
    call(engine, "get_frames", json!({"limit": 1000})).await["frames"]
        .as_array()
        .unwrap()
        .clone()
}

// CRC 는 엔진과 따로 비트 단위 CRC-16/MODBUS 로 계산해 적었다
const READ: &str = "01 03 00 00 00 01 84 0A";
const READ_REPLY: &str = "01 03 02 12 34 B5 33";

#[tokio::test]
async fn rtu_reads_writes_and_refuses() {
    let (_dir, engine, port) = start("modbus-rtu").await;
    let mut client = connect(port).await;
    for (request, reply) in [
        (READ, READ_REPLY),
        ("01 06 00 01 00 05 18 09", "01 06 00 01 00 05 18 09"),
        ("01 03 00 01 00 01 D5 CA", "01 03 02 00 05 78 47"),
        // 읽기 전용, 없는 주소, 모르는 기능 코드(7)
        ("01 06 00 02 00 05 E8 09", "01 86 02 C3 A1"),
        ("01 03 00 63 00 01 74 14", "01 83 02 C0 F1"),
        ("01 07 41 E2", "01 87 01 82 30"),
    ] {
        client.write_all(&bytes(request)).await.unwrap();
        expect(&mut client, &bytes(reply)).await;
    }
    let log = frames(&engine).await;
    assert_eq!(log.len(), 6);
    assert!(log.iter().any(|frame| frame["exception"] == 2 && frame["device"] == "d1"));
}

#[tokio::test]
async fn rtu_survives_joined_and_split_segments() {
    let (_dir, _engine, port) = start("modbus-rtu").await;
    let mut client = connect(port).await;
    let (request, reply) = (bytes(READ), bytes(READ_REPLY));
    client.write_all(&request.repeat(3)).await.unwrap();
    expect(&mut client, &reply.repeat(3)).await;
    // 한 요청 반과 나머지 반
    client.write_all(&[&request[..], &request[..3]].concat()).await.unwrap();
    expect(&mut client, &reply).await;
    silent(&mut client).await;
    client.write_all(&request[3..]).await.unwrap();
    expect(&mut client, &reply).await;
    for byte in &request {
        client.write_all(&[*byte]).await.unwrap();
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    expect(&mut client, &reply).await;
}

#[tokio::test]
async fn rtu_finds_the_next_request_after_noise() {
    let (_dir, engine, port) = start("modbus-rtu").await;
    let mut client = connect(port).await;
    let (request, reply) = (bytes(READ), bytes(READ_REPLY));
    // 틀린 CRC, 긴 쓰기의 머리처럼 보이는 잡음, 한 바이트 잡음
    for noise in [
        "01 03 00 00 00 01 84 0B",
        "01 10 00 00 00 40 80",
        "FF",
        "00 00",
        "01 10 00 00 00 80 FF",
    ] {
        client.write_all(&[bytes(noise), request.clone()].concat()).await.unwrap();
        expect(&mut client, &reply).await;
    }
    assert!(frames(&engine).await.iter().any(|frame| frame["problem"] == "malformed"));
    let mut seed = 7u32;
    let garbage: Vec<u8> = std::iter::repeat_with(|| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        (seed >> 16) as u8
    })
    .take(1000)
    .collect();
    client.write_all(&garbage).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    client.write_all(&request).await.unwrap();
    expect(&mut client, &reply).await;
}

#[tokio::test]
async fn rtu_broadcasts_and_other_units_stay_silent() {
    let (_dir, engine, port) = start("modbus-rtu").await;
    let mut client = connect(port).await;
    client.write_all(&bytes("00 06 00 01 00 09 19 DD")).await.unwrap();
    client.write_all(&bytes("05 03 00 00 00 01 85 8E")).await.unwrap();
    silent(&mut client).await;
    client.write_all(&bytes("01 03 00 01 00 01 D5 CA")).await.unwrap();
    expect(&mut client, &bytes("01 03 02 00 09 78 42")).await;
    assert!(frames(&engine).await.iter().any(|frame| frame["problem"] == "unknownUnit"));
}

#[tokio::test]
async fn ascii_reads_writes_and_ignores_broken_lines() {
    let (_dir, engine, port) = start("modbus-ascii").await;
    let mut client = connect(port).await;
    for (request, reply) in [
        (":010300000001FB\r\n", ":0103021234B4\r\n"),
        (":010600010005F3\r\n", ":010600010005F3\r\n"),
        (":010300010001FA\r\n", ":0103020005F5\r\n"),
        (":010600020005F2\r\n", ":01860277\r\n"),
        // 깨진 줄(LRC, 글자, 끊긴 줄) 뒤의 요청에만 답한다
        (":010300000001FA\r\n:01zz\r\n:0103:010300000001FB\r\n", ":0103021234B4\r\n"),
    ] {
        client.write_all(request.as_bytes()).await.unwrap();
        expect(&mut client, reply.as_bytes()).await;
    }
    client.write_all(b":01030000").await.unwrap();
    silent(&mut client).await;
    client.write_all(b"0001FB\r\n:010300000001FB\r\n").await.unwrap();
    expect(&mut client, b":0103021234B4\r\n:0103021234B4\r\n").await;
    client.write_all(b":050300000001F7\r\n:000300000001FC\r\n").await.unwrap();
    client.write_all(&[0xa5; 1000]).await.unwrap();
    silent(&mut client).await;
    client.write_all(b":010300000001FB\r\n").await.unwrap();
    expect(&mut client, b":0103021234B4\r\n").await;
    let log = frames(&engine).await;
    assert!(log.iter().any(|frame| frame["problem"] == "malformed"));
    assert!(log.iter().any(|frame| frame["problem"] == "unknownUnit"));
}
