//! FOCAS 서버에 소켓으로 붙어 읽는다. 프로토콜이 읽기 전용이라 쓰기 대신 `write_point` 로 바꾼 값을 다시 읽는다.

mod common;

use std::time::Duration;

use common::{bytes, call, free_tcp_port, running};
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
