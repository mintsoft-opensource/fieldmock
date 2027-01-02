//! CIP 벡터는 1756-PM020H 1, 2장의 예제다. 캡슐화 머리는 CIP Volume 2, 2장의 필드 표로 손으로 만들었다.

mod common;

use std::time::Duration;

use common::{bytes, call, free_tcp_port, running};
use fieldmock_engine::Engine;
use fieldmock_engine::client::Failure;
use fieldmock_engine::poll::Poll;
use serde_json::{Value as Json, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};

fn fixed(name: &str, kind: &str, value: Json) -> Json {
    json!({"name": name, "at": name, "type": kind, "source": {"kind": "fixed", "value": value}})
}

fn plc() -> Json {
    let mut serial = fixed("Serial", "int32", json!(7));
    serial["access"] = json!("r");
    let mut level = fixed("Level", "int16", json!(12.5));
    level["scale"] = json!(0.1);
    let mut points = vec![
        fixed("TotalCount", "int32", json!(534)),
        fixed("CartonSize", "int32", json!(1)),
        fixed("ControlWord", "int32", json!(0x20)),
        fixed("parts", "int32", json!(42)),
        fixed("Run", "bool", json!(true)),
        fixed("Ratio", "float32", json!(0.75)),
        fixed("Program:Main.Counter", "uint16", json!(0x0102)),
        serial,
        level,
    ];
    points.extend((0..300).map(|index| fixed(&format!("Recipe[{index}]"), "int32", json!(index))));
    json!({"id": "plc", "name": "PLC", "family": "cip", "points": points})
}

struct Plc {
    _dir: TempDir,
    engine: Engine,
    port: u16,
    stream: TcpStream,
    session: [u8; 4],
}

async fn send(stream: &mut TcpStream, command: u16, session: [u8; 4], body: &[u8]) {
    let size = (body.len() as u16).to_le_bytes();
    let head = [&command.to_le_bytes()[..], &size, &session, &[0; 4], b"FieldMok", &[0; 4]].concat();
    stream.write_all(&[&head, body].concat()).await.unwrap();
}

/// 상태와 본문. 명령, 길이, 문맥이 요청과 맞는지도 본다.
async fn receive(stream: &mut TcpStream, command: u16) -> (u8, Vec<u8>) {
    let mut head = [0; 24];
    tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut head))
        .await
        .expect("no answer")
        .unwrap();
    assert_eq!((&head[..2], &head[12..20]), (&command.to_le_bytes()[..], &b"FieldMok"[..]));
    let mut body = vec![0; usize::from(u16::from_le_bytes([head[2], head[3]]))];
    stream.read_exact(&mut body).await.unwrap();
    (head[8], body)
}

async fn plc_on() -> Plc {
    let port = free_tcp_port();
    let (dir, engine) = running(plc(), json!({"protocol": "enip", "port": port})).await;
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream
        .write_all(&bytes("6500 0400 00000000 00000000 4669656C644D6F6B 00000000 0100 0000"))
        .await
        .unwrap();
    let mut reply = [0; 28];
    stream.read_exact(&mut reply).await.unwrap();
    let session: [u8; 4] = reply[4..8].try_into().unwrap();
    assert_ne!(session, [0; 4]);
    let expected = [
        &bytes("6500 0400")[..],
        &session,
        &bytes("00000000 4669656C644D6F6B 00000000 0100 0000"),
    ]
    .concat();
    assert_eq!(reply.to_vec(), expected);
    Plc {
        _dir: dir,
        engine,
        port,
        stream,
        session,
    }
}

impl Plc {
    /// SendRRData 로 보내고 응답의 CIP 부분을 돌려준다.
    async fn unconnected(&mut self, request: &[u8]) -> Vec<u8> {
        let size = (request.len() as u16).to_le_bytes();
        let body = [&bytes("00000000 0A00 0200 0000 0000 B200")[..], &size, request].concat();
        send(&mut self.stream, 0x6F, self.session, &body).await;
        let (status, body) = receive(&mut self.stream, 0x6F).await;
        assert_eq!((status, &body[..14]), (0, &bytes("00000000 0000 0200 0000 0000 B200")[..]));
        assert_eq!(usize::from(u16::from_le_bytes([body[14], body[15]])), body.len() - 16);
        body[16..].to_vec()
    }

    async fn ask(&mut self, request: &str, expected: &str) {
        assert_eq!(self.unconnected(&bytes(request)).await, bytes(expected), "{request}");
    }

