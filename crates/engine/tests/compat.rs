//! 0.0.1 의 파일이 그대로 읽히고, 다시 저장해도 새 필드가 끼어들지 않는지 본다.

mod common;

use common::{call, free_tcp_port, workspace};
use fieldmock_engine::{Engine, Origin, sample};
use serde_json::json;

const OLD_MAP: &str = "schema: 1
id: boiler
name: Boiler
notation: modicon
unmapped: error
order: ABCD
points:
- name: pressure
  area: holding
  address: 0
  type: uint16
  scale: 0.1
  unit: bar
  access: rw
- name: running
  area: coil
  address: 3
  type: bool
  access: r
";

const OLD_WORKSPACE: &str = "schema: 1
devices:
- id: boiler-1
  name: Boiler 1
  map: boiler
  host: 127.0.0.1
  port: 5020
  unitId: 7
";

#[tokio::test]
async fn files_written_by_0_0_1_load_and_save_back_byte_for_byte() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("maps")).unwrap();
    std::fs::write(dir.path().join("maps/boiler.yaml"), OLD_MAP).unwrap();
    std::fs::write(dir.path().join("workspace.yaml"), OLD_WORKSPACE).unwrap();
    let engine = Engine::open(dir.path()).unwrap();

    let snapshot = call(&engine, "snapshot", json!({})).await;
    assert_eq!(snapshot["brokenMaps"], json!([]));
    assert_eq!(snapshot["devicesError"], json!(null));
    let expected = json!({"id": "boiler-1", "name": "Boiler 1", "map": "boiler", "host": "127.0.0.1", "port": 5020, "unitId": 7});
    assert_eq!(snapshot["devices"][0]["config"], expected);

    let details = call(&engine, "get_map", json!({"id": "boiler"})).await;
    assert_eq!(details["issues"], json!([]));
    assert_eq!(details["resolved"]["points"][0]["area"], "holding");
    assert!(details["resolved"].get("family").is_none());
    call(&engine, "save_map", json!({"map": details["map"], "expectedRev": details["rev"]})).await;
    assert_eq!(std::fs::read_to_string(dir.path().join("maps/boiler.yaml")).unwrap(), OLD_MAP);

    call(&engine, "save_device", json!({"device": expected})).await;
    assert_eq!(std::fs::read_to_string(dir.path().join("workspace.yaml")).unwrap(), OLD_WORKSPACE);
}

#[tokio::test]
async fn the_sample_workspace_still_runs_as_modbus_tcp() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("plant");
    sample::create(&root).unwrap();
    let engine = Engine::open(&root).unwrap();
    let snapshot = call(&engine, "snapshot", json!({})).await;
    assert!(
        snapshot["maps"]
            .as_array()
            .unwrap()
            .iter()
            .all(|map| map["issues"] == 0 && map["error"].is_null())
    );
    let device = snapshot["devices"][0]["config"].clone();
    assert!(device.get("protocol").is_none() && device.get("options").is_none());
    let mut moved = device.clone();
    moved["port"] = json!(free_tcp_port());
    call(&engine, "save_device", json!({"device": moved})).await;
    call(&engine, "start_device", json!({"id": device["id"]})).await;
    let points = call(&engine, "read_points", json!({"id": device["id"]})).await;
    assert!(!points["points"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn every_protocol_is_described_and_only_built_ones_start() {
    let listed = call(&Engine::open(tempfile::tempdir().unwrap().path()).unwrap(), "protocols", json!({})).await;
    let listed = listed["protocols"].as_array().unwrap().clone();
    let ids: Vec<&str> = listed.iter().map(|meta| meta["id"].as_str().unwrap()).collect();
    for id in [
        "modbus-tcp",
        "modbus-rtu",
        "modbus-ascii",
        "s7",
        "opcua",
        "mqtt",
        "iec104",
        "bacnet",
        "dlt645",
        "custom-udp",
    ] {
        assert!(ids.contains(&id), "{id} is missing");
    }
    let mut unique = ids.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), ids.len());
    let modbus = &listed[0];
    assert_eq!(
        (modbus["id"].as_str(), modbus["ready"].as_bool(), modbus["defaultPort"].as_u64()),
        (Some("modbus-tcp"), Some(true), Some(5020))
    );
    for meta in &listed {
        assert!(!meta["note"].as_str().unwrap().is_empty(), "{} has no note", meta["id"]);
        if meta["support"] == "notFeasible" {
            assert_eq!(meta["ready"], false);
        }
    }

    let map = json!({"id": "plc", "name": "PLC", "family": "s7", "points": [{"name": "speed", "at": "DB1.DBW0", "type": "int16"}]});
    let (_dir, engine) = workspace(map).await;
    let saved = call(
        &engine,
        "save_device",
        json!({"create": true, "device": {"id": "plc-1", "name": "PLC 1", "map": "plc", "protocol": "s7"}}),
    )
    .await;
    let s7 = listed.iter().find(|meta| meta["id"] == "s7").unwrap();
    assert_eq!(saved["device"]["port"], s7["defaultPort"]);
    if s7["ready"] == false {
        let error = engine.call("start_device", json!({"id": "plc-1"}), Origin::App).await.unwrap_err();
        assert!(error.contains("not implemented"), "{error}");
        assert_eq!(call(&engine, "snapshot", json!({})).await["devices"][0]["running"], false);
    }
}

