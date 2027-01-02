//! DDS 발행을 같은 라이브러리의 구독자로 확인한다. 독립 구현(Cyclone DDS)과의 확인은 `tests/interop/dds.py` 에 있다.
//! 양쪽 모두 루프백만 쓰고, 다른 프로그램과 겹치지 않게 시험마다 드문 도메인을 고른다.

mod common;

use std::time::{Duration, Instant};

use common::{call, running, workspace};
use fieldmock_engine::client::Failure;
use fieldmock_engine::poll::Poll;
use fieldmock_engine::{Engine, Origin};
use rand::RngCore;
use rustdds::no_key::DataReaderCdr;
use rustdds::policy::{Durability, History, Reliability};
use rustdds::{DomainParticipant, DomainParticipantBuilder, QosPolicyBuilder, TopicKind};
use serde::Deserialize;
use serde_json::{Value as Json, json};

#[derive(Debug, Deserialize)]
struct Point {
    name: String,
    value: f64,
    text: String,
    timestamp: i64,
}

struct Reader {
    samples: DataReaderCdr<Point>,
    _participant: DomainParticipant,
}

impl Reader {
    fn new(domain: u16, topic: &str) -> Reader {
        let participant = DomainParticipantBuilder::new(domain)
            .with_only_networks([std::net::Ipv4Addr::LOCALHOST])
            .build()
            .unwrap();
        let qos = QosPolicyBuilder::new()
            .reliability(Reliability::Reliable {
                max_blocking_time: rustdds::Duration::from_millis(100),
            })
            .durability(Durability::TransientLocal)
            .history(History::KeepLast { depth: 1 })
            .build();
        let topic = participant
            .create_topic(topic.into(), "FieldMock::Point".into(), &qos, TopicKind::NoKey)
            .unwrap();
        let subscriber = participant.create_subscriber(&qos).unwrap();
        Reader {
            samples: subscriber.create_datareader_no_key_cdr(&topic, None).unwrap(),
            _participant: participant,
        }
    }

    fn take(&mut self) -> Option<Point> {
        self.samples.take_next_sample().ok().flatten().map(|sample| sample.into_value())
    }

