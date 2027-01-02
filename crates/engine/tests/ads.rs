//! ADS 기기를 띄우고 소켓으로 주고받은 바이트를 AMS/TCP 필드 표로 만든 벡터와 견준다.

mod common;

use common::{bytes, call, free_tcp_port, running, workspace};
use fieldmock_engine::client::Failure;
use fieldmock_engine::poll::Poll;
use fieldmock_engine::{Engine, Origin};
use rand::{Rng, SeedableRng, rngs::StdRng};
use serde_json::json;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// 기기 127.0.0.1.1.1:851 과 클라이언트 10.0.0.9.1.1:32768
const DEVICE: &str = "7F0000010101 5303";
const CLIENT: &str = "0A0000090101 0080";

async fn device() -> (TempDir, Engine, u16) {
    let points = json!([
        {"name": "temperature", "at": "MAIN.temperature", "type": "float32", "source": {"kind": "fixed", "value": 1.5}},
        {"name": "serial", "at": "MAIN.serial", "type": "uint16", "access": "r", "source": {"kind": "fixed", "value": 4660}},
        {"name": "label", "at": "MAIN.label", "type": "string", "length": 4, "source": {"kind": "fixed", "value": "ab"}},
        {"name": "low", "at": "0x4020:0x10", "type": "int32", "scale": 0.1, "source": {"kind": "fixed", "value": 25.8}},
        {"name": "high", "at": "0x4020:0x14", "type": "uint8", "source": {"kind": "fixed", "value": 9}},
        {"name": "locked", "at": "0x4020:0x15", "type": "bool", "access": "r"}
    ]);
    let port = free_tcp_port();
    let map = json!({"id": "plc", "name": "PLC", "family": "ads", "unmapped": "error", "points": points});
    let (dir, engine) = running(map, json!({"protocol": "ads", "port": port})).await;
    (dir, engine, port)
}

fn packet(from: &str, to: &str, command: u8, flags: u8, error: u8, data: &str) -> Vec<u8> {
    let data = bytes(data);
    let mut out = vec![0, 0];
    out.extend((32 + data.len() as u32).to_le_bytes());
    out.extend(bytes(to));
    out.extend(bytes(from));
    out.extend([command, 0, flags, 0]);
    out.extend((data.len() as u32).to_le_bytes());
    out.extend([error, 0, 0, 0, 0x78, 0x56, 0x34, 0x12]);
    out.extend(data);
    out
}

async fn send(stream: &mut TcpStream, request: &[u8]) -> Vec<u8> {
    stream.write_all(request).await.unwrap();
    let mut reply = vec![0; 6];
    stream.read_exact(&mut reply).await.unwrap();
    let length = u32::from_le_bytes(reply[2..6].try_into().unwrap()) as usize;
    reply.resize(6 + length, 0);
    stream.read_exact(&mut reply[6..]).await.unwrap();
    reply
}

async fn expect(stream: &mut TcpStream, command: u8, data: &str, reply: &str) {
    let got = send(stream, &packet(CLIENT, DEVICE, command, 4, 0, data)).await;
    assert_eq!(got, packet(DEVICE, CLIENT, command, 5, 0, reply), "{command} {data}");
}

async fn connect(port: u16) -> TcpStream {
    TcpStream::connect(("127.0.0.1", port)).await.unwrap()
}

#[tokio::test]
async fn device_info_and_state() {
    let (_dir, _engine, port) = device().await;
    let mut stream = connect(port).await;
    expect(&mut stream, 1, "", "00000000 03 01 B80F 4669656C644D6F636B00000000000000").await;
    expect(&mut stream, 4, "", "00000000 0500 0000").await;
    // 알림은 지원하지 않는다
    expect(&mut stream, 6, "", "01070000 00000000").await;
}

