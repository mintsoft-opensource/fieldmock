//! IEC 60870-5-104 을 소켓으로 확인한다. 프레임은 규격의 필드 배치를 보고 손으로 적었다.

use std::time::Duration;

use common::{bytes, call, free_tcp_port, running};
use fieldmock_engine::Engine;
use serde_json::{Value as Json, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

mod common;

const STARTDT: &str = "68 04 07 00 00 00";

fn map() -> Json {
    json!({"id": "rtu", "name": "RTU", "family": "iec104", "points": [
        {"name": "running", "at": "M_SP_NA_1:100", "type": "bool", "source": {"kind": "fixed", "value": true}},
        {"name": "flow", "at": "M_ME_NC_1:1001", "type": "float32", "source": {"kind": "fixed", "value": 12.5}},
        {"name": "start", "at": "C_SC_NA_1:100", "type": "bool"},
        {"name": "locked", "at": "C_SC_NA_1:101", "type": "bool", "access": "r"}
    ]})
}

async fn device(options: Json) -> (TempDir, Engine, u16) {
    let port = free_tcp_port();
    let (dir, engine) = running(map(), json!({"protocol": "iec104", "port": port, "options": options})).await;
    (dir, engine, port)
}

async fn open(port: u16) -> TcpStream {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    send(&mut stream, STARTDT).await;
    expect(&mut stream, "68 04 0B 00 00 00").await;
    stream
}

async fn send(stream: &mut TcpStream, frame: &str) {
    stream.write_all(&bytes(frame)).await.unwrap();
}

async fn expect(stream: &mut TcpStream, frame: &str) {
    let expected = bytes(frame);
    let mut actual = vec![0; expected.len()];
    tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut actual))
        .await
        .unwrap_or_else(|_| panic!("no answer; expected {frame}"))
        .unwrap();
    assert_eq!(actual, expected, "{actual:02X?}");
}

async fn closed(stream: &mut TcpStream) {
    let mut rest = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut rest))
        .await
        .expect("the connection stays open");
    assert!(rest.is_empty(), "{rest:02X?}");
}

#[tokio::test]
async fn interrogation_command_and_spontaneous_change() {
    let (_dir, engine, port) = device(json!({})).await;
    let mut stream = open(port).await;

    send(&mut stream, "68 0E 00 00 00 00 64 01 06 00 01 00 00 00 00 14").await;
    expect(&mut stream, "68 0E 00 00 02 00 64 01 07 00 01 00 00 00 00 14").await;
    expect(&mut stream, "68 0E 02 00 02 00 01 01 14 00 01 00 64 00 00 01").await;
    expect(&mut stream, "68 12 04 00 02 00 0D 01 14 00 01 00 E9 03 00 00 00 48 41 00").await;
    expect(&mut stream, "68 0E 06 00 02 00 64 01 0A 00 01 00 00 00 00 14").await;

    // 명령은 확인, 귀환 정보, 종료 순으로 온다
    send(&mut stream, "68 0E 02 00 08 00 2D 01 06 00 01 00 64 00 00 00").await;
    expect(&mut stream, "68 0E 08 00 04 00 2D 01 07 00 01 00 64 00 00 00").await;
    expect(&mut stream, "68 0E 0A 00 04 00 01 01 0B 00 01 00 64 00 00 00").await;
    expect(&mut stream, "68 0E 0C 00 04 00 2D 01 0A 00 01 00 64 00 00 00").await;
    send(&mut stream, "68 0D 04 00 0E 00 66 01 05 00 01 00 64 00 00").await;
    expect(&mut stream, "68 0E 0E 00 06 00 01 01 05 00 01 00 64 00 00 00").await;

    call(&engine, "write_point", json!({"device": "d1", "point": "flow", "value": 1.0})).await;
    expect(&mut stream, "68 12 10 00 06 00 0D 01 03 00 01 00 E9 03 00 00 00 80 3F 00").await;

    // 읽기 전용, 없는 주소, 모르는 형식
    send(&mut stream, "68 0E 06 00 12 00 2D 01 06 00 01 00 65 00 00 01").await;
    expect(&mut stream, "68 0E 12 00 08 00 2D 01 47 00 01 00 65 00 00 01").await;
    send(&mut stream, "68 0E 08 00 14 00 2D 01 06 00 01 00 66 00 00 01").await;
    expect(&mut stream, "68 0E 14 00 0A 00 2D 01 6F 00 01 00 66 00 00 01").await;
    send(&mut stream, "68 0E 0A 00 16 00 7A 01 06 00 01 00 66 00 00 01").await;
    expect(&mut stream, "68 0E 16 00 0C 00 7A 01 6C 00 01 00 66 00 00 01").await;

    let frames = call(&engine, "get_frames", json!({"after": 0, "device": "d1"})).await;
    let frames = frames["frames"].as_array().unwrap().clone();
    assert_eq!(frames[0]["request"], STARTDT);
    assert_eq!(frames[0]["response"], "68 04 0B 00 00 00");
    let refused = frames.iter().find(|frame| frame["exception"] == 47).unwrap();
    assert_eq!(refused["summary"], "I N(S)=4 N(R)=10 C_SC_NA_1 COT 6 CA 1 IOA 102 ×1");
}

