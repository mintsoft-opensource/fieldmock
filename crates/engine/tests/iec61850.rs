//! IEC 61850 MMS 를 손으로 만든 바이트로 확인한다. MMS 는 ISO 9506-2, 그 아래는 RFC 1006, ISO 8073·8327-1·8823-1·8650-1 의 표를 따른다.

mod common;

use std::time::Duration;

use common::{bytes, call, free_tcp_port, running, workspace};
use fieldmock_engine::client::Failure;
use fieldmock_engine::poll::Poll;
use fieldmock_engine::{Engine, Origin};
use rand::RngCore;
use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

/// CR: 상대 번호 0, 내 번호 5, 클래스 0, 조각 1024(0A), 호출 TSAP 0001, 피호출 TSAP 0002
const CONNECT: &str = "03000016 11 E0 0000 0005 00 C0010A C1020001 C2020002";
/// CC: 상대 번호가 5 로 돌아오고 조각 크기와 TSAP 을 그대로 확인한다
const CONFIRM: &str = "03000016 11 D0 0005 0001 00 C0010A C1020001 C2020002";

/// 연결 응답. 세션 ACCEPT(버전 2, 양방향) > 표현 CPA(두 문맥 모두 수락) > AARE(수락) > Initiate 응답
const ACCEPT: &str = "03000092 02F080 0E89 0506 130100 160102 1402 0002 3402 0002 C177
    3175 A003 800101 A26E 8304 00000002 A512 3007 800100 8102 5101 3007 800100 8102 5101 6152 3050 020101 A04B
    6149 A107 0605 28CA220203 A203 020100 A305 A103 020100 BE32 2830 0602 5101 020103 A027
    A925 8002 7D00 810105 820105 83010A A416 800101 8103 056000 820C 03EE00000000000000000010";

fn map(points: Json) -> Json {
    json!({"id": "m", "name": "M", "family": "iec61850", "points": points})
}

fn points() -> Json {
    json!([
        {"name": "Power", "at": "LD0/MMXU1.TotW.mag.f[MX]", "type": "float32", "source": {"kind": "fixed", "value": 1.5}},
        {"name": "Quality", "at": "LD0/MMXU1.TotW.q[MX]", "type": "uint16", "access": "r"},
        {"name": "Limit", "at": "LD0/PTOC1.OpCnt.setVal[SP]", "type": "int16", "scale": 0.5, "source": {"kind": "fixed", "value": 4}}
    ])
}

async fn device() -> (tempfile::TempDir, Engine, u16) {
    let port = free_tcp_port();
    let device = json!({"protocol": "iec61850", "port": port, "options": {"ied": "I"}});
    let (dir, engine) = running(map(points()), device).await;
    (dir, engine, port)
}

fn tlv(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    let body = parts.concat();
    assert!(body.len() < 256);
    let size = if body.len() < 128 {
        vec![body.len() as u8]
    } else {
        vec![0x81, body.len() as u8]
    };
    [&[tag], &size[..], &body].concat()
}

/// TPKT 와 COTP 데이터 머리를 붙인다.
fn data(user: &[u8]) -> Vec<u8> {
    let size = (user.len() as u16 + 7).to_be_bytes();
    [&[3, 0], &size[..], &[2, 0xf0, 0x80], user].concat()
}

/// 세션 CONNECT > 표현 CP > AARQ > Initiate. 문맥 1 은 ACSE, 3 은 MMS 다.
fn associate() -> Vec<u8> {
    let detail = tlv(0xa4, &[&bytes("800101 810305F100 820C03EE1C00000408000079EF18")]);
    let initiate = tlv(0xa8, &[&bytes("8002 7D00 810105 820105 83010A"), &detail]);
    let user = tlv(0xbe, &[&tlv(0x28, &[&bytes("020103"), &tlv(0xa0, &[&initiate])])]);
    let aarq = tlv(0x60, &[&bytes("A107 0605 28CA220203"), &user]);
    let contexts = bytes("A423 300F 020101 0604 52010001 3004 0602 5101 3010 020103 0605 28CA220201 3004 0602 5101");
    let values = tlv(0x61, &[&tlv(0x30, &[&bytes("020101"), &tlv(0xa0, &[&aarq])])]);
    let normal = tlv(0xa2, &[&bytes("8104 00000001 8204 00000002"), &contexts, &values]);
    let present = tlv(0x31, &[&bytes("A003 800101"), &normal]);
    let session = [
        &bytes("0506 130100 160102 1402 0002 3302 0001 3402 0002")[..],
        &[0xc1, present.len() as u8],
        &present,
    ]
    .concat();
    assert!(session.len() < 255);
    data(&[&[0x0d, session.len() as u8], &session[..]].concat())
}