    async fn point(&self, name: &str) -> Json {
        let all = call(&self.engine, "read_points", json!({"id": "d1"})).await;
        let points = all["points"].as_array().unwrap();
        points.iter().find(|point| point["name"] == name).unwrap()["value"].clone()
    }
}

fn hex(data: &[u8]) -> String {
    data.iter().map(|byte| format!("{byte:02X}")).collect()
}

/// 이름 하나의 심벌 경로: 조각 91, 길이, 이름, 채움. 앞에 워드 수가 붙는다.
fn symbol(name: &str) -> String {
    let mut path = vec![0x91, name.len() as u8];
    path.extend(name.bytes());
    path.resize(path.len().next_multiple_of(2), 0);
    format!("{:02X}{}", path.len() / 2, hex(&path))
}

#[tokio::test]
async fn tag_examples_of_the_manual() {
    let mut plc = plc_on().await;
    plc.ask("4C 06 91 0A 54 6F 74 61 6C 43 6F 75 6E 74 01 00", "CC 00 00 00 C4 00 16 02 00 00")
        .await;
    // 심벌 인스턴스로 읽기. TotalCount 는 첫 심벌이다
    plc.ask("4C 03 20 6B 25 00 01 00 01 00", "CC 00 00 00 C4 00 16 02 00 00").await;
    plc.ask("4D 06 91 0A 43 61 72 74 6F 6E 53 69 7A 65 C4 00 01 00 0E 00 00 00", "CD 00 00 00")
        .await;
    assert_eq!(plc.point("CartonSize").await, 14);
    // 비트 2 를 켜고 비트 5 를 끈다
    plc.ask(
        "4E 07 91 0B 43 6F 6E 74 72 6F 6C 57 6F 72 64 00 04 00 04 00 00 00 DF FF FF FF",
        "CE 00 00 00",
    )
    .await;
    assert_eq!(plc.point("ControlWord").await, 4);
    call(
        &plc.engine,
        "write_point",
        json!({"device": "d1", "point": "ControlWord", "value": 476}),
    )
    .await;
    plc.ask(
        "0A 02 20 02 24 01 02 00 06 00 12 00 4C 04 91 05 70 61 72 74 73 00 01 00 \
         4C 07 91 0B 43 6F 6E 74 72 6F 6C 57 6F 72 64 00 01 00",
        "8A 00 00 00 02 00 06 00 10 00 CC 00 00 00 C4 00 2A 00 00 00 CC 00 00 00 C4 00 DC 01 00 00",
    )
    .await;
}

#[tokio::test]
async fn every_kind_of_value_goes_out_raw_and_comes_back() {
    let mut plc = plc_on().await;
    plc.ask(&format!("4C {} 0100", symbol("run")), "CC000000 C100 FF").await;
    plc.ask(&format!("4C {} 0100", symbol("Ratio")), "CC000000 CA00 0000403F").await;
    // 배율은 화면의 값에만 적용된다: 12.5 = 125 × 0.1
    plc.ask(&format!("4C {} 0100", symbol("Level")), "CC000000 C300 7D00").await;
    plc.ask(&format!("4D {} C300 0100 9CFF", symbol("Level")), "CD000000").await;
    assert_eq!(plc.point("Level").await, -10.0);
    plc.ask(&format!("4D {} C100 0100 00", symbol("Run")), "CD000000").await;
    assert_eq!(plc.point("Run").await, false);
    // 프로그램 범위: 조각 둘
    plc.ask(
        "4C 0C 91 0C 50726F6772616D3A4D61696E 91 07 436F756E746572 00 0100",
        "CC000000 C700 0201",
    )
    .await;
    // 배열: 번호는 조각 28, 여러 개를 한 번에
    plc.ask("4C 05 91 06 526563697065 28 05 0300", "CC000000 C400 05000000 06000000 07000000")
        .await;
    plc.ask("4D 05 91 06 526563697065 28 06 C400 0200 01000000 02000000", "CD000000")
        .await;
    assert_eq!((plc.point("Recipe[6]").await, plc.point("Recipe[7]").await), (json!(1), json!(2)));
    // 조각 쓰기와 읽기는 원소 중간에서 나뉘어도 된다
    let recipe = "05 91 06 526563697065 28 0A";
    plc.ask(&format!("53 {recipe} C400 0200 00000000 010203040506"), "D3000000").await;
    plc.ask(&format!("53 {recipe} C400 0200 06000000 0708"), "D3000000").await;
    assert_eq!(
        (plc.point("Recipe[10]").await, plc.point("Recipe[11]").await),
        (json!(0x0403_0201), json!(0x0807_0605))
    );
    plc.ask(&format!("52 {recipe} 0200 03000000"), "D2000000 C400 0405060708").await;
    plc.ask(&format!("52 {recipe} 0200 08000000"), "D200FF01 0521").await;
    plc.ask(&format!("53 {recipe} C400 0200 08000000 01"), "D300FF01 0421").await;
}

