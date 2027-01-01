//! OPC UA 서버를 손으로 만든 메시지로 확인한다. 부호화는 OPC 10000-6 5.2 와 7.1, 서비스는 OPC 10000-4 를 따른다.
//! 값·구독·탐색은 `tests/interop/opcua.py` 가 asyncua 로 다시 본다.

mod common;

use std::time::Duration;

use common::{bytes, call, free_tcp_port, running};
use fieldmock_engine::client::{Client, Failure};
use fieldmock_engine::poll::Poll;
use fieldmock_engine::{Engine, Origin};
use rand::RngCore;
use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

const GOOD: u32 = 0;
const BAD_NODE_ID_UNKNOWN: u32 = 0x8034_0000;
const BAD_NOT_WRITABLE: u32 = 0x803B_0000;
const BAD_OUT_OF_RANGE: u32 = 0x803C_0000;
const BAD_TYPE_MISMATCH: u32 = 0x8074_0000;

fn map(points: Json) -> Json {
    json!({"id": "m", "name": "M", "family": "opcua", "points": points})
}

fn points() -> Json {
    json!([
        {"name": "Speed", "at": "ns=2;i=1001", "type": "int16", "scale": 0.1, "source": {"kind": "fixed", "value": 12.5}},
        {"name": "Serial", "at": "ns=2;s=Serial", "type": "uint32", "access": "r", "source": {"kind": "fixed", "value": 7}},
        {"name": "Label", "at": "ns=2;s=Label", "type": "string", "length": 4}
    ])
}

async fn device() -> (tempfile::TempDir, Engine, u16) {
    let port = free_tcp_port();
    let (dir, engine) = running(map(points()), json!({"protocol": "opcua", "port": port})).await;
    (dir, engine, port)
}

fn text(value: &str) -> Vec<u8> {
    [&(value.len() as u32).to_le_bytes(), value.as_bytes()].concat()
}

fn string_id(name: &str) -> Vec<u8> {
    [bytes("03 0200"), text(name)].concat()
}

/// ns=2;i=1001 (네 바이트 꼴)
fn speed() -> Vec<u8> {
    bytes("01 02 E903")
}

struct Session {
    stream: TcpStream,
    channel: [u8; 8],
    token: Vec<u8>,
    sequence: u32,
}

async fn receive(stream: &mut TcpStream) -> Vec<u8> {
    let mut message = vec![0; 8];
    timeout(Duration::from_secs(10), stream.read_exact(&mut message))
        .await
        .unwrap()
        .unwrap();
    let size = u32::from_le_bytes(message[4..8].try_into().unwrap()) as usize;
    message.resize(size, 0);
    timeout(Duration::from_secs(10), stream.read_exact(&mut message[8..]))
        .await
        .unwrap()
        .unwrap();
    message
}

fn framed(kind: &str, body: &[u8]) -> Vec<u8> {
    [kind.as_bytes(), &(body.len() as u32 + 8).to_le_bytes(), body].concat()
}

fn hello(port: u16) -> Vec<u8> {
    // 버전 0, 버퍼 65535·65535, 제한 없음 (10000-6 7.1.2.3)
    let limits = bytes("00000000 FFFF0000 FFFF0000 00000000 00000000");
    framed("HELF", &[limits, text(&format!("opc.tcp://127.0.0.1:{port}/"))].concat())
}

