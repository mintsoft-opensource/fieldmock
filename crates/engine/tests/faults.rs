//! 장애 재현. 앱 안의 클라이언트로 실제 접속해, 프로토콜마다 늦추고 막고 거절하고 끊는지 본다.

mod common;

use std::time::{Duration, Instant};

use common::{call, free_tcp_port, free_udp_port, running};
use fieldmock_engine::poll::Poll;
use fieldmock_engine::{Engine, Origin};
use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

async fn set(engine: &Engine, device: &str, fault: Json) -> Json {
    call(engine, "set_fault", json!({"device": device, "fault": fault})).await
}

async fn value(engine: &Engine) -> Json {
    let values = call(engine, "read_points", json!({"id": "d1"})).await;
    values["points"][0]["value"].clone()
}

async fn last_fault(engine: &Engine) -> Json {
    let frames = call(engine, "get_frames", json!({"limit": 1000})).await;
    let list = frames["frames"].as_array().unwrap();
    let found = list.iter().rev().find(|frame| !frame["fault"].is_null());
    found.cloned().unwrap_or_default()
}

struct Case {
    protocol: &'static str,
    at: &'static str,
    kind: &'static str,
    /// 쓸 수 있는 항목이면 쓸 값
    write: Option<&'static str>,
    options: Json,
}

fn case(protocol: &'static str, at: &'static str, kind: &'static str, write: Option<&'static str>, options: Json) -> Case {
    Case {
        protocol,
        at,
        kind,
        write,
        options,
    }
}

