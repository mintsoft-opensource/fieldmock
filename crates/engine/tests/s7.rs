//! S7comm 기기를 띄우고 소켓으로 주고받은 바이트를 손으로 만든 벡터와 견준다.

mod common;

use common::{bytes, call, free_tcp_port, running};
use fieldmock_engine::Engine;
use fieldmock_engine::client::Failure;
use fieldmock_engine::poll::Poll;
use rand::{Rng, SeedableRng, rngs::StdRng};
use serde_json::json;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

// RFC 1006 과 ISO 8073 의 필드대로: TPDU 1024, 랙 0 슬롯 2
const CONNECT: &str = "03000016 11E00000000100 C0010A C1020100 C2020102";
const CONFIRM: &str = "03000016 11D00001000100 C0010A C1020100 C2020102";
const SETUP: &str = "03000019 02F080 32010000 0400 0008 0000 F000 0001 0001 01E0";
const SETUP_OK: &str = "0300001B 02F080 32030000 0400 0008 0000 0000 F000 0001 0001 01E0";

async fn device() -> (TempDir, Engine, u16) {
    let points = json!([
        {"name": "speed", "at": "DB1.DBD0", "type": "float32", "source": {"kind": "fixed", "value": 1.5}},
        {"name": "count", "at": "DB1.DBW4", "type": "int16"},
        {"name": "run", "at": "DB1.DBX6.0", "type": "bool"},
        {"name": "alarm", "at": "DB1.DBX6.3", "type": "bool", "access": "r", "source": {"kind": "fixed", "value": true}},
        {"name": "serial", "at": "DB1.DBW8", "type": "uint16", "access": "r", "source": {"kind": "fixed", "value": 4660}},
        {"name": "flag", "at": "MW10", "type": "uint16", "source": {"kind": "fixed", "value": 258}},
        {"name": "a", "at": "DB2.DBB0", "type": "string", "length": 250},
        {"name": "b", "at": "DB2.DBB250", "type": "string", "length": 250}
    ]);
    let port = free_tcp_port();
    let map = json!({"id": "plc", "name": "PLC", "family": "s7", "unmapped": "error", "points": points});
    let (dir, engine) = running(map, json!({"protocol": "s7", "port": port})).await;
    (dir, engine, port)
}

async fn receive(stream: &mut TcpStream) -> Vec<u8> {
    let mut reply = vec![0; 4];
    stream.read_exact(&mut reply).await.unwrap();
    reply.resize(usize::from(u16::from_be_bytes([reply[2], reply[3]])), 0);
    stream.read_exact(&mut reply[4..]).await.unwrap();
    reply
}

async fn ask(stream: &mut TcpStream, request: &str) -> Vec<u8> {
    stream.write_all(&bytes(request)).await.unwrap();
    receive(stream).await
}

async fn connect(port: u16) -> TcpStream {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    assert_eq!(ask(&mut stream, CONNECT).await, bytes(CONFIRM));
    assert_eq!(ask(&mut stream, SETUP).await, bytes(SETUP_OK));
    stream
}

/// S7 PDU 하나를 DT 로 싼다. 참조 번호는 1 이다.
fn job(params: &str, data: &str) -> String {
    let (params, data) = (params.replace(' ', ""), data.replace(' ', ""));
    let (p, d) = (params.len() / 2, data.len() / 2);
    format!("0300{:04X}02F08032010000 0001{p:04X}{d:04X}{params}{data}", 17 + p + d)
}

fn ack(params: &str, data: &str, error: &str) -> Vec<u8> {
    let (params, data) = (params.replace(' ', ""), data.replace(' ', ""));
    let (p, d) = (params.len() / 2, data.len() / 2);
    bytes(&format!(
        "0300{:04X}02F08032030000 0001{p:04X}{d:04X}{error}{params}{data}",
        19 + p + d
    ))
}

#[tokio::test]
async fn several_items_are_read_with_a_code_each() {
    let (_dir, _engine, port) = device().await;
    let mut stream = connect(port).await;
    // REAL DB1.0, BIT DB1.6.3, WORD M10, 없는 DB 9, DB1 의 없는 바이트 100, 타이머
    let items = "120A10080001000184000000 120A10010001000184000033 120A10040001000083000050 \
                 120A10020001000984000000 120A10020001000184000320 120A101D000100001D000000";
    let reply = ask(&mut stream, &job(&format!("0406{items}"), "")).await;
    let data = "FF0700043FC00000 FF0300010100 FF0400100102 0A000000 05000000 06000000";
    assert_eq!(reply, ack("0406", data, "0000"));
}

