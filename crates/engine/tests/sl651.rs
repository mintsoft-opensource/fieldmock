//! SL 651 측정소를 시험 안의 작은 중심국으로 확인한다.

mod common;

use std::time::Duration;

use common::{bytes, call, running};
use fieldmock_engine::Engine;
use fieldmock_engine::client::Failure;
use fieldmock_engine::poll::Poll;
use serde_json::{Value as Json, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

const LIMIT: Duration = Duration::from_secs(15);

fn map() -> Json {
    json!({"id": "station", "name": "Station", "family": "sl651", "points": [
        {"name": "voltage", "at": "38", "type": "float32", "source": {"kind": "fixed", "value": 12.0}},
        {"name": "level", "at": "39", "type": "float64", "source": {"kind": "fixed", "value": 0.127}},
        {"name": "rain", "at": "26", "type": "uint32", "scale": 0.1, "source": {"kind": "fixed", "value": 0.5}}
    ]})
}

fn crc(bytes: &[u8]) -> [u8; 2] {
    let mut crc = 0xffffu16;
    for byte in bytes {
        crc ^= u16::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 { (crc >> 1) ^ 0xa001 } else { crc >> 1 };
        }
    }
    crc.to_be_bytes()
}

/// 표 21 의 내려가는 프레임: 측정소 주소가 중심국 주소보다 먼저 온다
fn down(function: u8, body: &[u8], end: u8) -> Vec<u8> {
    let mut out = bytes("7E7E 0012345678 01 1234");
    out.extend([function, 0x80, body.len() as u8, 2]);
    out.extend(body);
    out.push(end);
    out.extend(crc(&out));
    out
}

/// 올라온 프레임 하나를 읽어 틀을 확인하고 (기능, 본문)을 돌려준다.
async fn read_up(stream: &mut TcpStream) -> (u8, Vec<u8>) {
    let read = async {
        let mut head = [0u8; 14];
        stream.read_exact(&mut head).await.unwrap();
        assert_eq!(head[..10], bytes("7E7E 01 0012345678 1234"));
        assert_eq!((head[11] >> 4, head[13]), (0, 2));
        let mut rest = vec![0; usize::from(head[11]) * 256 + usize::from(head[12]) + 3];
        stream.read_exact(&mut rest).await.unwrap();
        let whole = [&head[..], &rest].concat();
        let (covered, sum) = whole.split_at(whole.len() - 2);
        assert_eq!(crc(covered), sum);
        assert_eq!(covered.last(), Some(&3));
        (head[10], covered[14..covered.len() - 1].to_vec())
    };
    timeout(LIMIT, read).await.expect("no frame from the station")
}

async fn accept(listener: &TcpListener) -> TcpStream {
    timeout(LIMIT, listener.accept()).await.expect("no connection").unwrap().0
}

async fn station(extra: Json) -> (TempDir, Engine, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut options = json!({"target": listener.local_addr().unwrap().to_string(), "station": "0012345678", "password": "1234"});
    for (key, value) in extra.as_object().unwrap() {
        options[key] = value.clone();
    }
    let (dir, engine) = running(map(), json!({"protocol": "sl651", "options": options})).await;
    (dir, engine, listener)
}

const ELEMENTS: &str = "3923 00000127 2619 000005 3812 1200";

#[tokio::test]
async fn reports_are_confirmed_and_queries_are_answered() {
    let (_dir, engine, listener) = station(json!({"keepAliveSec": 1, "changeStep": 0.5})).await;
    let mut stream = accept(&listener).await;
    let (function, body) = read_up(&mut stream).await;
    assert_eq!((function, &body[..2]), (0x32, &[0, 1][..]));
    // 표 32: 일련번호와 발신 시각 8바이트 뒤에 측정소, 분류, 관측 시각, 요소
    assert_eq!(body[8..18], bytes("F1F1 0012345678 48 F0F0"));
    assert_eq!(body[18..23], body[2..7]);
    assert_eq!(body[23..], bytes(ELEMENTS));

    // ESC 로 확인하면 접속을 두고 링크 유지 보고를 보낸다. 일련번호는 늘지 않는다
    stream.write_all(&down(0x32, &body[..8], 0x1b)).await.unwrap();
    let (function, alive) = read_up(&mut stream).await;
    assert_eq!((function, alive.len(), &alive[..2]), (0x2f, 8, &[0, 1][..]));

    // 값이 크게 바뀌면 그 요소를 앞세운 가보가 온다
    call(&engine, "write_point", json!({"device": "d1", "point": "rain", "value": 25.5})).await;
    let added = loop {
        let (function, body) = read_up(&mut stream).await;
        if function != 0x2f {
            assert_eq!(function, 0x33);
            break body;
        }
    };
    assert_eq!(added[23..], bytes("2619 000255 3923 00000127 3812 1200"));
    stream.write_all(&down(0x33, &added[..8], 0x1b)).await.unwrap();

    // 37 은 전부, 3A 는 물은 요소만. 모르는 요소는 뺀다
    let mut answer = async |function: u8, ids: &str| {
        let body = [bytes("0000 591011155111"), bytes(ids)].concat();
        stream.write_all(&down(function, &body, 5)).await.unwrap();
        loop {
            let (got, body) = read_up(&mut stream).await;
            if got != 0x2f {
                assert_eq!(got, function);
                return body[23..].to_vec();
            }
        }
    };
    assert_eq!(answer(0x37, "").await, bytes("3923 00000127 2619 000255 3812 1200"));
    assert_eq!(answer(0x3a, "3812 0219 3923").await, bytes("3812 1200 3923 00000127"));

    let text = call(&engine, "get_frames", json!({})).await.to_string();
    assert!(
        text.contains("32 timed report") && text.contains("33 additional report confirmed"),
        "{text}"
    );
}

