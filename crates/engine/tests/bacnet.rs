//! BACnet/IP 를 소켓으로 확인한다. 데이터그램은 ASHRAE 135 의 필드 배치를 보고 손으로 적었다.

use std::time::Duration;

use common::{bytes, call, free_udp_port, running};
use fieldmock_engine::client::Failure;
use fieldmock_engine::poll::Poll;
use serde_json::{Value as Json, json};
use tokio::net::UdpSocket;

mod common;

struct Client(UdpSocket);

impl Client {
    async fn new(port: u16) -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        socket.connect(("127.0.0.1", port)).await.unwrap();
        Client(socket)
    }

    async fn ask(&self, request: &str, expected: &str) {
        self.0.send(&bytes(request)).await.unwrap();
        let mut buffer = [0u8; 2048];
        let size = tokio::time::timeout(Duration::from_secs(5), self.0.recv(&mut buffer))
            .await
            .unwrap_or_else(|_| panic!("no answer to {request}"))
            .unwrap();
        assert_eq!(buffer[..size], bytes(expected), "{:02X?}", &buffer[..size]);
    }
}

fn map() -> Json {
    json!({"id": "ahu", "name": "AHU", "family": "bacnet", "points": [
        {"name": "supply", "at": "AI:1", "type": "float32", "source": {"kind": "fixed", "value": 12.5}},
        {"name": "setpoint", "at": "AV:1", "type": "float32"},
        {"name": "sealed", "at": "AV:2", "type": "float32", "access": "r"}
    ]})
}

#[tokio::test]
async fn read_write_and_read_again() {
    let port = free_udp_port();
    let options = json!({"deviceInstance": 77});
    let (_dir, engine) = running(map(), json!({"protocol": "bacnet", "port": port, "options": options})).await;
    let client = Client::new(port).await;

    client
        .ask(
            "81 0B 00 08 01 00 10 08",
            "81 0A 00 14 01 00 10 00 C4 02 00 00 4D 22 05 C4 91 03 21 00",
        )
        .await;
    let supply = "81 0A 00 11 01 04 00 05 01 0C 0C 00 00 00 01 19 55";
    client
        .ask(supply, "81 0A 00 17 01 00 30 01 0C 0C 00 00 00 01 19 55 3E 44 41 48 00 00 3F")
        .await;
    call(&engine, "write_point", json!({"device": "d1", "point": "supply", "value": 1.0})).await;
    client
        .ask(supply, "81 0A 00 17 01 00 30 01 0C 0C 00 00 00 01 19 55 3E 44 3F 80 00 00 3F")
        .await;

    let write = |instance: &str| format!("81 0A 00 18 01 04 00 05 02 0F 0C 00 80 00 {instance} 19 55 3E 44 41 AC 00 00 3F");
    client.ask(&write("01"), "81 0A 00 09 01 00 20 02 0F").await;
    client
        .ask(
            "81 0A 00 11 01 04 00 05 03 0C 0C 00 80 00 01 19 55",
            "81 0A 00 17 01 00 30 03 0C 0C 00 80 00 01 19 55 3E 44 41 AC 00 00 3F",
        )
        .await;
    client.ask(&write("02"), "81 0A 00 0D 01 00 50 02 0F 91 02 91 28").await;
    client.ask(&write("03"), "81 0A 00 0D 01 00 50 02 0F 91 01 91 1F").await;
    // 가장 작은 APDU(50바이트)만 받는 상대에게는 객체의 모든 속성을 보낼 수 없다
    client
        .ask(
            "81 0A 00 13 01 04 00 00 04 0E 0C 00 00 00 01 1E 09 08 1F",
            "81 0A 00 09 01 00 71 04 04",
        )
        .await;

    let frames = call(&engine, "get_frames", json!({"after": 0, "device": "d1"})).await;
    let frames = frames["frames"].as_array().unwrap();
    assert_eq!(frames.len(), 8);
    assert_eq!(frames[1]["summary"], "ReadProperty AI:1 property 85");
    assert_eq!(frames[5]["exception"], 40);
    assert_eq!(frames[7]["exception"], 4);
}

