//! FOCAS 서버에 소켓으로 붙어 읽는다. 프로토콜이 읽기 전용이라 쓰기 대신 `write_point` 로 바꾼 값을 다시 읽는다.

mod common;

use std::time::Duration;

use common::{bytes, call, free_tcp_port, running};
use fieldmock_engine::client::Failure;
use fieldmock_engine::poll::Poll;
use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

const OPEN: &str = "a0a0a0a0 0001 0101 0002 0002";
const MACRO_500: &str = "a0a0a0a0 0001 2101 001e 0001 001c 0001 0001 0015 000001f4 000001f4 000000000000000000000000";

fn map() -> Json {
    json!({"id": "cnc", "name": "CNC", "family": "focas", "points": [
        {"name": "count", "at": "macro:500", "type": "float64", "source": {"kind": "fixed", "value": 12.5}},
        {"name": "tool", "at": "pmcD:10", "type": "uint16", "source": {"kind": "fixed", "value": 600}}
    ]})
}

async fn connect(port: u16) -> TcpStream {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    assert_eq!(ask(&mut stream, OPEN).await, bytes("a0a0a0a0 0004 0102 0000"));
    stream
}

async fn ask(stream: &mut TcpStream, request: &str) -> Vec<u8> {
    stream.write_all(&bytes(request)).await.unwrap();
    timeout(Duration::from_secs(5), async {
        let mut head = vec![0; 10];
        stream.read_exact(&mut head).await.unwrap();
        let mut body = vec![0; usize::from(u16::from_be_bytes([head[8], head[9]]))];
        stream.read_exact(&mut body).await.unwrap();
        [head, body].concat()
    })
    .await
    .expect("no answer")
}

#[tokio::test]
async fn a_client_reads_a_macro_and_sees_a_held_value() {
    let port = free_tcp_port();
    let (_dir, engine) = running(map(), json!({"protocol": "focas", "port": port})).await;
    let mut stream = connect(port).await;
    let answer = |value: &str| {
        bytes(&format!(
            "a0a0a0a0 0004 2102 001a 0001 0018 0001 0001 0015 000000000000 0008 {value}"
        ))
    };
    assert_eq!(ask(&mut stream, MACRO_500).await, answer("0000007d 000a 0001"));
    call(&engine, "write_point", json!({"device": "d1", "point": "count", "value": -3})).await;
    assert_eq!(ask(&mut stream, MACRO_500).await, answer("fffffffd 000a 0000"));

    // 맵에 없는 매크로 501 은 데이터 번호 오류(3)다
    let missing = MACRO_500.replace("000001f4", "000001f5");
    assert_eq!(
        ask(&mut stream, &missing).await,
        bytes("a0a0a0a0 0004 2102 0012 0001 0010 0001 0001 0015 0003 00000000 0000")
    );
    // 알려진 쓰기 기능 0016 은 하지 않는다(1)
    let write = MACRO_500.replace("0001 0015", "0001 0016");
    assert_eq!(ask(&mut stream, &write).await[18..], bytes("0016 0001 00000000 0000")[..]);
    assert_eq!(ask(&mut stream, "a0a0a0a0 0001 0201 0000").await, bytes("a0a0a0a0 0004 0202 0000"));

    let frames = call(&engine, "get_frames", json!({})).await;
    let frames = frames["frames"].as_array().unwrap();
    assert!(
        frames
            .iter()
            .any(|frame| frame["summary"] == "macro 501-501" && frame["exception"] == 3)
    );
}

#[tokio::test]
async fn broken_frames_close_the_connection_and_the_next_client_is_served() {
    let port = free_tcp_port();
    let (_dir, _engine) = running(map(), json!({"protocol": "focas", "port": port})).await;
    let noise: String = (0..1000u32)
        .map(|n| format!("{:02x}", (n.wrapping_mul(2_654_435_761) >> 13) as u8))
        .collect();
    for (opened, request) in [
        (false, MACRO_500),
        (false, "a0a0a0a1 0001 0101 0002 0002"),
        (false, "a0a0a0a0 0001 0101 ffff"),
        (false, "a0a0a0a0 0001 1501 0004 00000001"),
        (true, "a0a0a0a0 0001 2101 0000"),
        (true, "a0a0a0a0 0001 2101 0008 0001 ffff 0001 0001"),
        (true, "a0a0a0a0 0001 2101 0004 ffff 0000"),
        (false, noise.as_str()),
        (true, noise.as_str()),
    ] {
        let mut stream = if opened {
            connect(port).await
        } else {
            TcpStream::connect(("127.0.0.1", port)).await.unwrap()
        };
        stream.write_all(&bytes(request)).await.unwrap();
        let read = timeout(Duration::from_secs(5), stream.read(&mut [0; 16]))
            .await
            .expect("still open");
        assert!(!matches!(read, Ok(1..)), "{request}");
        ask(&mut connect(port).await, MACRO_500).await;
    }
    // 하위 요청의 인자가 모자라면 길이 오류(2)다
    let short = "a0a0a0a0 0001 2101 000a 0001 0008 0001 0001 0015";
    assert_eq!(ask(&mut connect(port).await, short).await[20..], bytes("0002 00000000 0000")[..]);
}