#[tokio::test]
async fn k_holds_frames_back_and_w_acknowledges() {
    let (_dir, _engine, port) = device(json!({"k": 2, "w": 2, "commonAddress": 300})).await;
    let mut stream = open(port).await;
    send(&mut stream, "68 0E 00 00 00 00 64 01 06 00 2C 01 00 00 00 14").await;
    expect(&mut stream, "68 0E 00 00 02 00 64 01 07 00 2C 01 00 00 00 14").await;
    expect(&mut stream, "68 0E 02 00 02 00 01 01 14 00 2C 01 64 00 00 01").await;
    // 창이 막힌 동안에는 시험 프레임의 응답만 온다
    tokio::time::sleep(Duration::from_millis(500)).await;
    send(&mut stream, "68 04 43 00 00 00").await;
    expect(&mut stream, "68 04 83 00 00 00").await;
    send(&mut stream, "68 04 01 00 02 00").await;
    expect(&mut stream, "68 12 04 00 02 00 0D 01 14 00 2C 01 E9 03 00 00 00 48 41 00").await;
    send(&mut stream, "68 04 01 00 04 00").await;
    expect(&mut stream, "68 0E 06 00 02 00 64 01 0A 00 2C 01 00 00 00 14").await;
    // 두 번째로 받은 프레임에서 w = 2 가 찬다
    send(&mut stream, "68 0D 02 00 08 00 66 01 05 00 2C 01 64 00 00").await;
    expect(&mut stream, "68 0E 08 00 04 00 01 01 05 00 2C 01 64 00 00 01").await;
}

#[tokio::test]
async fn timers_acknowledge_test_and_close() {
    let (_dir, _engine, port) = device(json!({"t1": 3, "t2": 1, "t3": 2})).await;
    let mut stream = open(port).await;
    // 응답이 없는 깨진 ASDU 도 순번은 센다. t2 뒤에 S 프레임으로 확인된다
    send(&mut stream, "68 05 00 00 00 00 64").await;
    expect(&mut stream, "68 04 01 00 02 00").await;
    expect(&mut stream, "68 04 43 00 00 00").await;
    let asked = std::time::Instant::now();
    closed(&mut stream).await;
    assert!(asked.elapsed() > Duration::from_millis(2500), "{:?}", asked.elapsed());
}

#[tokio::test]
async fn stopped_transfer_sends_nothing_and_broken_input_closes_only_its_connection() {
    let (_dir, engine, port) = device(json!({})).await;
    let mut stream = open(port).await;
    send(&mut stream, "68 04 13 00 00 00").await;
    expect(&mut stream, "68 04 23 00 00 00").await;
    call(&engine, "write_point", json!({"device": "d1", "point": "flow", "value": 2.0})).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    send(&mut stream, "68 04 43 00 00 00").await;
    expect(&mut stream, "68 04 83 00 00 00").await;
    send(&mut stream, "68 0E 00 00 00 00 64 01 06 00 01 00 00 00 00 14").await;
    closed(&mut stream).await;

    for bad in [
        "00",
        "68 00",
        "68 03 07 00 00",
        "68 FE 00 00",
        "68 05 07 00 00 00 00",
        "68 04 FF 00 00 00",
        "68 04 01 00 02 00",
        "68 04 00 00 00 00",
    ] {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        send(&mut stream, bad).await;
        closed(&mut stream).await;
    }
    let mut stream = open(port).await;
    send(&mut stream, "68 05 02 00 00 00 64").await;
    closed(&mut stream).await;

    let mut seed = 1u32;
    for _ in 0..1000 {
        let noise: Vec<u8> = (0..32)
            .map(|index| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                match index {
                    0 => 0x68,
                    1 => 30,
                    _ => (seed >> 16) as u8,
                }
            })
            .collect();
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let _ = stream.write_all(&noise).await;
    }
    // 앞의 접속들이 자리를 비울 때까지 잠깐 기다린다
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut stream = open(port).await;
    send(&mut stream, "68 0D 00 00 00 00 66 01 05 00 01 00 E9 03 00").await;
    expect(&mut stream, "68 12 00 00 02 00 0D 01 05 00 01 00 E9 03 00 00 00 00 40 00").await;
    let frames = call(&engine, "get_frames", json!({"after": 0, "limit": 1000})).await;
    assert!(
        frames["frames"]
            .as_array()
            .unwrap()
            .iter()
            .any(|frame| frame["problem"] == "malformed")
    );
}

#[tokio::test]
async fn wrong_settings_are_refused_at_start() {
    let (_dir, engine) = common::workspace(map()).await;
    let options = json!({"t1": 5, "t2": 5});
    let config = json!({"id": "d1", "name": "D1", "map": "rtu", "protocol": "iec104", "port": free_tcp_port(), "options": options});
    call(&engine, "save_device", json!({"create": true, "device": config})).await;
    let error = engine
        .call("start_device", json!({"id": "d1"}), fieldmock_engine::Origin::App)
        .await
        .unwrap_err();
    assert!(error.contains("t2 must be shorter than t1"), "{error}");
}
