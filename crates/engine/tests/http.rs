mod common;

use fieldmock_engine::client::Failure;
use fieldmock_engine::poll::Poll;
use std::time::Duration;

use common::{call, free_tcp_port, running, workspace};
use fieldmock_engine::Engine;
use rand::Rng;
use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

async fn device() -> (tempfile::TempDir, Engine, u16) {
    let port = free_tcp_port();
    let map = json!({"id": "line", "name": "Line", "family": "http", "points": [
        {"name": "temperature", "at": "/api/line1/temperature", "type": "float32", "unit": "C", "source": {"kind": "fixed", "value": 21.5}},
        {"name": "speed", "at": "/api/line1/speed", "type": "uint16", "source": {"kind": "fixed", "value": 1200}},
        {"name": "serial", "at": "/api/serial", "type": "uint64", "access": "r", "source": {"kind": "fixed", "value": 9007199254740993u64}},
        {"name": "온도", "at": "/온 도", "type": "int16"}
    ]});
    let (dir, engine) = running(map, json!({"protocol": "http", "port": port})).await;
    (dir, engine, port)
}

/// 요청 바이트를 그대로 보내고 접속이 끝날 때까지 읽는다.
async fn raw(port: u16, request: &[u8]) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let _ = stream.write_all(request).await;
    let mut out = Vec::new();
    let _ = timeout(Duration::from_secs(5), stream.read_to_end(&mut out))
        .await
        .expect("no answer");
    String::from_utf8_lossy(&out).into_owned()
}

async fn send(port: u16, method: &str, path: &str, headers: &str, body: &str) -> (u16, String, String) {
    let length = body.len();
    let request = format!("{method} {path} HTTP/1.1\r\n{headers}Content-Length: {length}\r\nConnection: close\r\n\r\n{body}");
    let text = raw(port, request.as_bytes()).await;
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    (head[9..12].parse().unwrap(), head.to_lowercase(), body.into())
}

const HOST: &str = "Host: 127.0.0.1\r\n";