#[tokio::test]
async fn an_unconfirmed_report_is_repeated_and_eot_ends_the_connection() {
    let (_dir, _engine, listener) = station(json!({"test": true, "intervalSec": 1})).await;
    let mut stream = accept(&listener).await;
    let (function, first) = read_up(&mut stream).await;
    assert_eq!(function, 0x30);
    // 다른 일련번호의 확인과 확인 전에 끊긴 접속: 같은 보고를 다시 보낸다
    let mut other = first[..8].to_vec();
    other[1] += 1;
    stream.write_all(&down(0x30, &other, 0x04)).await.unwrap();
    drop(stream);
    let mut stream = accept(&listener).await;
    assert_eq!(read_up(&mut stream).await, (0x30, first.clone()));

    stream.write_all(&down(0x30, &first[..8], 0x04)).await.unwrap();
    let mut rest = Vec::new();
    timeout(LIMIT, stream.read_to_end(&mut rest))
        .await
        .expect("the station keeps the connection")
        .unwrap();
    // 때가 되면 새 접속으로 정시 보고를 보낸다
    let mut stream = accept(&listener).await;
    let (function, body) = read_up(&mut stream).await;
    assert_eq!((function, &body[..2]), (0x32, &[0, 2][..]));
}

#[tokio::test]
async fn broken_and_foreign_input_is_not_answered() {
    let (_dir, _engine, listener) = station(json!({})).await;
    let mut stream = accept(&listener).await;
    let (_, body) = read_up(&mut stream).await;
    stream.write_all(&down(0x32, &body[..8], 0x1b)).await.unwrap();

    let mut state = 0x1357_9bdfu32;
    let noise: Vec<u8> = (0..1000)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        })
        .collect();
    let query = down(0x37, &bytes("0000 591011155111"), 5);
    let resum = |mut frame: Vec<u8>| {
        frame.truncate(frame.len() - 2);
        frame.extend(crc(&frame));
        frame
    };
    let mut wrong_sum = query.clone();
    wrong_sum[15] ^= 1;
    let mut stranger = query.clone();
    stranger[6] ^= 1;
    let mut wrong_password = query.clone();
    wrong_password[9] ^= 1;
    let unknown = down(0x40, &bytes("0000 591011155111"), 5);
    let short = down(0x3a, &bytes("0000 5910"), 5);
    let cut_id = down(0x3a, &bytes("0000 591011155111 39"), 5);
    for part in [
        &noise,
        &wrong_sum,
        &resum(stranger),
        &resum(wrong_password),
        &unknown,
        &short,
        &cut_id,
        &query,
    ] {
        stream.write_all(part).await.unwrap();
    }
    // 답은 마지막의 올바른 질의에 대한 것 하나뿐이다
    let (function, body) = read_up(&mut stream).await;
    assert_eq!((function, &body[23..]), (0x37, &bytes(ELEMENTS)[..]));
    let more = timeout(Duration::from_millis(500), stream.read_u8()).await;
    assert!(more.is_err(), "an extra answer");
}

#[tokio::test]
async fn bad_settings_are_refused() {
    let (_dir, engine) = common::workspace(map()).await;
    for options in [
        json!({"station": "12345"}),
        json!({"station": "+012345678"}),
        json!({"password": "12"}),
        json!({"centre": 0}),
    ] {
        let device = json!({"id": "d", "name": "D", "map": "station", "protocol": "sl651", "options": options});
        let saved = engine
            .call(
                "save_device",
                json!({"create": true, "device": device}),
                fieldmock_engine::Origin::App,
            )
            .await;
        assert!(saved.is_err(), "{options}");
    }
}

#[tokio::test]
async fn the_built_in_client_keeps_the_station_on_line_and_reads() {
    let target = format!("127.0.0.1:{}", common::free_tcp_port());
    let options = json!({"target": target, "station": "0012345678", "password": "1234", "keepAliveSec": 1});
    let (dir, engine) = running(map(), json!({"protocol": "sl651", "options": options})).await;
    let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
    for (index, want) in ["12", "0.127", "0.5"].into_iter().enumerate() {
        let read = poll.read(index).await.map(|read| read.value.to_string());
        assert_eq!(read.as_deref(), Ok(want));
        assert!(!poll.unlockable(&poll.points()[index]));
    }
    call(&engine, "write_point", json!({"device": "d1", "point": "level", "value": -1.25})).await;
    // 쉬는 동안에도 보고를 확인해 접속이 끊기지 않는다
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(poll.read(1).await.unwrap().value.to_string(), "-1.25");
    let text = call(&engine, "get_frames", json!({})).await.to_string();
    assert!(text.contains("timed report confirmed") && !text.contains("repeated"), "{text}");
    let clients = call(&engine, "get_clients", json!({"id": "d1"})).await;
    assert_eq!(clients["clients"][0]["requests"].as_u64(), Some(4), "{clients}");
    call(&engine, "stop_device", json!({"id": "d1"})).await;
    let failure = poll.read(0).await.err();
    assert_eq!(failure, Some(Failure::Io(format!("no device has connected to {target} yet"))));
    call(&engine, "start_device", json!({"id": "d1"})).await;
    assert!(poll.read(0).await.is_ok());
    // 다음 보고까지 5분이 남아도 새 클라이언트가 바로 읽는다
    drop(poll);
    let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
    assert!(poll.read(0).await.is_ok());
}