impl Session {
    async fn open(port: u16) -> Session {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stream.write_all(&hello(port)).await.unwrap();
        let ack = receive(&mut stream).await;
        assert_eq!((&ack[..4], &ack[4..8]), (b"ACKF".as_slice(), [28, 0, 0, 0].as_slice()));

        // 채널 0, 정책 None, 인증서 없음, 순번 1, 요청 1, OpenSecureChannelRequest (446)
        let policy = text("http://opcfoundation.org/UA/SecurityPolicy#None");
        let security = [bytes("00000000"), policy, bytes("FFFFFFFF FFFFFFFF 01000000 01000000 0100BE01")].concat();
        // 새 채널(0), 보안 없음(1), nonce 없음, 수명 1시간
        let request = [header(&[0, 0]), bytes("00000000 00000000 01000000 FFFFFFFF 80EE3600")].concat();
        stream.write_all(&framed("OPNF", &[security, request].concat())).await.unwrap();
        let answer = receive(&mut stream).await;
        assert_eq!(&answer[..4], b"OPNF");
        // 응답 끝은 채널 4, 토큰 4, 생성 시각 8, 수명 4, 빈 nonce 4
        let tail = answer.len() - 24;
        let nonce = answer.len() - 4;
        assert!(answer[nonce..] == [0xff; 4] || answer[nonce..] == [0; 4]);
        let mut session = Session {
            channel: answer[tail..tail + 8].try_into().unwrap(),
            stream,
            token: vec![0, 0],
            sequence: 1,
        };

        // CreateSessionRequest (461)
        let description = [text("urn:test"), text("urn:test"), bytes("00 01000000 FFFFFFFF FFFFFFFF FFFFFFFF")].concat();
        let url = text(&format!("opc.tcp://127.0.0.1:{port}/"));
        // 세션 이름, 32바이트 nonce, 인증서 없음, 시간 제한 60초, 응답 크기 제한 없음
        let rest = [text("s"), text(&"n".repeat(32)), bytes("FFFFFFFF 00000000004CED40 00000000")].concat();
        let created = session.ask(461, &[description, bytes("FFFFFFFF"), url, rest].concat()).await;
        let (_, after) = node_id(&created);
        let (token, _) = node_id(after);
        session.token = token.to_vec();

        // ActivateSessionRequest (467): 서명 없음, 익명 토큰 (321)
        let policy_id = anonymous_policy(&created);
        let anonymous = [bytes("01004101 01"), text_block(&text(&policy_id))].concat();
        let body = [bytes("FFFFFFFF FFFFFFFF 00000000 00000000"), anonymous, bytes("FFFFFFFF FFFFFFFF")].concat();
        session.ask(467, &body).await;
        session
    }

    /// 요청 하나를 보내고 응답 본문(응답 머리 다음)을 돌려준다.
    async fn ask(&mut self, service: u16, body: &[u8]) -> Vec<u8> {
        let (result, answer) = self.exchange(service, body).await;
        assert_eq!(result, GOOD, "service {service}");
        answer
    }

    async fn exchange(&mut self, service: u16, body: &[u8]) -> (u32, Vec<u8>) {
        self.sequence += 1;
        let number = self.sequence.to_le_bytes();
        let id = [&[1, 0], &service.to_le_bytes()[..]].concat();
        let body = [&self.channel[..], &number, &number, &id, &header(&self.token), body].concat();
        self.stream.write_all(&framed("MSGF", &body)).await.unwrap();
        let answer = receive(&mut self.stream).await;
        assert_eq!(&answer[..4], b"MSGF");
        assert_eq!(answer[20..24], number, "request id");
        // 응답 머리: 서비스 4, 시각 8, 핸들 4, 결과 4, 진단 1, 글자 표 4, 추가 3
        (u32::from_le_bytes(answer[40..44].try_into().unwrap()), answer[52..].to_vec())
    }

    /// ReadRequest (631). 값 하나의 DataValue 를 부호화된 그대로 돌려준다.
    async fn read(&mut self, node: &[u8], attribute: u8) -> Vec<u8> {
        // 최대 나이 0, 시각 없음(3), 노드 1개
        let item = [node, &[attribute, 0, 0, 0], &bytes("FFFFFFFF 0000 FFFFFFFF")].concat();
        let answer = self.ask(631, &[bytes("0000000000000000 03000000 01000000"), item].concat()).await;
        assert_eq!(answer[..4], [1, 0, 0, 0]);
        answer[4..answer.len() - 4].to_vec()
    }

    /// WriteRequest (673). `variant` 는 부호화된 값이다.
    async fn write(&mut self, node: &[u8], variant: &str) -> u32 {
        let item = [node, &bytes("0D000000 FFFFFFFF 01"), &bytes(variant)].concat();
        let answer = self.ask(673, &[bytes("01000000"), item].concat()).await;
        u32::from_le_bytes(answer[4..8].try_into().unwrap())
    }
}