#[tokio::test]
async fn points_are_read_written_and_listed() {
    let (_dir, engine, port) = device().await;
    let (status, head, body) = send(port, "GET", "/api/line1/temperature", HOST, "").await;
    assert_eq!(status, 200);
    assert!(
        head.contains("content-type: application/json") && !head.contains("access-control"),
        "{head}"
    );
    assert_eq!(
        body,
        r#"{"name":"temperature","path":"/api/line1/temperature","unit":"C","value":21.5}"#
    );

    let (status, _, body) = send(port, "PUT", "/api/line1/temperature", HOST, "-3.25").await;
    assert_eq!((status, body.contains(r#""value":-3.25"#)), (200, true));
    assert_eq!(send(port, "POST", "/api/line1/speed", HOST, r#"{"value": 900}"#).await.0, 200);
    call(&engine, "write_point", json!({"device": "d1", "point": "temperature", "value": 4})).await;
    let list: Json = serde_json::from_str(&send(port, "GET", "/api/line1/", HOST, "").await.2).unwrap();
    assert_eq!(list[0]["value"], 4.0);
    assert_eq!(list[1], json!({"name": "speed", "path": "/api/line1/speed", "value": 900}));
    assert_eq!(list.as_array().unwrap().len(), 2);
    let all: Json = serde_json::from_str(&send(port, "GET", "/", HOST, "").await.2).unwrap();
    assert_eq!(all.as_array().unwrap().len(), 4);
    assert!(send(port, "GET", "/api/serial", HOST, "").await.2.contains("9007199254740993"));
    assert_eq!(send(port, "GET", "/%EC%98%A8%20%EB%8F%84", HOST, "").await.0, 200);

    let (status, head, _) = send(port, "PUT", "/api/serial", HOST, "1").await;
    assert_eq!((status, head.contains("allow: get, head\r\n")), (405, true));
    for (method, path, body, expected) in [
        ("GET", "/api/line", "", 404),
        ("PUT", "/api/line1", "1", 404),
        ("PUT", "/api/line1/speed", "70000", 422),
        ("PUT", "/api/line1/speed", "\"fast\"", 422),
        ("PUT", "/api/line1/speed", "{", 400),
        ("PUT", "/api/line1/speed", "", 400),
        ("DELETE", "/api/line1/speed", "", 405),
        ("OPTIONS", "/api/line1/speed", "", 405),
        ("GET", "/%ff", "", 400),
    ] {
        assert_eq!(send(port, method, path, HOST, body).await.0, expected, "{method} {path} {body}");
    }
    let (status, _, body) = send(port, "HEAD", "/api/line1/speed", HOST, "").await;
    assert_eq!((status, body.as_str()), (200, ""));
    let log = call(&engine, "get_frames", json!({})).await.to_string();
    assert!(log.contains("PUT /api/line1/temperature → 200"), "{log}");
}

#[tokio::test]
async fn web_pages_of_other_sites_cannot_write() {
    let (_dir, _engine, port) = device().await;
    let local = format!("127.0.0.1:{port}");
    for (headers, expected) in [
        (format!("Host: {local}\r\n"), 200),
        (format!("Host: localhost:{port}\r\nOrigin: http://localhost:{port}\r\n"), 200),
        (format!("Host: {local}\r\nOrigin: http://evil.example\r\n"), 403),
        (format!("Host: {local}\r\nOrigin: null\r\n"), 403),
        (format!("Host: {local}\r\nOrigin: http://localhost:3000\r\n"), 403),
        (format!("Host: evil.example:{port}\r\n"), 403),
        (format!("Host: evil.example:{port}\r\nOrigin: http://evil.example:{port}\r\n"), 403),
        (String::new(), 403),
    ] {
        for method in ["PUT", "POST"] {
            let headers = format!("{headers}Content-Type: text/plain\r\n");
            assert_eq!(
                send(port, method, "/api/line1/speed", &headers, "5").await.0,
                expected,
                "{method} {headers}"
            );
        }
    }
    let absolute = send(port, "PUT", "http://evil.example/api/line1/speed", HOST, "5").await;
    assert_eq!(absolute.0, 403);
    let (status, _, body) = send(port, "GET", "/api/line1/speed", "Host: evil.example\r\n", "").await;
    assert_eq!((status, body.contains(":5}")), (200, true));
}

#[tokio::test]
async fn damaged_requests_do_not_stop_the_server() {
    let (_dir, engine, port) = device().await;
    let chunked = b"PUT /api/line1/speed HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n1\r\n4\r\n1\r\n2\r\n0\r\n\r\n";
    assert!(raw(port, chunked).await.contains(r#""value":42"#));
    let (status, _, _) = send(port, "PUT", "/api/line1/speed", HOST, &"1".repeat(70_000)).await;
    assert_eq!(status, 413);
    for bad in [
        &b"PUT /api/line1/speed HTTP/1.1\r\nHost: a\r\nContent-Length: x\r\n\r\n"[..],
        b"PUT /api/line1/speed HTTP/1.1\r\nHost: a\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n1",
        b"\r\n\r\n\r\n GET\r\n\r\n",
        b"\x16\x03\x01\x02\x00\x01\x00\x01\xfc\x03\x03\r\n\r\n",
    ] {
        assert!(raw(port, bad).await.starts_with("HTTP/1.1 400"), "{}", bad.escape_ascii());
    }
    for _ in 0..1000 {
        let mut noise = vec![0u8; 60];
        rand::rng().fill(&mut noise[..]);
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let _ = stream.write_all(&noise).await;
    }
    // 아직 보내지 않은 본문을 기다리는 접속도 기기를 멈추면 끊긴다
    let mut waiting = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    waiting
        .write_all(b"PUT /api/line1/speed HTTP/1.1\r\nHost: localhost\r\nContent-Length: 9\r\n\r\n1")
        .await
        .unwrap();
    assert_eq!(send(port, "GET", "/api/line1/speed", HOST, "").await.0, 200);
    call(&engine, "stop_device", json!({"id": "d1"})).await;
    let mut rest = Vec::new();
    let ended = timeout(Duration::from_secs(5), waiting.read_to_end(&mut rest)).await;
    assert!(ended.is_ok() && rest.is_empty());
    call(&engine, "start_device", json!({"id": "d1"})).await;
    assert_eq!(send(port, "GET", "/api/line1/speed", HOST, "").await.0, 200);
}

#[tokio::test]
async fn paths_are_checked() {
    let (_dir, engine) = workspace(json!({"id": "m", "name": "M", "family": "http", "points": []})).await;
    for (at, good) in [
        ("/a/b", true),
        ("a", false),
        ("/", false),
        ("/a/", false),
        ("/a//b", false),
        ("/a?b", false),
        ("/../a", false),
    ] {
        let map = json!({"id": "m", "name": "M", "family": "http", "points": [{"name": "p", "at": at, "type": "uint16"}]});
        let issues = call(&engine, "check_map", json!({"map": map})).await;
        assert_eq!(issues["issues"].as_array().unwrap().is_empty(), good, "{at}");
    }
}

#[tokio::test]
async fn the_built_in_client_reads_and_writes() {
    let fixed = |value: Json| json!({"kind": "fixed", "value": value});
    let port = free_tcp_port();
    let map = json!({"id": "line", "name": "Line", "family": "http", "points": [
        {"name": "temperature", "at": "/api/온도 1", "type": "float32", "source": fixed(json!(21.5))},
        {"name": "speed", "at": "/api/speed", "type": "int16", "scale": 0.1, "source": fixed(json!(-45.6))},
        {"name": "total", "at": "/api/total", "type": "uint64", "source": fixed(json!(u64::MAX))},
        {"name": "running", "at": "/api/running", "type": "bool", "source": fixed(json!(true))},
        {"name": "label", "at": "/api/label", "type": "string", "length": 12, "source": fixed(json!("펌프 1"))},
        {"name": "sealed", "at": "/api/sealed", "type": "uint16", "access": "r"}
    ]});
    let (dir, engine) = running(map, json!({"protocol": "http", "port": port})).await;
    let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
    for (name, value) in [
        ("temperature", "21.5"),
        ("speed", "-45.6"),
        ("total", "18446744073709551615"),
        ("running", "true"),
        ("label", "펌프 1"),
    ] {
        let index = poll.find(name).unwrap();
        assert_eq!(poll.read(index).await.unwrap().value.to_string(), value, "{name}");
    }
    for (name, value) in [
        ("temperature", "-3.25"),
        ("speed", "12.3"),
        ("total", "7"),
        ("running", "false"),
        ("label", "ab"),
    ] {
        let index = poll.find(name).unwrap();
        let raw = poll.encode(index, value).unwrap();
        poll.write(index, raw).await.unwrap();
        assert_eq!(poll.read(index).await.unwrap().value.to_string(), value, "{name}");
    }
    let sealed = poll.find("sealed").unwrap();
    assert_eq!(poll.write(sealed, vec![1]).await.err(), Some(Failure::Status("405".into())));
    call(&engine, "stop_device", json!({"id": "d1"})).await;
    assert!(poll.read(0).await.is_err());
    call(&engine, "start_device", json!({"id": "d1"})).await;
    assert!(poll.read(0).await.is_ok());
}
