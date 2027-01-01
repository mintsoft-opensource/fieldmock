//! 사용자 정의 프레임을 소켓으로 직접 읽고 쓴다. 기대하는 바이트는 손으로 계산했다.

mod common;

use std::time::Duration;

use common::{bytes, call, free_tcp_port, free_udp_port, running, workspace};
use fieldmock_engine::Origin;
use fieldmock_engine::client::Failure;
use fieldmock_engine::poll::Poll;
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

async fn write(poll: &mut Poll, name: &str, value: &str) {
    let index = poll.find(name).unwrap();
    let raw = poll.encode(index, value).unwrap();
    poll.write(index, raw).await.unwrap();
}

async fn shown(poll: &mut Poll) -> Vec<String> {
    let mut values = Vec::new();
    for index in 0..poll.points().len() {
        values.push(poll.read(index).await.unwrap().value.to_string());
    }
    values
}

#[tokio::test]
async fn the_built_in_client_reads_and_writes() {
    for protocol in ["custom-tcp", "custom-udp"] {
        for push in [false, true] {
            let port = if protocol == "custom-tcp" {
                free_tcp_port()
            } else {
                free_udp_port()
            };
            let mut options = options();
            if push {
                options["mode"] = json!("push");
                options["intervalMs"] = json!(50);
                if protocol == "custom-udp" {
                    options["pushTo"] = json!(format!("127.0.0.1:{}", free_udp_port()));
                }
            }
            let (dir, engine) = running(map(), json!({"protocol": protocol, "port": port, "options": options})).await;
            let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
            assert_eq!(shown(&mut poll).await, ["4660", "25", "true", "7"], "{protocol} {push}");
            // 한 항목을 써도 나머지는 그대로다
            for (name, value, want) in [
                ("speed", "5", ["5", "25", "true", "7"]),
                ("temp", "-1.5", ["5", "-1.5", "true", "7"]),
                ("run", "false", ["5", "-1.5", "false", "7"]),
            ] {
                write(&mut poll, name, value).await;
                tokio::time::sleep(Duration::from_millis(100)).await;
                assert_eq!(shown(&mut poll).await, want, "{protocol} {push}");
            }
            // 시뮬레이터처럼 둘째 클라이언트가 함께 읽는다
            let mut second = Poll::open(dir.path(), "d1", None).unwrap();
            assert_eq!(shown(&mut second).await, shown(&mut poll).await);
            assert!(second.client.local().is_some());
            assert!(!poll.writable(&poll.points()[3]));
            call(&engine, "stop_device", json!({"id": "d1"})).await;
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(poll.read(0).await.is_err(), "{protocol} {push}");
            call(&engine, "start_device", json!({"id": "d1"})).await;
            assert!(poll.read(0).await.is_ok(), "{protocol} {push}");
        }
    }
}

#[tokio::test]
async fn the_built_in_client_only_writes_when_the_device_accepts_it() {
    let port = free_tcp_port();
    let (dir, _engine) = running(map(), json!({"protocol": "custom-tcp", "port": port, "options": {}})).await;
    let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
    assert_eq!(shown(&mut poll).await, ["4660", "25", "true", "7"]);
    assert!(poll.points().iter().all(|point| !poll.unlockable(point)));
}

/// 엔진 없이 정해 둔 바이트를 보내는 기기. 받은 것마다 `replies` 를 차례로 보내고 마지막 것은 되풀이한다
async fn puppet(port: u16, first: Vec<u8>, replies: Vec<Vec<u8>>) {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let (first, replies) = (first.clone(), replies.clone());
            tokio::spawn(async move {
                stream.write_all(&first).await.unwrap();
                let mut buffer = [0; 256];
                let mut turn = 0;
                while let Ok(1..) = stream.read(&mut buffer).await {
                    let reply = &replies[turn.min(replies.len() - 1)];
                    turn += 1;
                    let _ = stream.write_all(reply).await;
                }
            });
        }
    });
}

async fn against(options: Json, first: &str, replies: &[&str]) -> (tempfile::TempDir, Poll) {
    let port = free_tcp_port();
    let (dir, engine) = running(map(), json!({"protocol": "custom-tcp", "port": port, "options": options})).await;
    call(&engine, "stop_device", json!({"id": "d1"})).await;
    puppet(port, bytes(first), replies.iter().map(|reply| bytes(reply)).collect()).await;
    let poll = Poll::open(dir.path(), "d1", None).unwrap();
    (dir, poll)
}

