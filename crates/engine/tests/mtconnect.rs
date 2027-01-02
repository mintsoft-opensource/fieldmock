mod common;

use std::time::Duration;

use common::{call, free_tcp_port, running, workspace};
use fieldmock_engine::Origin;
use fieldmock_engine::poll::Poll;
use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

fn map() -> Json {
    json!({"id": "mill", "name": "Mill", "family": "mtconnect", "points": [
        {"name": "Xact", "at": "sample/POSITION/x1", "type": "float32", "unit": "mm", "source": {"kind": "fixed", "value": 12.5}},
        {"name": "작업 이름", "at": "event/PROGRAM/prog", "type": "string", "length": 20, "source": {"kind": "fixed", "value": "<A&B>"}},
        {"name": "sys", "at": "condition/SYSTEM/sys", "type": "uint16"}
    ]})
}

async fn ask(port: u16, method: &str, path: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let request = format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut out = String::new();
    timeout(Duration::from_secs(5), stream.read_to_string(&mut out))
        .await
        .expect("no answer")
        .unwrap();
    let (head, body) = out.split_once("\r\n\r\n").unwrap();
    (head[9..12].parse().unwrap(), body.into())
}

/// 시각과 기동 번호처럼 실행마다 다른 속성을 지운다.
fn steady(xml: &str) -> String {
    let mut out = xml.to_string();
    for key in ["creationTime", "timestamp", "instanceId"] {
        let marker = format!(" {key}=\"");
        while let Some(start) = out.find(&marker) {
            let end = start + marker.len() + out[start + marker.len()..].find('"').unwrap() + 1;
            out.replace_range(start..end, "");
        }
    }
    out
}

fn attribute(xml: &str, key: &str) -> u64 {
    let (_, rest) = xml.split_once(&format!(" {key}=\"")).unwrap();
    rest.split('"').next().unwrap().parse().unwrap()
}

const HEADER: &str = r#"<Header sender="fieldmock" version="1.3.0.0" bufferSize="16384""#;

#[tokio::test]
async fn probe_current_and_sample_describe_the_device() {
    let port = free_tcp_port();
    let device = json!({"protocol": "mtconnect", "port": port, "options": {"deviceName": "mill"}});
    let (_dir, engine) = running(map(), device).await;
    let (status, probe) = ask(port, "GET", "/probe").await;
    assert_eq!(status, 200);
    let expected = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<MTConnectDevices xmlns=\"urn:mtconnect.org:MTConnectDevices:1.3\">{HEADER} {}{}",
        r#"assetBufferSize="1" assetCount="0"/><Devices><Device id="_device" name="mill" uuid="fieldmock-d1"><DataItems><DataItem category="EVENT" id="_avail" type="AVAILABILITY"/><DataItem category="SAMPLE" id="x1" name="Xact" type="POSITION" units="MILLIMETER"/>"#,
        "<DataItem category=\"EVENT\" id=\"prog\" type=\"PROGRAM\"/><DataItem category=\"CONDITION\" id=\"sys\" name=\"sys\" type=\"SYSTEM\"/></DataItems></Device></Devices></MTConnectDevices>\n"
    );
    assert_eq!(steady(&probe), expected);
    for same in ["/", "/mill", "/mill/probe", "/fieldmock-d1/probe"] {
        assert_eq!(steady(&ask(port, "GET", same).await.1), expected, "{same}");
    }

    let (_, current) = ask(port, "GET", "/current").await;
    let expected = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<MTConnectStreams xmlns=\"urn:mtconnect.org:MTConnectStreams:1.3\">{HEADER} {}{}{}",
        r#"nextSequence="5" firstSequence="1" lastSequence="4"/><Streams><DeviceStream name="mill" uuid="fieldmock-d1"><ComponentStream component="Device" componentId="_device" name="mill">"#,
        r#"<Samples><Position dataItemId="x1" name="Xact" sequence="2">12.5</Position></Samples><Events><Availability dataItemId="_avail" sequence="1">AVAILABLE</Availability><Program dataItemId="prog" sequence="3">&lt;A&amp;B&gt;</Program></Events>"#,
        "<Condition><Normal dataItemId=\"sys\" name=\"sys\" type=\"SYSTEM\" sequence=\"4\"></Normal></Condition></ComponentStream></DeviceStream></Streams></MTConnectStreams>\n"
    );
    assert_eq!(steady(&current), expected);

    // 요청 없이 지나간 값도 버퍼에 남는다
    for value in [13, 14] {
        call(&engine, "write_point", json!({"device": "d1", "point": "Xact", "value": value})).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    call(&engine, "write_point", json!({"device": "d1", "point": "sys", "value": 2})).await;
    let (_, sample) = ask(port, "GET", "/mill/sample?from=5&count=2").await;
    assert!(
        sample.contains(">13</Position>") && sample.contains(">14</Position>") && !sample.contains("Fault"),
        "{sample}"
    );
    assert_eq!((attribute(&sample, "nextSequence"), attribute(&sample, "lastSequence")), (7, 7));
    let (_, sample) = ask(port, "GET", "/sample?from=7").await;
    assert!(
        sample.contains("<Fault dataItemId=\"sys\"") && !sample.contains("Position"),
        "{sample}"
    );
    let (status, empty) = ask(port, "GET", "/sample?from=8").await;
    assert_eq!(
        (status, attribute(&empty, "nextSequence"), empty.contains("ComponentStream")),
        (200, 8, false)
    );

    for (method, path, status, code) in [
        ("GET", "/sample?from=9", 404, "OUT_OF_RANGE"),
        ("GET", "/sample?from=0", 404, "OUT_OF_RANGE"),
        ("GET", "/sample?count=0", 404, "OUT_OF_RANGE"),
        ("GET", "/sample?count=16385", 404, "OUT_OF_RANGE"),
        ("GET", "/sample?from=-1", 400, "INVALID_REQUEST"),
        ("GET", "/sample?from=99999999999999999999999", 400, "INVALID_REQUEST"),
        ("GET", "/sample?interval=100", 400, "UNSUPPORTED"),
        ("GET", "/current?path=//Axes", 400, "UNSUPPORTED"),
        ("GET", "/assets", 400, "UNSUPPORTED"),
        ("GET", "/lathe/current", 404, "NO_DEVICE"),
        ("GET", "/mill/nothing", 400, "INVALID_REQUEST"),
        ("GET", "/a/b/c", 400, "INVALID_REQUEST"),
        ("PUT", "/mill/current", 405, "UNSUPPORTED"),
    ] {
        let (got, body) = ask(port, method, path).await;
        assert_eq!(got, status, "{path}");
        assert!(
            body.contains(&format!("errorCode=\"{code}\"")) && body.contains("MTConnectError:1.3"),
            "{path} {body}"
        );
    }
    assert!(
        call(&engine, "get_frames", json!({}))
            .await
            .to_string()
            .contains("GET /current → 200")
    );
}

