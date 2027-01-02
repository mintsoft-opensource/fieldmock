//! DNP3 종국을 소켓으로 확인한다. 애플리케이션 바이트는 IEEE 1815 의 배치를 보고 손으로 적었고
//! 링크 프레임은 이 파일의 별도 구현으로 만들고 푼다.

use fieldmock_engine::client::Failure;
use fieldmock_engine::poll::Poll;
use std::time::Duration;

use common::{bytes, call, free_tcp_port, running};
use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

mod common;

const MASTER: u8 = 3;
const OUTSTATION: u8 = 10;

/// 다항식 0x3D65 를 큰 자리부터 나누는 방식. 서버 쪽은 뒤집은 다항식을 쓴다.
fn crc(block: &[u8]) -> [u8; 2] {
    let mut sum = 0u16;
    for byte in block {
        sum ^= u16::from(byte.reverse_bits()) << 8;
        for _ in 0..8 {
            sum = if sum & 0x8000 != 0 { sum << 1 ^ 0x3d65 } else { sum << 1 };
        }
    }
    (!sum.reverse_bits()).to_le_bytes()
}

fn frame(control: u8, data: &[u8]) -> Vec<u8> {
    let head = [0x05, 0x64, 5 + data.len() as u8, control, OUTSTATION, 0, MASTER, 0];
    let mut frame = [&head[..], &crc(&head)].concat();
    for block in data.chunks(16) {
        frame.extend_from_slice(block);
        frame.extend(crc(block));
    }
    frame
}

struct Master(TcpStream);

impl Master {
    async fn new(port: u16) -> Self {
        Master(TcpStream::connect(("127.0.0.1", port)).await.unwrap())
    }

    async fn send(&mut self, frame: &[u8]) {
        self.0.write_all(frame).await.unwrap();
    }

    async fn exact(&mut self, size: usize) -> Vec<u8> {
        let mut data = vec![0; size];
        tokio::time::timeout(Duration::from_secs(5), self.0.read_exact(&mut data))
            .await
            .expect("no answer")
            .unwrap();
        data
    }

    /// 링크 프레임 하나: 제어 바이트와 데이터
    async fn receive(&mut self) -> (u8, Vec<u8>) {
        let head = self.exact(10).await;
        assert_eq!(head[..2], [0x05, 0x64]);
        assert_eq!(head[4..8], [MASTER, 0, OUTSTATION, 0]);
        assert_eq!(head[8..], crc(&head[..8]));
        let mut data = Vec::new();
        let mut left = usize::from(head[2]) - 5;
        while left > 0 {
            let size = left.min(16);
            let block = self.exact(size + 2).await;
            assert_eq!(block[size..], crc(&block[..size]));
            data.extend_from_slice(&block[..size]);
            left -= size;
        }
        (head[3], data)
    }

    async fn ask(&mut self, request: &str) -> Vec<u8> {
        self.send(&frame(0xc4, &[&[0xc0], &bytes(request)[..]].concat())).await;
        let mut fragment = Vec::new();
        loop {
            let (control, segment) = self.receive().await;
            assert_eq!(control, 0x44);
            assert_eq!(segment[0] & 0x40 != 0, fragment.is_empty());
            fragment.extend_from_slice(&segment[1..]);
            if segment[0] & 0x80 != 0 {
                return fragment;
            }
        }
    }

    async fn expect(&mut self, request: &str, response: &str) {
        let actual = self.ask(request).await;
        assert_eq!(actual, bytes(response), "{request}: {actual:02X?}");
    }
}

fn map() -> Json {
    json!({"id": "rtu", "name": "RTU", "family": "dnp3", "points": [
        {"name": "level", "at": "AI:0", "type": "float32", "source": {"kind": "fixed", "value": 12.5}},
        {"name": "relay", "at": "BO:2", "type": "bool"},
        {"name": "locked", "at": "BO:3", "type": "bool", "access": "r"}
    ]})
}