#[tokio::test]
async fn broken_datagrams_are_dropped_and_the_next_request_is_answered() {
    let port = free_udp_port();
    let (_dir, engine) = running(map(), json!({"protocol": "bacnet", "port": port})).await;
    let client = Client::new(port).await;
    let valid = bytes("81 0A 00 11 01 04 00 05 01 0C 0C 00 00 00 01 19 55");
    for size in 0..valid.len() {
        client.0.send(&valid[..size]).await.unwrap();
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let frames = call(&engine, "get_frames", json!({"after": 0})).await;
    let frames = frames["frames"].as_array().unwrap();
    assert_eq!(frames.iter().filter(|frame| frame["problem"] == "malformed").count(), valid.len());
    let mut seed = 1u32;
    for round in 0..1000 {
        let mut noise: Vec<u8> = (0..40)
            .map(|_| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                (seed >> 16) as u8
            })
            .collect();
        // 머리가 맞아야 안쪽 해석까지 간다
        noise[..6].copy_from_slice(&[0x81, 0x0a, 0, 40, 1, 0]);
        noise[6..10].copy_from_slice(&[0, 5, 1, [12, 14, 15][round % 3]]);
        client.0.send(&noise).await.unwrap();
        if round % 50 == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    // 앞의 요청에 대한 거부 응답을 모두 비운다
    let mut buffer = [0u8; 2048];
    while let Ok(received) = tokio::time::timeout(Duration::from_millis(500), client.0.recv(&mut buffer)).await {
        received.unwrap();
    }
    client
        .ask(
            "81 0A 00 11 01 04 00 05 01 0C 0C 00 00 00 01 19 55",
            "81 0A 00 17 01 00 30 01 0C 0C 00 00 00 01 19 55 3E 44 41 48 00 00 3F",
        )
        .await;
}

#[tokio::test]
async fn the_built_in_client_reads_and_writes() {
    let port = free_udp_port();
    let map = json!({"id": "ahu", "name": "AHU", "family": "bacnet", "points": [
        {"name": "supply", "at": "AI:1", "type": "float32", "source": {"kind": "fixed", "value": 12.5}},
        {"name": "speed", "at": "AV:1", "type": "uint16", "scale": 0.1, "source": {"kind": "fixed", "value": 45.6}},
        {"name": "minus", "at": "AO:3", "type": "int32", "source": {"kind": "fixed", "value": -70000}},
        {"name": "fan", "at": "BO:1", "type": "bool"},
        {"name": "mode", "at": "MSV:1", "type": "uint8", "source": {"kind": "fixed", "value": 3}},
        {"name": "sealed", "at": "AV:2", "type": "float32", "access": "r"}
    ]});
    let (dir, engine) = running(map, json!({"protocol": "bacnet", "port": port})).await;
    let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
    for (name, value) in [
        ("supply", "12.5"),
        ("speed", "45.6"),
        ("minus", "-70000"),
        ("fan", "false"),
        ("mode", "3"),
    ] {
        let index = poll.find(name).unwrap();
        assert_eq!(poll.read(index).await.unwrap().value.to_string(), value, "{name}");
    }
    for (name, value) in [("speed", "7.3"), ("minus", "12"), ("fan", "true"), ("mode", "200")] {
        let index = poll.find(name).unwrap();
        let raw = poll.encode(index, value).unwrap();
        poll.write(index, raw).await.unwrap();
        assert_eq!(poll.read(index).await.unwrap().value.to_string(), value, "{name}");
    }
    let can = |name: &str| poll.unlockable(&poll.points()[poll.find(name).unwrap()]);
    assert!(!can("supply") && can("sealed") && can("fan"));
    let sealed = poll.find("sealed").unwrap();
    assert_eq!(poll.write(sealed, vec![0, 0]).await.err(), Some(Failure::Exception(40)));
    call(&engine, "stop_device", json!({"id": "d1"})).await;
    assert!(poll.read(0).await.is_err());
    call(&engine, "start_device", json!({"id": "d1"})).await;
    assert!(poll.read(0).await.is_ok());
}
