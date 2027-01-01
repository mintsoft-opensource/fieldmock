//! DL/T 698.45 기기를 소켓으로 확인한다.

mod common;

use std::time::Duration;

use common::{bytes, call, free_tcp_port, running};
use fieldmock_engine::client::Failure;
use fieldmock_engine::poll::Poll;
use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

fn map() -> Json {
    json!({"id": "meter", "name": "Meter", "family": "dlt698", "points": [
        {"name": "address", "at": "40010200", "type": "string", "length": 12, "access": "r",
         "source": {"kind": "fixed", "value": "123456789012"}},
        {"name": "energy", "at": "00100200", "type": "uint32", "access": "r"},
        {"name": "limit", "at": "F0010200", "type": "uint16"}
    ]})
}

fn crc(bytes: &[u8]) -> [u8; 2] {
    let mut crc = 0xffffu16;
    for byte in bytes {
        crc ^= u16::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 { (crc >> 1) ^ 0x8408 } else { crc >> 1 };
        }
    }
    (!crc).to_le_bytes()
}

/// 5장의 표대로 손으로 만든 프레임. 주소는 부속서 D.1 의 201605190907 이다.
fn frame(control: u8, apdu: &str) -> Vec<u8> {
    let apdu = bytes(apdu);
    let mut out = vec![0x68, (15 + apdu.len()) as u8, 0, control, 5, 7, 9, 0x19, 5, 0x16, 0x20, 0];
    out.extend(crc(&out[1..]));
    out.extend(apdu);
    out.extend(crc(&out[1..]));
    out.push(0x16);
    out
}

async fn read_frame(stream: &mut TcpStream) -> Vec<u8> {
    let mut head = [0u8; 3];
    let read = async {
        stream.read_exact(&mut head).await.unwrap();
        let mut rest = vec![0; usize::from(head[1]) + usize::from(head[2]) * 256 - 1];
        stream.read_exact(&mut rest).await.unwrap();
        [&head[..], &rest].concat()
    };
    timeout(Duration::from_secs(5), read).await.expect("no answer")
}

async fn ask(stream: &mut TcpStream, apdu: &str) -> Vec<u8> {
    stream.write_all(&frame(0x43, apdu)).await.unwrap();
    read_frame(stream).await
}

#[tokio::test]
async fn a_meter_is_read_written_and_read_again() {
    let port = free_tcp_port();
    let device = json!({"protocol": "dlt698", "port": port, "options": {"address": "201605190907"}});
    let (_dir, engine) = running(map(), device).await;
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();

    // D.3.1 의 APDU 를 담은 고정 프레임
    let request = bytes("68 17 00 43 05 07 09 19 05 16 20 00 15 60 05 01 01 40 01 02 00 00 C6 07 16");
    assert_eq!(frame(0x43, "05 01 01 40 01 02 00 00"), request);
    stream.write_all(&request).await.unwrap();
    let expected = frame(0xc3, "85 01 01 40 01 02 00 01 09 06 12 34 56 78 90 12 00 00");
    assert_eq!(read_frame(&mut stream).await, expected);

    call(&engine, "write_point", json!({"device": "d1", "point": "energy", "value": 123456})).await;
    let reply = ask(&mut stream, "05 01 02 00 10 02 00 00").await;
    assert_eq!(reply, frame(0xc3, "85 01 02 00 10 02 00 01 06 00 01 E2 40 00 00"));

    let reply = ask(&mut stream, "06 01 03 F0 01 02 00 12 01 F4 00").await;
    assert_eq!(reply, frame(0xc3, "86 01 03 F0 01 02 00 00 00 00"));
    let reply = ask(&mut stream, "05 01 04 F0 01 02 00 00").await;
    assert_eq!(reply, frame(0xc3, "85 01 04 F0 01 02 00 01 12 01 F4 00 00"));

    // 읽기 전용(3)과 없는 객체(4)
    let reply = ask(&mut stream, "06 01 05 00 10 02 00 06 00 00 00 01 00").await;
    assert_eq!(reply, frame(0xc3, "86 01 05 00 10 02 00 03 00 00"));
    let reply = ask(&mut stream, "05 01 06 00 20 02 00 00").await;
    assert_eq!(reply, frame(0xc3, "85 01 06 00 20 02 00 00 04 00 00"));

    let frames = call(&engine, "get_frames", json!({})).await;
    let text = frames.to_string();
    assert!(text.contains("GET 40010200") && text.contains("SET 00100200"), "{text}");
}