/// 요청 머리: 토큰, 시각 0, 핸들 1, 진단 0, 감사 없음, 시간 제한 5초, 추가 없음
fn header(token: &[u8]) -> Vec<u8> {
    [token, &bytes("0000000000000000 01000000 00000000 FFFFFFFF 88130000 000000")].concat()
}

fn text_block(body: &[u8]) -> Vec<u8> {
    [&(body.len() as u32).to_le_bytes(), body].concat()
}

/// 앞에 있는 NodeId 하나를 떼어 낸다.
fn node_id(from: &[u8]) -> (&[u8], &[u8]) {
    let size = match from[0] {
        0 => 2,
        1 => 4,
        2 => 7,
        3 | 5 => 7 + u32::from_le_bytes(from[3..7].try_into().unwrap()) as usize,
        4 => 19,
        other => panic!("node id encoding {other}"),
    };
    from.split_at(size)
}

/// 끝점 목록에 적힌 익명 토큰의 정책 이름
fn anonymous_policy(created: &[u8]) -> String {
    let at = created.windows(9).position(|part| part.eq_ignore_ascii_case(b"anonymous")).unwrap();
    let size = u32::from_le_bytes(created[at - 4..at].try_into().unwrap()) as usize;
    String::from_utf8(created[at..at + size].to_vec()).unwrap()
}

fn error(code: u32) -> Vec<u8> {
    [&[2], &code.to_le_bytes()[..]].concat()
}

/// 값이 있고 상태가 Good 인 DataValue. 상태는 생략할 수도, 0 으로 적을 수도 있다(10000-6 5.2.2.17).
fn holds(value: &[u8], variant: &str) -> bool {
    let variant = bytes(variant);
    value == [&[1], &variant[..]].concat() || value == [&[3], &variant[..], &[0; 4]].concat()
}

#[tokio::test]
async fn values_are_read_and_written_byte_for_byte() {
    let (_dir, engine, port) = device().await;
    let mut session = Session::open(port).await;
    // Int16 은 4, UInt32 는 7, String 은 12
    assert!(holds(&session.read(&speed(), 13).await, "04 7D00"));
    assert!(holds(&session.read(&string_id("Serial"), 13).await, "07 07000000"));
    assert!(holds(&session.read(&string_id("Label"), 13).await, "0C 00000000"));
    // DataType(14) 은 i=4, AccessLevel(17) 은 읽기 1 또는 읽기·쓰기 3
    assert!(holds(&session.read(&speed(), 14).await, "11 0004"));
    assert!(holds(&session.read(&speed(), 17).await, "03 03"));
    assert!(holds(&session.read(&string_id("Serial"), 17).await, "03 01"));

    assert_eq!(session.write(&speed(), "04 85FF").await, GOOD);
    assert!(holds(&session.read(&speed(), 13).await, "04 85FF"));
    let views = call(&engine, "read_points", json!({"id": "d1"})).await;
    assert_eq!(
        (&views["points"][0]["value"], &views["points"][0]["held"]),
        (&json!(-12.3), &json!(true))
    );

    call(&engine, "write_point", json!({"device": "d1", "point": "Serial", "value": 258})).await;
    assert!(holds(&session.read(&string_id("Serial"), 13).await, "07 02010000"));
}

#[tokio::test]
async fn wrong_writes_and_unknown_nodes_are_refused() {
    let (_dir, _engine, port) = device().await;
    let mut session = Session::open(port).await;
    assert_eq!(session.write(&string_id("Serial"), "07 01000000").await, BAD_NOT_WRITABLE);
    assert_eq!(session.write(&speed(), "0B 0000000000000000").await, BAD_TYPE_MISMATCH);
    // Int16 배열 하나짜리
    assert_eq!(session.write(&speed(), "84 01000000 0100").await, BAD_TYPE_MISMATCH);
    assert_eq!(session.write(&string_id("Label"), "0C 05000000 6162636465").await, BAD_OUT_OF_RANGE);
    assert_eq!(session.write(&string_id("Missing"), "04 0100").await, BAD_NODE_ID_UNKNOWN);
    assert_eq!(session.read(&string_id("Missing"), 13).await, error(BAD_NODE_ID_UNKNOWN));
    assert!(holds(&session.read(&speed(), 13).await, "04 7D00"));
    assert!(holds(&session.read(&string_id("Serial"), 13).await, "07 07000000"));
}