#[tokio::test]
async fn refused_requests_name_the_reason_and_change_nothing() {
    let mut plc = plc_on().await;
    let total = symbol("TotalCount");
    for (request, expected) in [
        (format!("4C {} 0100", symbol("Missing")), "CC 00 04 01 0000"),
        ("4C 03 206B 2500 E803 0100".into(), "CC 00 05 00"), // 없는 인스턴스
        (format!("4C {total} 0200"), "CC 00 FF 01 0521"),    // 배열이 아니다
        (format!("4C {total}"), "CC 00 13 00"),
        ("4C 06 91 06 526563697065 29 00 2C01 0100".into(), "CC 00 FF 01 0521"), // Recipe[300]
        (format!("4D {total} C300 0100 0100"), "CD 00 FF 01 0721"),              // 타입이 다르다
        (format!("4D {total} C400 0100 0100"), "CD 00 13 00"),                   // 데이터가 모자란다
        (format!("4D {} C400 0100 01000000", symbol("Serial")), "CD 00 0F 00"),
        (format!("4E {total} 0800 0000000000000000 0000000000000000"), "CE 00 03 00"),
        (format!("77 {total}"), "F7 00 08 00"),
        ("4C 7F 9101".into(), "CC 00 26 00"),           // 경로가 요청보다 길다
        ("4C 01 9109 0100".into(), "CC 00 04 01 0000"), // 이름이 경로보다 길다
        ("01 02 2077 2401".into(), "81 00 05 00"),
        ("0A 02 2002 2401 FFFF 0600".into(), "8A 00 13 00"),
        ("0A 02 2002 2401 0100 FFFF".into(), "8A 00 13 00"),
    ] {
        plc.ask(&request, expected).await;
    }
    // 묶음은 되는 것은 하고 상태 1E 로 알린다
    let request = format!("0A 02 20022401 0200 0600 1600 4C {total} 0100 4C {} 0100", symbol("nope"));
    plc.ask(&request, "8A 00 1E 00 0200 0600 1000 CC000000 C400 16020000 CC000401 0000")
        .await;
    assert_eq!((plc.point("TotalCount").await, plc.point("Serial").await), (json!(534), json!(7)));
    let frames = call(&plc.engine, "get_frames", json!({})).await;
    let frames = frames["frames"].as_array().unwrap();
    assert!(
        frames
            .iter()
            .any(|frame| frame["summary"] == "Write Tag serial -> status 0F" && frame["exception"] == 0x0F)
    );
}

/// 응답 크기가 504바이트인 접속을 열고 우리가 쓸 접속 번호를 돌려준다.
async fn open(plc: &mut Plc, size: &str, trigger: &str) -> Vec<u8> {
    let request = format!(
        "54 02 20062401 0A0E 02000020 78563412 1100 3713 2A000000 03000000 34122000 {size} 01402000 {size} {trigger} 03 0100 2002 2401"
    );
    plc.unconnected(&bytes(&request)).await
}

