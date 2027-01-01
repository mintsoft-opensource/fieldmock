//! 연속 출력 프레임을 상태 바이트의 비트 표(COM-570 기술 설명서 D.3.12, 표 G-2~G-4)로 손으로 만든 것과 견준다.

mod common;

use std::time::Duration;

use common::{call, free_tcp_port, running};
use fieldmock_engine::Engine;
use fieldmock_engine::poll::Poll;
use serde_json::{Value as Json, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

async fn start(options: Json) -> (TempDir, Engine, TcpStream) {
    let map = json!({"id": "scale", "name": "Scale", "family": "toledo", "points": [
        {"name": "gross", "at": "gross", "type": "int32", "scale": 0.01, "access": "r"},
        {"name": "tare", "at": "tare", "type": "int32", "scale": 0.01},
        {"name": "motion", "at": "motion", "type": "bool"},
        {"name": "overload", "at": "overload", "type": "bool"}
    ]});
    let port = free_tcp_port();
    let (dir, engine) = running(map, json!({"protocol": "toledo", "port": port, "options": options})).await;
    (dir, engine, TcpStream::connect(("127.0.0.1", port)).await.unwrap())
}

async fn set(engine: &Engine, values: Json) {
    for (point, value) in values.as_object().unwrap() {
        call(engine, "write_point", json!({"device": "d1", "point": point, "value": value})).await;
    }
}

/// 값을 바꾼 뒤 `want` 가 흘러나올 때까지 프레임을 읽는다.
async fn until(stream: &mut TcpStream, want: &[u8]) {
    let mut frame = vec![0; want.len()];
    let found = timeout(Duration::from_secs(3), async {
        while frame != want {
            stream.read_exact(&mut frame).await.unwrap();
        }
    });
    if found.await.is_err() {
        panic!("last frame {frame:02X?}, wanted {want:02X?}");
    }
}

#[tokio::test]
async fn frames_match_the_status_tables() {
    let (_dir, engine, mut scale) = start(json!({"intervalMs": 20})).await;
    // SWA: 소수 2자리(100), 증분 1(01), 비트 5 → 0x2C. SWB: kg → 0x30. SWC → 0x20. 검사 글자는 따로 계산했다
    set(&engine, json!({"gross": 12.34})).await;
    until(&mut scale, b"\x02\x2c\x30\x20  1234     0\x0d\x1b").await;
    // 용기 2.00 을 빼면 순중량, 움직임
    set(&engine, json!({"tare": 2.0, "motion": true})).await;
    until(&mut scale, b"\x02\x2c\x39\x20  1034   200\x0d\x72").await;
    // 음수와 범위 초과
    set(&engine, json!({"gross": -1.5, "tare": 0, "motion": false, "overload": true})).await;
    until(&mut scale, b"\x02\x2c\x36\x20   150     0\x0d\x29").await;
    set(&engine, json!({"gross": 123456.78, "overload": false})).await;
    until(&mut scale, b"\x02\x2c\x34\x20999999     0\x0d\x4b").await;
}

#[tokio::test]
async fn options_change_the_frame_and_input_is_ignored() {
    let options = json!({"intervalMs": 20, "checksum": false, "unit": "t", "increment": "5"});
    let (_dir, engine, mut scale) = start(options).await;
    set(&engine, json!({"gross": 7})).await;
    scale.write_all(&[0xff; 1000]).await.unwrap();
    until(&mut scale, b"\x02\x3c\x30\x22   700     0\x0d").await;
    until(&mut scale, b"\x02\x3c\x30\x22   700     0\x0d").await;
    let log = call(&engine, "get_frames", json!({"limit": 1000})).await;
    let last = log["frames"].as_array().unwrap().last().unwrap().clone();
    assert_eq!((last["device"].as_str(), last["summary"].as_str()), (Some("d1"), Some("7.00 t")));
}

#[tokio::test]
async fn only_the_known_fields_are_accepted() {
    let (_dir, engine, _scale) = start(json!({})).await;
    let map = json!({"id": "x", "name": "X", "family": "toledo", "points": [
        {"name": "a", "at": "net", "type": "int32"},
        {"name": "b", "at": "motion", "type": "int32"},
        {"name": "c", "at": "gross", "type": "float32"},
        {"name": "d", "at": "gross", "type": "float32"}
    ]});
    let checked = call(&engine, "check_map", json!({"map": map})).await;
    let codes: Vec<&str> = checked["issues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|issue| issue["code"].as_str().unwrap())
        .collect();
    assert_eq!(codes, ["at", "at", "overlap"]);
}

#[tokio::test]
async fn the_built_in_client_reads_the_stream() {
    for options in [
        json!({"intervalMs": 20}),
        json!({"intervalMs": 300, "checksum": false, "unit": "lb"}),
    ] {
        let (dir, engine, _scale) = start(options).await;
        let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
        for (values, want) in [
            (
                json!({"gross": 12.34, "tare": 2.05, "motion": true}),
                ["12.34", "2.05", "true", "false"],
            ),
            (
                json!({"gross": -1.5, "tare": 0, "motion": false, "overload": true}),
                ["-1.5", "0", "false", "true"],
            ),
        ] {
            set(&engine, values).await;
            tokio::time::sleep(Duration::from_millis(700)).await;
            for (index, want) in want.into_iter().enumerate() {
                assert_eq!(poll.read(index).await.unwrap().value.to_string(), want, "{index}");
                assert!(poll.frames[0].0.is_empty() && poll.frames[0].1.len() >= 17);
            }
        }
        assert!(!poll.unlockable(&poll.points()[1]));
        call(&engine, "stop_device", json!({"id": "d1"})).await;
        assert!(poll.read(0).await.is_err());
        call(&engine, "start_device", json!({"id": "d1"})).await;
        assert!(poll.read(0).await.is_ok());
    }
}
