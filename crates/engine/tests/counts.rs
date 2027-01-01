//! 클라이언트의 “요청 n회” 는 읽고 쓴 수다. 접속 절차와 확인 신호는 세지 않는다.

mod common;

use common::{call, free_tcp_port, free_udp_port, running};
use fieldmock_engine::poll::Poll;
use serde_json::json;

#[tokio::test]
async fn only_reads_and_writes_are_counted() {
    for (protocol, first, second) in [
        ("s7", "DB1.DBD0", "DB1.DBD4"),
        ("mc", "D100", "D110"),
        ("fins", "D100", "D110"),
        ("mewtocol", "DT100", "DT110"),
        ("enip", "Level", "Flow"),
        ("opcua", "ns=2;s=Level", "ns=2;s=Flow"),
        ("iec104", "M_ME_NC_1:1", "M_ME_NC_1:2"),
        ("mqtt", "line/level", "line/flow"),
        ("http", "/level", "/flow"),
        ("coap", "/level", "/flow"),
        ("dnp3", "AI:0", "AI:1"),
        ("iec61850", "LD0/MMXU1.TotW.mag.f[MX]", "LD0/MMXU1.TotVA.mag.f[MX]"),
    ] {
        let family = if protocol == "enip" { "cip" } else { protocol };
        let map = json!({"id": "m", "name": "M", "family": family, "points": [
            {"name": "level", "at": first, "type": "float32"},
            {"name": "flow", "at": second, "type": "float32"}
        ]});
        let port = if protocol == "coap" { free_udp_port() } else { free_tcp_port() };
        let (dir, engine) = running(map, json!({"protocol": protocol, "port": port})).await;
        let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
        poll.read(0).await.unwrap();
        poll.read(1).await.unwrap();
        poll.read(0).await.unwrap();
        let own = poll.client.local().unwrap().to_string();
        let clients = call(&engine, "get_clients", json!({"id": "d1"})).await;
        let client = clients["clients"]
            .as_array()
            .unwrap()
            .iter()
            .find(|client| client["peer"] == own.as_str());
        assert_eq!(client.unwrap()["requests"], 3, "{protocol}: {clients}");
    }
}
