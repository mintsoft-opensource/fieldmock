//! MEWTOCOL-COM 을 TCP 로 띄워 글자 프레임을 주고받는다.

mod common;

use std::time::Duration;

use common::{call, free_tcp_port, running};
use fieldmock_engine::Engine;
use fieldmock_engine::client::Failure;
use fieldmock_engine::poll::Poll;
use serde_json::{Value as Json, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

async fn start() -> (TempDir, Engine, TcpStream) {
    let mut points = json!([
        {"name": "a", "at": "DT1105", "type": "uint16"},
        {"name": "b", "at": "DT1106", "type": "uint16"},
        {"name": "c", "at": "DT1107", "type": "uint16"},
        {"name": "total", "at": "DT1200", "type": "uint32"},
        {"name": "locked", "at": "DT1300", "type": "uint16", "access": "r"},
        {"name": "word", "at": "WR20", "type": "uint16"},
        {"name": "run", "at": "R10A", "type": "bool"},
        {"name": "fault", "at": "R10B", "type": "bool", "access": "r"},
        {"name": "sensor", "at": "X1", "type": "bool"}
    ]);
    for number in 0..600 {
        let point = json!({"name": format!("d{number}"), "at": format!("DT{number}"), "type": "uint16"});
        points.as_array_mut().unwrap().push(point);
    }
    let port = free_tcp_port();
    let map = json!({"id": "plc", "name": "PLC", "family": "mewtocol", "order": "CDAB", "points": points});
    let (dir, engine) = running(map, json!({"protocol": "mewtocol", "port": port, "unitId": 1})).await;
    for (point, value) in [
        ("a", json!(0x0063)),
        ("b", json!(0x4433)),
        ("c", json!(0x000a)),
        ("total", json!(0x0102_0304)),
        ("sensor", json!(true)),
    ] {
        call(&engine, "write_point", json!({"device": "d1", "point": point, "value": value})).await;
    }
    (dir, engine, TcpStream::connect(("127.0.0.1", port)).await.unwrap())
}

/// 앞의 모든 글자를 XOR 한 BCC 와 CR 을 붙인다.
fn sealed(text: &str) -> Vec<u8> {
    let check = text.bytes().fold(0, |sum, byte| sum ^ byte);
    format!("{text}{check:02X}\r").into_bytes()
}

async fn expect(stream: &mut TcpStream, want: &[u8]) {
    let mut got = vec![0; want.len()];
    timeout(Duration::from_secs(3), stream.read_exact(&mut got))
        .await
        .expect("no reply")
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&got), String::from_utf8_lossy(want));
}

async fn exchange(stream: &mut TcpStream, request: &str, reply: &str) {
    stream.write_all(&sealed(request)).await.unwrap();
    expect(stream, &sealed(reply)).await;
}

async fn silent(stream: &mut TcpStream) {
    let mut one = [0];
    assert!(
        timeout(Duration::from_millis(250), stream.read(&mut one)).await.is_err(),
        "unexpected reply"
    );
}

async fn value(engine: &Engine, name: &str) -> Json {
    let points = call(engine, "read_points", json!({"id": "d1"})).await;
    let points = points["points"].as_array().unwrap().clone();
    points.into_iter().find(|point| point["name"] == name).unwrap()["value"].clone()
}

#[tokio::test]
async fn whole_frames_match_byte_for_byte() {
    let (_dir, _engine, mut plc) = start().await;
    // BCC 는 손으로 계산했다: %01#RDD0110501107 → 0x57
    plc.write_all(b"%01#RDD011050110757\r").await.unwrap();
    expect(&mut plc, b"%01$RD630033440A0062\r").await;
    plc.write_all(b"%01#RT**\r").await.unwrap();
    expect(&mut plc, &sealed("%01$RT0310160100000000")).await;
}

#[tokio::test]
async fn reads_and_writes_registers_words_and_contacts() {
    let (_dir, engine, mut plc) = start().await;
    for (request, reply) in [
        ("%01#RDD0120001201", "%01$RD04030201"),
        ("%01#WDD01105011060100FF7F", "%01$WD"),
        ("%01#RDD0110501106", "%01$RD0100FF7F"),
        ("%01#WCCR002000203412", "%01$WC"),
        ("%01#RCCR00200020", "%01$RC3412"),
        // WR20 = 0x1234 의 비트 2
        ("%01#RCSR0202", "%01$RC1"),
        ("%01#WCSR02020", "%01$WC"),
        ("%01#RCSR0202", "%01$RC0"),
        ("%01#WCSR010A1", "%01$WC"),
        ("%01#RCSR010A", "%01$RC1"),
        ("%01#RCSX0001", "%01$RC1"),
        // 확장 머리와 국번을 모를 때의 EE
        ("<01#RDD0110501105", "<01$RD0100"),
        ("%EE#RCSR010A", "%01$RC1"),
    ] {
        exchange(&mut plc, request, reply).await;
    }
    assert_eq!(value(&engine, "b").await, json!(0x7fff));
    assert_eq!(value(&engine, "run").await, json!(true));
    assert_eq!(value(&engine, "word").await, json!(0x1230));
    let log = call(&engine, "get_frames", json!({"limit": 100})).await;
    assert_eq!(log["frames"].as_array().unwrap().len(), 13);
}

