//! 여러 프로토콜에 걸친 약속: 비밀은 로그에 남지 않고, 도구는 밖에 닿지 못하고, 상대가 메모리를 늘릴 수 없다.

mod common;

use std::time::Duration;

use common::{bytes, call, free_tcp_port, running, workspace};
use fieldmock_engine::Origin;
use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

async fn exchange(port: u16, request: &[u8]) -> Vec<u8> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.write_all(request).await.unwrap();
    let mut reply = Vec::new();
    let _ = timeout(Duration::from_secs(5), stream.read_to_end(&mut reply))
        .await
        .expect("still open");
    reply
}

fn tags(family: &str, points: Json) -> Json {
    json!({"id": "m", "name": "M", "family": family, "points": points})
}

#[tokio::test]
async fn a_refused_mqtt_login_leaves_no_password_in_the_log() {
    let port = free_tcp_port();
    let map = tags("mqtt", json!([{"name": "t", "at": "a/t", "type": "float32"}]));
    let options = json!({"username": "u", "password": "secret"});
    let (_dir, engine) = running(map, json!({"protocol": "mqtt", "port": port, "options": options})).await;
    // 버전 5 라서 거절되는 접속
    let reply = exchange(port, b"\x10\x18\x00\x04MQTT\x05\xc2\x00\x3c\x00\x01c\x00\x01u\x00\x06secret").await;
    assert_eq!(reply, [0x20, 2, 0, 1]);
    let mut twice = b"\x10\x18\x00\x04MQTT\x04\xc2\x00\x3c\x00\x01c\x00\x01u\x00\x06secret".to_vec();
    twice.extend(twice.clone());
    assert_eq!(exchange(port, &twice).await[..4], [0x20, 2, 0, 0]);
    let frames = call(&engine, "get_frames", json!({"limit": 1000})).await.to_string();
    assert!(frames.contains("10 18 00 04 4D 51 54 54 05"), "{frames}");
    assert!(frames.contains("unreadable"), "{frames}");
    assert!(!frames.contains("73 65 63 72 65 74"), "{frames}");
}

#[tokio::test]
async fn a_tool_cannot_reach_the_network_through_variants() {
    let (_dir, engine) = workspace(tags("dds", json!([{"name": "t", "at": "temp", "type": "int32"}]))).await;
    let request = json!({"base": "m", "axes": [[{"op": "scale", "times": 10}]], "devices": {"port": 7000, "protocol": "dds"}});
    let error = engine.call("create_variants", request, Origin::Tool).await.unwrap_err();
    assert!(error.contains("only the FieldMock app"), "{error}");
    let snapshot = call(&engine, "snapshot", json!({})).await;
    assert_eq!(snapshot["devices"], json!([]));
    assert_eq!(snapshot["maps"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_long_path_is_cut_in_the_log() {
    let port = free_tcp_port();
    let (_dir, engine) = running(
        tags("http", json!([{"name": "t", "at": "/t", "type": "float32"}])),
        json!({"protocol": "http", "port": port}),
    )
    .await;
    let request = format!(
        "GET /{} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        "a".repeat(20_000)
    );
    exchange(port, request.as_bytes()).await;
    let frames = call(&engine, "get_frames", json!({})).await;
    let summary = frames["frames"][0]["summary"].as_str().unwrap();
    assert!(
        summary.starts_with("GET /aaa") && summary.chars().count() <= 301,
        "{}",
        summary.len()
    );
}

#[tokio::test]
async fn empty_s7_fragments_close_the_connection() {
    let port = free_tcp_port();
    let map = tags("s7", json!([{"name": "t", "at": "DB1.DBW0", "type": "uint16"}]));
    let (_dir, _engine) = running(map, json!({"protocol": "s7", "port": port})).await;
    let request = bytes("03000016 11E00000000100 C0010A C1020100 C2020102 03000007 02F000");
    assert_eq!(exchange(port, &request).await.len(), 22);
}

#[tokio::test]
async fn the_byte_order_makes_no_difference_where_values_travel_as_text() {
    let port = free_tcp_port();
    let point = json!([{"name": "count", "at": "/count", "type": "int32", "source": {"kind": "fixed", "value": 70000}}]);
    let (_dir, engine) = workspace(tags("http", point)).await;
    let request = json!({"base": "m", "axes": [[{"op": "order", "to": "CDAB"}]], "devices": {"port": port, "start": true}});
    let made = call(&engine, "create_variants", request).await;
    assert_eq!(made["startErrors"], json!([]));
    let device = &made["variants"][0]["device"]["id"];
    let report = call(&engine, "verify", json!({"reader": "m", "devices": [device]})).await;
    let row = &report["devices"][0]["rows"][0];
    assert_eq!(
        (&row["status"], &row["actual"], &row["causes"]),
        (&json!("match"), &json!("70000"), &json!([]))
    );
}

#[tokio::test]
async fn variants_that_cannot_work_are_not_saved() {
    let (dir, engine) = workspace(tags("mqtt", json!([{"name": "t", "at": "a/t", "type": "int32"}]))).await;
    let axes = json!([[{"op": "shift", "by": 1}, {"op": "scale", "times": 10}]]);
    let made = call(&engine, "create_variants", json!({"base": "m", "axes": axes})).await;
    let failed: Vec<bool> = made["variants"]
        .as_array()
        .unwrap()
        .iter()
        .map(|variant| variant["error"].is_string())
        .collect();
    assert_eq!(failed, [true, false]);
    assert_eq!(std::fs::read_dir(dir.path().join("maps")).unwrap().count(), 2);
    let request = json!({"base": "m", "axes": axes, "devices": {"port": 5000, "protocol": "s7"}});
    engine.call("create_variants", request, Origin::App).await.unwrap_err();
    assert_eq!(std::fs::read_dir(dir.path().join("maps")).unwrap().count(), 2);
}

#[tokio::test]
async fn one_object_written_in_two_ways_is_a_duplicate() {
    let (_dir, engine) = workspace(tags("mqtt", json!([]))).await;
    for (family, first, second) in [
        ("bacnet", "AI:1", "analog-input:01"),
        ("dnp3", "AI:0", "ai:0"),
        ("opcua", "ns=2;i=1001", "ns=2;i=01001"),
    ] {
        let points = json!([{"name": "a", "at": first, "type": "float32"}, {"name": "b", "at": second, "type": "float32"}]);
        let checked = call(&engine, "check_map", json!({"map": tags(family, points)})).await;
        assert!(checked["issues"].to_string().contains("overlap"), "{family}: {checked}");
    }
}

#[tokio::test]
async fn settings_that_would_be_ignored_are_refused() {
    let (_dir, engine) = workspace(tags("dlt698", json!([]))).await;
    let device = json!({"id": "d", "name": "D", "map": "m", "protocol": "dlt698", "port": 5000, "options": {"address": 201605190907u64}});
    let error = engine
        .call("save_device", json!({"device": device, "create": true}), Origin::App)
        .await
        .unwrap_err();
    assert!(error.contains("in quotes"), "{error}");
    let (_dir, engine) = workspace(tags("mewtocol", json!([]))).await;
    let device = json!({"id": "d", "name": "D", "map": "m", "protocol": "mewtocol", "port": 5000, "unitId": 120});
    let error = engine
        .call("save_device", json!({"device": device, "create": true}), Origin::App)
        .await
        .unwrap_err();
    assert!(error.contains("120 is outside"), "{error}");
}