#[tokio::test]
async fn read_operate_and_read_again() {
    let port = free_tcp_port();
    let (_dir, engine) = running(map(), json!({"protocol": "dnp3", "port": port})).await;
    let mut master = Master::new(port).await;

    // 시작한 뒤에는 IIN1.7 이 켜져 있고 주국이 지운다
    master.expect("C0 02 50 01 00 07 07 00", "C0 81 00 00").await;
    master
        .expect("C1 01 1E 00 00 00 00", "C1 81 00 00 1E 05 00 00 00 01 00 00 48 41")
        .await;
    call(&engine, "write_point", json!({"device": "d1", "point": "level", "value": 1.0})).await;
    master.expect("C2 01 1E 00 06", "C2 81 00 00 1E 05 00 00 00 01 00 00 80 3F").await;

    let crob = "0C 01 17 01 02 03 01 00 00 00 00 00 00 00 00 00";
    master.expect(&format!("C3 03 {crob}"), &format!("C3 81 00 00 {crob}")).await;
    master.expect(&format!("C4 04 {crob}"), &format!("C4 81 00 00 {crob}")).await;
    master.expect("C5 01 0A 00 06", "C5 81 00 00 0A 02 00 02 03 81 01").await;
    // 읽기 전용 출력과 없는 객체
    master
        .expect(
            "C6 05 0C 01 17 01 03 03 01 00 00 00 00 00 00 00 00 00",
            "C6 81 00 00 0C 01 17 01 03 03 01 00 00 00 00 00 00 00 00 09",
        )
        .await;
    master.expect("C7 01 6E 00 06", "C7 81 00 02").await;

    let frames = call(&engine, "get_frames", json!({"after": 0, "device": "d1"})).await;
    let frames = frames["frames"].as_array().unwrap();
    assert_eq!(frames.len(), 8);
    assert_eq!(frames[3]["summary"], "SELECT seq 3 g12v1");
    assert_eq!(frames[7]["exception"], 2);
}

#[tokio::test]
async fn link_layer_services_and_repeated_confirmed_frames() {
    let port = free_tcp_port();
    let (_dir, _engine) = running(map(), json!({"protocol": "dnp3", "port": port})).await;
    let mut master = Master::new(port).await;
    let read = [0xc0, 0xc0, 1, 60, 2, 6];
    // 초기화 전의 확인형 데이터는 NACK
    master.send(&frame(0xf3, &read)).await;
    assert_eq!(master.receive().await, (0x01, vec![]));
    master.send(&frame(0xc0, &[])).await;
    assert_eq!(master.receive().await, (0x00, vec![]));
    master.send(&frame(0xc9, &[])).await;
    assert_eq!(master.receive().await, (0x0b, vec![]));
    master.send(&frame(0xf3, &read)).await;
    assert_eq!(master.receive().await, (0x00, vec![]));
    assert_eq!(master.receive().await, (0x44, vec![0xc0, 0xc0, 0x81, 0x80, 0]));
    // 같은 FCB 로 다시 온 프레임은 확인만 한다
    master.send(&frame(0xf3, &read)).await;
    assert_eq!(master.receive().await, (0x00, vec![]));
    master.send(&frame(0xf2, &[])).await;
    assert_eq!(master.receive().await, (0x00, vec![]));
    master.send(&frame(0xc7, &[])).await;
    assert_eq!(master.receive().await, (0x0f, vec![]));
}

#[tokio::test]
async fn a_large_map_arrives_in_confirmed_fragments() {
    let points: Vec<_> = (0..600)
        .map(|index| json!({"name": format!("p{index}"), "at": format!("AI:{index}"), "type": "float32"}))
        .collect();
    let map = json!({"id": "big", "name": "Big", "family": "dnp3", "points": points});
    let port = free_tcp_port();
    let (_dir, _engine) = running(map, json!({"protocol": "dnp3", "port": port})).await;
    let mut master = Master::new(port).await;
    let first = master.ask("C5 01 3C 01 06").await;
    assert_eq!(first[..9], [0xa5, 0x81, 0x80, 0, 30, 5, 0, 0, 255]);
    let second = master.ask("C5 00").await;
    assert_eq!(second[..11], [0x46, 0x81, 0x80, 0, 30, 5, 1, 0x96, 1, 0x57, 2]);
    assert_eq!(first.len() + second.len(), 4 + 5 + 7 + 4 + 7 + 600 * 5);
}