struct Session(TcpStream);

impl Session {
    async fn open(port: u16) -> Session {
        let mut session = Session(TcpStream::connect(("127.0.0.1", port)).await.unwrap());
        assert_eq!(session.raw(&bytes(CONNECT)).await, bytes(CONFIRM));
        assert_eq!(session.raw(&associate()).await, bytes(ACCEPT));
        session
    }

    async fn raw(&mut self, request: &[u8]) -> Vec<u8> {
        self.0.write_all(request).await.unwrap();
        let mut answer = vec![0; 4];
        timeout(Duration::from_secs(5), self.0.read_exact(&mut answer))
            .await
            .unwrap()
            .unwrap();
        answer.resize(usize::from(u16::from_be_bytes([answer[2], answer[3]])), 0);
        timeout(Duration::from_secs(5), self.0.read_exact(&mut answer[4..]))
            .await
            .unwrap()
            .unwrap();
        answer
    }

    /// MMS PDU 하나를 문맥 3 으로 주고받는다.
    async fn ask(&mut self, pdu: &str) -> Vec<u8> {
        let request = data(&wrapped(&bytes(pdu)));
        let answer = self.raw(&request).await;
        let at = answer.windows(4).position(|part| part == [2, 1, 3, 0xa0]).unwrap() + 4;
        let pdu = if answer[at] < 0x80 {
            at + 1
        } else {
            at + 1 + usize::from(answer[at] & 0x7f)
        };
        assert_eq!(answer, data(&wrapped(&answer[pdu..])));
        answer[pdu..].to_vec()
    }

    async fn check(&mut self, request: &str, response: &str) {
        assert_eq!(self.ask(request).await, bytes(response), "{request}");
    }
}

fn wrapped(pdu: &[u8]) -> Vec<u8> {
    let size = |count: usize| if count < 128 { vec![count as u8] } else { vec![0x81, count as u8] };
    let value = [&bytes("020103 A0"), &size(pdu.len())[..], pdu].concat();
    let list = [&[0x30], &size(value.len())[..], &value].concat();
    [&bytes("01000100 61"), &size(list.len())[..], &list].concat()
}

/// "ILD0" / "MMXU1$MX$TotW$mag$f"
const POWER: &str = "A0 1D A1 1B 1A04 494C4430 1A13 4D4D5855 31244D58 24546F74 57246D61 672466";
/// "ILD0" / "MMXU1$MX$TotW$q"
const QUALITY: &str = "A0 19 A1 17 1A04 494C4430 1A0F 4D4D5855 31244D58 24546F74 572471";
/// "ILD0" / "PTOC1$SP$OpCnt$setVal"
const LIMIT: &str = "A0 1F A1 1D 1A04 494C4430 1A15 50544F43 31245350 244F7043 6E742473 65745661 6C";

fn read(name: &str) -> String {
    let name = bytes(name);
    let one = tlv(0xa4, &[&tlv(0xa1, &[&tlv(0xa0, &[&tlv(0x30, &[&name])])])]);
    text(&tlv(0xa0, &[&[2, 1, 7], &one]))
}

fn write(name: &str, value: &str) -> String {
    let list = tlv(0xa0, &[&tlv(0x30, &[&bytes(name)])]);
    let one = tlv(0xa5, &[&list, &tlv(0xa0, &[&bytes(value)])]);
    text(&tlv(0xa0, &[&[2, 1, 7], &one]))
}

fn text(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect()
}

