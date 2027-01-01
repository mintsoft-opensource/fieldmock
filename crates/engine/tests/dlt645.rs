//! DL/T 645-2007 를 TCP 로 띄워 바이트를 주고받는다. 응답은 규격의 필드 표를 보고 손으로 적었다.

mod common;

use std::time::Duration;

use common::{call, free_tcp_port, running};
use fieldmock_engine::client::Failure;
use fieldmock_engine::poll::Poll;
use fieldmock_engine::{Engine, Origin};
use serde_json::{Value as Json, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

const METER: [u8; 6] = [0x78, 0x56, 0x34, 0x12, 0x00, 0x00];

async fn start() -> (TempDir, Engine, TcpStream) {
    let mut points = json!([
        {"name": "energy", "at": "00010000", "type": "uint32", "scale": 0.01},
        {"name": "ua", "at": "02010100", "type": "uint16", "scale": 0.1},
        {"name": "ub", "at": "02010200", "type": "uint16", "scale": 0.1},
        {"name": "uc", "at": "02010300", "type": "uint16", "scale": 0.1},
        {"name": "power", "at": "02030000", "type": "int32", "scale": 0.0001},
        {"name": "demand", "at": "01010000", "type": "uint32", "scale": 0.0001},
        {"name": "date", "at": "04000101", "type": "uint32"},
        {"name": "time", "at": "04000102", "type": "uint32"},
        {"name": "status", "at": "04000501", "type": "uint16", "access": "r"},
        {"name": "label", "at": "04000403", "type": "string", "length": 4}
    ]);
    for number in 1..=60 {
        let point = json!({"name": format!("e{number}"), "at": format!("0002{number:02X}00"), "type": "uint32"});
        points.as_array_mut().unwrap().push(point);
    }
    let port = free_tcp_port();
    let map = json!({"id": "meter", "name": "Meter", "family": "dlt645", "points": points});
    let device = json!({"protocol": "dlt645", "port": port, "options": {"address": "12345678", "preamble": 0}});
    let (dir, engine) = running(map, device).await;
    for (point, value) in [
        ("energy", json!(1234.56)),
        ("ua", json!(220.1)),
        ("ub", json!(219.8)),
        ("uc", json!(221.0)),
        ("power", json!(-1.2345)),
        ("demand", json!(3.5)),
        ("status", json!(0x1234)),
        ("label", json!("AB1")),
    ] {
        call(&engine, "write_point", json!({"device": "d1", "point": point, "value": value})).await;
    }
    (dir, engine, TcpStream::connect(("127.0.0.1", port)).await.unwrap())
}

/// `data` 는 0x33 을 더하기 전이다.
fn frame(address: [u8; 6], control: u8, data: &[u8]) -> Vec<u8> {
    let mut frame = vec![0x68];
    frame.extend(address);
    frame.extend([0x68, control, data.len() as u8]);
    frame.extend(data.iter().map(|byte| byte.wrapping_add(0x33)));
    let sum = frame.iter().map(|byte| u32::from(*byte)).sum::<u32>() as u8;
    frame.extend([sum, 0x16]);
    frame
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

async fn value(engine: &Engine, name: &str) -> Json {
    let points = call(engine, "read_points", json!({"id": "d1"})).await;
    let points = points["points"].as_array().unwrap().clone();
    points.into_iter().find(|point| point["name"] == name).unwrap()["value"].clone()
}

#[tokio::test]
async fn whole_frames_match_byte_for_byte() {
    let (_dir, _engine, mut meter) = start().await;
    let request = common::bytes("FEFEFEFE 68 78 56 34 12 00 00 68 11 04 33 34 34 35 C9 16");
    meter.write_all(&request).await.unwrap();
    // 220.1 V → 2201 → 01 22 → 34 55
    expect(&mut meter, &common::bytes("68 78 56 34 12 00 00 68 91 06 33 34 34 35 34 55 D4 16")).await;
}

#[tokio::test]
async fn every_format_is_sent_low_digits_first() {
    let (_dir, engine, mut meter) = start().await;
    for (id, value) in [
        ([0x00, 0x00, 0x01, 0x00], &[0x56, 0x34, 0x12, 0x00][..]),
        // 음수는 맨 위 비트
        ([0x00, 0x00, 0x03, 0x02], &[0x45, 0x23, 0x81]),
        // 3.5000 kW 와 발생 시각 분 시 일 월 년
        ([0x00, 0x00, 0x01, 0x01], &[0x00, 0x50, 0x03, 1, 1, 1, 1, 1]),
        ([0x01, 0x05, 0x00, 0x04], &[0x34, 0x12]),
        ([0x03, 0x04, 0x00, 0x04], b"\x001BA"),
        // 전압 블록
        ([0x00, 0xff, 0x01, 0x02], &[0x01, 0x22, 0x98, 0x21, 0x10, 0x22]),
    ] {
        meter.write_all(&frame(METER, 0x11, &id)).await.unwrap();
        expect(&mut meter, &frame(METER, 0x91, &[&id, value].concat())).await;
    }
    let log = call(&engine, "get_frames", json!({"limit": 100})).await;
    assert_eq!(log["frames"].as_array().unwrap().len(), 6);
    assert_eq!(log["frames"][0]["device"], "d1");
}

#[tokio::test]
async fn a_long_block_continues_in_follow_up_frames() {
    let (_dir, _engine, mut meter) = start().await;
    let id = [0x00, 0xff, 0x02, 0x00];
    let page = |seq: &[u8], count: usize| [&id, vec![0; count * 4].as_slice(), seq].concat();
    meter.write_all(&frame(METER, 0x11, &id)).await.unwrap();
    expect(&mut meter, &frame(METER, 0xb1, &page(&[], 48))).await;
    meter.write_all(&frame(METER, 0x12, &[&id[..], &[1]].concat())).await.unwrap();
    expect(&mut meter, &frame(METER, 0x92, &page(&[1], 12))).await;
    meter.write_all(&frame(METER, 0x12, &[&id[..], &[2]].concat())).await.unwrap();
    expect(&mut meter, &frame(METER, 0xd2, &[0x02])).await;
}

#[tokio::test]
async fn writes_errors_addresses_and_time() {
    let (_dir, engine, mut meter) = start().await;
    let write = |id: [u8; 4], value: &[u8]| frame(METER, 0x14, &[&id[..], &[2, 0, 0, 0], &[0; 4], value].concat());
    for (request, reply) in [
        (write([0x00, 0x00, 0x03, 0x02], &[0x00, 0x00, 0x82]), frame(METER, 0x94, &[])),
        (write([0x03, 0x04, 0x00, 0x04], b"DCBA"), frame(METER, 0x94, &[])),
        (write([0x01, 0x05, 0x00, 0x04], &[0, 0]), frame(METER, 0xd4, &[0x04])),
        (write([0x09, 0x09, 0x00, 0x04], &[0, 0]), frame(METER, 0xd4, &[0x02])),
        (write([0x00, 0x00, 0x03, 0x02], &[0x00, 0x00]), frame(METER, 0xd4, &[0x01])),
        (write([0x00, 0x00, 0x03, 0x02], &[0x0a, 0x00, 0x00]), frame(METER, 0xd4, &[0x01])),
        (frame(METER, 0x11, &[9, 9, 9, 2]), frame(METER, 0xd1, &[0x02])),
        (frame(METER, 0x11, &[9]), frame(METER, 0xd1, &[0x01])),
        (frame(METER, 0x1d, &[]), frame(METER, 0xdd, &[0x01])),
        (frame([0xaa; 6], 0x13, &[]), frame(METER, 0x93, &METER)),
        // 뒤쪽 자리를 AA 로 줄인 주소
        (
            frame([0x78, 0x56, 0xaa, 0xaa, 0xaa, 0xaa], 0x11, &[0, 1, 1, 2]),
            frame(METER, 0x91, &[0, 1, 1, 2, 0x01, 0x22]),
        ),
    ] {
        meter.write_all(&request).await.unwrap();
        expect(&mut meter, &reply).await;
    }
    assert_eq!(value(&engine, "power").await, json!(-2.0));
    assert_eq!(value(&engine, "label").await, json!("ABCD"));

    // 2026-12-29(화) 13:05:09
    meter
        .write_all(&frame([0x99; 6], 0x08, &[0x09, 0x05, 0x13, 0x29, 0x12, 0x26]))
        .await
        .unwrap();
    meter.write_all(&frame([9, 0, 0, 0, 0, 0], 0x11, &[0, 0, 1, 0])).await.unwrap();
    silent(&mut meter).await;
    assert_eq!(value(&engine, "date").await, json!(26_122_902));
    assert_eq!(value(&engine, "time").await, json!(130_509));
}

#[tokio::test]
async fn broken_bytes_do_not_stop_the_meter() {
    let (_dir, engine, mut meter) = start().await;
    let request = frame(METER, 0x11, &[0, 1, 1, 2]);
    let reply = frame(METER, 0x91, &[0, 1, 1, 2, 0x01, 0x22]);
    let mut wrong = request.clone();
    wrong[14] ^= 1;
    let mut long = request.clone();
    long[9] = 0xff;
    let mut stretched = request.clone();
    stretched[9] = 100;
    let garbage: Vec<u8> = (0..1000u32).map(|step| (step.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
    for junk in [&wrong, &long, &stretched, &request[..9].to_vec(), &vec![0x68; 300], &garbage] {
        meter.write_all(&[junk, &request[..]].concat()).await.unwrap();
        expect(&mut meter, &reply).await;
    }
    meter.write_all(&[&request[..], &request[..5]].concat()).await.unwrap();
    expect(&mut meter, &reply).await;
    silent(&mut meter).await;
    meter.write_all(&request[5..]).await.unwrap();
    expect(&mut meter, &reply).await;
    let log = call(&engine, "get_frames", json!({"limit": 1000})).await;
    assert!(
        log["frames"]
            .as_array()
            .unwrap()
            .iter()
            .any(|frame| frame["problem"] == "malformed")
    );
}

#[tokio::test]
async fn bad_maps_and_addresses_are_refused() {
    let map = json!({"id": "m", "name": "M", "family": "dlt645", "points": [
        {"name": "f", "at": "02010100", "type": "float32"},
        {"name": "x", "at": "0201", "type": "uint16"},
        {"name": "ok", "at": "02010200", "type": "uint16"}
    ]});
    let (_dir, engine) = common::workspace(json!({"id": "m", "name": "M", "family": "dlt645", "points": []})).await;
    let checked = call(&engine, "check_map", json!({"map": map})).await;
    let rows: Vec<&Json> = checked["issues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|issue| &issue["rows"][0])
        .collect();
    assert_eq!(rows, [0, 1]);
    let device = json!({"id": "d", "name": "D", "map": "m", "protocol": "dlt645", "options": {"address": "12x"}});
    let error = engine
        .call("save_device", json!({"create": true, "device": device}), Origin::App)
        .await
        .unwrap_err();
    assert!(error.contains("12 decimal digits"), "{error}");
}

#[tokio::test]
async fn the_built_in_client_reads_and_writes() {
    let (dir, engine, _meter) = start().await;
    let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
    for (name, value) in [
        ("energy", "1234.56"),
        ("ua", "220.1"),
        ("power", "-1.2345"),
        ("demand", "3.5"),
        ("status", "4660"),
        ("label", "AB1"),
    ] {
        let index = poll.find(name).unwrap();
        assert_eq!(poll.read(index).await.unwrap().value.to_string(), value, "{name}");
    }
    for (name, value) in [("ua", "231.9"), ("power", "-0.5"), ("date", "26123104"), ("label", "XY")] {
        let index = poll.find(name).unwrap();
        let raw = poll.encode(index, value).unwrap();
        poll.write(index, raw).await.unwrap();
        assert_eq!(poll.read(index).await.unwrap().value.to_string(), value, "{name}");
    }
    let can = |poll: &Poll, name: &str| poll.unlockable(&poll.points()[poll.find(name).unwrap()]);
    assert!(!can(&poll, "demand") && can(&poll, "status"));
    // 전압은 네 자리다
    let ua = poll.find("ua").unwrap();
    assert!(poll.encode(ua, "1000").unwrap_err().contains("too large"));
    let status = poll.find("status").unwrap();
    assert_eq!(poll.write(status, vec![1]).await.err(), Some(Failure::Exception(4)));
    call(&engine, "stop_device", json!({"id": "d1"})).await;
    assert!(poll.read(ua).await.is_err());
    call(&engine, "start_device", json!({"id": "d1"})).await;
    assert!(poll.read(ua).await.is_ok());
}