    /// 조건에 맞는 값이 올 때까지 기다린다.
    async fn until(&mut self, check: impl Fn(&Point) -> bool) -> Point {
        let end = Instant::now() + Duration::from_secs(20);
        while Instant::now() < end {
            match self.take() {
                Some(point) if check(&point) => return point,
                Some(_) => {}
                None => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        }
        panic!("no such sample arrived");
    }
}

fn map(points: Json) -> Json {
    json!({"id": "m", "name": "M", "family": "dds", "points": points})
}

fn domain(test: u32) -> u16 {
    (20 + (std::process::id() * 4 + test) % 100) as u16
}

async fn device(domain: u16) -> (tempfile::TempDir, Engine) {
    let points = json!([
        {"name": "Speed", "at": "plant/speed", "type": "int16", "scale": 0.5, "source": {"kind": "fixed", "value": 12.5}},
        {"name": "Label", "at": "plant/label", "type": "string", "length": 4, "source": {"kind": "fixed", "value": "ab"}}
    ]);
    let options = json!({"domain": domain, "intervalMs": 50, "network": "127.0.0.1"});
    running(map(points), json!({"protocol": "dds", "port": 7400, "options": options})).await
}

#[tokio::test(flavor = "multi_thread")]
async fn points_are_published_and_follow_the_bank_and_the_map() {
    let domain = domain(0);
    let (_dir, engine) = device(domain).await;
    let mut speed = Reader::new(domain, "plant/speed");
    let first = speed.until(|_| true).await;
    assert_eq!((first.name.as_str(), first.value, first.text.as_str()), ("Speed", 12.5, "12.5"));
    assert!(first.timestamp > 1_700_000_000_000);
    call(&engine, "write_point", json!({"device": "d1", "point": "Speed", "value": -3})).await;
    assert_eq!(speed.until(|point| point.value != 12.5).await.value, -3.0);

    let frames = call(&engine, "get_frames", json!({"device": "d1"})).await["frames"].clone();
    let label = frames
        .as_array()
        .unwrap()
        .iter()
        .find(|frame| frame["summary"] == "plant/label = ab")
        .unwrap();
    // "Label\0" 다음 6바이트를 채우고 NaN, "ab\0"
    let expected = "06 00 00 00 4C 61 62 65 6C 00 00 00 00 00 00 00 00 00 00 00 00 00 F8 7F 03 00 00 00 61 62 00 00";
    assert!(label["request"].as_str().unwrap().starts_with(expected), "{label}");

    let rev = call(&engine, "get_map", json!({"id": "m"})).await["rev"].clone();
    let changed = map(json!([{"name": "New", "at": "plant/new", "type": "bool", "source": {"kind": "fixed", "value": true}}]));
    call(&engine, "save_map", json!({"map": changed, "expectedRev": rev})).await;
    let mut new = Reader::new(domain, "plant/new");
    let point = new.until(|_| true).await;
    assert_eq!((point.name.as_str(), point.value, point.text.as_str()), ("New", 1.0, "true"));
}

#[tokio::test(flavor = "multi_thread")]
async fn noise_does_not_stop_it_and_stopping_does() {
    let domain = domain(1);
    let (_dir, engine) = device(domain).await;
    let mut speed = Reader::new(domain, "plant/speed");
    speed.until(|_| true).await;

    let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let mut noise = vec![0u8; 1000];
    for round in 0..50 {
        rand::rng().fill_bytes(&mut noise);
        if round % 2 == 0 {
            // RTPS 2.4 머리 뒤에 무작위 서브메시지
            noise[..8].copy_from_slice(b"RTPS\x02\x04\x01\x12");
        }
        // 도메인의 첫 여섯 참가자가 쓰는 포트 (DDSI-RTPS 9.6.1.1)
        for offset in 10..22 {
            let port = 7400 + 250 * domain + offset;
            let _ = socket.send_to(&noise[..1000 - round * 19], ("127.0.0.1", port));
        }
    }
    call(&engine, "write_point", json!({"device": "d1", "point": "Speed", "value": 99})).await;
    speed.until(|point| point.value == 99.0).await;

    call(&engine, "stop_device", json!({"id": "d1"})).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    while speed.take().is_some() {}
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(speed.take().is_none(), "still publishing");
}

#[tokio::test]
async fn only_the_app_can_add_it_and_a_domain_holds_several() {
    let (_dir, engine) = workspace(map(json!([{"name": "a", "at": "a", "type": "bool"}]))).await;
    let device = |id: &str, options: Json| json!({"create": true, "device": {"id": id, "name": id, "map": "m", "protocol": "dds", "port": 7400, "options": options}});
    let error = engine.call("save_device", device("d1", json!({})), Origin::Tool).await.unwrap_err();
    assert!(error.contains("only the FieldMock app"), "{error}");
    call(&engine, "save_device", device("d1", json!({"domain": 7}))).await;
    call(&engine, "save_device", device("d2", json!({"domain": 7}))).await;
    let error = engine
        .call("save_device", device("d3", json!({"domain": 233})), Origin::App)
        .await
        .unwrap_err();
    assert!(error.contains("is outside 0 to 232"), "{error}");
    call(&engine, "save_device", device("d4", json!({"network": "nowhere"}))).await;
    let error = engine.call("start_device", json!({"id": "d4"}), Origin::App).await.unwrap_err();
    assert_eq!(error, "\"nowhere\" is not an IP address");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_built_in_client_reads_the_newest_sample() {
    let (dir, engine) = device(domain(2)).await;
    let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
    for (index, want) in ["12.5", "ab"].into_iter().enumerate() {
        assert_eq!(poll.read(index).await.map(|read| read.value.to_string()).as_deref(), Ok(want));
        assert!(!poll.unlockable(&poll.points()[index]));
    }
    // 받은 그대로의 CDR 이다
    assert!(poll.frames[0].1.starts_with(b"\x06\0\0\0Label\0"));
    call(&engine, "write_point", json!({"device": "d1", "point": "Speed", "value": -3})).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(poll.read(0).await.unwrap().value.to_string(), "-3");
    // 발행이 멈추면 마지막 값을 지금 값처럼 보이지 않는다
    call(&engine, "stop_device", json!({"id": "d1"})).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(poll.read(0).await.err(), Some(Failure::Timeout));
    call(&engine, "start_device", json!({"id": "d1"})).await;
    assert_eq!(poll.read(1).await.unwrap().value.to_string(), "ab");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_publication_is_not_a_client() {
    let domain = domain(3);
    let (_dir, engine) = device(domain).await;
    Reader::new(domain, "plant/speed").until(|_| true).await;
    let frames = call(&engine, "get_frames", json!({"device": "d1"})).await["frames"].clone();
    assert!(!frames.as_array().unwrap().is_empty());
    assert_eq!(call(&engine, "get_clients", json!({"id": "d1"})).await["clients"], json!([]));
}