#[tokio::test]
async fn names_and_types_are_listed() {
    let (_dir, _engine, port) = device().await;
    let mut session = Session::open(port).await;
    // GetNameList: 도메인(9), VMD 범위
    session
        .check(
            "A00E 020101 A109 A003 800109 A102 8000",
            "A110 020101 A10B A006 1A04 494C4430 810100",
        )
        .await;
    // GetNameList: 도메인 ILD0 의 변수(0), "MMXU1$MX$TotW$q" 다음부터
    let after = "820F 4D4D5855 31244D58 24546F74 572471";
    let names = [
        "1A05 50544F4331",
        "1A08 50544F4331 245350",
        "1A0E 50544F4331 245350 244F70436E74",
        "1A15 50544F4331 245350 244F70436E74 2473657456616C",
    ];
    let request = format!("A023 020102 A11E A003 800100 A106 8104 494C4430 {after}");
    session
        .check(&request, &format!("A142 020102 A13D A038 {} 810100", names.concat()))
        .await;
    // 없는 도메인: access / object-non-existent
    session
        .check("A011 020103 A10C A003 800100 A105 8103 414243", "A20A 800103 A205 A003 870102")
        .await;
    // GetVariableAccessAttributes: 구조체 "MMXU1$MX$TotW" = { mag { f: 32비트 실수 }, q: 최대 13비트 }
    session
        .check(
            "A01E 020104 A619 A017 A115 1A04 494C4430 1A0D 4D4D585531244D5824546F7457",
            "A134 020104 A62F 800100 A22A A228 A126 301A 80036D6167 A113 A211 A10F 300D 800166 A108 A706 020120 020108 3008 800171 A103 8401F3",
        )
        .await;
}

#[tokio::test]
async fn values_are_read_and_written_byte_for_byte() {
    let (_dir, engine, port) = device().await;
    let mut session = Session::open(port).await;
    session.check(&read(POWER), "A10E 020107 A409 A107 8705 08 3FC00000").await;
    session.check(&read(LIMIT), "A10A 020107 A405 A103 850108").await;
    session.check(&write(LIMIT, "8502 FED4"), "A107 020107 A502 8100").await;
    session.check(&read(LIMIT), "A10B 020107 A406 A104 8502FED4").await;
    let views = call(&engine, "read_points", json!({"id": "d1"})).await;
    assert_eq!(
        (&views["points"][2]["value"], &views["points"][2]["held"]),
        (&json!(-150.0), &json!(true))
    );

    call(&engine, "write_point", json!({"device": "d1", "point": "Quality", "value": 1})).await;
    session.check(&read(QUALITY), "A10C 020107 A407 A105 8403 038000").await;

    let frames = call(&engine, "get_frames", json!({"device": "d1"})).await["frames"].clone();
    let last = frames.as_array().unwrap().last().unwrap().clone();
    assert_eq!(last["summary"], "Read ILD0/MMXU1$MX$TotW$q");
    assert!(last["response"].as_str().unwrap().ends_with("84 03 03 80 00"));
}

#[tokio::test]
async fn refusals_use_the_mms_error_codes() {
    let (_dir, _engine, port) = device().await;
    let mut session = Session::open(port).await;
    // 읽기 전용: object-access-denied 3
    session.check(&write(QUALITY, "8403 030000"), "A108 020107 A503 800103").await;
    // 다른 타입: type-inconsistent 7
    session.check(&write(LIMIT, "8301FF"), "A108 020107 A503 800107").await;
    // int16 에 들어가지 않는 값: object-value-invalid 11
    session.check(&write(LIMIT, "8503 7FFFFF"), "A108 020107 A503 80010B").await;
    // 없는 이름: object-non-existent 10
    let missing = "A00B A109 1A04 494C4430 1A0158";
    session.check(&read(missing), "A10A 020107 A405 A103 80010A").await;
    session.check(&write(missing, "850101"), "A108 020107 A503 80010A").await;
    // 구조체 쓰기: object-access-unsupported 9 ("MMXU1")
    session
        .check(&write("A00F A10D 1A04 494C4430 1A05 4D4D585531", "A200"), "A108 020107 A503 800109")
        .await;
    session.check(&read(LIMIT), "A10A 020107 A405 A103 850108").await;
    // 모르는 서비스(fileOpen 72): Reject, unrecognized-service
    session.check("A006 020109 BF4800", "A406 800109 810101").await;
    // 잘린 요청: Reject, invalid-argument / 알 수 없는 PDU: pdu-error
    session.check("A005 020109 A400", "A406 800109 810104").await;
    session.check("A005 020109 A405", "A403 850101").await;
    session.check("BF7F00", "A403 850100").await;
    // Conclude
    session.check("8B00", "8C00").await;
}