async fn check(case: Case) {
    let name = format!("{} {}", case.protocol, case.options);
    let family = match case.protocol {
        "modbus-tcp" | "modbus-rtu" | "modbus-ascii" => "modbus",
        "enip" => "cip",
        "custom-tcp" | "custom-udp" => "custom",
        other => other,
    };
    let mut point = json!({"name": "v", "type": case.kind, "access": "rw", "source": {"kind": "fixed", "value": 3}});
    if family == "modbus" {
        point["area"] = json!("holding");
        point["address"] = json!(0);
    } else {
        point["at"] = json!(case.at);
    }
    let map = json!({"id": "m", "name": "M", "family": family, "points": [point]});
    let udp = ["bacnet", "coap", "custom-udp"].contains(&case.protocol) || case.options["transport"] == "udp" || case.protocol == "fins";
    let port = if udp { free_udp_port() } else { free_tcp_port() };
    let (dir, engine) = running(map, json!({"protocol": case.protocol, "port": port, "options": case.options})).await;
    let kinds = set(&engine, "d1", Json::Null).await["available"].clone();
    let kinds: Vec<&str> = kinds.as_array().unwrap().iter().map(|kind| kind.as_str().unwrap()).collect();
    assert!(kinds.contains(&"silent"), "{name}: {kinds:?}");
    let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
    if case.protocol == "open-protocol" {
        // 첫 체결이 있어야 값이 있다
        let _ = poll.read(0).await;
        call(
            &engine,
            "save_map",
            json!({"map": {"id": "m", "name": "M", "family": family, "points": [point]}}),
        )
        .await;
    }
    let first = poll.read(0).await.unwrap_or_else(|failure| panic!("{name}: {failure:?}"));
    assert_eq!(first.value.to_string(), "3", "{name}");

    for kind in kinds {
        let seconds = 0.6;
        set(&engine, "d1", json!({"kind": kind, "seconds": seconds})).await;
        let start = Instant::now();
        let read = poll.read(0).await;
        let took = start.elapsed();
        match kind {
            "delay" => {
                assert!(read.is_ok(), "{name} delay: {:?}", read.err());
                assert!(took >= Duration::from_secs_f64(seconds), "{name} delay: {took:?}");
            }
            "refuse" => {
                assert!(read.is_err(), "{name} refuse");
                // 오류로 바로 답한다. 답을 기다리다 그만둔 것이 아니다
                assert!(took < Duration::from_secs(1), "{name} refuse: {took:?} {:?}", read.err());
            }
            _ => assert!(read.is_err(), "{name} {kind}"),
        }
        let frame = last_fault(&engine).await;
        assert_eq!(frame["fault"], kind, "{name} {kind}: {frame}");
        assert_eq!(
            frame["response"].is_null(),
            ["silent", "close"].contains(&kind),
            "{name} {kind}: {frame}"
        );

        if let Some(text) = case.write {
            // 쓰기 전에 먼저 읽는 클라이언트가 있어 쓰기에만 건다
            let fault = json!({"kind": kind, "seconds": seconds, "scope": "write"});
            set(&engine, "d1", fault).await;
            let before = value(&engine).await;
            let raw = poll.encode(0, text).unwrap();
            let wrote = poll.write(0, raw).await;
            assert_eq!(wrote.is_ok(), kind == "delay", "{name} {kind} write: {:?}", wrote.err());
            let after = value(&engine).await;
            if ["refuse", "close"].contains(&kind) {
                assert_eq!(before, after, "{name} {kind}: a refused write changed the value");
            } else {
                assert_ne!(before, after, "{name} {kind}: the write was lost");
            }
            call(&engine, "write_point", json!({"device": "d1", "point": "v", "value": 3})).await;
        }
        set(&engine, "d1", Json::Null).await;
        let start = Instant::now();
        let again = poll.read(0).await;
        assert!(again.is_ok(), "{name} after {kind}: {:?}", again.err());
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{name} after {kind}: {:?}",
            start.elapsed()
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn every_protocol_that_answers_requests_has_the_faults() {
    let w = Some("7");
    let none = || json!({});
    let frame = || json!({"header": "AA 55", "trailer": "0D 0A", "checksum": "sum8", "match": "01 03", "requestLength": 4, "writes": true});
    let cases = vec![
        case("modbus-tcp", "", "uint16", w, none()),
        case("modbus-rtu", "", "uint16", w, json!({"transport": "tcp"})),
        case("modbus-ascii", "", "uint16", w, json!({"transport": "tcp"})),
        case("s7", "DB1.DBW0", "uint16", w, none()),
        case("mc", "D100", "uint16", w, none()),
        case("mc", "D100", "uint16", w, json!({"frame": "3e-ascii"})),
        case("mc", "D100", "uint16", w, json!({"transport": "udp"})),
        case("fins", "D100", "uint16", w, none()),
        case("fins", "D100", "uint16", w, json!({"transport": "tcp"})),
        case("mewtocol", "DT100", "uint16", w, none()),
        case("ads", "MAIN.v", "uint16", w, none()),
        case("enip", "Level", "int16", w, none()),
        case("opcua", "ns=2;s=Level", "uint16", w, none()),
        case("bacnet", "AV:1", "float32", w, none()),
        case("iec104", "M_ME_NC_1:1", "float32", None, none()),
        case("http", "/level", "uint16", w, none()),
        case("coap", "/level", "uint16", w, none()),
        case("dnp3", "AO:1", "float32", w, none()),
        case("dlt645", "04000403", "uint32", w, json!({"address": "12345678"})),
        case(
            "cjt188",
            "901F.0",
            "uint32",
            None,
            json!({"address": "78330011223344", "meterType": "10"}),
        ),
        case("iec61850", "LD0/PTOC1.OpCnt.setVal[SP]", "int16", w, json!({"ied": "I"})),
        case("mtconnect", "sample/POSITION/x1", "float32", None, none()),
        case("custom-tcp", "0", "uint16", w, frame()),
        case("custom-udp", "0", "uint16", w, frame()),
        case("dlt698", "F0010200", "uint16", w, json!({"address": "201605190907"})),
        case(
            "gdw1376",
            "0C.F25.P1.0",
            "float32",
            None,
            json!({"transport": "tcp", "area": "4403", "terminal": 4}),
        ),
        case("focas", "macro:500", "float64", None, none()),
    ];
    let mut failed = Vec::new();
    let tasks: Vec<_> = cases.into_iter().map(|case| (case.protocol, tokio::spawn(check(case)))).collect();
    for (protocol, task) in tasks {
        if task.await.is_err() {
            failed.push(protocol);
        }
    }
    assert!(failed.is_empty(), "{failed:?}");
}

async fn modbus(port: u16, request: &[u8], size: usize) -> Option<Vec<u8>> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.write_all(request).await.unwrap();
    let mut reply = vec![0; size];
    timeout(Duration::from_millis(700), stream.read_exact(&mut reply))
        .await
        .ok()?
        .ok()?;
    Some(reply)
}

#[tokio::test]
async fn one_unit_fails_while_the_others_on_the_port_answer() {
    let port = free_tcp_port();
    let map = json!({"id": "m", "name": "M", "points": [
        {"name": "v", "area": "holding", "address": 0, "type": "uint16", "access": "rw", "source": {"kind": "fixed", "value": 3}}]});
    let (_dir, engine) = running(map, json!({"protocol": "modbus-tcp", "port": port, "unitId": 1})).await;
    let second = json!({"id": "d2", "name": "D2", "map": "m", "protocol": "modbus-tcp", "port": port, "unitId": 2});
    call(&engine, "save_device", json!({"create": true, "device": second})).await;
    call(&engine, "start_device", json!({"id": "d2"})).await;
    let read = |unit: u8| [0, 1, 0, 0, 0, 6, unit, 3, 0, 0, 0, 1];

    set(&engine, "d1", json!({"kind": "silent"})).await;
    assert_eq!(modbus(port, &read(1), 11).await, None);
    assert_eq!(modbus(port, &read(2), 11).await.unwrap(), [0, 1, 0, 0, 0, 5, 2, 3, 2, 0, 3]);

    // 정한 예외 코드로 답한다
    set(&engine, "d1", json!({"kind": "refuse", "code": 6})).await;
    assert_eq!(modbus(port, &read(1), 9).await.unwrap(), [0, 1, 0, 0, 0, 3, 1, 0x83, 6]);

    // 쓰기에만 건다
    set(&engine, "d1", json!({"kind": "refuse", "scope": "write"})).await;
    assert!(modbus(port, &read(1), 11).await.is_some());
    let write = [0, 1, 0, 0, 0, 6, 1, 6, 0, 0, 0, 9];
    assert_eq!(modbus(port, &write, 9).await.unwrap(), [0, 1, 0, 0, 0, 3, 1, 0x86, 4]);

    // 일부만
    set(&engine, "d1", json!({"kind": "refuse", "percent": 50})).await;
    let mut refused = 0;
    for _ in 0..200 {
        refused += u32::from(modbus(port, &read(1), 9).await.unwrap()[7] == 0x83);
    }
    assert!((60..140).contains(&refused), "{refused}");

    // 맵을 고쳐도 남고, 멈추면 사라진다
    let changed = json!({"id": "m", "name": "M2", "points": [
        {"name": "v", "area": "holding", "address": 0, "type": "uint16", "access": "rw", "source": {"kind": "fixed", "value": 4}}]});
    set(&engine, "d1", json!({"kind": "close"})).await;
    call(&engine, "save_map", json!({"map": changed})).await;
    assert_eq!(modbus(port, &read(1), 11).await, None);
    call(&engine, "stop_device", json!({"id": "d1"})).await;
    call(&engine, "start_device", json!({"id": "d1"})).await;
    assert!(modbus(port, &read(1), 11).await.is_some());
}

/// 같은 접속으로 물어도 늦는 것은 장애가 걸린 유닛뿐이다
#[tokio::test]
async fn a_late_unit_does_not_hold_up_the_others_on_the_line() {
    for protocol in ["modbus-tcp", "modbus-rtu", "modbus-ascii"] {
        let port = free_tcp_port();
        let map = json!({"id": "m", "name": "M", "points": [
            {"name": "v", "area": "holding", "address": 0, "type": "uint16", "access": "rw", "source": {"kind": "fixed", "value": 3}}]});
        let (_dir, engine) = running(map, json!({"protocol": protocol, "port": port, "unitId": 1})).await;
        let second = json!({"id": "d2", "name": "D2", "map": "m", "protocol": protocol, "port": port, "unitId": 2});
        call(&engine, "save_device", json!({"create": true, "device": second})).await;
        call(&engine, "start_device", json!({"id": "d2"})).await;
        set(&engine, "d1", json!({"kind": "delay", "seconds": 1})).await;
        let (ask, size): ([&[u8]; 2], usize) = match protocol {
            "modbus-tcp" => ([&[0, 7, 0, 0, 0, 6, 1, 3, 0, 0, 0, 1], &[0, 8, 0, 0, 0, 6, 2, 3, 0, 0, 0, 1]], 11),
            "modbus-rtu" => ([&[1, 3, 0, 0, 0, 1, 0x84, 0x0a], &[2, 3, 0, 0, 0, 1, 0x84, 0x39]], 7),
            _ => ([b":010300000001FB\r\n", b":020300000001FA\r\n"], 15),
        };
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let start = Instant::now();
        stream.write_all(ask[0]).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        stream.write_all(ask[1]).await.unwrap();
        let unit = |reply: &[u8]| match protocol {
            "modbus-tcp" => reply[6],
            "modbus-rtu" => reply[0],
            _ => reply[2] - b'0',
        };
        let mut reply = vec![0; size];
        stream.read_exact(&mut reply).await.unwrap();
        assert_eq!(unit(&reply), 2, "{protocol}");
        assert!(start.elapsed() < Duration::from_millis(800), "{protocol}: {:?}", start.elapsed());
        stream.read_exact(&mut reply).await.unwrap();
        assert_eq!(unit(&reply), 1, "{protocol}");
        assert!(start.elapsed() >= Duration::from_secs(1), "{protocol}: {:?}", start.elapsed());
    }
}

/// 거절하는 유닛은 모두에게 보낸 쓰기도 받지 않는다
#[tokio::test]
async fn a_broadcast_write_skips_a_unit_that_refuses() {
    let port = free_tcp_port();
    let map = json!({"id": "m", "name": "M", "points": [
        {"name": "v", "area": "holding", "address": 0, "type": "uint16", "access": "rw", "source": {"kind": "fixed", "value": 3}}]});
    let (_dir, engine) = running(map, json!({"protocol": "modbus-rtu", "port": port, "unitId": 1})).await;
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let write = [0, 6, 0, 0, 0, 9, 0x48, 0x1d];
    set(&engine, "d1", json!({"kind": "refuse"})).await;
    stream.write_all(&write).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(value(&engine).await.to_string(), "3");
    set(&engine, "d1", Json::Null).await;
    stream.write_all(&write).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(value(&engine).await.to_string(), "9");
}

/// 링크의 시한(t1)보다 길게 늦춰도 접속이 살아 있고 시험 프레임에 답한다
#[tokio::test]
async fn iec104_answers_later_than_its_link_timeout() {
    let port = free_tcp_port();
    let map = json!({"id": "m", "name": "M", "family": "iec104", "points": [
        {"name": "v", "at": "M_ME_NB_1:1", "type": "int16", "source": {"kind": "fixed", "value": 3}}]});
    let device = json!({"protocol": "iec104", "port": port, "options": {"t1": 2, "t2": 1}});
    let (_dir, engine) = running(map, device).await;
    set(&engine, "d1", json!({"kind": "delay", "seconds": 3})).await;
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let start = Instant::now();
    stream.write_all(&[0x68, 4, 7, 0, 0, 0]).await.unwrap();
    let interrogation = [0x68, 14, 0, 0, 0, 0, 100, 1, 6, 0, 1, 0, 0, 0, 0, 20];
    stream.write_all(&interrogation).await.unwrap();
    stream.write_all(&[0x68, 4, 0x43, 0, 0, 0]).await.unwrap();
    let (mut tested, mut confirmed) = (None, None);
    while confirmed.is_none() {
        let mut head = [0; 2];
        stream.read_exact(&mut head).await.unwrap();
        let mut body = vec![0; usize::from(head[1])];
        stream.read_exact(&mut body).await.unwrap();
        match body.as_slice() {
            [0x83, 0, 0, 0] => tested = Some(start.elapsed()),
            [_, _, _, _, 100, 1, 7, ..] => confirmed = Some(start.elapsed()),
            _ => {}
        }
    }
    assert!(tested.unwrap() < Duration::from_secs(1), "{tested:?}");
    assert!(confirmed.unwrap() >= Duration::from_secs(3), "{confirmed:?}");
    let shown = last_fault(&engine).await;
    assert!(shown["fault"] == "delay" && !shown["response"].is_null(), "{shown}");
}

#[tokio::test]
async fn a_fault_is_checked_before_it_is_set() {
    let map = json!({"id": "m", "name": "M", "family": "coap", "points": [{"name": "v", "at": "/v", "type": "uint16"}]});
    let (_dir, engine) = running(map, json!({"protocol": "coap", "port": free_udp_port()})).await;
    for (fault, want) in [
        (json!({"kind": "delay", "seconds": 0}), "0.1 to 60"),
        (json!({"kind": "delay", "seconds": 61}), "0.1 to 60"),
        (json!({"kind": "silent", "percent": 0}), "1 to 100"),
        (json!({"kind": "refuse", "code": 0}), "1 to 11"),
        (json!({"kind": "close"}), "cannot do the fault close"),
        (json!({"kind": "melt"}), "melt"),
    ] {
        let error = engine
            .call("set_fault", json!({"device": "d1", "fault": fault}), Origin::Tool)
            .await
            .unwrap_err();
        assert!(error.contains(want), "{fault}: {error}");
    }
    call(&engine, "stop_device", json!({"id": "d1"})).await;
    let error = engine
        .call("set_fault", json!({"device": "d1", "fault": {"kind": "silent"}}), Origin::Tool)
        .await
        .unwrap_err();
    assert!(error.contains("not running"), "{error}");
}

/// 스스로 값을 내보내는 기기는 내보내지 않는다
#[tokio::test(flavor = "multi_thread")]
async fn devices_that_send_by_themselves_go_quiet() {
    let target = format!("127.0.0.1:{}", free_tcp_port());
    for (protocol, at, options) in [
        ("mqtt", "line/level", json!({"intervalMs": 100})),
        ("sparkplug", "Level", json!({"intervalMs": 100})),
        ("toledo", "gross", json!({"intervalMs": 100})),
        ("dds", "Level", json!({"domain": 77, "intervalMs": 100})),
        (
            "sl651",
            "39",
            json!({"target": target, "station": "0012345678", "password": "1234", "keepAliveSec": 1}),
        ),
    ] {
        let kind = if protocol == "toledo" { "int32" } else { "float32" };
        let map = json!({"id": "m", "name": "M", "family": protocol, "points": [
            {"name": "v", "at": at, "type": kind, "source": {"kind": "fixed", "value": 3}}]});
        let device = json!({"protocol": protocol, "port": free_tcp_port(), "options": options});
        let (dir, engine) = running(map, device).await;
        let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
        let first = poll.read(0).await;
        assert!(first.is_ok(), "{protocol}: {:?}", first.err());
        set(&engine, "d1", json!({"kind": "silent"})).await;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let quiet = last_fault(&engine).await;
        assert_eq!(quiet["fault"], "silent", "{protocol}: {quiet}");
        set(&engine, "d1", Json::Null).await;
        let again = poll.read(0).await;
        assert!(again.is_ok(), "{protocol}: {:?}", again.err());
    }
}