#[tokio::test]
async fn the_built_in_client_reads_every_kind_of_address() {
    let points = [
        ("macro:500", "float64", json!(-0.0625), "-0.0625"),
        ("param:6711", "int32", json!(-123_456), "-123456"),
        ("param:1320.2", "int16", json!(-200), "-200"),
        ("param:21", "uint16", json!(65535), "65535"),
        ("param:20", "uint8", json!(200), "200"),
        ("param:22", "uint32", json!(4_000_000_000_u32), "4000000000"),
        ("param:23", "bool", json!(true), "true"),
        ("diag:980.1", "int32", json!(-598_358), "-598358"),
        ("diag:981", "int16", json!(-3), "-3"),
        ("diag:982", "int8", json!(-3), "-3"),
        ("pmcR:100", "uint16", json!(600), "600"),
        ("pmcD:2204", "int32", json!(-70000), "-70000"),
        ("pmcD:2300", "float32", json!(1.1), "1.1"),
        ("pmcD:2310", "float64", json!(-2.5), "-2.5"),
        ("pmcG:43.5", "bool", json!(true), "true"),
        ("pmcG:43.4", "bool", json!(false), "false"),
        ("pmcD:10", "string", json!("abc"), "abc"),
        ("axis:2", "float64", json!(-0.001), "-0.001"),
        ("axis:1.machine", "float64", json!(10), "10"),
        ("status:run", "uint16", json!(3), "3"),
        ("status:edit", "uint16", json!(2), "2"),
        ("program:run", "int32", json!(1234), "1234"),
        ("program:main", "int32", json!(1000), "1000"),
        ("feed", "float64", json!(1500), "1500"),
        ("spindle", "float64", json!(8000), "8000"),
        ("alarm", "int32", json!(5), "5"),
        ("sequence", "int32", json!(70), "70"),
    ];
    let mut list: Vec<Json> = points
        .iter()
        .map(|(at, kind, value, _)| {
            let mut point = json!({"name": at, "at": at, "type": kind, "source": {"kind": "fixed", "value": value}});
            if *kind == "string" {
                point["length"] = json!(6);
            }
            point
        })
        .collect();
    for (at, kind, value) in [("param:30", "int16", -12.3), ("pmcD:20", "uint16", 45.6)] {
        list.push(json!({"name": at, "at": at, "type": kind, "scale": 0.1, "source": {"kind": "fixed", "value": value}}));
    }
    let map = json!({"id": "cnc", "name": "CNC", "family": "focas", "points": list});
    for cnc in ["31", "16"] {
        let device = json!({"protocol": "focas", "port": free_tcp_port(), "options": {"cnc": cnc}});
        let (dir, engine) = running(map.clone(), device).await;
        let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
        for (index, (at, .., want)) in points.iter().enumerate() {
            let read = poll.read(index).await.map(|read| read.value.to_string());
            assert_eq!(read.as_deref(), Ok(*want), "{at} {cnc}");
            assert!(!poll.unlockable(&poll.points()[index]));
        }
        assert_eq!(poll.read(points.len()).await.unwrap().value.to_string(), "-12.3");
        assert_eq!(poll.read(points.len() + 1).await.unwrap().value.to_string(), "45.6");
        // 공개된 분석의 요청과 같은 바이트다
        poll.read(0).await.unwrap();
        assert_eq!(poll.frames[0].0, bytes(MACRO_500));
        // 기기의 맵에서 빠진 번호
        let mut less = map.clone();
        less["points"].as_array_mut().unwrap().remove(0);
        call(&engine, "save_map", json!({"map": less})).await;
        assert_eq!(poll.read(0).await.err(), Some(Failure::Exception(3)));
        poll.client.close().await;
        call(&engine, "stop_device", json!({"id": "d1"})).await;
        assert!(poll.read(1).await.is_err());
        call(&engine, "start_device", json!({"id": "d1"})).await;
        assert!(poll.read(1).await.is_ok());
    }
}