#[tokio::test]
async fn refuses_with_the_right_code() {
    let (_dir, _engine, mut plc) = start().await;
    plc.write_all(b"%01#RDD011050110700\r").await.unwrap();
    expect(&mut plc, &sealed("%01!40")).await;
    for (request, code) in [
        ("%01#RDD01105", 41),
        ("%01#RDD011050110x", 41),
        ("%01#RDD+1105+1106", 41),
        ("%01#WDD011050110501", 41),
        ("%01#WCSR010A2", 41),
        ("%01#R", 41),
        ("%01#MG", 42),
        ("%01#RCP1R010A", 42),
        ("%01#RDD0900009000", 61),
        ("%01#RDD0110701105", 61),
        ("%01#RDZ0110501105", 61),
        ("%01#WDD01300013000000", 65),
        ("%01#WCSR010B1", 65),
        ("%01#WCSX00010", 65),
    ] {
        exchange(&mut plc, request, &format!("%01!{code}")).await;
    }
    // 보통 프레임에는 27워드, 확장 프레임에는 509워드까지 들어간다
    exchange(&mut plc, "%01#RDD0000000026", &format!("%01$RD{}", "0000".repeat(27))).await;
    exchange(&mut plc, "%01#RDD0000000027", "%01!61").await;
    exchange(&mut plc, "<01#RDD0000000508", &format!("<01$RD{}", "0000".repeat(509))).await;
    exchange(&mut plc, "<01#RDD0000000509", "<01!61").await;
}

#[tokio::test]
async fn broken_bytes_and_other_stations_get_no_reply() {
    let (_dir, engine, mut plc) = start().await;
    plc.write_all(&sealed("%02#RT")).await.unwrap();
    plc.write_all(&sealed("%02$RC1")).await.unwrap();
    plc.write_all(b"%\r%0\r\r\xff\xfe%\xed\x95\x9c\xed\x95\x9c\r").await.unwrap();
    let garbage: Vec<u8> = (0..1000u32)
        .map(|step| (step.wrapping_mul(2_654_435_761) >> 13) as u8 | 0x80)
        .collect();
    plc.write_all(&garbage).await.unwrap();
    silent(&mut plc).await;
    let request = sealed("%01#RCSX0001");
    // 끊긴 요청 뒤의 새 요청, 붙어 온 두 요청, 나뉘어 온 요청
    plc.write_all(&[b"%01#RDD00", &request[..], &request[..], &request[..4]].concat())
        .await
        .unwrap();
    expect(&mut plc, &sealed("%01$RC1").repeat(2)).await;
    silent(&mut plc).await;
    plc.write_all(&request[4..]).await.unwrap();
    expect(&mut plc, &sealed("%01$RC1")).await;
    let log = call(&engine, "get_frames", json!({"limit": 1000})).await;
    let problem = |name: &str| log["frames"].as_array().unwrap().iter().any(|frame| frame["problem"] == name);
    assert!(problem("malformed") && problem("unknownUnit"));
}

#[tokio::test]
async fn the_built_in_client_reads_and_writes() {
    let port = free_tcp_port();
    let map = json!({"id": "plc", "name": "PLC", "family": "mewtocol", "order": "CDAB", "points": [
        {"name": "total", "at": "DT1200", "type": "uint32"},
        {"name": "ratio", "at": "LD5", "type": "float64"},
        {"name": "word", "at": "WR20", "type": "int16"},
        {"name": "half", "at": "FL7", "type": "uint8", "byte": "high"},
        {"name": "run", "at": "R10A", "type": "bool"},
        {"name": "next", "at": "R10B", "type": "bool"},
        {"name": "label", "at": "DT100", "type": "string", "length": 90},
        {"name": "locked", "at": "DT1300", "type": "uint16", "access": "r"},
        {"name": "sensor", "at": "X1", "type": "bool"}
    ]});
    let (dir, engine) = running(map, json!({"protocol": "mewtocol", "port": port, "unitId": 7})).await;
    call(&engine, "write_point", json!({"device": "d1", "point": "next", "value": true})).await;
    let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
    let long = "x".repeat(90);
    for (name, value) in [
        ("total", "4000000000"),
        ("ratio", "-2.5"),
        ("word", "-7"),
        ("half", "9"),
        ("run", "true"),
        ("label", long.as_str()),
    ] {
        let index = poll.find(name).unwrap();
        let raw = poll.encode(index, value).unwrap();
        poll.write(index, raw).await.unwrap();
        assert_eq!(poll.read(index).await.unwrap().value.to_string(), value, "{name}");
    }
    // 45워드는 보통 프레임에 담기지 않는다
    assert_eq!(poll.frames[0].0, sealed("<07#RDD0010000144"));
    for (name, sent) in [("next", "%07#RCSR010B"), ("word", "%07#RCCR00200020")] {
        let index = poll.find(name).unwrap();
        poll.read(index).await.unwrap();
        assert_eq!(poll.frames[0].0, sealed(sent));
    }
    let locked = poll.find("locked").unwrap();
    assert_eq!(poll.write(locked, vec![1]).await.err(), Some(Failure::Exception(65)));
    let sensor = poll.find("sensor").unwrap();
    assert!(!poll.unlockable(&poll.points()[sensor]));
}