#[tokio::test]
async fn nodes_follow_the_map_of_a_running_device() {
    let (_dir, engine, port) = device().await;
    let mut session = Session::open(port).await;
    assert_eq!(session.write(&speed(), "04 0A00").await, GOOD);
    let rev = call(&engine, "get_map", json!({"id": "m"})).await["rev"].clone();
    let changed = map(json!([
        {"name": "Speed", "at": "ns=7;i=1001", "type": "int16", "scale": 0.1},
        {"name": "New", "at": "ns=2;s=New", "type": "bool", "source": {"kind": "fixed", "value": true}}
    ]));
    call(&engine, "save_map", json!({"map": changed, "expectedRev": rev})).await;
    assert_eq!(session.read(&speed(), 13).await, error(BAD_NODE_ID_UNKNOWN));
    assert_eq!(session.read(&string_id("Serial"), 13).await, error(BAD_NODE_ID_UNKNOWN));
    assert!(holds(&session.read(&bytes("01 07 E903"), 13).await, "04 0A00"));
    assert!(holds(&session.read(&string_id("New"), 13).await, "01 01"));
}

#[tokio::test]
async fn frames_are_logged_with_the_service_name() {
    let (_dir, engine, port) = device().await;
    let mut session = Session::open(port).await;
    session.read(&speed(), 13).await;
    let frames = call(&engine, "get_frames", json!({"device": "d1"})).await["frames"].clone();
    let names: Vec<&str> = frames
        .as_array()
        .unwrap()
        .iter()
        .map(|frame| frame["summary"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Hello", "OpenSecureChannel", "CreateSession", "ActivateSession", "Read"]);
    let read = &frames[4];
    assert!(read["request"].as_str().unwrap().starts_with("4D 53 47 46"));
    assert!(read["response"].as_str().unwrap().contains("04 7D 00"));
    assert_eq!(read["peer"], session.stream.local_addr().unwrap().to_string());
}

#[tokio::test]
async fn broken_input_never_stops_the_server() {
    let (_dir, engine, port) = device().await;
    let mut noise = vec![0u8; 1000];
    rand::rng().fill_bytes(&mut noise);
    let hello = hello(port);
    let with_hello = |rest: Vec<u8>| [hello.clone(), rest].concat();
    let cases = [
        noise.clone(),
        with_hello(noise),
        hello[..hello.len() / 2].to_vec(),
        b"HELF\0\0\0\0".to_vec(),
        b"HELF\xff\xff\xff\xff".to_vec(),
        with_hello(b"MSGF\x07\0\0\0".to_vec()),
        with_hello(b"MSGF\xff\xff\xff\x7f".to_vec()),
        with_hello(framed("OPNF", &bytes("00000000 FFFFFF7F"))),
        with_hello(framed("MSGF", &[0xff; 64])),
        with_hello(framed("XXXF", &[0; 16])),
    ];
    for case in cases {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let _ = stream.write_all(&case).await;
        let _ = stream.shutdown().await;
        let mut rest = Vec::new();
        let closed = timeout(Duration::from_secs(10), stream.read_to_end(&mut rest)).await;
        assert!(closed.is_ok(), "still open after {:02X?}", &case[..case.len().min(12)]);
    }
    let mut session = Session::open(port).await;
    // 모르는 서비스 번호와 잘린 본문
    let mut other = Session::open(port).await;
    let (result, _) = other.exchange(631, &bytes("0000")).await;
    assert_ne!(result, GOOD);
    assert!(holds(&session.read(&speed(), 13).await, "04 7D00"));
    let frames = call(&engine, "get_frames", json!({"limit": 1000})).await["frames"].clone();
    assert!(frames.as_array().unwrap().iter().any(|frame| frame["problem"] == "malformed"));
}

#[tokio::test]
async fn stopping_closes_the_port_and_leaves_no_files() {
    let before: Vec<_> = std::fs::read_dir(".").unwrap().map(|entry| entry.unwrap().file_name()).collect();
    let (dir, engine, port) = device().await;
    let mut session = Session::open(port).await;
    for _ in 0..3 {
        call(&engine, "stop_device", json!({"id": "d1"})).await;
        assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
        call(&engine, "start_device", json!({"id": "d1"})).await;
    }
    let mut rest = Vec::new();
    let closed = timeout(Duration::from_secs(5), session.stream.read_to_end(&mut rest)).await;
    assert!(closed.is_ok(), "a session outlived its server");
    Session::open(port).await;

    let taken = json!({"create": true, "device": {"id": "d2", "name": "D2", "map": "m", "protocol": "opcua", "port": port}});
    assert!(engine.call("save_device", taken, Origin::App).await.is_err());

    let mut files: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    files.sort();
    assert_eq!(files, ["maps", "workspace.yaml"]);
    let after: Vec<_> = std::fs::read_dir(".").unwrap().map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(before, after);
}

#[tokio::test]
async fn the_built_in_client_reads_and_writes() {
    let (dir, engine, port) = device().await;
    let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
    for (name, value) in [("Speed", "12.5"), ("Serial", "7"), ("Label", "")] {
        let index = poll.find(name).unwrap();
        assert_eq!(poll.read(index).await.unwrap().value.to_string(), value, "{name}");
    }
    for (name, value) in [("Speed", "-3.4"), ("Label", "abcd"), ("Label", "z")] {
        let index = poll.find(name).unwrap();
        let raw = poll.encode(index, value).unwrap();
        poll.write(index, raw).await.unwrap();
        assert_eq!(poll.read(index).await.unwrap().value.to_string(), value, "{name}");
    }
    let serial = poll.find("Serial").unwrap();
    assert_eq!(poll.write(serial, vec![0, 1]).await.err(), Some(Failure::Exception(0x803B)));
    call(&engine, "stop_device", json!({"id": "d1"})).await;
    assert!(poll.read(0).await.is_err());
    call(&engine, "start_device", json!({"id": "d1"})).await;
    assert!(poll.read(0).await.is_ok());

    let point = |at: &str, kind: &str| serde_json::from_value(json!({"name": "p", "at": at, "type": kind})).unwrap();
    let address = ([127, 0, 0, 1], port).into();
    let mut client = Client::opcua(address, Duration::from_secs(2)).channel_life(Duration::from_secs(1));
    assert_eq!(client.read_tag(&point("ns=2;s=Nothing", "bool")).await, Err(Failure::Unmapped));
    assert_eq!(client.read_tag(&point("ns=2;s=Serial", "int32")).await, Err(Failure::WrongType));
    // 채널은 접속을 유지한 채 새로 고친다
    let local = client.local().map(String::from);
    let mut renewed = 0;
    for _ in 0..12 {
        assert_eq!(client.read_tag(&point("ns=2;s=Serial", "uint32")).await, Ok(vec![0, 7]));
        renewed += std::mem::take(&mut client.earlier).len();
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(renewed >= 2, "{renewed}");
    assert_eq!(client.local().map(String::from), local);

    // 세션을 닫지 않으면 서버가 받는 세션(100개)이 바닥난다
    for _ in 0..120 {
        let mut client = Client::opcua(address, Duration::from_secs(2));
        client.connect().await.unwrap();
        drop(client);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let frames = call(&engine, "get_frames", json!({"after": 0, "device": "d1"})).await;
    let names: Vec<_> = frames["frames"]
        .as_array()
        .unwrap()
        .iter()
        .map(|frame| frame["summary"].to_string())
        .collect();
    let count = |wanted: &str| names.iter().filter(|name| name.contains(wanted)).count();
    assert_eq!(count("CloseSession"), count("CloseSecureChannel"), "{names:?}");
    assert!(count("CloseSession") > 10);
}