#[tokio::test]
async fn broken_input_is_skipped() {
    let port = free_tcp_port();
    let (_dir, engine) = running(map(), json!({"protocol": "dnp3", "port": port})).await;
    let mut master = Master::new(port).await;
    let good = frame(0xc4, &[0xc0, 0xc0, 1, 60, 2, 6]);
    // 틀린 CRC, 다른 종국, 짧은 길이, 모르는 기능 코드
    let mut wrong = good.clone();
    *wrong.last_mut().unwrap() ^= 0xff;
    master.send(&wrong).await;
    let mut short = [0x05, 0x64, 0, 0xc4, OUTSTATION, 0, MASTER, 0].to_vec();
    short.extend(crc(&short));
    master.send(&short).await;
    let other = [0x05, 0x64, 5, 0xc9, 99, 0, MASTER, 0];
    master.send(&[&other[..], &crc(&other)].concat()).await;
    master.expect("C1 63", "C1 81 80 01").await;
    master.expect("C1 01 1E 00 00 05 01", "C1 81 80 04").await;

    let mut seed = 1u32;
    let mut noise: Vec<u8> = (0..1000)
        .map(|_| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 16) as u8
        })
        .collect();
    // 잡음의 끝이 시작 표시의 앞 절반처럼 보이지 않게 한다
    noise.push(0);
    master.send(&noise).await;
    // 정상 링크 프레임에 담긴 무작위 요청
    for round in 0..200usize {
        let start = round * 4;
        let mut data = noise[start..start + 40].to_vec();
        data[..3].copy_from_slice(&[0xc0, 0xc0, [1, 2, 3, 5][round % 4]]);
        master.send(&frame(0xc4, &data)).await;
        master.receive().await;
    }
    master.expect("C2 01 3C 02 06", "C2 81 80 00").await;
    let frames = call(&engine, "get_frames", json!({"after": 0, "limit": 5})).await;
    assert_eq!(frames["frames"].as_array().unwrap().len(), 5);

    let mut cut = Master::new(port).await;
    cut.send(&good[..12]).await;
    drop(cut);
    let mut next = Master::new(port).await;
    next.expect("C0 01 3C 02 06", "C0 81 80 00").await;
}

#[tokio::test]
async fn the_built_in_client_reads_and_writes() {
    let fixed = |value: Json| json!({"kind": "fixed", "value": value});
    let port = free_tcp_port();
    let map = json!({"id": "rtu", "name": "RTU", "family": "dnp3", "points": [
        {"name": "level", "at": "AI:0", "type": "float32", "source": fixed(json!(12.4))},
        {"name": "depth", "at": "AI:300", "type": "int16", "scale": 0.1, "source": fixed(json!(-12.3))},
        {"name": "precise", "at": "AI:3", "type": "float64", "source": fixed(json!(0.1))},
        {"name": "alarm", "at": "BI:7", "type": "bool", "source": fixed(json!(true))},
        {"name": "count", "at": "CTR:0", "type": "uint32", "source": fixed(json!(4_000_000_000u32))},
        {"name": "running", "at": "BO:2", "type": "bool", "source": fixed(json!(true))},
        {"name": "small", "at": "AO:1", "type": "int16"},
        {"name": "wide", "at": "AO:400", "type": "int32"},
        {"name": "single", "at": "AO:2", "type": "float32"},
        {"name": "double", "at": "AO:3", "type": "float64"},
        {"name": "sealed", "at": "BO:3", "type": "bool", "access": "r"}
    ]});
    let (dir, engine) = running(map, json!({"protocol": "dnp3", "port": port, "options": {"address": 1}})).await;
    let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
    for (name, value) in [
        ("level", "12.4"),
        ("depth", "-12.3"),
        ("precise", "0.1"),
        ("alarm", "true"),
        ("count", "4000000000"),
        ("running", "true"),
    ] {
        let index = poll.find(name).unwrap();
        assert_eq!(poll.read(index).await.unwrap().value.to_string(), value, "{name}");
    }
    for (name, value) in [
        ("running", "false"),
        ("small", "-300"),
        ("wide", "-70000"),
        ("single", "7.7"),
        ("double", "0.123456789"),
    ] {
        let index = poll.find(name).unwrap();
        let raw = poll.encode(index, value).unwrap();
        poll.write(index, raw).await.unwrap();
        assert_eq!(poll.read(index).await.unwrap().value.to_string(), value, "{name}");
    }
    let can = |name: &str| poll.unlockable(&poll.points()[poll.find(name).unwrap()]);
    assert!(!can("level") && !can("alarm") && !can("count") && can("sealed"));
    let sealed = poll.find("sealed").unwrap();
    assert_eq!(poll.write(sealed, vec![1]).await.err(), Some(Failure::Exception(9)));
    call(&engine, "stop_device", json!({"id": "d1"})).await;
    assert!(poll.read(0).await.is_err());
    call(&engine, "start_device", json!({"id": "d1"})).await;
    assert!(poll.read(0).await.is_ok());
}