#[tokio::test]
async fn a_symbol_is_read_and_written_through_its_handle() {
    let (_dir, engine, port) = device().await;
    let mut stream = connect(port).await;
    // "main.Temperature\0" 의 핸들
    let name = "6D61696E2E54656D706572617475726500";
    expect(
        &mut stream,
        9,
        &format!("03F00000 00000000 04000000 11000000 {name}"),
        "00000000 04000000 01000000",
    )
    .await;
    let read = "05F00000 01000000 04000000";
    expect(&mut stream, 2, read, "00000000 04000000 0000C03F").await;
    expect(&mut stream, 3, "05F00000 01000000 04000000 000020C0", "00000000").await;
    expect(&mut stream, 2, read, "00000000 04000000 000020C0").await;
    call(&engine, "write_point", json!({"device": "d1", "point": "temperature", "value": 1})).await;
    expect(&mut stream, 2, read, "00000000 04000000 0000803F").await;
    // 자리가 모자라거나 길이가 다르면 거부한다
    expect(&mut stream, 2, "05F00000 01000000 02000000", "05070000 00000000").await;
    expect(&mut stream, 3, "05F00000 01000000 02000000 0000", "05070000").await;
    // NaN 은 담을 수 없다
    expect(&mut stream, 3, "05F00000 01000000 04000000 0000C07F", "06070000").await;

    expect(&mut stream, 3, "06F00000 00000000 04000000 01000000", "00000000").await;
    expect(&mut stream, 2, read, "10070000 00000000").await;
    let frames = call(&engine, "get_frames", json!({})).await;
    let last = frames["frames"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(last["summary"], "read handle 1, error 0x710");
}

#[tokio::test]
async fn index_addresses_cover_ranges_and_refuse_what_is_missing() {
    let (_dir, _engine, port) = device().await;
    let mut stream = connect(port).await;
    // 0x10 부터 6바이트: int32 원시값 258, uint8 9, bool 0
    expect(&mut stream, 2, "20400000 10000000 06000000", "00000000 06000000 020100000900").await;
    // 읽기 전용이 끼면 아무것도 쓰지 않는다
    expect(&mut stream, 3, "20400000 10000000 06000000 FFFFFFFF0701", "04070000").await;
    expect(&mut stream, 3, "20400000 13000000 02000000 0107", "00000000").await;
    expect(&mut stream, 2, "20400000 10000000 05000000", "00000000 05000000 0201000107").await;
    expect(&mut stream, 2, "20400000 10000000 07000000", "03070000 00000000").await;
    expect(&mut stream, 2, "21400000 10000000 01000000", "02070000 00000000").await;
    expect(&mut stream, 2, "20400000 10000000 FFFFFFFF", "05070000 00000000").await;
}

#[tokio::test]
async fn sum_commands_answer_each_item() {
    let (_dir, _engine, port) = device().await;
    let mut stream = connect(port).await;
    let items = "20400000 10000000 04000000 20400000 40000000 02000000 20400000 14000000 01000000";
    let reply = "00000000 13000000 00000000 03070000 00000000 02010000 0000 09";
    expect(&mut stream, 9, &format!("80F00000 03000000 13000000 24000000 {items}"), reply).await;
    let items = "20400000 14000000 01000000 20400000 15000000 01000000 21 01";
    let reply = "00000000 08000000 00000000 04070000";
    expect(&mut stream, 9, &format!("81F00000 02000000 08000000 1A000000 {items}"), reply).await;
    expect(&mut stream, 2, "20400000 14000000 01000000", "00000000 01000000 21").await;
    // 핸들 둘을 한 번에: MAIN.serial 과 없는 이름
    let items = "03F00000 00000000 04000000 0B000000 03F00000 00000000 04000000 01000000 4D41494E2E73657269616C 58";
    let reply = "00000000 14000000 00000000 04000000 10070000 00000000 01000000";
    expect(&mut stream, 9, &format!("82F00000 02000000 18000000 2C000000 {items}"), reply).await;
    // 항목 수가 데이터보다 많거나 합계 안에 합계가 있다
    expect(&mut stream, 9, "80F00000 FFFFFFFF FFFFFFFF 00000000", "05070000 00000000").await;
    let nested = "80F00000 00000000 00000000 00000000";
    expect(
        &mut stream,
        9,
        &format!("82F00000 01000000 08000000 10000000 {nested}"),
        "00000000 08000000 01070000 00000000",
    )
    .await;
}

#[tokio::test]
async fn symbol_information_describes_the_point() {
    let (_dir, _engine, port) = device().await;
    let mut stream = connect(port).await;
    // MAIN.label: STRING(4) 는 5바이트, 표에서 8바이트 자리 둘 다음이다
    let entry = "34000000 40400000 10000000 05000000 1E000000 00000000 0A00 0900 0000 4D41494E2E6C6162656C00 535452494E47283429 00 00";
    let ask = "09F00000 00000000 00030000 0A000000 4D41494E2E6C6162656C";
    expect(&mut stream, 9, ask, &format!("00000000 34000000 {entry}")).await;
    expect(&mut stream, 2, "40400000 10000000 05000000", "00000000 05000000 6162000000").await;
}

#[tokio::test]
async fn another_target_is_refused_in_the_header() {
    let (_dir, _engine, port) = device().await;
    let mut stream = connect(port).await;
    for (target, error) in [("7F0000010101 1027", 6), ("7F0000010201 5303", 7)] {
        let reply = send(&mut stream, &packet(CLIENT, target, 4, 4, 0, "")).await;
        assert_eq!(reply, packet(target, CLIENT, 4, 5, error, &format!("0{error}000000 00000000")));
    }
    let reply = send(&mut stream, &packet(CLIENT, DEVICE, 99, 4, 0, "")).await;
    assert_eq!(reply, packet(DEVICE, CLIENT, 99, 5, 8, "08000000"));
}

#[tokio::test]
async fn broken_input_never_stops_the_server() {
    let (_dir, _engine, port) = device().await;
    let mut stream = connect(port).await;
    for (command, data, reply) in [
        (2, "", "05070000 00000000"),
        (2, "20400000 10000000 04000000 00", "05070000 00000000"),
        (3, "20400000 10000000 FFFFFFFF 00", "05070000"),
        (9, "03F00000 00000000 04000000 FFFFFFFF", "05070000 00000000"),
        (3, "20400000 10000000 00000000", "05070000"),
    ] {
        expect(&mut stream, command, data, reply).await;
    }
    let mut random = StdRng::seed_from_u64(11);
    let good = packet(CLIENT, DEVICE, 4, 4, 0, "");
    for round in 0..60 {
        let mut noise = vec![0u8; 1000];
        random.fill(&mut noise[..]);
        let broken = match round {
            0 => bytes("0000 00000000"),
            1 => bytes("0000 FFFFFFFF"),
            2 => good[..20].to_vec(),
            // 응답 비트, 안쪽 길이가 틀린 머리
            3 => packet(CLIENT, DEVICE, 4, 5, 0, ""),
            4 => [&good[..26], &[9], &good[27..]].concat(),
            5 => noise.clone(),
            _ => {
                let group = [0x4020u32, 0xf003, 0xf005, 0xf080, 0xf081, 0xf082][round % 6].to_le_bytes();
                let mut data = [&group[..], &[(round % 5) as u8, 0, 0, 0, 0, 1, 0, 0], &noise[..60]].concat();
                data[12..16].copy_from_slice(&56u32.to_le_bytes());
                let hex: String = data.iter().map(|byte| format!("{byte:02X}")).collect();
                packet(CLIENT, DEVICE, 9, 4, 0, &hex)
            }
        };
        let mut stream = connect(port).await;
        let _ = stream.write_all(&broken).await;
        let _ = stream.shutdown().await;
        let _ = stream.read_to_end(&mut Vec::new()).await;
    }
    expect(&mut connect(port).await, 4, "", "00000000 0500 0000").await;
}

#[tokio::test]
async fn addresses_and_the_net_id_are_checked() {
    let point = |at: &str| json!({"id": "x", "name": "x", "family": "ads", "points": [{"name": "p", "at": at, "type": "int16"}]});
    let (_dir, engine) = workspace(point("MAIN.a")).await;
    for (at, good) in [
        ("MAIN.lines[2].speed", true),
        ("4020:1F", true),
        ("0x4020:0x1F", true),
        ("0x4040:0", false),
        ("0xF005:1", false),
        ("0x4020:", false),
        ("x:1", false),
        ("0x4020:0x100000000", false),
        ("MAIN speed", false),
    ] {
        let report = call(&engine, "check_map", json!({"map": point(at)})).await;
        assert_eq!(report["issues"].as_array().unwrap().is_empty(), good, "{at}");
    }
    let device = json!({"id": "d", "name": "D", "map": "x", "protocol": "ads", "port": free_tcp_port(), "options": {"netId": "1.2.3"}});
    call(&engine, "save_device", json!({"create": true, "device": device})).await;
    let error = engine.call("start_device", json!({"id": "d"}), Origin::App).await.unwrap_err();
    assert!(error.contains("not an AMS Net ID"), "{error}");
}

/// 다른 사람이 만든 서버로는 `tests/interop/ads_client.py` 가 확인한다
#[tokio::test]
async fn the_built_in_client_reads_and_writes() {
    let (dir, engine, _) = device().await;
    let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
    for (name, value) in [
        ("temperature", "1.5"),
        ("serial", "4660"),
        ("label", "ab"),
        ("low", "25.8"),
        ("high", "9"),
        ("locked", "false"),
    ] {
        let index = poll.find(name).unwrap();
        assert_eq!(poll.read(index).await.unwrap().value.to_string(), value, "{name}");
        // 이름은 처음 한 번만 핸들을 묻는다
        let named = poll.points()[index].at.starts_with("MAIN");
        assert_eq!(poll.frames.len(), if named { 2 } else { 1 }, "{name}");
        poll.read(index).await.unwrap();
        assert_eq!(poll.frames.len(), 1, "{name}");
    }
    for (name, value) in [
        ("temperature", "-2.25"),
        ("label", "wxyz"),
        ("label", "q"),
        ("low", "-1.5"),
        ("high", "200"),
    ] {
        let index = poll.find(name).unwrap();
        let raw = poll.encode(index, value).unwrap();
        poll.write(index, raw).await.unwrap();
        assert_eq!(poll.read(index).await.unwrap().value.to_string(), value, "{name}");
    }
    for name in ["serial", "locked"] {
        let index = poll.find(name).unwrap();
        assert_eq!(poll.write(index, vec![1]).await.err(), Some(Failure::Exception(0x704)), "{name}");
    }
    // 새 접속에서는 핸들을 다시 받는다
    call(&engine, "stop_device", json!({"id": "d1"})).await;
    assert!(poll.read(0).await.is_err());
    call(&engine, "start_device", json!({"id": "d1"})).await;
    assert!(poll.read(0).await.is_ok());
}
