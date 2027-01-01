//! 벡터는 W342(SYSMAC CS/CJ/CP Communications Commands) 3-3, 5-1-3, 5-2, 5-3 절의 필드 표로 손으로 만들었다.

mod common;

use std::time::Duration;

use common::{bytes, call, free_tcp_port, free_udp_port, running};
use fieldmock_engine::Engine;
use fieldmock_engine::client::Failure;
use fieldmock_engine::poll::Poll;
use serde_json::{Value as Json, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};

fn fixed(name: &str, at: &str, kind: &str, value: Json) -> Json {
    json!({"name": name, "at": at, "type": kind, "source": {"kind": "fixed", "value": value}})
}

fn plc() -> Json {
    let mut serial = fixed("serial", "D200", "uint16", json!(7));
    serial["access"] = json!("r");
    let mut lock = fixed("lock", "CIO10.05", "bool", json!(true));
    lock["access"] = json!("r");
    json!({"id": "plc", "name": "PLC", "family": "fins", "order": "CDAB", "points": [
        fixed("speed", "D100", "uint16", json!(0x1234)),
        fixed("next", "D101", "uint16", json!(2)),
        fixed("total", "D102", "uint32", json!(0x0102_0304)),
        serial,
        fixed("run", "CIO10.03", "bool", json!(true)),
        fixed("alarm", "CIO10.04", "bool", json!(false)),
        lock,
        fixed("last", "CIO10.15", "bool", json!(true)),
        fixed("first", "CIO11.00", "bool", json!(true)),
        fixed("work", "W5", "uint16", json!(0x0A0B)),
        fixed("aux", "A100", "uint16", json!(9)),
        fixed("extended", "E0_200", "uint16", json!(0x0C0D)),
        fixed("high", "E10_1", "uint16", json!(0x0E0F)),
    ]})
}

struct Plc {
    _dir: TempDir,
    engine: Engine,
    socket: UdpSocket,
}

async fn udp() -> Plc {
    let port = free_udp_port();
    let (dir, engine) = running(plc(), json!({"protocol": "fins", "port": port, "options": {"node": 5}})).await;
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    socket.connect(("127.0.0.1", port)).await.unwrap();
    Plc { _dir: dir, engine, socket }
}

impl Plc {
    async fn send(&self, frame: &str) {
        self.socket.send(&bytes(frame)).await.unwrap();
    }

    async fn receive(&self) -> Vec<u8> {
        let mut reply = vec![0; 4096];
        let size = tokio::time::timeout(Duration::from_secs(5), self.socket.recv(&mut reply))
            .await
            .expect("no answer")
            .unwrap();
        reply.truncate(size);
        reply
    }

    /// 노드 34(22H)가 노드 5 로 보내고, 응답에서는 두 주소가 바뀌어야 한다.
    async fn ask(&self, command: &str, expected: &str) {
        self.send(&format!("80 00 07 00 05 00 00 22 00 9A {command}")).await;
        let code = &bytes(command)[..2];
        let expected = [&bytes("C0 00 02 00 22 00 00 05 00 9A")[..], code, &bytes(expected)].concat();
        assert_eq!(self.receive().await, expected, "{command}");
    }

    async fn point(&self, name: &str) -> Json {
        let all = call(&self.engine, "read_points", json!({"id": "d1"})).await;
        let points = all["points"].as_array().unwrap();
        points.iter().find(|point| point["name"] == name).unwrap()["value"].clone()
    }
}

