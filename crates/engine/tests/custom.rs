//! 사용자 정의 프레임을 소켓으로 직접 읽고 쓴다. 기대하는 바이트는 손으로 계산했다.

mod common;

use std::time::Duration;

use common::{bytes, call, free_tcp_port, free_udp_port, running, workspace};
use fieldmock_engine::Origin;
use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(5);

fn map() -> Json {
    json!({"id": "frame", "name": "Frame", "family": "custom", "points": [
        {"name": "speed", "at": "0", "type": "uint16", "source": {"kind": "fixed", "value": 0x1234}},
        {"name": "temp", "at": "2", "type": "int16", "scale": 0.1, "source": {"kind": "fixed", "value": 25.0}},
        {"name": "run", "at": "4.3", "type": "bool", "source": {"kind": "fixed", "value": true}},
        {"name": "serial", "at": "5", "type": "uint8", "access": "r", "source": {"kind": "fixed", "value": 7}}
    ]})
}

fn options() -> Json {
    json!({"header": "AA 55", "trailer": "0D 0A", "checksum": "sum8", "match": "01 03", "requestLength": 4, "writes": true})
}

// AA+55+12+34+00+FA+08+07 = 0x24E
const FRAME: &str = "aa55 1234 00fa 08 07 4e 0d0a";

async fn read(stream: &mut TcpStream, count: usize) -> Vec<u8> {
    let mut buffer = vec![0; count];
    timeout(WAIT, stream.read_exact(&mut buffer)).await.expect("no answer").unwrap();
    buffer
}

async fn ask(stream: &mut TcpStream, request: &str, count: usize) -> Vec<u8> {
    stream.write_all(&bytes(request)).await.unwrap();
    read(stream, count).await
}