#[tokio::test]
async fn split_requests_and_release_work() {
    let (_dir, _engine, port) = device().await;
    let mut session = Session::open(port).await;
    let user = wrapped(&bytes("A005 020101 8200"));
    let (first, rest) = user.split_at(9);
    let head = [&[3, 0, 0, first.len() as u8 + 7, 2, 0xf0, 0], first].concat();
    let answer = session.raw(&[head, data(rest)].concat()).await;
    // Identify: 제조사 "FieldMock"
    assert!(answer.windows(11).any(|part| part == bytes("8009 4669656C644D6F636B")));
    // FINISH(09) 안의 A-RELEASE 요청(62) → DISCONNECT(0A) 안의 응답(63), 그리고 접속이 닫힌다
    let answer = session.raw(&data(&bytes("0910 C10E 610C 300A 020101 A005 6203 800100"))).await;
    assert_eq!(answer, data(&bytes("0A10 C10E 610C 300A 020101 A005 6303 800100")));
    assert_eq!(
        timeout(Duration::from_secs(5), session.0.read(&mut [0; 1])).await.unwrap().unwrap(),
        0
    );
}

#[tokio::test]
async fn names_follow_the_map_of_a_running_device() {
    let (_dir, engine, port) = device().await;
    let mut session = Session::open(port).await;
    let rev = call(&engine, "get_map", json!({"id": "m"})).await["rev"].clone();
    let changed = map(json!([{"name": "Power", "at": "LD0/MMXU1.TotW.q[MX]", "type": "bool", "source": {"kind": "fixed", "value": true}}]));
    call(&engine, "save_map", json!({"map": changed, "expectedRev": rev})).await;
    session.check(&read(LIMIT), "A10A 020107 A405 A103 80010A").await;
    session.check(&read(QUALITY), "A10A 020107 A405 A103 8301FF").await;
}

#[tokio::test]
async fn overlapping_addresses_do_not_start() {
    let overlap = map(json!([
        {"name": "Whole", "at": "LD0/MMXU1.TotW.mag[MX]", "type": "float32"},
        {"name": "Part", "at": "LD0/MMXU1.TotW.mag.f[MX]", "type": "float32"}
    ]));
    let (_dir, engine) = workspace(overlap).await;
    let device = json!({"id": "d", "name": "D", "map": "m", "protocol": "iec61850", "port": free_tcp_port()});
    call(&engine, "save_device", json!({"create": true, "device": device})).await;
    let error = engine.call("start_device", json!({"id": "d"}), Origin::App).await.unwrap_err();
    assert_eq!(error, "Part: the address is part of another point's address");
}

#[tokio::test]
async fn broken_input_never_stops_the_server() {
    let (_dir, engine, port) = device().await;
    let mut noise = vec![0u8; 1000];
    rand::rng().fill_bytes(&mut noise);
    let connected = |rest: &[u8]| [&bytes(CONNECT), rest].concat();
    let associated = |rest: &[u8]| [&bytes(CONNECT), &associate(), rest].concat();
    let whole = associate();
    let mut cases = vec![
        noise.clone(),
        connected(&noise),
        associated(&noise),
        associated(&data(&noise)),
        bytes("03000000"),
        bytes("03000004"),
        bytes("0300FFFF 00"),
        bytes("0300000B FF E0 0000 0005 00"),
        bytes("0300000D 08 E0 0000 0005 00 C0FF"),
        // 접속 전 데이터, 연결 전 MMS
        data(&bytes("0100")),
        connected(&data(&wrapped(&bytes("8B00")))),
        connected(&data(&bytes("0DFFFFFF"))),
        associated(&data(&bytes("01000100 6180"))),
        associated(&data(&bytes("01000100 61 84 FFFFFFFF"))),
    ];
    // 연결 요청의 바이트를 하나씩 망가뜨린다
    cases.extend((7..whole.len()).map(|at| {
        let mut broken = whole.clone();
        broken[at] ^= 0xff;
        connected(&broken)
    }));
    for case in cases {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let _ = stream.write_all(&case).await;
        let _ = stream.shutdown().await;
        let closed = timeout(Duration::from_secs(5), stream.read_to_end(&mut Vec::new())).await;
        assert!(closed.is_ok(), "still open after {case:02X?}");
    }
    // 읽기 요청의 바이트를 하나씩 망가뜨려도 접속은 답하거나 닫힌다
    let request = bytes(&read(POWER));
    for at in 0..request.len() {
        let mut session = Session::open(port).await;
        let mut broken = request.clone();
        broken[at] ^= 0x55;
        session.0.write_all(&data(&wrapped(&broken))).await.unwrap();
        let count = timeout(Duration::from_secs(5), session.0.read(&mut [0; 512])).await.unwrap();
        assert!(count.is_ok_and(|count| count > 0), "byte {at}");
    }
    Session::open(port).await.check(&read(LIMIT), "A10A 020107 A405 A103 850108").await;
    let frames = call(&engine, "get_frames", json!({"limit": 1000})).await["frames"].clone();
    assert!(frames.as_array().unwrap().iter().any(|frame| frame["problem"] == "malformed"));
}

