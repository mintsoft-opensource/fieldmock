use std::path::Path;
use std::sync::Once;
use std::time::Duration;

use fieldmock_core::Area;
use fieldmock_engine::client::{Client, Failure};
use fieldmock_engine::poll::Poll;
use fieldmock_engine::{Engine, Origin, Session};
use serde_json::{Value as Json, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn meter() -> Json {
    json!({"id": "meter", "name": "Meter", "points": [
        {"name": "voltage", "area": "holding", "address": 0, "type": "uint16", "scale": 0.1, "source": {"kind": "fixed", "value": 220.1}},
        {"name": "current", "area": "holding", "address": 2, "type": "float32", "source": {"kind": "fixed", "value": 12.4}},
        {"name": "power", "area": "holding", "address": 4, "type": "int32", "source": {"kind": "sine", "min": -500, "max": 500, "periodSec": 3}},
        {"name": "status", "area": "holding", "address": 10, "type": "uint16", "bits": [{"name": "mode", "bit": 1, "width": 2, "labels": {"2": "manual"}}]}
    ]})
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

async fn call(engine: &Engine, method: &str, params: Json) -> Json {
    engine
        .call(method, params, Origin::App)
        .await
        .unwrap_or_else(|error| panic!("{method}: {error}"))
}

async fn fails(engine: &Engine, method: &str, params: Json) -> String {
    engine.call(method, params, Origin::Tool).await.expect_err(method)
}

async fn started(port: u16) -> (TempDir, Engine) {
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::open(dir.path()).unwrap();
    call(&engine, "save_map", json!({"map": meter(), "create": true})).await;
    call(
        &engine,
        "save_device",
        json!({"create": true, "device": {"id": "m1", "name": "M1", "map": "meter", "port": port}}),
    )
    .await;
    call(&engine, "start_device", json!({"id": "m1"})).await;
    (dir, engine)
}

fn client(port: u16, unit: u8) -> Client {
    Client::new(([127, 0, 0, 1], port).into(), unit, Duration::from_millis(300))
}

fn edit(dir: &Path, file: &str, change: impl Fn(String) -> String) {
    let path = dir.join(file);
    std::fs::write(&path, change(std::fs::read_to_string(&path).unwrap())).unwrap();
}

#[tokio::test]
async fn eight_variants_run_together_and_each_failure_is_explained() {
    let port = free_port();
    let (_dir, engine) = started(port).await;
    let axes =
        json!([[{"op": "shift", "by": 1}, {"op": "shift", "by": 100}], [{"op": "order", "to": "CDAB"}, {"op": "order", "to": "DCBA"}]]);
    let made = call(
        &engine,
        "create_variants",
        json!({"base": "meter", "axes": axes, "devices": {"port": port, "start": true}}),
    )
    .await;
    assert_eq!(made["variants"].as_array().unwrap().len(), 8);
    assert_eq!(made["startErrors"], json!([]));

    let report = call(&engine, "verify", json!({"reader": "meter"})).await;
    let devices = report["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 9);
    assert_eq!(devices[0]["passed"], true, "{}", devices[0]);
    assert_eq!(call(&engine, "snapshot", json!({})).await["brokenMaps"], json!([]));
    for device in &devices[1..] {
        assert_eq!(device["passed"], false);
        let rows = device["rows"].as_array().unwrap();
        for row in rows.iter().filter(|row| row["status"] != "match") {
            assert_ne!(row["causes"], json!([]), "{row}");
        }
    }
    let map = call(&engine, "get_map", json!({"id": "meter"})).await;
    call(&engine, "save_map", json!({"map": map["map"]})).await;
    assert_eq!(call(&engine, "snapshot", json!({})).await["brokenMaps"], json!([]));
    let kinds = |id: &str, point: &str| -> Vec<String> {
        let device = devices.iter().find(|device| device["device"] == id).unwrap();
        let row = device["rows"].as_array().unwrap().iter().find(|row| row["point"] == point).unwrap();
        row["causes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|cause| cause["kind"].as_str().unwrap().into())
            .collect()
    };
    assert_eq!(kinds("meter-cdab", "current"), ["order"]);
    assert_eq!(kinds("meter-p100-dcba", "current"), ["address", "order"]);
    assert_eq!(kinds("meter-p100", "voltage"), ["address"]);
}

#[tokio::test]
async fn unknown_unit_gets_silence_and_a_log_entry() {
    let port = free_port();
    let (_dir, engine) = started(port).await;
    assert_eq!(client(port, 9).read(Area::Holding, 0, 1).await, Err(Failure::Timeout));
    let frames = call(&engine, "get_frames", json!({})).await;
    assert_eq!(frames["frames"][0]["problem"], "unknownUnit");
    assert_eq!(frames["frames"][0]["unit"], 9);
}

#[tokio::test]
async fn lists_the_clients_of_a_device() {
    let port = free_port();
    let (_dir, engine) = started(port).await;
    let clients = async || {
        call(&engine, "get_clients", json!({"id": "m1"})).await["clients"]
            .as_array()
            .unwrap()
            .clone()
    };
    assert!(clients().await.is_empty());

    // 요청하지 않고 접속만 해도 보인다
    let idle = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut reader = client(port, 1);
    reader.read(Area::Holding, 0, 1).await.unwrap();
    reader.read(Area::Holding, 0, 1).await.unwrap();
    let seen = clients().await;
    let of = |peer: std::net::SocketAddr| seen.iter().find(|client| client["peer"] == peer.to_string()).unwrap().clone();
    let (quiet, busy) = (of(idle.local_addr().unwrap()), of(reader.local().unwrap().parse().unwrap()));
    assert_eq!(
        (&quiet["connected"], &quiet["requests"], &quiet["last"]),
        (&json!(true), &json!(0), &Json::Null)
    );
    assert_eq!((&busy["connected"], &busy["requests"]), (&json!(true), &json!(2)));

    // 끊으면 요청한 적이 있는 쪽만 남는다
    drop((idle, reader));
    for _ in 0..50 {
        if clients().await.iter().all(|client| client["connected"] == false) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let left = clients().await;
    assert_eq!(
        (left.len(), &left[0]["connected"], &left[0]["requests"]),
        (1, &json!(false), &json!(2))
    );
}

#[tokio::test]
async fn a_malformed_frame_closes_only_its_own_connection() {
    let port = free_port();
    let (_dir, _engine) = started(port).await;
    let mut good = client(port, 1);
    assert_eq!(good.read(Area::Holding, 0, 1).await, Ok(vec![2201]));
    let mut bad = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    bad.write_all(b"GET / HTTP/1.1\r\n\r\n").await.unwrap();
    let mut rest = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(2), bad.read_to_end(&mut rest))
        .await
        .expect("connection stays open");
    assert!(rest.is_empty());
    assert_eq!(good.read(Area::Holding, 0, 1).await, Ok(vec![2201]));
}

#[tokio::test]
async fn a_busy_port_is_explained_and_the_device_stays_stopped() {
    let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::open(dir.path()).unwrap();
    call(&engine, "save_map", json!({"map": meter(), "create": true})).await;
    let port = busy.local_addr().unwrap().port();
    call(
        &engine,
        "save_device",
        json!({"create": true, "device": {"id": "m1", "name": "M1", "map": "meter", "port": port}}),
    )
    .await;
    assert!(fails(&engine, "start_device", json!({"id": "m1"})).await.contains("already in use"));
    let snapshot = call(&engine, "snapshot", json!({})).await;
    assert_eq!(snapshot["devices"][0]["running"], false);
    assert!(snapshot["devices"][0]["note"].as_str().unwrap().contains("already in use"));
    drop(busy);
    call(&engine, "start_device", json!({"id": "m1"})).await;
    call(&engine, "stop_device", json!({"id": "m1"})).await;
    std::net::TcpListener::bind(("127.0.0.1", port)).expect("the port is released");
}

#[tokio::test]
async fn editing_the_base_reaches_running_variants_and_bad_files_do_not() {
    let port = free_port();
    let (dir, engine) = started(port).await;
    call(
        &engine,
        "create_variants",
        json!({"base": "meter", "axes": [[{"op": "shift", "by": 100}]], "devices": {"port": port, "start": true}}),
    )
    .await;
    let mut variant = client(port, 2);
    assert_eq!(variant.read(Area::Holding, 100, 1).await, Ok(vec![2201]));

    let mut map = meter();
    map["points"][0]["address"] = json!(20);
    call(&engine, "save_map", json!({"map": map})).await;
    assert_eq!(variant.read(Area::Holding, 100, 1).await, Err(Failure::Exception(2)));
    assert_eq!(variant.read(Area::Holding, 120, 1).await, Ok(vec![2201]));

    edit(dir.path(), "maps/meter.yaml", |text| format!("{text}\n  broken: ["));
    tokio::time::sleep(Duration::from_millis(1400)).await;
    assert_eq!(variant.read(Area::Holding, 120, 1).await, Ok(vec![2201]));
    let snapshot = call(&engine, "snapshot", json!({})).await;
    assert_eq!(snapshot["brokenMaps"][0]["id"], "meter");
    assert!(
        snapshot["devices"][0]["note"]
            .as_str()
            .unwrap()
            .contains("still running the previous map")
    );
    assert!(
        fails(&engine, "save_map", json!({"map": meter()}))
            .await
            .contains("no readable map")
    );
}

#[tokio::test]
async fn outside_changes_and_unsaved_edits_are_not_overwritten() {
    let (dir, engine) = started(free_port()).await;
    let rev = call(&engine, "get_map", json!({"id": "meter"})).await["rev"].clone();
    edit(dir.path(), "maps/meter.yaml", |text| text.replace("name: Meter", "name: Renamed"));
    assert!(
        fails(&engine, "save_map", json!({"map": meter(), "expectedRev": rev}))
            .await
            .contains("conflict")
    );
    call(&engine, "set_dirty", json!({"ids": ["meter"]})).await;
    assert!(fails(&engine, "save_map", json!({"map": meter()})).await.contains("unsaved edits"));
    assert!(
        fails(&engine, "delete_map", json!({"id": "meter"}))
            .await
            .contains("only be deleted")
    );
    assert!(
        fails(
            &engine,
            "save_map",
            json!({"map": {"id": "../evil", "name": "x", "points": []}, "create": true})
        )
        .await
        .contains("the id must be")
    );
}

#[tokio::test]
async fn outside_readings_need_frozen_values_and_get_a_guess() {
    let (_dir, engine) = started(free_port()).await;
    let readings = json!({"text": "device,point,value\nm1,voltage,22.01\nM1,current,12.4\nm1,ghost,1\n"});
    assert!(fails(&engine, "compare_readings", readings.clone()).await.contains("freeze"));
    call(&engine, "freeze_values", json!({})).await;
    let frozen = call(&engine, "read_points", json!({"id": "m1"})).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(frozen, call(&engine, "read_points", json!({"id": "m1"})).await);
    let report = call(&engine, "compare_readings", readings).await;
    assert_eq!(report["passed"], false);
    let rows = report["devices"][0]["rows"].as_array().unwrap();
    assert_eq!(
        (&rows[0]["status"], &rows[0]["causes"][0]["kind"], &rows[0]["certain"]),
        (&json!("mismatch"), &json!("scale"), &json!(false))
    );
}

#[tokio::test]
async fn a_client_write_is_held_until_released() {
    let port = free_port();
    let (_dir, engine) = started(port).await;
    let mut client = client(port, 1);
    client.send(&[16, 0, 4, 0, 2, 4, 0, 0, 0x27, 0x0f]).await.unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(client.read(Area::Holding, 4, 2).await, Ok(vec![0, 9999]));
    call(&engine, "release_point", json!({"device": "m1", "point": "power"})).await;
    assert_ne!(client.read(Area::Holding, 4, 2).await, Ok(vec![0, 9999]));
    call(&engine, "write_point", json!({"device": "m1", "point": "status", "value": "4"})).await;
    let points = call(&engine, "read_points", json!({"id": "m1"})).await;
    assert_eq!(points["points"][3]["bits"][0]["label"], "manual");
}

#[tokio::test]
async fn the_second_session_joins_the_first_and_strangers_are_refused() {
    static HOME: Once = Once::new();
    let home = std::env::temp_dir().join(format!("fieldmock-test-{}", std::process::id()));
    // 이 파일에서 환경 변수를 읽는 테스트는 이것뿐이다
    HOME.call_once(|| unsafe { std::env::set_var("FIELDMOCK_HOME", &home) });
    let dir = tempfile::tempdir().unwrap();
    let visitor = Session::open(dir.path(), Origin::Tool, false).unwrap();
    assert!(
        visitor
            .call("snapshot", json!({}))
            .await
            .unwrap_err()
            .contains("nothing is running")
    );

    let first = Session::open(dir.path(), Origin::App, true).unwrap();
    first.call("save_map", json!({"map": meter(), "create": true})).await.unwrap();
    let second = Session::open(dir.path(), Origin::Tool, true).unwrap();
    assert_eq!(second.call("snapshot", json!({})).await.unwrap()["maps"][0]["id"], "meter");
    assert!(first.is_owner().await && !second.is_owner().await);

    let file = std::fs::read_dir(home.join("engines"))
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.extension().unwrap() == "json")
        .unwrap();
    #[cfg(unix)]
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&file).unwrap().permissions()) & 0o777,
        0o600
    );
    let endpoint: Json = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", endpoint["port"].as_u64().unwrap() as u16))
        .await
        .unwrap();
    stream
        .write_all(b"{\"token\":\"wrong\",\"method\":\"snapshot\",\"params\":{}}\n")
        .await
        .unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await.unwrap();
    assert_eq!(reply.trim(), "{\"error\":\"refused\"}");

    first.close().await;
    assert_eq!(second.call("snapshot", json!({})).await.unwrap()["maps"][0]["id"], "meter");
    assert!(second.is_owner().await);
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test]
async fn equal_by_chance_is_not_a_pass() {
    let port = free_port();
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::open(dir.path()).unwrap();
    let map = json!({"id": "new", "name": "New", "points": [
        {"name": "a", "area": "holding", "address": 0, "type": "float32"},
        {"name": "on", "area": "holding", "address": 2, "type": "bool"}
    ]});
    call(&engine, "save_map", json!({"map": map, "create": true})).await;
    let axes = json!([[{"op": "order", "to": "CDAB"}]]);
    let made = call(
        &engine,
        "create_variants",
        json!({"base": "new", "axes": axes, "devices": {"port": port, "start": true}}),
    )
    .await;
    assert_eq!(made["startErrors"], json!([]));
    let report = call(&engine, "verify", json!({"reader": "new"})).await;
    assert_eq!(report["passed"], false);
    assert_eq!(
        (&report["devices"][0]["matched"], &report["devices"][0]["coincidences"]),
        (&json!(2), &json!(1))
    );
}

