//! 벡터는 SLMP Reference Manual(SH-080956ENG) 5.2, 5.6 절의 예제다. 머리(3E)는 4.1, 4.2 절의 형식대로 붙였다.

mod common;

use common::{bytes, call, free_tcp_port, free_udp_port, running};
use fieldmock_engine::Engine;
use fieldmock_engine::client::Failure;
use fieldmock_engine::poll::Poll;
use serde_json::{Value as Json, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};

fn word(at: &str, value: u32) -> Json {
    json!({"name": at, "at": at, "type": "uint16", "source": {"kind": "fixed", "value": value}})
}

/// `head` 부터 이어지는 비트들. `bits` 의 첫 글자가 가장 낮은 번호다.
fn bits(device: &str, radix: u32, head: u32, bits: &str) -> Vec<Json> {
    let name = |number| {
        if radix == 16 {
            format!("{device}{number:X}")
        } else {
            format!("{device}{number}")
        }
    };
    (head..)
        .zip(bits.chars())
        .map(|(number, bit)| json!({"name": name(number), "at": name(number), "type": "bool", "source": {"kind": "fixed", "value": bit == '1'}}))
        .collect()
}

fn plc() -> Json {
    let mut points = vec![
        word("D0", 0x1995),
        word("D100", 0x1234),
        word("D101", 2),
        word("D102", 0x1DEF),
        word("W1A0", 0x0A0B),
        word("ZR16", 0x00FF),
        json!({"name": "total", "at": "D1500", "type": "uint32", "source": {"kind": "fixed", "value": 0x4C54_4F4E}}),
        json!({"name": "ratio", "at": "D350", "type": "float32", "source": {"kind": "fixed", "value": 0.75}}),
        json!({"name": "serial", "at": "D200", "type": "uint16", "access": "r", "source": {"kind": "fixed", "value": 7}}),
        json!({"name": "flag", "at": "D50.A", "type": "bool", "source": {"kind": "fixed", "value": true}}),
    ];
    // 5.2 절 읽기 예: M100-M131 = 1234H, 0002H
    points.extend(bits("M", 10, 100, "00101100010010000100000000000000"));
    points.extend(bits("X", 16, 0x20, "1100"));
    points.extend(bits("M", 10, 50, "1"));
    points.extend(bits("Y", 16, 0x2F, "0"));
    json!({"id": "plc", "name": "PLC", "family": "mc", "order": "CDAB", "points": points})
}

struct Plc {
    _dir: TempDir,
    engine: Engine,
    stream: TcpStream,
    ascii: bool,
}

async fn plc_on(frame: &str) -> Plc {
    let port = free_tcp_port();
    let (dir, engine) = running(plc(), json!({"protocol": "mc", "port": port, "options": {"frame": frame}})).await;
    Plc {
        _dir: dir,
        engine,
        stream: TcpStream::connect(("127.0.0.1", port)).await.unwrap(),
        ascii: frame == "3e-ascii",
    }
}

impl Plc {
    /// 명령부터의 요청을 3E 로 감싸 보내고, 응답의 종료 코드부터를 돌려준다.
    async fn ask(&mut self, command: &[u8]) -> Vec<u8> {
        let (request, prefix) = if self.ascii {
            let body = [b"0010", command].concat();
            (
                [format!("500000FF03FF00{:04X}", body.len()).as_bytes(), &body].concat(),
                b"D00000FF03FF00".to_vec(),
            )
        } else {
            let length = (command.len() as u16 + 2).to_le_bytes();
            (
                [&bytes("5000 00 FF FF03 00")[..], &length, &[0x10, 0], command].concat(),
                bytes("D000 00 FF FF03 00"),
            )
        };
        self.stream.write_all(&request).await.unwrap();
        let mut head = vec![0; prefix.len()];
        self.stream.read_exact(&mut head).await.unwrap();
        assert_eq!(head, prefix);
        let size = if self.ascii {
            let mut size = [0; 4];
            self.stream.read_exact(&mut size).await.unwrap();
            usize::from_str_radix(std::str::from_utf8(&size).unwrap(), 16).unwrap()
        } else {
            usize::from(self.stream.read_u16_le().await.unwrap())
        };
        let mut body = vec![0; size];
        self.stream.read_exact(&mut body).await.unwrap();
        body
    }

    async fn hex(&mut self, command: &str, expected: &str) {
        assert_eq!(self.ask(&bytes(command)).await, bytes(expected), "{command}");
    }