#[tokio::test]
async fn memory_is_read_and_written_byte_for_byte() {
    let plc = udp().await;
    plc.ask("0101 82 0064 00 0002", "0000 1234 0002").await;
    // 32비트 값은 낮은 워드 주소에 하위 워드가 있다
    plc.ask("0101 82 0066 00 0002", "0000 0304 0102").await;
    // 비트 하나는 한 바이트다. CIO10.03 부터 셋, CIO10.15 에서 다음 워드로 넘어가는 둘
    plc.ask("0101 30 000A 03 0003", "0000 01 00 01").await;
    plc.ask("0101 30 000A 0F 0002", "0000 01 01").await;
    plc.ask("0101 B0 000A 00 0001", "0000 8028").await;
    plc.ask("0101 B1 0005 00 0001", "0000 0A0B").await;
    plc.ask("0101 A0 00C8 00 0001", "0000 0C0D").await;
    plc.ask("0101 60 0001 00 0001", "0000 0E0F").await;
    plc.ask("0101 82 0064 00 0000", "0000").await;
    // 복수 읽기: D100, CIO10.03, W5
    plc.ask("0104 82 0064 00 30 000A 03 B1 0005 00", "0000 82 1234 30 01 B1 0A0B").await;
    plc.ask("0104", "0000").await;

    plc.ask("0102 82 0066 00 0002 5678 1234", "0000").await;
    assert_eq!(plc.point("total").await, 0x1234_5678);
    // 읽기 전용 비트가 같은 워드에 있어도 옆 비트는 쓸 수 있다
    plc.ask("0102 30 000A 03 0002 00 01", "0000").await;
    assert_eq!((plc.point("run").await, plc.point("alarm").await), (json!(false), json!(true)));
    plc.ask("0101 B0 000A 00 0001", "0000 8030").await;
    // 워드 항목의 비트 하나
    plc.ask("0102 02 0064 00 0001 01", "0000").await;
    assert_eq!(plc.point("speed").await, 0x1235);
    plc.ask("0103 82 0064 00 0002 BEEF", "0000").await;
    assert_eq!((plc.point("speed").await, plc.point("next").await), (json!(0xBEEF), json!(0xBEEF)));

    call(&plc.engine, "write_point", json!({"device": "d1", "point": "work", "value": 1})).await;
    plc.ask("0101 B1 0005 00 0001", "0000 0001").await;
}

#[tokio::test]
async fn cpu_data_and_status_have_the_documented_layout() {
    let plc = udp().await;
    // 상태 1, 모드 1, 치명 오류 2, 비치명 오류 2, 메시지 2, 오류 코드 2, 오류 메시지 16
    plc.ask("0601", "0000 01 04 0000 0000 0000 0000 20202020202020202020202020202020")
        .await;
    plc.send("80 00 02 00 05 00 00 22 00 01 0501 00").await;
    let reply = plc.receive().await;
    assert_eq!(reply.len(), 14 + 20 + 20 + 40 + 12);
    assert_eq!(&reply[14..34], b"CJ2H-CPU68          ");
    // IOM 23K, DM 32768워드
    assert_eq!((reply[14 + 82], &reply[14 + 83..14 + 85]), (23, &[0x80, 0x00][..]));
}

#[tokio::test]
async fn refused_requests_name_the_reason_and_change_nothing() {
    let plc = udp().await;
    for (command, end_code) in [
        ("0101 82 012C 00 0001", "1103"),       // 맵에 없는 시작 주소
        ("0101 82 0065 00 0009", "1104"),       // 끝이 맵을 벗어난다
        ("0101 B1 0200 00 0001", "1103"),       // W512 는 없다
        ("0101 B1 01FF 00 0002", "1104"),       // W511 다음
        ("0101 30 000A 10 0001", "1103"),       // 비트 16
        ("0101 89 0000 00 0001", "1101"),       // 만들지 않은 영역
        ("0101 82 0064 00 03E8", "110B"),       // 1000워드
        ("0101 82 0064 00", "1002"),            // 개수가 없다
        ("0101 82 0064 00 0001 00", "1001"),    // 남는 바이트
        ("0102 82 0064 00 0002 0001", "1003"),  // 데이터가 모자란다
        ("0102 82 00C8 00 0001 0001", "2101"),  // 읽기 전용 항목
        ("0102 30 000A 04 0002 01 00", "2101"), // 둘째 비트가 읽기 전용이면 첫째도 그대로
        ("0102 B3 0064 00 0001 0001", "2101"),  // A0-A447
        ("0103 82 0064 00 FFFF 0000", "1104"),  // 영역을 넘는 채우기
        ("0103 82 0064 00 0001 00", "1002"),
        ("0104 82 0064 00 77 0000 00", "1101"), // 하나라도 틀리면 읽지 않는다
        ("0104 82 0064", "1002"),
        ("0501 02", "110C"),
        ("0402", "0401"), // 만들지 않은 명령
    ] {
        plc.ask(command, end_code).await;
    }
    assert_eq!((plc.point("speed").await, plc.point("alarm").await), (json!(0x1234), json!(false)));
    let frames = call(&plc.engine, "get_frames", json!({})).await;
    let refused = |code: &str| {
        let frames = frames["frames"].as_array().unwrap();
        frames
            .iter()
            .any(|frame| frame["summary"].as_str().unwrap().ends_with(code) && frame["device"] == "d1")
    };
    assert!(refused("end code 2101") && refused("end code 1104"), "{frames}");
}