#[tokio::test]
async fn the_built_in_client_reads_and_writes() {
    let fixed = |value: Json| json!({"kind": "fixed", "value": value});
    let port = free_tcp_port();
    let map = map(json!([
        {"name": "power", "at": "LD0/MMXU1.TotW.mag.f[MX]", "type": "float32", "source": fixed(json!(1.5))},
        {"name": "quality", "at": "LD0/MMXU1.TotW.q[MX]", "type": "uint16", "source": fixed(json!(2))},
        {"name": "time", "at": "LD0/MMXU1.TotW.t[MX]", "type": "uint64", "source": fixed(json!(1_700_000_000_500u64))},
        {"name": "breaker", "at": "LD0/XCBR1.Pos.stVal[ST]", "type": "uint8", "source": fixed(json!(2))},
        {"name": "limit", "at": "LD0/PTOC1.OpCnt.setVal[SP]", "type": "int32", "scale": 0.1, "source": fixed(json!(-30))},
        {"name": "blocked", "at": "LD1/PTOC1.Blk.stVal[ST]", "type": "bool", "source": fixed(json!(true))},
        {"name": "vendor", "at": "LD0/LLN0.NamPlt.vendor[DC]", "type": "string", "length": 200, "source": fixed(json!("v".repeat(200)))},
        {"name": "sealed", "at": "LD0/PTOC1.OpCnt.minVal[CF]", "type": "int16", "access": "r"}
    ]));
    let (dir, engine) = running(map, json!({"protocol": "iec61850", "port": port, "options": {"ied": "I"}})).await;
    let vendor = "v".repeat(200);
    let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
    for (name, value) in [
        ("power", "1.5"),
        ("quality", "2"),
        ("time", "1700000000500"),
        ("breaker", "2"),
        ("limit", "-30"),
        ("blocked", "true"),
        ("vendor", vendor.as_str()),
    ] {
        let index = poll.find(name).unwrap();
        assert_eq!(poll.read(index).await.unwrap().value.to_string(), value, "{name}");
    }
    for (name, value) in [
        ("power", "-3.25"),
        ("breaker", "1"),
        ("limit", "12.3"),
        ("blocked", "false"),
        ("vendor", "Maker"),
        ("time", "1700000001000"),
    ] {
        let index = poll.find(name).unwrap();
        let raw = poll.encode(index, value).unwrap();
        poll.write(index, raw).await.unwrap();
        assert_eq!(poll.read(index).await.unwrap().value.to_string(), value, "{name}");
    }
    let can = |poll: &Poll, name: &str| poll.unlockable(&poll.points()[poll.find(name).unwrap()]);
    assert!(can(&poll, "sealed"));
    let sealed = poll.find("sealed").unwrap();
    assert_eq!(poll.write(sealed, vec![1]).await.err(), Some(Failure::Exception(3)));
    call(&engine, "stop_device", json!({"id": "d1"})).await;
    assert!(poll.read(0).await.is_err());
    call(&engine, "start_device", json!({"id": "d1"})).await;
    assert!(poll.read(0).await.is_ok());
}