    async fn text(&mut self, command: &str, expected: &str) {
        let answer = self.ask(command.as_bytes()).await;
        assert_eq!(String::from_utf8_lossy(&answer), expected, "{command}");
    }

    async fn point(&self, name: &str) -> Json {
        let all = call(&self.engine, "read_points", json!({"id": "d1"})).await;
        let points = all["points"].as_array().unwrap();
        points.iter().find(|point| point["name"] == name).unwrap()["value"].clone()
    }
}

#[tokio::test]
async fn binary_examples_of_the_manual() {
    let mut plc = plc_on("3e-binary").await;
    // 읽기: 비트 단위, 비트 디바이스의 워드 단위, 워드 디바이스
    plc.hex("0104 0100 640000 90 0800", "0000 00 10 11 00").await;
    plc.hex("0104 0000 640000 90 0200", "0000 3412 0200").await;
    plc.hex("0104 0000 640000 A8 0300", "0000 3412 0200 EF1D").await;
    // 부동소수 0.75: D350 = 0000H, D351 = 3F40H
    plc.hex("0104 0000 5E0100 A8 0200", "0000 0000 403F").await;
    // 임의 읽기: D0, M100 워드, D1500 더블워드(4E 4F 54 4C)
    plc.hex("0304 0000 02 01 000000A8 64000090 DC0500A8", "0000 9519 3412 4E4F544C")
        .await;
    // 쓰기: 비트 단위 M100-M107 = 11001100, 워드 단위 M100 = 2347H AB96H, D100 = 1995H 1202H 1130H
    plc.hex("0114 0100 640000 90 0800 11001100", "0000").await;
    plc.hex("0104 0000 640000 90 0100", "0000 3312").await;
    plc.hex("0114 0000 640000 90 0200 472396AB", "0000").await;
    plc.hex("0104 0000 640000 90 0200", "0000 472396AB").await;
    plc.hex("0114 0000 640000 A8 0300 95190212 3011", "0000").await;
    assert_eq!(plc.point("D102").await, 0x1130);
    // 임의 쓰기: M50 끄고 Y2F 켜기
    plc.hex("0214 0100 02 320000 90 00 2F0000 9D 01", "0000").await;
    assert_eq!((plc.point("M50").await, plc.point("Y2F").await), (json!(false), json!(true)));
    plc.hex("0214 0000 01 01 000000A8 5005 DC0500A8 02024304", "0000").await;
    assert_eq!(
        (plc.point("D0").await, plc.point("total").await),
        (json!(0x0550), json!(0x0443_0202))
    );
    // CPU 형명: 16글자와 형명 코드(Q03UDECPU = 0268H)
    plc.hex("0101 0000", "0000 51303355444543505520202020202020 6802").await;
}

#[tokio::test]
async fn ascii_examples_of_the_manual() {
    let mut plc = plc_on("3e-ascii").await;
    plc.text("04010001M*0001000008", "000000101100").await;
    plc.text("04010000M*0001000002", "000012340002").await;
    plc.text("04010000D*0001000003", "0000123400021DEF").await;
    // 더블워드는 상위 워드부터 온다
    plc.text("040300000101D*000000D*001500", "000019954C544F4E").await;
    plc.text("14010001M*000100000811001100", "0000").await;
    plc.text("04010001M*0001000008", "000011001100").await;
    plc.text("14010000M*00010000022347AB96", "0000").await;
    plc.text("14010000D*0001000003199512021130", "0000").await;
    assert_eq!(plc.point("D101").await, 0x1202);
    plc.text("1402000102M*00005000Y*00002F01", "0000").await;
    assert_eq!(plc.point("Y2F").await, true);
    plc.text("01010000", "0000Q03UDECPU       0268").await;
    // X, W, ZR 번호는 16진 글자다. 앞의 0 과 * 는 빈칸이어도 된다
    plc.text("04010001X*0000200004", "00001100").await;
    plc.text("04010000W    1A00001", "00000A0B").await;
    plc.text("04010000ZR0000100001", "000000FF").await;
    // iQ-R 형식
    plc.text("04010002D***000001000001", "00001995").await;
    plc.text("0402zzzz", "C05000FF03FF000402zzzz").await;
    plc.text("04010000M*0009990001", "C05600FF03FF0004010000").await;
}

#[tokio::test]
async fn the_wide_format_of_iq_r_reads_and_writes() {
    let mut plc = plc_on("3e-binary").await;
    plc.hex("0104 0200 A0010000 B400 0100", "0000 0B0A").await;
    plc.hex("0104 0300 20000000 9C00 0300", "0000 11 00").await;
    plc.hex("0214 0300 01 32000000 9000 0000", "0000").await;
    assert_eq!(plc.point("M50").await, false);
}