#[tokio::test]
async fn frames_for_others_and_broken_frames_get_no_answer() {
    let plc = udp().await;
    let noise: Vec<u8> = (0..1000u32)
        .map(|step| (step.wrapping_mul(2_654_435_761) >> 13) as u8 | 0x40)
        .collect();
    plc.socket.send(&noise).await.unwrap();
    plc.send("80 00 02 00 05 00 00 22 00 01 01").await; // 잘린 명령 코드
    plc.send("C0 00 02 00 05 00 00 22 00 02 0101 82 0064 00 0001").await; // 응답 프레임
    plc.send("80 00 02 00 06 00 00 22 00 03 0101 82 0064 00 0001").await; // 다른 노드
    plc.send("81 00 02 00 05 00 00 22 00 04 0102 82 0064 00 0001 0042").await; // 응답이 필요 없는 쓰기
    // 다음 요청의 답이 바로 와야 앞의 것들에 답이 없었다는 뜻이다. 노드 0 은 이 기기다
    plc.send("80 00 02 00 00 00 00 22 00 05 0101 82 0064 00 0001").await;
    assert_eq!(plc.receive().await, bytes("C0 00 02 00 22 00 00 00 00 05 0101 0000 0042"));
    let frames = call(&plc.engine, "get_frames", json!({})).await;
    let frames = frames["frames"].as_array().unwrap();
    assert!(frames.iter().any(|frame| frame["problem"] == "unknownUnit" && frame["unit"] == 6));
    assert_eq!(frames.iter().filter(|frame| frame["problem"] == "malformed").count(), 3);
}

async fn exchange(stream: &mut TcpStream, request: &str, size: usize) -> Vec<u8> {
    stream.write_all(&bytes(request)).await.unwrap();
    let mut reply = vec![0; size];
    tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut reply))
        .await
        .expect("no answer")
        .unwrap();
    reply
}

const HELLO: &str = "46494E53 0000000C 00000000 00000000";

#[tokio::test]
async fn tcp_gives_out_node_addresses_before_it_answers() {
    let port = free_tcp_port();
    let device = json!({"protocol": "fins", "port": port, "options": {"transport": "tcp", "node": 5}});
    let (_dir, _engine) = running(plc(), device).await;
    let connect = || TcpStream::connect(("127.0.0.1", port));

    let mut first = connect().await.unwrap();
    let reply = exchange(&mut first, &format!("{HELLO} 00000000"), 24).await;
    assert_eq!(reply, bytes("46494E53 00000010 00000001 00000000 000000EF 00000005"));
    let read = "46494E53 0000001A 00000002 00000000 80 00 02 00 05 00 00 EF 00 01 0101 82 0064 00 0001";
    let answer = bytes("46494E53 00000018 00000002 00000000 C0 00 02 00 EF 00 00 05 00 01 0101 0000 1234");
    assert_eq!(exchange(&mut first, read, 32).await, answer);

    // 두 번째 접속은 다음 번호를 받는다. 쓰고 있는 번호, 서버의 번호, 범위 밖은 거절된다
    let mut second = connect().await.unwrap();
    let reply = exchange(&mut second, &format!("{HELLO} 00000000"), 24).await;
    assert_eq!(reply[16..20], [0, 0, 0, 0xF0]);
    for (wanted, error) in [("000000EF", 0x21), ("00000005", 0x24), ("000000FF", 0x23), ("00000100", 0x23)] {
        let mut stream = connect().await.unwrap();
        let reply = exchange(&mut stream, &format!("{HELLO} {wanted}"), 24).await;
        assert_eq!((reply[11], reply[15]), (1, error), "{wanted}");
        assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
    }
    for (broken, error) in [
        ("48545450 00000008 00000000 00000000", 1),
        ("46494E53 FFFFFFFF 00000002 00000000", 2),
        ("46494E53 00000000 00000002 00000000", 2),
        ("46494E53 00000008 00000002 00000000", 3), // 노드 교환 전의 프레임
        ("46494E53 00000008 00000009 00000000", 3),
    ] {
        let mut stream = connect().await.unwrap();
        let reply = exchange(&mut stream, broken, 16).await;
        assert_eq!(
            reply,
            [&bytes("46494E53 00000008 00000003 000000")[..], &[error]].concat(),
            "{broken}"
        );
    }
    assert_eq!(exchange(&mut first, read, 32).await, answer);
}

