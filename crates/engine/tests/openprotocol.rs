//! Open Protocol 컨트롤러에 소켓으로 붙는다. 기대하는 글은 규격 2.16.0 의 표와 예문에서 왔다.

mod common;

use std::time::Duration;

use common::{call, free_tcp_port, running};
use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};

fn map() -> Json {
    json!({"id": "tool", "name": "Tool", "family": "open-protocol", "points": [
        {"name": "pset", "at": "0061.06", "type": "uint16", "source": {"kind": "fixed", "value": 3}},
        {"name": "torque", "at": "0061.15", "type": "float32", "source": {"kind": "fixed", "value": 7.39}},
        {"name": "id", "at": "0061.23", "type": "uint32", "source": {"kind": "fixed", "value": 41}}
    ]})
}

async fn start(map: Json, options: Json) -> (tempfile::TempDir, fieldmock_engine::Engine, u16) {
    let port = free_tcp_port();
    let (dir, engine) = running(map, json!({"protocol": "open-protocol", "port": port, "options": options})).await;
    (dir, engine, port)
}

struct Client(TcpStream);

impl Client {
    async fn connect(port: u16) -> Self {
        let mut client = Client(TcpStream::connect(("127.0.0.1", port)).await.unwrap());
        assert!(client.ask("00200001            ").await.starts_with("00570002"));
        client
    }

    async fn send(&mut self, text: &str) {
        self.0.write_all(format!("{text}\0").as_bytes()).await.unwrap();
    }

    async fn receive(&mut self) -> String {
        let mut bytes = Vec::new();
        timeout(Duration::from_secs(5), async {
            loop {
                match self.0.read_u8().await.unwrap() {
                    0 => return,
                    byte => bytes.push(byte),
                }
            }
        })
        .await
        .expect("no answer");
        let text = String::from_utf8(bytes).unwrap();
        assert_eq!(text[..4].parse::<usize>().unwrap(), text.len());
        text
    }

    async fn ask(&mut self, text: &str) -> String {
        self.send(text).await;
        self.receive().await
    }

    async fn is_closed(&mut self, limit: u64) -> bool {
        timeout(Duration::from_secs(limit), self.0.read(&mut [0; 16]))
            .await
            .is_ok_and(|read| !matches!(read, Ok(1..)))
    }
}

#[tokio::test]
async fn an_integrator_selects_a_parameter_set_and_receives_the_next_tightening() {
    let (_dir, engine, port) = start(map(), json!({})).await;
    let mut client = Client::connect(port).await;
    assert_eq!(client.ask("00230018            012").await, "00240005            0018");
    assert_eq!(client.ask("00200060            ").await, "00240005            0060");
    sleep(Duration::from_millis(300)).await;
    call(&engine, "write_point", json!({"device": "d1", "point": "torque", "value": 12.5})).await;
    call(&engine, "write_point", json!({"device": "d1", "point": "id", "value": 42})).await;
    let result = client.receive().await;
    // 표 98 의 자리(1부터): 89-93 파라미터 세트, 139-146 토크, 220-231 체결 번호
    assert_eq!((result.len(), &result[..12]), (231, "023100610010"));
    assert_eq!(
        (&result[88..93], &result[138..146], &result[219..]),
        ("06012", "15001250", "230000000042")
    );

    // 확인하기 전에는 다음 결과를 보내지 않는다
    call(&engine, "write_point", json!({"device": "d1", "point": "id", "value": 43})).await;
    sleep(Duration::from_millis(300)).await;
    assert_eq!(client.ask("00209999            ").await, "00209999            ");
    client.send("00200062            ").await;
    assert!(client.receive().await.ends_with("230000000043"));
    client.send("00200062            ").await;
    assert_eq!(client.ask("00200063            ").await, "00240005            0063");
    let frames = call(&engine, "get_frames", json!({})).await.to_string();
    assert!(frames.contains("MID 0018 012"), "{frames}");
}

#[tokio::test]
async fn without_an_id_point_a_tightening_comes_on_the_timer() {
    let mut map = map();
    map["points"].as_array_mut().unwrap().pop();
    map["points"][0]["access"] = json!("r");
    let (_dir, _engine, port) = start(map, json!({"resultSec": 0.2})).await;
    let mut client = Client::connect(port).await;
    assert_eq!(client.ask("00230018            012").await, "00260004            001803");
    // 확인하지 않겠다는 구독
    assert_eq!(client.ask("002000600011        ").await, "00240005            0060");
    let id = |text: String| text[221..].parse::<u32>().unwrap();
    let (first, second) = (id(client.receive().await), id(client.receive().await));
    assert_eq!(second, first + 1);
}

#[tokio::test]
async fn the_controller_time_can_be_set_and_read() {
    let (_dir, _engine, port) = start(map(), json!({})).await;
    let mut client = Client::connect(port).await;
    assert_eq!(
        client.ask("00390082            2001-06-02:09:54:09").await,
        "00240005            0082"
    );
    assert!(
        client
            .ask("00200080            ")
            .await
            .starts_with("00390081            2001-06-02:09:54:")
    );
    assert_eq!(
        client.ask("00390082            2001-06-31:09:54:09").await,
        "00260004            008201"
    );
}

#[tokio::test]
async fn broken_messages_close_the_connection_and_the_next_client_is_served() {
    let (_dir, engine, port) = start(map(), json!({})).await;
    let mut noise: Vec<u8> = (0..1000u32).map(|n| (n.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
    noise[0] = b'x';
    for bytes in [
        &b"00000001            \0"[..],
        b"00190001           \0",
        b"0020000A            \0",
        b"00200001            X",
        b"-020",
        &noise,
    ] {
        let mut client = Client(TcpStream::connect(("127.0.0.1", port)).await.unwrap());
        client.0.write_all(bytes).await.unwrap();
        assert!(client.is_closed(5).await, "{bytes:?}");
        Client::connect(port).await;
    }
    let mut cut = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    cut.write_all(b"99990001").await.unwrap();
    drop(cut);
    Client::connect(port).await;
    let frames = call(&engine, "get_frames", json!({})).await.to_string();
    for reason in ["does not start with a length", "not made of digits", "no NUL after the length"] {
        assert!(frames.contains(reason), "{reason}");
    }
}

#[tokio::test]
async fn a_silent_client_and_one_that_never_acknowledges_are_dropped() {
    let mut map = map();
    map["points"].as_array_mut().unwrap().pop();
    let (_dir, _engine, port) = start(map, json!({"resultSec": 1})).await;
    let mut silent = Client::connect(port).await;
    let mut deaf = Client::connect(port).await;
    deaf.ask("00200060            ").await;
    deaf.receive().await;
    assert!(!deaf.is_closed(8).await, "closed too early");
    assert!(deaf.is_closed(4).await);
    assert!(silent.is_closed(8).await);
}
