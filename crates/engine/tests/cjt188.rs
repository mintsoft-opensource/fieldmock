//! CJ/T 188-2004 를 TCP 로 띄워 바이트를 주고받는다. 응답은 표의 필드 순서대로 손으로 적었다.

mod common;

use std::time::Duration;

use common::{bytes, call, free_tcp_port, running};
use fieldmock_engine::Engine;
use fieldmock_engine::poll::Poll;
use serde_json::{Value as Json, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

async fn start(kind: &str, points: Json) -> (TempDir, Engine, TcpStream) {
    let port = free_tcp_port();
    let map = json!({"id": "meter", "name": "Meter", "family": "cjt188", "points": points});
    let options = json!({"address": "78330011223344", "meterType": kind});
    let (dir, engine) = running(map, json!({"protocol": "cjt188", "port": port, "options": options})).await;
    (dir, engine, TcpStream::connect(("127.0.0.1", port)).await.unwrap())
}

async fn water() -> (TempDir, Engine, TcpStream) {
    let points = json!([
        {"name": "total", "at": "901F.0", "type": "uint32", "scale": 0.01, "unit": "m3"},
        {"name": "settled", "at": "901F.1", "type": "uint32", "scale": 0.01, "access": "r"},
        {"name": "clock", "at": "901F.2", "type": "uint64"},
        {"name": "status", "at": "901F.3", "type": "uint16"}
    ]);
    let (dir, engine, meter) = start("10", points).await;
    set(
        &engine,
        json!({"total": 556677.0, "settled": 12.34, "clock": 20_150_511_220_131u64, "status": 0x8421}),
    )
    .await;
    (dir, engine, meter)
}

async fn set(engine: &Engine, values: Json) {
    for (point, value) in values.as_object().unwrap() {
        call(engine, "write_point", json!({"device": "d1", "point": point, "value": value})).await;
    }
}

fn frame(kind: u8, control: u8, data: &[u8]) -> Vec<u8> {
    let mut frame = vec![0x68, kind, 0x44, 0x33, 0x22, 0x11, 0x00, 0x33, 0x78, control, data.len() as u8];
    frame.extend(data);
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

const READ: &str = "FE FE 68 10 44 33 22 11 00 33 78 01 03 1F 90 00 80 16";
const TOTALS: &str = "00 77 66 55 2C 34 12 00 00 2C";
const REST: &str = "31 01 22 11 05 15 20 21 84";

#[tokio::test]
async fn a_water_meter_answers_byte_for_byte() {
    let (_dir, engine, mut meter) = water().await;
    meter.write_all(&bytes(READ)).await.unwrap();
    let reply = format!("68 10 44 33 22 11 00 33 78 81 16 1F 90 00 {TOTALS} {REST} 27 16");
    expect(&mut meter, &bytes(&reply)).await;
    let log = call(&engine, "get_frames", json!({"limit": 10})).await;
    assert_eq!(log["frames"].as_array().unwrap().len(), 1);
    assert_eq!(
        (&log["frames"][0]["device"], &log["frames"][0]["summary"]),
        (&json!("d1"), &json!("read 901F"))
    );
}

#[tokio::test]
async fn a_heat_meter_uses_its_own_layout() {
    let points = json!([
        {"name": "heat", "at": "901F.1", "type": "uint32", "scale": 0.01, "unit": "GJ"},
        {"name": "flow", "at": "901F.3", "type": "uint32", "scale": 0.0001},
        {"name": "supply", "at": "901F.5", "type": "uint32", "scale": 0.01},
        {"name": "clock", "at": "901F.8", "type": "uint64"}
    ]);
    let (_dir, engine, mut meter) = start("20", points).await;
    set(
        &engine,
        json!({"heat": 1.5, "flow": 2.5, "supply": 65.25, "clock": 20_240_102_030_405u64}),
    )
    .await;
    meter.write_all(&frame(0x20, 0x01, &[0x1f, 0x90, 7])).await.unwrap();
    let data = bytes(
        "1F 90 07  00 00 00 00 05  50 01 00 00 11  00 00 00 00 17  00 50 02 00 35  00 00 00 00 2C
         25 65 00  00 00 00  00 00 00  05 04 03 02 01 24 20  00 00",
    );
    assert_eq!(data.len(), 0x2e);
    expect(&mut meter, &frame(0x20, 0x81, &data)).await;
}

#[tokio::test]
async fn writes_addresses_and_errors() {
    let (_dir, engine, mut meter) = water().await;
    // 모든 자리를 AA 로 둔 주소 읽기
    let mut anyone = vec![0x68];
    anyone.extend([0xaa; 8]);
    anyone.extend([0x03, 0x03, 0x0a, 0x81, 0x01]);
    let sum = anyone.iter().map(|byte| u32::from(*byte)).sum::<u32>() as u8;
    anyone.extend([sum, 0x16]);
    meter.write_all(&anyone).await.unwrap();
    expect(&mut meter, &frame(0x10, 0x83, &[0x0a, 0x81, 1])).await;

    let error = |control: u8, serial: u8| frame(0x10, control, &[serial, 0x21, 0x84]);
    for (request, reply) in [
        (
            frame(0x10, 0x04, &bytes("16 A0 02 45 23 01 00 2C")),
            frame(0x10, 0x84, &bytes("16 A0 02 21 84")),
        ),
        (
            frame(0x10, 0x04, &bytes("15 A0 03 05 04 03 02 01 24 20")),
            frame(0x10, 0x84, &bytes("15 A0 03")),
        ),
        // 다른 단위, BCD 가 아닌 숫자, 짧은 값, 모르는 표지, 모르는 기능
        (frame(0x10, 0x04, &bytes("16 A0 04 45 23 01 00 29")), error(0xc4, 4)),
        (frame(0x10, 0x04, &bytes("16 A0 05 4A 23 01 00 2C")), error(0xc4, 5)),
        (frame(0x10, 0x04, &bytes("16 A0 06 45")), error(0xc4, 6)),
        (frame(0x10, 0x01, &bytes("20 D1 07")), error(0xc1, 7)),
        (frame(0x10, 0x2a, &bytes("17 A0 08 55")), error(0xea, 8)),
        (frame(0x10, 0x01, &[]), error(0xc1, 0)),
    ] {
        meter.write_all(&request).await.unwrap();
        expect(&mut meter, &reply).await;
    }
    meter.write_all(&frame(0x10, 0x01, &[0x1f, 0x90, 9])).await.unwrap();
    let data = "1F 90 09 45 23 01 00 2C 34 12 00 00 2C 05 04 03 02 01 24 20 21 84";
    expect(&mut meter, &frame(0x10, 0x81, &bytes(data))).await;

    // 읽기 전용 시계
    let map = json!({"id": "meter", "name": "Meter", "family": "cjt188", "points": [
        {"name": "clock", "at": "901F.2", "type": "uint64", "access": "r"}
    ]});
    let rev = call(&engine, "get_map", json!({"id": "meter"})).await["rev"].clone();
    call(&engine, "save_map", json!({"map": map, "expectedRev": rev})).await;
    meter
        .write_all(&frame(0x10, 0x04, &bytes("15 A0 0A 05 04 03 02 01 24 20")))
        .await
        .unwrap();
    expect(&mut meter, &frame(0x10, 0xc4, &[0x0a, 0, 0])).await;
}

#[tokio::test]
async fn broken_bytes_and_other_meters_get_no_reply() {
    let (_dir, engine, mut meter) = water().await;
    let request = frame(0x10, 0x03, &[0x0a, 0x81, 1]);
    let reply = frame(0x10, 0x83, &[0x0a, 0x81, 1]);
    // 다른 종류의 계량기와 다른 계량기의 응답
    meter.write_all(&frame(0x20, 0x01, &[0x1f, 0x90, 0])).await.unwrap();
    meter.write_all(&frame(0x10, 0x81, &[0x1f, 0x90, 0])).await.unwrap();
    silent(&mut meter).await;
    let mut wrong = request.clone();
    wrong[14] ^= 1;
    let mut stretched = request.clone();
    stretched[10] = 100;
    let garbage: Vec<u8> = (0..1000u32).map(|step| (step.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
    for junk in [&wrong, &stretched, &request[..9].to_vec(), &vec![0x68; 300], &garbage] {
        meter.write_all(&[junk, &request[..]].concat()).await.unwrap();
        expect(&mut meter, &reply).await;
    }
    meter.write_all(&[&request[..], &request[..5]].concat()).await.unwrap();
    expect(&mut meter, &reply).await;
    silent(&mut meter).await;
    meter.write_all(&request[5..]).await.unwrap();
    expect(&mut meter, &reply).await;
    let log = call(&engine, "get_frames", json!({"limit": 1000})).await;
    let problem = |name: &str| log["frames"].as_array().unwrap().iter().any(|frame| frame["problem"] == name);
    assert!(problem("malformed") && problem("unknownUnit"));
}

#[tokio::test]
async fn the_built_in_client_reads_and_writes() {
    let (dir, _engine, _meter) = water().await;
    let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
    for (name, value) in [
        ("total", "556677"),
        ("settled", "12.34"),
        ("clock", "20150511220131"),
        ("status", "33825"),
    ] {
        let index = poll.find(name).unwrap();
        assert_eq!(poll.read(index).await.unwrap().value.to_string(), value, "{name}");
    }
    for (name, value) in [("total", "12.34"), ("clock", "20261231235958")] {
        let index = poll.find(name).unwrap();
        let raw = poll.encode(index, value).unwrap();
        poll.write(index, raw).await.unwrap();
        assert_eq!(poll.read(index).await.unwrap().value.to_string(), value, "{name}");
    }
    let can = |poll: &Poll, name: &str| poll.unlockable(&poll.points()[poll.find(name).unwrap()]);
    assert!(can(&poll, "total") && can(&poll, "clock") && !can(&poll, "settled") && !can(&poll, "status"));
    let total = poll.find("total").unwrap();
    assert!(poll.encode(total, "1000000").unwrap_err().contains("too large"));
}
