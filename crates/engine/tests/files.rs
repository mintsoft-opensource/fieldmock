//! 맵을 엑셀과 CSV 로 내보내고 다시 가져온다

mod common;

use common::{call, workspace};
use fieldmock_engine::{Engine, Origin};
use serde_json::{Value as Json, json};

async fn round_trip(engine: &Engine, map: &Json, format: &str, korean: bool) -> Json {
    let file = call(engine, "export_map", json!({"map": map, "format": format, "korean": korean})).await;
    let modbus = map.get("family").is_none_or(|family| family == "modbus");
    // 엑셀은 설정 시트를 읽으므로 주소 표기를 묻지 않는다
    let notation = if modbus && format == "csv" {
        map["notation"].clone()
    } else {
        Json::Null
    };
    call(
        engine,
        "import_file",
        json!({"data": file["data"], "options": {"family": map["family"], "notation": notation}}),
    )
    .await
}

/// 고정값 1 과 1.0 은 같은 값이다
fn plain(point: &Json) -> Json {
    let mut point = point.clone();
    if let Some(number) = point.pointer("/source/value").and_then(Json::as_f64) {
        point["source"]["value"] = json!(number);
    }
    point
}

#[tokio::test]
async fn every_sample_map_comes_back_the_same() {
    let dir = tempfile::tempdir().unwrap();
    fieldmock_engine::sample::create(dir.path()).unwrap();
    let engine = Engine::open(dir.path()).unwrap();
    let snapshot = call(&engine, "snapshot", json!({})).await;
    let maps = snapshot["maps"].as_array().unwrap();
    assert!(!maps.is_empty());
    for summary in maps {
        let map = call(&engine, "get_map", json!({"id": summary["id"]})).await["resolved"].clone();
        for (format, korean) in [("xlsx", true), ("xlsx", false), ("csv", true), ("csv", false)] {
            let back = round_trip(&engine, &map, format, korean).await;
            assert_eq!(back["skipped"], json!([]), "{} {format}", map["id"]);
            let (read, wrote) = (back["points"].as_array().unwrap(), map["points"].as_array().unwrap());
            assert_eq!(read.len(), wrote.len());
            for (read, wrote) in read.iter().zip(wrote) {
                assert_eq!(plain(read), plain(wrote), "{} {format}", map["id"]);
            }
            if format == "xlsx" {
                let settings = &back["settings"];
                for key in ["name", "description", "notation", "unmapped", "order"] {
                    assert_eq!(settings[key], map[key], "{} {key}", map["id"]);
                }
                assert_eq!(back["sheets"].as_array().unwrap().len(), 1);
            }
        }
    }
}

#[tokio::test]
async fn formulas_and_tag_addresses_are_kept_as_text() {
    let map = json!({"id": "m", "name": "=1+1", "family": "s7", "notation": "modicon", "unmapped": "error", "order": "ABCD", "points": [
        {"name": "=HYPERLINK(\"x\")", "at": "DB1.DBW0", "type": "int16", "access": "rw", "description": "+1\n-2"},
        {"name": "b", "at": "DB1.DBX2.0", "type": "bool", "access": "r"}]});
    let (_dir, engine) = workspace(json!({"id": "x", "name": "X", "points": []})).await;
    for format in ["xlsx", "csv"] {
        let back = round_trip(&engine, &map, format, true).await;
        assert_eq!(back["points"], map["points"], "{format}");
    }
}

#[tokio::test]
async fn a_broken_file_is_refused_with_a_reason() {
    let (_dir, engine) = workspace(json!({"id": "x", "name": "X", "points": []})).await;
    for (data, want) in [
        ("UEsDBAAAAAA=", "cannot be read"),
        ("", "the file is empty"),
        ("???", "data must be Base64"),
    ] {
        let error = engine
            .call("import_file", json!({"data": data, "options": {}}), Origin::App)
            .await
            .unwrap_err();
        assert!(error.contains(want), "{error}");
    }
}
