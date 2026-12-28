//! 프로토콜 시험이 함께 쓰는 도구. `mod common;` 으로 가져다 쓴다.
#![allow(dead_code)]

use fieldmock_engine::{Engine, Origin};
use serde_json::{Value as Json, json};
use tempfile::TempDir;

pub fn free_tcp_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

pub fn free_udp_port() -> u16 {
    std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

pub async fn call(engine: &Engine, method: &str, params: Json) -> Json {
    engine
        .call(method, params, Origin::App)
        .await
        .unwrap_or_else(|error| panic!("{method}: {error}"))
}

/// 빈 작업 폴더에 맵 하나를 저장한다.
pub async fn workspace(map: Json) -> (TempDir, Engine) {
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::open(dir.path()).unwrap();
    call(&engine, "save_map", json!({"map": map, "create": true})).await;
    (dir, engine)
}

/// 맵 하나와 그 맵으로 도는 기기 `d1` 을 만들어 시작한다. `device` 에는 `protocol`, `port`, `options` 등을 적는다.
pub async fn running(map: Json, device: Json) -> (TempDir, Engine) {
    let id = map["id"].clone();
    let (dir, engine) = workspace(map).await;
    let mut config = json!({"id": "d1", "name": "D1", "map": id});
    for (key, value) in device.as_object().into_iter().flatten() {
        config[key] = value.clone();
    }
    call(&engine, "save_device", json!({"create": true, "device": config})).await;
    call(&engine, "start_device", json!({"id": "d1"})).await;
    (dir, engine)
}

pub fn bytes(hex: &str) -> Vec<u8> {
    let digits: Vec<u8> = hex.bytes().filter(u8::is_ascii_hexdigit).collect();
    digits
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}