#[tokio::test]
async fn writes_are_accepted_or_refused_item_by_item() {
    let (_dir, engine, port) = device().await;
    let mut stream = connect(port).await;
    // INT DB1.4 = -2, BIT DB1.6.0 = 1, BIT DB1.6.3 (읽기 전용), WORD DB1.8 (읽기 전용), DB 9, 길이가 틀린 WORD
    let items = "120A10050001000184000020 120A10010001000184000030 120A10010001000184000033 \
                 120A10040001000184000040 120A10020001000984000000 120A10040001000184000020";
    let data = "00050010FFFE 000300010100 000300010000 00040010FFFF 000400080100 000400080100";
    // 마지막 항목은 채움 바이트가 없다
    let data = data.strip_suffix("00").unwrap();
    let reply = ask(&mut stream, &job(&format!("0506{items}"), data)).await;
    assert_eq!(reply, ack("0506", "FFFF03030A07", "0000"));
    let read = "0401 120A10020003000184000020";
    assert_eq!(ask(&mut stream, &job(read, "")).await, ack("0401", "FF040018FFFE09", "0000"));

    call(&engine, "write_point", json!({"device": "d1", "point": "count", "value": 7})).await;
    assert_eq!(ask(&mut stream, &job(read, "")).await, ack("0401", "FF040018000709", "0000"));
    let frames = call(&engine, "get_frames", json!({})).await;
    let last = frames["frames"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(
        (last["summary"].as_str(), last["device"].as_str()),
        (Some("read DB1.DBB4 x3"), Some("d1"))
    );
}

#[tokio::test]
async fn the_agreed_pdu_size_limits_both_directions() {
    let (_dir, _engine, port) = device().await;
    let mut stream = connect(port).await;
    let read = |count: u16| job(&format!("0401 120A1002{count:04X}000284000000"), "");
    // 14 + 4 + 462 = 480
    assert_eq!(ask(&mut stream, &read(462)).await.len(), 7 + 480);
    assert_eq!(ask(&mut stream, &read(463)).await, ack("04", "", "8500"));
    // 960 을 원해도 기기의 480 으로, 240 을 원하면 240 으로 정해진다
    let setup = |size: u16| format!("0300001902F08032010000040000080000F00000010001{size:04X}");
    assert_eq!(ask(&mut stream, &setup(960)).await[25..], [0x01, 0xe0]);
    assert_eq!(ask(&mut stream, &setup(240)).await[25..], [0, 240]);
    assert_eq!(ask(&mut stream, &read(222)).await.len(), 7 + 240);
    assert_eq!(ask(&mut stream, &read(223)).await, ack("04", "", "8500"));
}

#[tokio::test]
async fn long_replies_and_requests_may_span_several_tpdus() {
    let (_dir, _engine, port) = device().await;
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    // TPDU 128
    ask(&mut stream, "0300000E 09E00000000100 C00107").await;
    ask(&mut stream, SETUP).await;
    let pdu = bytes(&job("0401 120A100200C8000284000000", ""))[7..].to_vec();
    let (first, second) = pdu.split_at(9);
    stream.write_all(&[&[3, 0, 0, 16, 2, 0xf0, 0], first].concat()).await.unwrap();
    stream
        .write_all(&[&[3, 0, 0, 7 + second.len() as u8, 2, 0xf0, 0x80], second].concat())
        .await
        .unwrap();
    let (one, two) = (receive(&mut stream).await, receive(&mut stream).await);
    assert_eq!((one.len(), one[6], two[6]), (132, 0, 0x80));
    assert_eq!(one.len() + two.len() - 14, 14 + 4 + 200);
}

#[tokio::test]
async fn identification_lists_continue_over_several_requests() {
    let (_dir, _engine, port) = device().await;
    let mut stream = connect(port).await;
    ask(&mut stream, "0300001902F08032010000040000080000F0000001000100F0").await;
    let mut reply = ask(&mut stream, "0300002102F080320700000001000800080001120411440100FF090004001C0000").await;
    assert_eq!(reply[17..29], bytes("000112081284010101010000"));
    let mut list = reply[33..].to_vec();
    reply = ask(&mut stream, "0300002102F080320700000001000C0004000112081244010101000000 0A000000").await;
    assert_eq!(reply[26], 0, "last part");
    list.extend(&reply[33..]);
    assert_eq!(list[..8], bytes("001C00000022000A"));
    assert_eq!(list.len(), 8 + 10 * 34);
    assert_eq!(&list[10..12], b"D1");
    // 모르는 SZL
    let reply = ask(&mut stream, "0300002102F080320700000001000800080001120411440100FF09000400990000").await;
    assert_eq!(reply[27..], bytes("D401 0A000000"));
}

#[tokio::test]
async fn broken_input_never_stops_the_server() {
    let (_dir, _engine, port) = device().await;
    let mut stream = connect(port).await;
    for (request, params) in [
        ("1D", "1D"),                            // 모르는 기능
        ("0402 120A10020001000184000000", "04"), // 항목 수가 틀리다
        ("0401 12FF10020001000184000000", "04"), // 지정 길이가 틀리다
        ("0400", "04"),
        ("0501 120A10020001000184000000", "05"), // 데이터가 없다
    ] {
        assert_eq!(ask(&mut stream, &job(request, "")).await, ack(params, "", "8104"), "{request}");
    }
    // 주소가 끝을 넘는다
    let reply = ask(&mut stream, &job("0401 120A1002000A000184FFFFF8", "")).await;
    assert_eq!(reply, ack("0401", "05000000", "0000"));

    let mut random = StdRng::seed_from_u64(7);
    for round in 0..60 {
        let mut noise = vec![0u8; 1000];
        random.fill(&mut noise[..]);
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let broken = match round {
            0 => bytes("03000000"),
            1 => bytes("0300FFFF"),
            2 => bytes("03000008 02F08032"),
            3 => bytes("0300000B 06E000000001 00"),
            4 => bytes("0300000F 0AE00000000100 C0FF0A00"),
            5 => noise.clone(),
            // 앞은 맞고 PDU 만 무작위
            _ => {
                let pdu = [
                    &[0x32, [1, 7][round % 2], 0, 0, 0, 1, 0, 40, 0, 20, [4, 5, 0xf0][round % 3]],
                    &noise[..59],
                ]
                .concat();
                [&bytes(CONNECT)[..], &[3, 0, 0, 77, 2, 0xf0, 0x80], &pdu].concat()
            }
        };
        let _ = stream.write_all(&broken).await;
        let _ = stream.shutdown().await;
        let _ = stream.read_to_end(&mut Vec::new()).await;
    }
    let mut stream = connect(port).await;
    let reply = ask(&mut stream, &job("0401 120A10020002000083000050", "")).await;
    assert_eq!(reply, ack("0401", "FF0400100102", "0000"));
}

#[tokio::test]
async fn addresses_are_checked() {
    let (_dir, engine, _port) = device().await;
    let check = async |at: &str, kind: &str| {
        let map = json!({"id": "x", "name": "x", "family": "s7", "points": [{"name": "p", "at": at, "type": kind}]});
        let report = call(&engine, "check_map", json!({"map": map})).await;
        report["issues"].as_array().unwrap().len()
    };
    for (at, kind) in [
        ("DB1.DBW0", "int16"),
        ("db60999.dbx65535.7", "bool"),
        ("M0.1", "bool"),
        ("QD4", "float32"),
        ("IB3", "uint8"),
    ] {
        assert_eq!(check(at, kind).await, 0, "{at}");
    }
    for (at, kind) in [
        ("DB0.DBW0", "int16"),
        ("DB1.DBX0.8", "bool"),
        ("DB1.DBX0", "bool"),
        ("DB1.DBW0", "bool"),
        ("DB1.DBW65535", "int16"),
        ("DB1.DBW", "int16"),
        ("DB1.W0", "int16"),
        ("M+1.0", "bool"),
        ("MX1.0", "bool"),
        ("온도", "int16"),
    ] {
        assert!(check(at, kind).await > 0, "{at} {kind}");
    }
}

/// 앱의 클라이언트가 실제로 접속해 모든 타입을 읽고 쓴다
#[tokio::test]
async fn the_built_in_client_reads_and_writes() {
    let (dir, engine, _) = device().await;
    let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
    let at = |poll: &Poll, name: &str| poll.find(name).unwrap();
    for (name, value) in [("speed", "1.5"), ("alarm", "true"), ("serial", "4660"), ("flag", "258"), ("a", "")] {
        let index = at(&poll, name);
        assert_eq!(poll.read(index).await.unwrap().value.to_string(), value, "{name}");
    }
    assert_eq!(poll.address(&poll.points()[0]), "DB1.DBD0");
    for (name, value) in [("speed", "-12.25"), ("count", "-300"), ("run", "1"), ("flag", "7"), ("a", "hello")] {
        let index = at(&poll, name);
        let raw = poll.encode(index, value).unwrap();
        poll.write(index, raw).await.unwrap();
        let shown = if value == "1" { "true" } else { value };
        assert_eq!(poll.read(index).await.unwrap().value.to_string(), shown, "{name}");
    }
    let alarm = at(&poll, "alarm");
    assert!(!poll.writable(&poll.points()[alarm]) && poll.unlockable(&poll.points()[alarm]));
    assert_eq!(poll.write(alarm, vec![0]).await.err(), Some(Failure::Exception(3)));
    assert_eq!(poll.read(alarm).await.unwrap().value.to_string(), "true");
    assert!(poll.encode(alarm, "maybe").is_err());

    // 껐다 켜면 새로 접속한다
    call(&engine, "stop_device", json!({"id": "d1"})).await;
    assert!(matches!(poll.read(0).await.err(), Some(Failure::Io(_))));
    call(&engine, "start_device", json!({"id": "d1"})).await;
    assert!(poll.read(0).await.is_ok());
}