#[tokio::test]
async fn refused_requests_name_the_reason_and_change_nothing() {
    let mut plc = plc_on("3e-binary").await;
    let route = "00 FF FF03 00";
    for (command, end_code) in [
        ("0104 0000 0F2700 A8 0100", "56C0"),                    // 없는 디바이스 번호
        ("0104 0000 660000 A8 0200", "56C0"),                    // D102 다음은 비어 있다
        ("0104 0000 640000 77 0100", "5BC0"),                    // 모르는 디바이스
        ("0104 0100 640000 A8 0100", "5CC0"),                    // 워드 디바이스를 비트로
        ("0104 0000 640000 A8 0000", "51C0"),                    // 0점
        ("0104 0000 640000 A8 C103", "51C0"),                    // 961점
        ("0104 0100 640000 90 011C", "52C0"),                    // 7169점
        ("0304 0000 00 00", "53C0"),                             // 0점
        ("0214 0100 00", "54C0"),                                // 0점
        ("0104 0000 640000 A8", "61C0"),                         // 점수가 없다
        ("0104 0000 640000 A8 0100 00", "61C0"),                 // 남는 바이트
        ("0114 0000 640000 A8 0200 0100", "61C0"),               // 데이터가 모자란다
        ("0114 0000 C80000 A8 0100 0100", "5BC0"),               // 읽기 전용
        ("0110 0000 0100 00 00", "59C0"),                        // 원격 RUN
        ("0104 0800 640000 A8 0100", "59C0"),                    // 확장 지정
        ("0214 0000 02 00 640000A8 0500 C80000A8 0600", "5BC0"), // 둘째가 읽기 전용이면 첫째도 그대로
    ] {
        let expected = format!("{end_code} {route} {}", &command[..9]);
        plc.hex(command, &expected).await;
    }
    assert_eq!(plc.point("D100").await, 0x1234);
    let frames = call(&plc.engine, "get_frames", json!({})).await;
    let last = frames["frames"]
        .as_array()
        .unwrap()
        .iter()
        .max_by_key(|frame| frame["seq"].as_u64())
        .unwrap()
        .clone();
    assert_eq!((&last["exception"], &last["device"]), (&json!(0x5B), &json!("d1")), "{last}");
    assert!(last["summary"].as_str().unwrap().contains("C05B"), "{last}");
}

#[tokio::test]
async fn held_values_and_single_bits_show_on_the_wire() {
    let mut plc = plc_on("3e-binary").await;
    plc.hex("0104 0000 320000 A8 0100", "0000 0004").await;
    plc.hex("0114 0000 320000 A8 0100 0000", "0000").await;
    assert_eq!(plc.point("flag").await, false);
    call(
        &plc.engine,
        "write_point",
        json!({"device": "d1", "point": "total", "value": 0x0102_0304}),
    )
    .await;
    plc.hex("0104 0000 DC0500 A8 0200", "0000 0403 0201").await;
}

#[tokio::test]
async fn broken_frames_close_the_connection_and_the_server_lives_on() {
    let port = free_tcp_port();
    let (_dir, _engine) = running(plc(), json!({"protocol": "mc", "port": port})).await;
    let noise: Vec<u8> = (0..1000u32).map(|step| (step.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
    for broken in [
        bytes("5000 00FFFF0300 0000"),
        bytes("5000 00FFFF0300 FFFF 1000"),
        bytes("5000 00FFFF0300 0500 1000010400"),
        bytes("5400 3412 0000 00FFFF0300"),
        noise,
    ] {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stream.write_all(&broken).await.unwrap();
        let mut rest = Vec::new();
        let _ = stream.read_to_end(&mut rest).await;
        assert!(rest.is_empty(), "{broken:02X?}");
    }
    // 둘로 나뉘어 온 요청
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.write_all(&bytes("5000 00FF FF03 00 0C00 10")).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    stream.write_all(&bytes("00 0104 0000 640000 A8 0100")).await.unwrap();
    let mut reply = [0; 13];
    stream.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply.to_vec(), bytes("D000 00FF FF03 00 0400 0000 3412"));
}

#[tokio::test]
async fn udp_answers_the_same_frames_and_ignores_broken_ones() {
    let port = free_udp_port();
    let options = json!({"transport": "udp"});
    let (_dir, _engine) = running(plc(), json!({"protocol": "mc", "port": port, "options": options})).await;
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    socket.connect(("127.0.0.1", port)).await.unwrap();
    let request = bytes("5000 00FF FF03 00 0C00 1000 0104 0000 640000 A8 0100");
    socket.send(&request[..15]).await.unwrap();
    socket.send(&[0xFF; 40]).await.unwrap();
    socket.send(&request).await.unwrap();
    let mut reply = [0; 64];
    let size = tokio::time::timeout(std::time::Duration::from_secs(5), socket.recv(&mut reply))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reply[..size].to_vec(), bytes("D000 00FF FF03 00 0400 0000 3412"));
}