#[tokio::test]
async fn verify_reads_related_devices_unless_told_otherwise() {
    let port = free_port();
    let (_dir, engine) = started(port).await;
    call(&engine, "save_map", json!({"map": {"id": "other", "name": "Other", "points": [{"name": "x", "area": "holding", "address": 0, "type": "uint16"}]}, "create": true})).await;
    call(
        &engine,
        "save_device",
        json!({"create": true, "device": {"id": "o1", "name": "O1", "map": "other", "port": port, "unitId": 2}}),
    )
    .await;
    call(&engine, "start_device", json!({"id": "o1"})).await;
    let report = call(&engine, "verify", json!({"reader": "meter"})).await;
    assert_eq!((report["devices"].as_array().unwrap().len(), &report["passed"]), (1, &json!(true)));
    let report = call(&engine, "verify", json!({"reader": "meter", "devices": ["m1", "o1"]})).await;
    assert_eq!(report["devices"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn devices_on_one_port_share_who_can_connect() {
    let port = free_port();
    let (_dir, engine) = started(port).await;
    let device = |id: &str, host: &str, unit: u8| json!({"id": id, "name": id, "map": "meter", "host": host, "port": port, "unitId": unit});
    assert!(
        fails(
            &engine,
            "save_device",
            json!({"create": true, "device": device("m2", "0.0.0.0", 2)})
        )
        .await
        .contains("only the FieldMock app")
    );
    call(
        &engine,
        "save_device",
        json!({"create": true, "device": device("m2", "127.0.0.1", 2)}),
    )
    .await;
    call(&engine, "start_device", json!({"id": "m2"})).await;
    call(&engine, "save_device", json!({"device": device("m2", "0.0.0.0", 2)})).await;
    let devices = call(&engine, "snapshot", json!({})).await["devices"].clone();
    for index in 0..2 {
        assert_eq!(
            (&devices[index]["config"]["host"], &devices[index]["running"]),
            (&json!("0.0.0.0"), &json!(true))
        );
        assert_eq!(client(port, index as u8 + 1).read(Area::Holding, 0, 1).await, Ok(vec![2201]));
    }
}

#[tokio::test]
async fn variant_devices_never_reuse_an_id() {
    let port = free_port();
    let (dir, engine) = started(port).await;
    let request = json!({"base": "meter", "axes": [[{"op": "shift", "by": 100}]], "devices": {"port": port}});
    call(&engine, "create_variants", request.clone()).await;
    std::fs::remove_file(dir.path().join("maps/meter-p100.yaml")).unwrap();
    call(&engine, "create_variants", request).await;
    let again = Engine::open(dir.path()).unwrap();
    let snapshot = call(&again, "snapshot", json!({})).await;
    assert_eq!(
        (&snapshot["devicesError"], snapshot["devices"].as_array().unwrap().len()),
        (&Json::Null, 3)
    );
}

#[tokio::test]
async fn saving_keeps_files_changed_outside_a_moment_ago() {
    let (dir, engine) = started(free_port()).await;
    edit(dir.path(), "workspace.yaml", |text| text.replace("name: M1", "name: Outside"));
    edit(dir.path(), "maps/meter.yaml", |text| text.replace("name: Meter", "name: Renamed"));
    call(
        &engine,
        "save_device",
        json!({"create": true, "device": {"id": "m2", "name": "M2", "map": "meter", "port": free_port()}}),
    )
    .await;
    let snapshot = call(&engine, "snapshot", json!({})).await;
    assert_eq!(
        (&snapshot["devices"][0]["config"]["name"], &snapshot["maps"][0]["name"]),
        (&json!("Outside"), &json!("Renamed"))
    );
}

#[tokio::test]
async fn big_integers_survive_a_javascript_round_trip() {
    let (_dir, engine) = started(free_port()).await;
    let map = json!({"id": "big", "name": "Big", "points": [
        {"name": "n", "area": "holding", "address": 0, "type": "uint64", "source": {"kind": "fixed", "value": 12345678901234567890u64}}
    ]});
    let saved = call(&engine, "save_map", json!({"map": map, "create": true})).await;
    assert_eq!(saved["map"]["points"][0]["source"]["value"], "12345678901234567890");
    let again = call(&engine, "save_map", json!({"map": saved["map"]})).await;
    assert_eq!((&again["issues"], &again["map"]), (&json!([]), &saved["map"]));
    assert!(engine.call("delete_map", json!({"id": "../workspace"}), Origin::App).await.is_err());
}

#[tokio::test]
async fn poll_writes_only_what_the_map_allows() {
    let port = free_port();
    let (dir, engine) = started(port).await;
    let map = json!({"id": "meter", "name": "Meter", "order": "CDAB", "points": [
        {"name": "relay", "area": "coil", "address": 0, "type": "bool"},
        {"name": "limit", "area": "holding", "address": 0, "type": "int16", "scale": 0.1},
        {"name": "target", "area": "holding", "address": 2, "type": "float32", "source": {"kind": "sine", "min": 0, "max": 9, "periodSec": 3}},
        {"name": "high", "area": "holding", "address": 5, "type": "uint8", "byte": "high"},
        {"name": "low", "area": "holding", "address": 5, "type": "uint8", "byte": "low"},
        {"name": "locked", "area": "holding", "address": 6, "type": "uint16", "access": "r"}
    ]});
    call(&engine, "save_map", json!({"map": map})).await;
    let mut poll = Poll::open(dir.path(), "m1", None).unwrap();
    for (name, text, sent) in [
        ("relay", "on", vec![5, 0, 0, 0xff, 0]),
        ("limit", "-12.3", vec![6, 0, 0, 0xff, 0x85]),
        ("target", "1.5", vec![16, 0, 2, 0, 2, 4, 0, 0, 0x3f, 0xc0]),
        ("high", "7", vec![6, 0, 5, 7, 0]),
        ("low", "9", vec![6, 0, 5, 7, 9]),
    ] {
        let index = poll.find(name).unwrap();
        let raw = poll.encode(index, text).unwrap();
        let written = poll.write(index, raw).await.unwrap().value;
        assert_eq!(poll.frames.last().unwrap().0[7..], sent, "{name}");
        assert_eq!(poll.read(index).await.unwrap().value, written, "{name}");
    }
    let high = poll.find("high").unwrap();
    assert_eq!(poll.read(high).await.unwrap().value.to_string(), "7");
    assert!(poll.encode(high, "256").is_err());

    let locked = poll.find("locked").unwrap();
    assert!(!poll.writable(&poll.points()[locked]));
    assert!(matches!(poll.write(locked, vec![1]).await, Err(Failure::Exception(2))));
}

#[tokio::test]
async fn poll_reads_points_over_the_port_without_owning_the_folder() {
    let port = free_port();
    let (dir, engine) = started(port).await;
    let mut poll = Poll::open(dir.path(), "m1", None).unwrap();
    assert_eq!(poll.points().len(), 4);
    assert_eq!(
        (poll.find("current"), poll.find("1"), poll.find("nothing"), poll.find("0x")),
        (Some(1), Some(0), None, None)
    );
    let reading = poll.read(0).await.unwrap();
    assert_eq!((reading.raw, reading.value.to_string()), (vec![2201], "220.1".to_string()));
    assert_eq!(poll.frames[0].0, [0, 1, 0, 0, 0, 6, 1, 3, 0, 0, 0, 1]);
    assert_eq!(poll.frames[0].1, [0, 1, 0, 0, 0, 5, 1, 3, 2, 0x08, 0x99]);
    assert_eq!(poll.read(1).await.unwrap().value.to_string(), "12.4");
    let frames = call(&engine, "get_frames", json!({"device": "m1"})).await;
    assert_eq!(frames["frames"].as_array().unwrap().len(), 2);

    call(&engine, "stop_device", json!({"id": "m1"})).await;
    assert!(matches!(poll.read(0).await, Err(Failure::Io(_) | Failure::Timeout)));
    call(&engine, "start_device", json!({"id": "m1"})).await;
    assert!(poll.read(0).await.is_ok());

    let mut map = call(&engine, "get_map", json!({"id": poll.device.map})).await["map"].clone();
    map["points"][0]["name"] = json!("renamed");
    call(&engine, "save_map", json!({"map": map})).await;
    poll.reload(dir.path()).unwrap();
    assert_eq!((poll.find("renamed"), poll.points().len()), (Some(0), 4));
    assert!(Poll::open(dir.path(), "m2", None).is_err());
}

#[tokio::test]
async fn poll_speaks_rtu_over_tcp() {
    let port = free_port();
    let (dir, engine) = started(port).await;
    let map = call(&engine, "snapshot", json!({})).await["devices"][0]["config"]["map"].clone();
    let device = json!({"id": "rtu", "name": "RTU", "map": map, "port": free_port(), "unitId": 3, "protocol": "modbus-rtu"});
    call(&engine, "save_device", json!({"create": true, "device": device})).await;
    call(&engine, "start_device", json!({"id": "rtu"})).await;
    let mut poll = Poll::open(dir.path(), "rtu", None).unwrap();
    assert_eq!(poll.read(0).await.unwrap().value.to_string(), "220.1");
    assert_eq!(poll.frames[0].0[..6], [3, 3, 0, 0, 0, 1]);
    assert_eq!(poll.frames[0].1[..5], [3, 3, 2, 0x08, 0x99]);
    assert!(Poll::open(dir.path(), "rtu", Some("/dev/none")).is_err());
}

/// 화면은 새 맵의 첫 항목을 첫 주소 예와 uint16 으로 만든다
#[tokio::test]
async fn the_first_example_of_every_protocol_fits_a_new_point() {
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::open(dir.path()).unwrap();
    let list = engine.call("protocols", json!({}), Origin::App).await.unwrap();
    let mut seen = 0;
    for protocol in list["protocols"].as_array().unwrap() {
        let Some(at) = protocol["examples"][0]
            .as_str()
            .filter(|_| protocol["ready"] == true && protocol["family"] != "modbus")
        else {
            continue;
        };
        let map = json!({"id": "m", "name": "m", "family": protocol["family"], "points": [{"name": "point", "at": at, "type": "uint16"}]});
        let checked = engine.call("check_map", json!({"map": map}), Origin::App).await.unwrap();
        assert_eq!(checked["issues"], json!([]), "{}", protocol["id"]);
        seen += 1;
    }
    assert!(seen > 20);
}

#[tokio::test]
async fn a_map_keeps_its_notes_and_the_time_it_was_made() {
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::open(dir.path()).unwrap();
    let mut map = meter();
    map["description"] = json!("PM100, 42쪽\n둘째 줄");
    map["created"] = json!("1999-01-01T00:00:00Z");
    let made = call(&engine, "save_map", json!({"map": map, "create": true})).await["map"]["created"].clone();
    assert!(made.as_str().unwrap() > "2026" && made.as_str().unwrap().ends_with('Z'), "{made}");
    // 편집은 만든 때를 바꾸거나 지우지 못한다
    for created in [json!("1999-01-01T00:00:00Z"), Json::Null] {
        map["created"] = created;
        assert_eq!(call(&engine, "save_map", json!({"map": map})).await["map"]["created"], made);
    }
    call(
        &engine,
        "create_variants",
        json!({"base": "meter", "axes": [[{"op": "shift", "by": 1}]]}),
    )
    .await;
    let maps = call(&engine, "snapshot", json!({})).await["maps"].clone();
    let meter = maps.as_array().unwrap().iter().find(|map| map["id"] == "meter").unwrap();
    assert_eq!((&meter["description"], &meter["created"]), (&map["description"], &made));
    assert!(meter["modified"].as_u64().unwrap() > 1_700_000_000_000);
    let copy = maps.as_array().unwrap().iter().find(|map| map["base"] == "meter").unwrap();
    assert!(copy["created"].is_string() && copy["description"] == "");

    // 0.0.3 전에 만든 맵은 만든 때를 모르는 채로 둔다
    std::fs::write(dir.path().join("maps/old.yaml"), "schema: 1\nid: old\nname: Old\npoints: []\n").unwrap();
    call(&engine, "snapshot", json!({})).await;
    let old = call(&engine, "save_map", json!({"map": {"id": "old", "name": "Old", "points": []}})).await;
    assert!(old["map"].get("created").is_none(), "{old}");
}