#[tokio::test]
async fn a_map_and_a_device_must_agree_on_the_address_family() {
    let map = json!({"id": "plc", "name": "PLC", "family": "s7", "points": [
        {"name": "speed", "at": "DB1.DBW0", "type": "int16"},
        {"name": "empty", "type": "int16"}
    ]});
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::open(dir.path()).unwrap();
    let checked = call(&engine, "check_map", json!({"map": map})).await;
    assert_eq!(checked["issues"][0]["code"], "at");
    let unknown = json!({"id": "x", "name": "X", "family": "nothing", "points": []});
    assert_eq!(
        call(&engine, "check_map", json!({"map": unknown})).await["issues"][0]["code"],
        "family"
    );

    let map = json!({"id": "plc", "name": "PLC", "family": "s7", "points": [{"name": "speed", "at": "DB1.DBW0", "type": "int16"}]});
    call(&engine, "save_map", json!({"map": map, "create": true})).await;
    let wrong = json!({"create": true, "device": {"id": "d", "name": "D", "map": "plc"}});
    let error = engine.call("save_device", wrong, Origin::App).await.unwrap_err();
    assert!(error.contains("needs a modbus map"), "{error}");
    let unknown = json!({"create": true, "device": {"id": "d", "name": "D", "map": "plc", "protocol": "nope"}});
    assert_eq!(
        engine.call("save_device", unknown, Origin::App).await.unwrap_err(),
        "unknown protocol nope"
    );
}

#[tokio::test]
async fn tools_cannot_reach_a_serial_port_or_another_computer() {
    let map = json!({"id": "meter", "name": "Meter", "points": [{"name": "v", "area": "holding", "address": 0, "type": "uint16"}]});
    let (_dir, engine) = workspace(map).await;
    let serial = json!({"create": true, "device": {"id": "d", "name": "D", "map": "meter", "protocol": "modbus-rtu", "options": {"serial": "/dev/ttyUSB0"}}});
    let error = engine.call("save_device", serial.clone(), Origin::Tool).await.unwrap_err();
    assert!(error.contains("only the FieldMock app"), "{error}");
    let saved = call(&engine, "save_device", serial).await;
    assert_eq!(saved["device"]["options"]["serial"], "/dev/ttyUSB0");
    assert_eq!(saved["device"]["protocol"], "modbus-rtu");
}

#[tokio::test]
async fn device_options_are_checked_against_the_protocol() {
    let map = json!({"id": "m", "name": "m", "points": [{"name": "a", "area": "holding", "address": 0, "type": "uint16"}]});
    let (_dir, engine) = common::workspace(map).await;
    let save = async |options: serde_json::Value| {
        let device = json!({"id": "d", "name": "d", "map": "m", "protocol": "modbus-rtu", "options": options});
        let request = json!({"create": true, "device": device});
        engine.call("save_device", request, fieldmock_engine::Origin::App).await
    };
    assert!(save(json!({"bauds": 1})).await.unwrap_err().contains("no option named bauds"));
    assert!(save(json!({"parity": "maybe"})).await.unwrap_err().contains("choose one of"));
    assert!(save(json!({"baud": "19200", "parity": "even"})).await.is_ok());
}