/// 요청은 5.2 절의 예와 같은 형식이다. 서버 쪽은 pymcprotocol 로 확인한다(`tests/interop/mc.py`).
#[tokio::test]
async fn the_built_in_client_reads_and_writes() {
    for (frame, transport) in [("3e-binary", "tcp"), ("3e-ascii", "tcp"), ("3e-binary", "udp"), ("3e-ascii", "udp")] {
        let port = if transport == "udp" { free_udp_port() } else { free_tcp_port() };
        let mut map = plc();
        let more = json!([
            {"name": "half", "at": "D60", "type": "uint8", "byte": "high"},
            {"name": "label", "at": "D70", "type": "string", "length": 5}
        ]);
        map["points"].as_array_mut().unwrap().extend(more.as_array().unwrap().clone());
        let device = json!({"id": "d1", "name": "d1", "map": "plc", "protocol": "mc", "port": port, "options": {"frame": frame, "transport": transport}});
        let (dir, engine) = running(map, device).await;
        let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
        let at = |poll: &Poll, name: &str| poll.find(name).unwrap();
        for (name, value) in [
            ("D100", "4660"),
            ("W1A0", "2571"),
            ("ZR16", "255"),
            ("total", "1280593742"),
            ("ratio", "0.75"),
            ("flag", "true"),
            ("M102", "true"),
            ("X22", "false"),
        ] {
            let index = at(&poll, name);
            assert_eq!(
                poll.read(index).await.unwrap().value.to_string(),
                value,
                "{frame} {transport} {name}"
            );
        }
        let index = at(&poll, "D100");
        poll.read(index).await.unwrap();
        let sent = match frame {
            "3e-binary" => bytes("50 00 00 FF FF 03 00 0C 00 04 00 01 04 00 00 64 00 00 A8 01 00"),
            _ => b"500000FF03FF000018000404010000D*0001000001".to_vec(),
        };
        assert_eq!(poll.frames[0].0, sent);

        for (name, value) in [
            ("D100", "7"),
            ("total", "4000000000"),
            ("ratio", "-2.5"),
            ("M102", "false"),
            ("Y2F", "true"),
            ("half", "9"),
            ("label", "hello"),
            ("flag", "false"),
        ] {
            let index = at(&poll, name);
            let raw = poll.encode(index, value).unwrap();
            poll.write(index, raw).await.unwrap();
            assert_eq!(
                poll.read(index).await.unwrap().value.to_string(),
                value,
                "{frame} {transport} {name}"
            );
        }
        let serial = at(&poll, "serial");
        assert_eq!(poll.write(serial, vec![1]).await.err(), Some(Failure::Exception(0xC05B)));

        // 껐다 켜면 새로 접속한다
        call(&engine, "stop_device", json!({"id": "d1"})).await;
        assert!(poll.read(0).await.is_err());
        call(&engine, "start_device", json!({"id": "d1"})).await;
        assert!(poll.read(0).await.is_ok());
    }
}

/// 비트 하나를 써도 같은 워드의 다른 비트는 남는다
#[tokio::test]
async fn writing_one_bit_keeps_the_rest_of_the_word() {
    let bit = |at: &str, on: bool| json!({"name": at, "at": at, "type": "bool", "source": {"kind": "fixed", "value": on}});
    let map = json!({"id": "plc", "name": "PLC", "family": "mc", "points": [bit("D50.3", true), bit("D50.A", false), bit("D50.F", true)]});
    let port = free_tcp_port();
    let (dir, _engine) = running(map, json!({"protocol": "mc", "port": port})).await;
    let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
    poll.write(1, vec![1]).await.unwrap();
    assert_eq!(poll.frames.len(), 2);
    for index in 0..3 {
        assert_eq!(poll.read(index).await.unwrap().value.to_string(), "true");
    }
    poll.write(0, vec![0]).await.unwrap();
    assert_eq!(poll.read(2).await.unwrap().value.to_string(), "true");
}