#[tokio::test]
async fn broken_input_is_dropped_and_the_next_request_is_answered() {
    let port = free_tcp_port();
    let device = json!({"protocol": "dlt698", "port": port, "options": {"address": "201605190907"}});
    let (_dir, _engine) = running(map(), device).await;
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();

    let mut state = 0x1234_5678u32;
    let noise: Vec<u8> = (0..1000)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        })
        .collect();
    let good = frame(0x43, "05 01 01 40 01 02 00 00");
    let mut wrong_sum = good.clone();
    wrong_sum[20] ^= 1;
    let mut stranger = frame(0x43, "05 01 01 40 01 02 00 00");
    stranger[5] = 8;
    let hcs = crc(&stranger[1..12]);
    stranger[12..14].copy_from_slice(&hcs);
    let end = stranger.len() - 3;
    let fcs = crc(&stranger[1..end]);
    stranger[end..end + 2].copy_from_slice(&fcs);
    let fragment = frame(0x63, "05 01 01 40 01 02 00 00");
    for part in [
        &noise,
        &bytes("68 00 00"),
        &bytes("68 FF FF"),
        &wrong_sum,
        &stranger,
        &fragment,
        &bytes("FE FE FE FE"),
        &good,
    ] {
        stream.write_all(part).await.unwrap();
    }
    let expected = frame(0xc3, "85 01 01 40 01 02 00 01 09 06 12 34 56 78 90 12 00 00");
    assert_eq!(read_frame(&mut stream).await, expected);
    // 풀 수 없는 APDU 와 지원하지 않는 서비스 (6.3.16)
    assert_eq!(ask(&mut stream, "05 01 03 00").await, frame(0xc3, "EE 03 01 00 00"));
    assert_eq!(
        ask(&mut stream, "07 01 03 00 10 01 00 0F 00 00").await,
        frame(0xc3, "EE 03 02 00 00")
    );
}

#[tokio::test]
async fn in_client_mode_the_meter_logs_in_and_then_answers() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = listener.local_addr().unwrap().to_string();
    let options = json!({"transport": "client", "target": target, "address": "201605190907", "heartbeatSec": 5});
    let (_dir, _engine) = running(map(), json!({"protocol": "dlt698", "options": options})).await;
    let (mut stream, _) = timeout(Duration::from_secs(5), listener.accept()).await.unwrap().unwrap();

    // D.1.1 의 로그인 요청 배치: 종류 0, 주기, date_time
    let login = read_frame(&mut stream).await;
    assert_eq!(login[3..12], bytes("81 05 07 09 19 05 16 20 00"));
    assert_eq!(login[14..19], bytes("01 00 00 00 05"));
    assert_eq!(login.len(), 14 + 15 + 3);
    let times = "07 E0 05 13 04 08 05 00 00 89".repeat(3);
    stream.write_all(&frame(0x01, &format!("81 00 80 {times}"))).await.unwrap();

    let reply = ask(&mut stream, "05 01 01 40 01 02 00 00").await;
    assert_eq!(reply, frame(0xc3, "85 01 01 40 01 02 00 01 09 06 12 34 56 78 90 12 00 00"));
}