#[tokio::test]
async fn a_client_reads_writes_and_reads_again_over_tcp() {
    let port = free_tcp_port();
    let (_dir, engine) = running(map(), json!({"protocol": "custom-tcp", "port": port, "options": options()})).await;
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    assert_eq!(ask(&mut stream, "01030000", 11).await, bytes(FRAME));

    // speed 5, temp 1.0, run 꺼짐. 읽기 전용 serial 에 보낸 09 는 무시된다. AA+55+05+0A+09 = 0x117
    let written = ask(&mut stream, "aa55 0005 000a 00 09 17 0d0a", 11).await;
    assert_eq!(written, bytes("aa55 0005 000a 00 07 15 0d0a"));
    assert_eq!(ask(&mut stream, "01030000", 11).await, written);

    call(&engine, "write_point", json!({"device": "d1", "point": "speed", "value": 0x0102})).await;
    assert_eq!(ask(&mut stream, "01030000", 11).await, bytes("aa55 0102 000a 00 07 13 0d0a"));

    // 붙어서 온 요청 둘과 나뉘어 온 요청
    assert_eq!(ask(&mut stream, "01030000 01030000", 22).await.len(), 22);
    stream.write_all(&bytes("01")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(ask(&mut stream, "030000", 11).await.len(), 11);

    let frames = call(&engine, "get_frames", json!({})).await.to_string();
    assert!(frames.contains("1 read-only left as they were"), "{frames}");
}

#[tokio::test]
async fn broken_frames_get_no_answer_and_say_why_in_the_log() {
    let port = free_tcp_port();
    let (_dir, engine) = running(map(), json!({"protocol": "custom-tcp", "port": port, "options": options()})).await;
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    // 틀린 체크섬, 모르는 머리, 잘린 요청
    stream.write_all(&bytes("aa55 0005 000a 00 09 18 0d0a")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    stream.write_all(&bytes("77")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    stream.write_all(&bytes("0103")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(900)).await;
    // 버려진 프레임 뒤의 요청에 답하고 값은 그대로다
    assert_eq!(ask(&mut stream, "01030000", 11).await, bytes(FRAME));
    let frames = call(&engine, "get_frames", json!({})).await.to_string();
    for expected in [
        "the checksum at byte 8 is 18, expected 17",
        "the frame does not start with the request prefix 01 03 or the header AA 55",
        "the frame has 2 bytes, expected 4",
    ] {
        assert!(frames.contains(expected), "{expected}: {frames}");
    }

    let mut noise = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut seed = 7u32;
    let junk: Vec<u8> = (0..1000)
        .map(|_| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 16) as u8
        })
        .collect();
    noise.write_all(&junk).await.unwrap();
    drop(noise);
    assert_eq!(ask(&mut stream, "01030000", 11).await, bytes(FRAME));
}

#[tokio::test]
async fn push_mode_sends_on_a_timer_and_takes_writes() {
    let port = free_tcp_port();
    let options = json!({"mode": "push", "intervalMs": 30, "header": "AA 55", "trailer": "0D 0A", "checksum": "sum8", "writes": true});
    let (_dir, _engine) = running(map(), json!({"protocol": "custom-tcp", "port": port, "options": options})).await;
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    assert_eq!(read(&mut stream, 11).await, bytes(FRAME));
    assert_eq!(read(&mut stream, 11).await, bytes(FRAME));
    stream.write_all(&bytes("aa55 0005 000a 00 09 17 0d0a")).await.unwrap();
    let changed = bytes("aa55 0005 000a 00 07 15 0d0a");
    timeout(WAIT, async { while read(&mut stream, 11).await != changed {} })
        .await
        .unwrap();
}

#[tokio::test]
async fn udp_answers_the_sender_and_pushes_to_one_address() {
    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut buffer = [0u8; 100];
    let port = free_udp_port();
    let (_dir, _engine) = running(map(), json!({"protocol": "custom-udp", "port": port, "options": options()})).await;
    // 답이 없는 셋: 짧은 요청, 긴 요청, 빈 데이터그램
    for request in ["0103", "010300000000", "", "01030000"] {
        client.send_to(&bytes(request), ("127.0.0.1", port)).await.unwrap();
    }
    let count = timeout(WAIT, client.recv(&mut buffer)).await.unwrap().unwrap();
    assert_eq!(buffer[..count], bytes(FRAME));
    client
        .send_to(&bytes("aa55 0005 000a 00 09 17 0d0a"), ("127.0.0.1", port))
        .await
        .unwrap();
    let count = timeout(WAIT, client.recv(&mut buffer)).await.unwrap().unwrap();
    assert_eq!(buffer[..count], bytes("aa55 0005 000a 00 07 15 0d0a"));

    let options = json!({"mode": "push", "intervalMs": 20, "pushTo": client.local_addr().unwrap().to_string(), "checksum": "crc16-modbus"});
    let (_dir, _engine) = running(
        map(),
        json!({"protocol": "custom-udp", "port": free_udp_port(), "options": options}),
    )
    .await;
    let count = timeout(WAIT, client.recv(&mut buffer)).await.unwrap().unwrap();
    assert_eq!((count, &buffer[..6]), (8, &bytes("1234 00fa 08 07")[..]));
}

#[tokio::test]
async fn wrong_settings_are_refused_when_the_device_is_saved_or_started() {
    let (_dir, engine) = workspace(map()).await;
    let save = |protocol: &str, options: Json| {
        let device = json!({"id": "d1", "name": "D1", "map": "frame", "protocol": protocol, "port": 9100, "options": options});
        json!({"create": true, "device": device})
    };
    for (protocol, options, expected) in [
        (
            "custom-tcp",
            json!({"header": "AA 5"}),
            "Header (hex): \"5\" has an odd number of digits",
        ),
        ("custom-udp", json!({"mode": "push"}), "push mode needs Push to"),
        (
            "custom-udp",
            json!({"mode": "push", "pushTo": "plc:1"}),
            "is not an IP address and a port",
        ),
        (
            "custom-udp",
            json!({"mode": "push", "pushTo": "192.0.2.1:9200"}),
            "sends to this computer only",
        ),
    ] {
        let error = engine.call("save_device", save(protocol, options), Origin::App).await.unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
    let port = free_tcp_port();
    let mut request = save("custom-tcp", json!({"bodyLength": 5}));
    request["device"]["port"] = json!(port);
    call(&engine, "save_device", request).await;
    let error = engine.call("start_device", json!({"id": "d1"}), Origin::App).await.unwrap_err();
    assert!(
        error.contains("serial uses body bytes 5 to 5, past the end of the frame"),
        "{error}"
    );
}