#[tokio::test]
async fn a_connection_carries_large_reads_in_pieces() {
    let mut plc = plc_on().await;
    let reply = open(&mut plc, "F843", "A3").await;
    assert_eq!(reply[..4], [0xD4, 0, 0, 0]);
    assert_eq!(reply[8..], bytes("78563412 1100 3713 2A000000 34122000 01402000 0000"));
    let id = hex(&reply[4..8]);
    assert_eq!(open(&mut plc, "F843", "A3").await[..6], bytes("D4 00 01 01 0001")); // 같은 접속을 또 연다

    let mut values = Vec::new();
    for sequence in 1u8..=4 {
        let offset = hex(&(values.len() as u32).to_le_bytes());
        let request = format!("{sequence:02X}00 52 04 91 06 526563697065 2C01 {offset}");
        let request = bytes(&request);
        let size = hex(&(request.len() as u16).to_le_bytes());
        let body = bytes(&format!("00000000 0000 0200 A100 0400 {id} B100 {size} {}", hex(&request)));
        send(&mut plc.stream, 0x70, plc.session, &body).await;
        let (_, body) = receive(&mut plc.stream, 0x70).await;
        // 주소 항목에는 연 쪽이 고른 번호가 온다
        assert_eq!(body[..18], bytes("00000000 0000 0200 A100 0400 78563412 B100"));
        let data = &body[20..];
        assert!(data.len() <= 504, "{}", data.len());
        assert_eq!(data[..4], [sequence, 0, 0xD2, 0]);
        assert_eq!(data[6..8], [0xC4, 0]);
        values.extend_from_slice(&data[8..]);
        if data[4] == 0 {
            break;
        }
        assert_eq!(data[4], 6);
    }
    let expected: Vec<u8> = (0..300u32).flat_map(u32::to_le_bytes).collect();
    assert_eq!(values, expected);

    let close = "4E 02 20062401 0A0E 1100 3713 2A000000 03 00 0100 2002 2401";
    plc.ask(close, "CE 00 00 00 1100 3713 2A000000 0000").await;
    plc.ask(close, "CE 00 01 01 0701 1100 3713 2A000000 0000").await;
    // I/O 접속과 지나치게 작은 크기는 거절한다
    assert_eq!(open(&mut plc, "F843", "01").await[..6], bytes("D4 00 01 01 0301"));
    assert_eq!(open(&mut plc, "0142", "A3").await[..6], bytes("D4 00 01 01 0901"));
}

#[tokio::test]
async fn the_tag_list_can_be_uploaded() {
    let mut plc = plc_on().await;
    let first = "01000000 0A00 546F74616C436F756E74 C400 02000000 0A00 436172746F6E53697A65 C400";
    let reply = plc.unconnected(&bytes("55 03 20 6B 25 00 00 00 02 00 01 00 02 00")).await;
    let first = [&bytes("D5000000")[..], &bytes(first)].concat();
    assert_eq!(reply[..first.len()], first);
    // 프로그램은 심벌 하나로, 배열은 비트 13 으로 나온다
    let text = hex(&reply);
    assert!(text.contains(&format!("0C00{}6810", hex(b"Program:Main"))), "{text}");
    assert!(text.ends_with(&format!("0600{}C420", hex(b"Recipe"))), "{text}");
    // 프로그램 안의 목록
    let request = "55 0A 91 0C 50726F6772616D3A4D61696E 206B 25000000 0200 0100 0200";
    plc.ask(request, "D5000000 01000000 0700 436F756E746572 C700").await;
}