#[tokio::test]
async fn two_meters_share_a_port_and_the_same_address_is_refused() {
    let port = free_tcp_port();
    let device = json!({"protocol": "dlt698", "port": port, "options": {"address": "201605190907"}});
    let (_dir, engine) = running(map(), device).await;
    let second = |id: &str, address: &str| {
        json!({"create": true, "device": {"id": id, "name": id, "map": "meter", "protocol": "dlt698", "port": port,
               "options": {"address": address}}})
    };
    call(&engine, "save_device", second("d2", "000000000002")).await;
    call(&engine, "start_device", json!({"id": "d2"})).await;
    let bad = engine.call("save_device", second("d3", "12x"), fieldmock_engine::Origin::App).await;
    assert!(bad.unwrap_err().contains("decimal digits"));

    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    // 와일드카드 주소 AAAAAAAAAA02: d2 가 자기 주소로 답한다
    let mut request = bytes("68 17 00 43 45 02 AA AA AA AA AA 00");
    request.extend(crc(&request[1..]));
    request.extend(bytes("05 01 01 40 01 02 00 00"));
    request.extend(crc(&request[1..]));
    request.push(0x16);
    stream.write_all(&request).await.unwrap();
    let reply = read_frame(&mut stream).await;
    assert_eq!(reply[3..12], bytes("C3 05 02 00 00 00 00 00 00"));
}

#[tokio::test]
async fn the_built_in_client_reads_and_writes_both_ways_round() {
    let map = json!({"id": "meter", "name": "Meter", "family": "dlt698", "points": [
        {"name": "address", "at": "40010200", "type": "string", "length": 12, "access": "r", "source": {"kind": "fixed", "value": "201605190907"}},
        {"name": "voltage", "at": "20000201", "type": "uint16", "scale": 0.1, "source": {"kind": "fixed", "value": 230.1}},
        {"name": "power", "at": "20040201", "type": "int32", "source": {"kind": "fixed", "value": -1500}},
        {"name": "ratio", "at": "F0010200", "type": "float32", "source": {"kind": "fixed", "value": 1.5}},
        {"name": "clock", "at": "40000200", "type": "string", "length": 20, "source": {"kind": "fixed", "value": "2016-01-20 16:27:11"}},
        {"name": "on", "at": "F0020200", "type": "bool"}
    ]});
    let target = format!("127.0.0.1:{}", free_tcp_port());
    for device in [
        json!({"protocol": "dlt698", "port": free_tcp_port(), "options": {"address": "201605190907"}}),
        json!({"protocol": "dlt698", "port": free_tcp_port(), "options": {"address": "201605190907", "login": true, "heartbeatSec": 5}}),
        json!({"protocol": "dlt698", "options": {"transport": "client", "target": target, "address": "201605190907", "heartbeatSec": 5}}),
    ] {
        let (dir, engine) = running(map.clone(), device.clone()).await;
        let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
        for (index, want) in ["201605190907", "230.1", "-1500", "1.5", "2016-01-20 16:27:11", "false"]
            .into_iter()
            .enumerate()
        {
            let read = poll.read(index).await.map(|read| read.value.to_string());
            assert_eq!(read.as_deref(), Ok(want), "{device}");
        }
        for (index, value) in [(1, "12.3"), (2, "70000"), (3, "-0.25"), (4, "2026-12-31 23:59:58"), (5, "true")] {
            let raw = poll.encode(index, value).unwrap();
            poll.write(index, raw).await.unwrap();
            assert_eq!(poll.read(index).await.unwrap().value.to_string(), value, "{device}");
        }
        let own = poll.encode(0, "201605190907").unwrap();
        assert_eq!(poll.write(0, own).await.err(), Some(Failure::Exception(3)));
        // 로그인과 심박은 요청에 넣지 않는다. 읽기 11번과 쓰기 6번이다
        let clients = call(&engine, "get_clients", json!({"id": "d1"})).await;
        assert_eq!(clients["clients"][0]["requests"].as_u64(), Some(17), "{clients}");
        // 같은 접속을 둘째 클라이언트가 나눠 쓴다
        let mut second = Poll::open(dir.path(), "d1", None).unwrap();
        assert_eq!(second.read(2).await.unwrap().value.to_string(), "70000");
        call(&engine, "stop_device", json!({"id": "d1"})).await;
        assert!(poll.read(2).await.is_err());
        call(&engine, "start_device", json!({"id": "d1"})).await;
        assert!(poll.read(2).await.is_ok(), "{device}");
    }
}