#[tokio::test]
async fn the_built_in_client_finds_the_next_frame_after_joining_in_the_middle() {
    let mut options = options();
    options["mode"] = json!("push");
    options["intervalMs"] = json!(1000);
    let (_dir, mut poll) = against(options.clone(), &format!("fa 08 07 4e 0d0a {FRAME}"), &[""]).await;
    assert_eq!(poll.read(0).await.unwrap().value.to_string(), "4660");
    // 맞는 프레임이 하나도 없으면 이유를 알린다
    let (_dir, mut poll) = against(options, &"00".repeat(40), &[""]).await;
    let error = format!("{:?}", poll.read(0).await.err());
    assert!(error.contains("does not start with the header AA 55"), "{error}");
}

#[tokio::test]
async fn the_built_in_client_recovers_from_a_reply_of_another_length() {
    let long = format!("{FRAME} 01 02 03");
    let (_dir, mut poll) = against(options(), "", &[&long]).await;
    for _ in 0..3 {
        assert_eq!(poll.read(0).await.unwrap().value.to_string(), "4660");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_write_that_the_device_did_not_take_fails() {
    let (_dir, mut poll) = against(options(), "", &[FRAME]).await;
    let raw = poll.encode(0, "5").unwrap();
    let error = format!("{:?}", poll.write(0, raw).await.err());
    assert!(error.contains("the device did not take the value"), "{error}");
}

/// 접속한 뒤 한 간격이 지나야 첫 프레임을 보내는 기기
#[tokio::test]
async fn a_slow_first_frame_is_waited_for_over_several_reads() {
    let port = free_tcp_port();
    let mut options = options();
    options["mode"] = json!("push");
    options["intervalMs"] = json!(14_000);
    let (dir, engine) = running(map(), json!({"protocol": "custom-tcp", "port": port, "options": options})).await;
    call(&engine, "stop_device", json!({"id": "d1"})).await;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(14)).await;
                let _ = stream.write_all(&bytes(FRAME)).await;
                std::future::pending::<()>().await;
            });
        }
    });
    let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
    assert!(matches!(poll.read(0).await, Err(Failure::Timeout)));
    assert_eq!(poll.read(0).await.unwrap().value.to_string(), "4660");
}

#[tokio::test]
async fn clients_of_a_slow_push_do_not_undo_each_other() {
    let port = free_tcp_port();
    let mut options = options();
    options["mode"] = json!("push");
    options["intervalMs"] = json!(60_000);
    let (dir, engine) = running(map(), json!({"protocol": "custom-tcp", "port": port, "options": options})).await;
    let mut first = Poll::open(dir.path(), "d1", None).unwrap();
    let mut second = Poll::open(dir.path(), "d1", None).unwrap();
    first.read(0).await.unwrap();
    second.read(0).await.unwrap();
    for (other, name, value) in [(false, "speed", "5"), (true, "temp", "-1.5"), (false, "run", "false")] {
        let poll = if other { &mut second } else { &mut first };
        let index = poll.find(name).unwrap();
        let raw = poll.encode(index, value).unwrap();
        let error = format!("{:?}", poll.write(index, raw).await.err());
        assert!(error.contains("has not reported it back"), "{error}");
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut fresh = Poll::open(dir.path(), "d1", None).unwrap();
    assert_eq!(shown(&mut fresh).await, ["5", "-1.5", "false", "7"]);
    drop(engine);
}

#[tokio::test]
async fn the_built_in_client_follows_a_changed_type() {
    let port = free_tcp_port();
    let (dir, engine) = running(map(), json!({"protocol": "custom-tcp", "port": port, "options": options()})).await;
    let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
    assert_eq!(poll.read(3).await.unwrap().value.to_string(), "7");
    let mut wider = map();
    wider["points"][3]["type"] = json!("uint32");
    call(&engine, "save_map", json!({"map": wider})).await;
    poll.reload(dir.path()).unwrap();
    assert_eq!(poll.read(3).await.unwrap().value.to_string(), "7");
}