#[tokio::test]
async fn devices_identify_themselves_over_tcp_and_udp() {
    let mut plc = plc_on().await;
    send(&mut plc.stream, 0x63, [0; 4], &[]).await;
    let (status, body) = receive(&mut plc.stream, 0x63).await;
    let identity = "0100 0E00 A600 200B 6030 001D1E0F 0B 313735362D4C3833452F42";
    let port = hex(&plc.port.to_be_bytes());
    let expected = bytes(&format!("0100 0C00 2D00 0100 0002 {port} 7F000001 0000000000000000 {identity} 03"));
    assert_eq!((status, &body), (0, &expected));
    plc.ask("01 02 20012401", &format!("81000000 {identity}")).await;
    plc.ask("0E 03 20012401 3007", "8E000000 0B 313735362D4C3833452F42").await;

    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    socket.connect(("127.0.0.1", plc.port)).await.unwrap();
    let request = bytes("6300 0000 00000000 00000000 4669656C644D6F6B 00000000");
    let mut reply = [0; 512];
    let mut size = 0;
    // 탐색은 TCP 와 따로 열리므로 조금 늦을 수 있다
    for _ in 0..50 {
        let _ = socket.send(&request[..10]).await;
        let _ = socket.send(&request).await;
        if let Ok(Ok(received)) = tokio::time::timeout(Duration::from_millis(200), socket.recv(&mut reply)).await {
            size = received;
            break;
        }
    }
    assert_eq!(reply[24..size.max(24)], expected);

    // 장비를 멈추면 탐색도 멈추고 포트를 놓는다
    call(&plc.engine, "stop_device", json!({"id": "d1"})).await;
    let mut free = false;
    for _ in 0..50 {
        free = UdpSocket::bind(("127.0.0.1", plc.port)).await.is_ok();
        if free {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(free);
}

#[tokio::test]
async fn broken_frames_do_not_stop_the_server() {
    let mut plc = plc_on().await;
    // 세션이 다르다, 모르는 명령, 항목이 깨졌다
    send(&mut plc.stream, 0x6F, [9; 4], &[0; 16]).await;
    assert_eq!(receive(&mut plc.stream, 0x6F).await, (0x64, vec![]));
    send(&mut plc.stream, 0x99, [0; 4], &[]).await;
    assert_eq!(receive(&mut plc.stream, 0x99).await, (1, vec![]));
    for body in ["", "00000000 0000 FFFF", "00000000 0000 0200 0000 0000 B200 FF00 4C"] {
        send(&mut plc.stream, 0x6F, plc.session, &bytes(body)).await;
        assert_eq!(receive(&mut plc.stream, 0x6F).await, (3, vec![]), "{body}");
    }
    // 열지 않은 접속에는 답이 없다
    send(
        &mut plc.stream,
        0x70,
        plc.session,
        &bytes("00000000 0000 0200 A100 0400 01020304 B100 0200 0100"),
    )
    .await;
    // CIP 부분이 무작위여도 답한다
    let mut state = 7u32;
    let noise: Vec<u8> = std::iter::repeat_with(|| {
        state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
        (state >> 16) as u8
    })
    .take(1000)
    .collect();
    for chunk in noise.chunks(25) {
        let reply = plc.unconnected(chunk).await;
        assert_eq!(reply[0], chunk[0] | 0x80);
    }
    let mut other = TcpStream::connect(("127.0.0.1", plc.port)).await.unwrap();
    other.write_all(&[0xFF; 1000]).await.unwrap();
    let mut rest = Vec::new();
    let _ = other.read_to_end(&mut rest).await;
    assert!(rest.is_empty());
    plc.ask(&format!("4C {} 0100", symbol("parts")), "CC000000 C400 2A000000").await;
}

/// 다른 사람이 만든 서버로는 `tests/interop/enip_client.py` 가 확인한다
#[tokio::test]
async fn the_built_in_client_reads_and_writes() {
    let port = free_tcp_port();
    let mut map = plc();
    map["points"].as_array_mut().unwrap().push(fixed("Small", "uint8", json!(200)));
    map["points"]
        .as_array_mut()
        .unwrap()
        .push(fixed("Cell[2].Level[1]", "float64", json!(0.5)));
    let (dir, engine) = running(map, json!({"protocol": "enip", "port": port})).await;
    let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
    for (name, value) in [
        ("TotalCount", "534"),
        ("Run", "true"),
        ("Ratio", "0.75"),
        ("Program:Main.Counter", "258"),
        ("Level", "12.5"),
        ("Recipe[3]", "3"),
        ("Recipe[299]", "299"),
        ("Small", "200"),
        ("Cell[2].Level[1]", "0.5"),
    ] {
        let index = poll.find(name).unwrap();
        assert_eq!(poll.read(index).await.unwrap().value.to_string(), value, "{name}");
    }
    // 1756-PM020 의 Read Tag 예제가 Unconnected Send 안에 들어 있다
    let total = poll.find("TotalCount").unwrap();
    poll.read(total).await.unwrap();
    let message = [&bytes("4C 06 91 0A")[..], b"TotalCount", &bytes("01 00")].concat();
    assert!(poll.frames[0].0.windows(message.len()).any(|part| part == message));

    let mut fresh = Poll::open(dir.path(), "d1", None).unwrap();
    for (name, value) in [
        ("TotalCount", "-5"),
        ("Run", "false"),
        ("Ratio", "-2.5"),
        ("Program:Main.Counter", "65535"),
        ("Level", "-1.5"),
        ("Recipe[299]", "7"),
        ("Small", "9"),
        ("Cell[2].Level[1]", "1.25"),
    ] {
        let index = fresh.find(name).unwrap();
        let raw = fresh.encode(index, value).unwrap();
        fresh.write(index, raw).await.unwrap();
        // 쓰기 전에 읽어 타입을 알아낸다
        assert_eq!(fresh.frames.len(), 2, "{name}");
        assert_eq!(fresh.read(index).await.unwrap().value.to_string(), value, "{name}");
    }
    let serial = poll.find("Serial").unwrap();
    assert_eq!(poll.write(serial, vec![0, 1]).await.err(), Some(Failure::Exception(0x0F)));

    call(&engine, "stop_device", json!({"id": "d1"})).await;
    assert!(poll.read(0).await.is_err());
    call(&engine, "start_device", json!({"id": "d1"})).await;
    assert!(poll.read(0).await.is_ok());
}