#[tokio::test]
async fn addresses_and_names_are_checked() {
    let (_dir, engine) = workspace(map()).await;
    for (at, kind, good) in [
        ("sample/POSITION/x", "float32", true),
        ("sample/POSITION/x", "bool", false),
        ("event/BLOCK/b", "bool", true),
        ("sample/position/x", "float32", false),
        ("x", "float32", false),
    ] {
        let map = json!({"id": "m", "name": "M", "family": "mtconnect", "points": [{"name": "p", "at": at, "type": kind}]});
        let issues = call(&engine, "check_map", json!({"map": map})).await;
        assert_eq!(issues["issues"].as_array().unwrap().is_empty(), good, "{at} {kind}");
    }
    let twice = json!({"id": "twice", "name": "T", "family": "mtconnect", "points": [
        {"name": "a", "at": "sample/POSITION/x", "type": "uint16"}, {"name": "b", "at": "event/BLOCK/x", "type": "uint16"}]});
    call(&engine, "save_map", json!({"map": twice, "create": true})).await;
    for (id, map, name, expected) in [
        ("a", "mill", "my mill", "device name"),
        ("b", "mill", "probe", "device name"),
        ("c", "twice", "mill", "more than once"),
    ] {
        let device =
            json!({"id": id, "name": id, "map": map, "protocol": "mtconnect", "port": free_tcp_port(), "options": {"deviceName": name}});
        call(&engine, "save_device", json!({"create": true, "device": device})).await;
        let error = engine.call("start_device", json!({"id": id}), Origin::App).await.unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}

#[tokio::test]
async fn the_built_in_client_reads_current_values() {
    let fixed = |value: Json| json!({"kind": "fixed", "value": value});
    let map = json!({"id": "mill", "name": "Mill", "family": "mtconnect", "points": [
        {"name": "x", "at": "sample/POSITION/x1", "type": "int32", "scale": 0.001, "source": fixed(json!(-12.345))},
        {"name": "program", "at": "event/PROGRAM/prog", "type": "string", "length": 20, "source": fixed(json!("O<1>& 펌프"))},
        {"name": "door", "at": "event/DOOR_STATE/door", "type": "bool", "source": fixed(json!(true))},
        {"name": "system", "at": "condition/SYSTEM/sys", "type": "uint16", "source": fixed(json!(1))},
        {"name": "alarm", "at": "condition/COMMUNICATIONS/comms", "type": "bool", "source": fixed(json!(true))}
    ]});
    let port = free_tcp_port();
    let (dir, engine) = running(map, json!({"protocol": "mtconnect", "port": port})).await;
    let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
    for (index, want) in ["-12.345", "O<1>& 펌프", "true", "1", "true"].into_iter().enumerate() {
        assert_eq!(poll.read(index).await.unwrap().value.to_string(), want);
        assert!(!poll.unlockable(&poll.points()[index]));
    }
    call(&engine, "write_point", json!({"device": "d1", "point": "x", "value": 3})).await;
    assert_eq!(poll.read(0).await.unwrap().value.to_string(), "3");
}