/// 요청은 W342 5-3-2 절의 필드 표와 같은 순서다. 서버 쪽은 fins 패키지로 확인한다(`tests/interop/fins.py`).
#[tokio::test]
async fn the_built_in_client_reads_and_writes() {
    for transport in ["udp", "tcp"] {
        let port = if transport == "udp" { free_udp_port() } else { free_tcp_port() };
        let mut map = plc();
        let more = json!([
            {"name": "half", "at": "D60", "type": "uint8", "byte": "high"},
            {"name": "label", "at": "D70", "type": "string", "length": 5},
            fixed("ratio", "H10", "float64", json!(-0.125)),
            fixed("lamp", "D50.10", "bool", json!(true)),
            fixed("bell", "D50.11", "bool", json!(false)),
        ]);
        map["points"].as_array_mut().unwrap().extend(more.as_array().unwrap().clone());
        let device = json!({"protocol": "fins", "port": port, "options": {"node": 5, "transport": transport}});
        let (dir, engine) = running(map, device).await;
        let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
        for (name, value) in [
            ("speed", "4660"),
            ("total", "16909060"),
            ("ratio", "-0.125"),
            ("run", "true"),
            ("alarm", "false"),
            ("work", "2571"),
            ("aux", "9"),
            ("extended", "3085"),
            ("high", "3599"),
        ] {
            let index = poll.find(name).unwrap();
            assert_eq!(poll.read(index).await.unwrap().value.to_string(), value, "{transport} {name}");
        }
        let run = poll.find("run").unwrap();
        poll.read(run).await.unwrap();
        let sent = &poll.frames[0].0;
        let sent = if transport == "tcp" {
            // PLC 가 접속할 때 클라이언트에 준 번호
            assert_eq!(sent[..16], bytes("46494E53 0000001A 00000002 00000000"));
            assert_eq!(sent[16 + 7], 239);
            &sent[16..]
        } else {
            assert_eq!(sent[7], 1);
            &sent[..]
        };
        assert_eq!(sent[..7], bytes("80 00 02 00 05 00 00"));
        assert_eq!(sent[10..], bytes("01 01 30 00 0A 03 00 01"));

        for (name, value) in [
            ("speed", "7"),
            ("total", "4000000000"),
            ("ratio", "2.5"),
            ("half", "9"),
            ("label", "hello"),
            ("run", "false"),
            ("bell", "true"),
            ("high", "1"),
        ] {
            let index = poll.find(name).unwrap();
            let raw = poll.encode(index, value).unwrap();
            poll.write(index, raw).await.unwrap();
            assert_eq!(poll.read(index).await.unwrap().value.to_string(), value, "{transport} {name}");
        }
        // 비트 하나를 써도 같은 워드의 다른 비트는 남는다
        let lamp = poll.find("lamp").unwrap();
        assert_eq!(poll.read(lamp).await.unwrap().value.to_string(), "true");

        let serial = poll.find("serial").unwrap();
        assert_eq!(poll.write(serial, vec![1]).await.err(), Some(Failure::Exception(0x2101)));
        // A0-A447 은 맵에서 허용해도 쓸 수 없다
        let aux = poll.find("aux").unwrap();
        assert!(!poll.unlockable(&poll.points()[aux]) && poll.unlockable(&poll.points()[serial]));

        call(&engine, "stop_device", json!({"id": "d1"})).await;
        assert!(poll.read(0).await.is_err());
        call(&engine, "start_device", json!({"id": "d1"})).await;
        assert!(poll.read(0).await.is_ok(), "{transport}");
    }
}
