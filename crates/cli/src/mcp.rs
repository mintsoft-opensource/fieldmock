use std::sync::Arc;

use fieldmock_engine::Session;
use serde_json::{Value as Json, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::Mutex;
use tokio::task::JoinSet;

const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "FieldMock simulates PLCs, meters and other field devices from memory maps, over Modbus and many other protocols. \
Call list_protocols first when the device is not Modbus: it gives the family to put in the map, how addresses are written, the device options and what is not supported. \
Modbus points use area and address, always 0-based: register 40001 in a datasheet is area holding, address 0. Points of every other family use at instead, for example DB1.DBW0 for s7. \
Before creating a Modbus map from a datasheet, work out whether its addresses are 0-based, 1-based or 4xxxx, and ask the user if it is unclear, because a wrong guess shifts every value. \
Typical flow: create_map, validate_map, create_device, create_variants, then verify to see which variants a collector using a given map would misread and why. \
Maps and devices can only be deleted by the user in the app.";

pub async fn serve(session: Session) -> Result<(), String> {
    let session = Arc::new(session);
    let output = Arc::new(Mutex::new(tokio::io::stdout()));
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut work = JoinSet::new();
    while let Some(line) = lines.next_line().await.map_err(|error| error.to_string())? {
        while work.try_join_next().is_some() {}
        if line.trim().is_empty() {
            continue;
        }
        let (session, output) = (session.clone(), output.clone());
        work.spawn(async move {
            let reply = match serde_json::from_str::<Json>(&line) {
                Ok(message) => answer(&session, message).await,
                Err(_) => Some(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "parse error"}})),
            };
            if let Some(reply) = reply {
                let mut output = output.lock().await;
                let _ = output.write_all(format!("{reply}\n").as_bytes()).await;
                let _ = output.flush().await;
            }
        });
    }
    while work.join_next().await.is_some() {}
    session.close().await;
    Ok(())
}

async fn answer(session: &Session, message: Json) -> Option<Json> {
    let id = message.get("id")?.clone();
    let method = message["method"].as_str()?;
    let params = &message["params"];
    let result = match method {
        "initialize" => {
            let wanted = params["protocolVersion"].as_str().unwrap_or_default();
            Ok(json!({
                "protocolVersion": if VERSIONS.contains(&wanted) { wanted } else { VERSIONS[0] },
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "fieldmock", "version": env!("CARGO_PKG_VERSION")},
                "instructions": INSTRUCTIONS,
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tools()})),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default();
            if tools().iter().any(|tool| tool["name"] == name) {
                let arguments = params
                    .get("arguments")
                    .filter(|value| value.is_object())
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let (text, failed) = match call(session, name, arguments).await {
                    Ok(result) => (result.to_string(), false),
                    Err(error) => (error, true),
                };
                Ok(json!({"content": [{"type": "text", "text": text}], "isError": failed}))
            } else {
                Err((-32602, format!("unknown tool {name}")))
            }
        }
        _ => Err((-32601, format!("unknown method {method}"))),
    };
    Some(match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err((code, message)) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}),
    })
}

/// 목록에 있는 도구만 부른다. 삭제처럼 앱에서만 되는 일은 여기에 없다.
pub async fn run(session: &Session, name: &str, arguments: Json) -> Result<Json, String> {
    if !arguments.is_object() {
        return Err("the arguments must be a JSON object".into());
    }
    if !tools().iter().any(|tool| tool["name"] == name) {
        return Err(format!("unknown tool {name}"));
    }
    call(session, name, arguments).await
}

async fn call(session: &Session, name: &str, mut arguments: Json) -> Result<Json, String> {
    match name {
        "list_maps" => {
            let mut snapshot = session.call("snapshot", json!({})).await?;
            Ok(json!({"maps": snapshot["maps"].take(), "unreadable": snapshot["brokenMaps"].take()}))
        }
        "list_protocols" => {
            let all = session.call("protocols", json!({})).await?["protocols"].take();
            let wanted = arguments["id"].as_str();
            // 전체 목록은 고르는 데 필요한 것만 준다
            let brief = |mut item: Json| {
                if wanted.is_none()
                    && let Some(fields) = item.as_object_mut()
                {
                    fields.retain(|key, _| {
                        ["id", "name", "family", "support", "ready", "note", "examples", "defaultPort"].contains(&key.as_str())
                    });
                }
                item
            };
            let items: Vec<Json> = all
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|item| wanted.is_none_or(|id| item["id"] == id || item["family"] == id))
                .map(brief)
                .collect();
            if items.is_empty() {
                return Err(format!("unknown protocol {}", wanted.unwrap_or_default()));
            }
            Ok(json!({"protocols": items}))
        }
        "list_devices" => {
            let mut snapshot = session.call("snapshot", json!({})).await?;
            Ok(json!({"devices": snapshot["devices"].take(), "error": snapshot["devicesError"].take()}))
        }
        "create_map" => {
            arguments["create"] = json!(true);
            session.call("save_map", arguments).await
        }
        "update_map" => session.call("save_map", arguments).await,
        "validate_map" => {
            if arguments.get("map").is_some() {
                session.call("check_map", arguments).await
            } else {
                session.call("get_map", arguments).await
            }
        }
        "create_device" => {
            let start = arguments
                .as_object_mut()
                .and_then(|fields| fields.remove("start"))
                .is_none_or(|start| start == true);
            let mut saved = session.call("save_device", json!({"create": true, "device": arguments})).await?;
            if start {
                let id = saved["device"]["id"].clone();
                match session.call("start_device", json!({"id": id})).await {
                    Ok(_) => saved["running"] = json!(true),
                    Err(error) => saved["startError"] = json!(error),
                }
            }
            Ok(saved)
        }
        other => session.call(other, arguments).await,
    }
}

pub fn tools() -> Vec<Json> {
    let id = |what: &str| json!({"type": "object", "properties": {"id": {"type": "string", "description": what}}, "required": ["id"]});
    let none = json!({"type": "object", "properties": {}});
    let names = json!({"type": "array", "items": {"type": "string"}, "description": "Point names. Leave out for all points that fit"});
    let areas = json!({"enum": ["coil", "discrete", "input", "holding"]});
    let types =
        json!({"enum": ["bool", "int8", "uint8", "int16", "uint16", "int32", "uint32", "int64", "uint64", "float32", "float64", "string"]});
    let points = json!({"type": "array", "items": {"type": "object", "properties": {
                "name": {"type": "string"},
                "area": areas,
                "address": {"type": "integer", "minimum": 0, "maximum": 65535, "description": "Modbus only. 0-based. 40001 is 0"},
                "at": {"type": "string", "description": "Address for every family other than Modbus, written as list_protocols shows"},
                "type": types,
                "order": {"enum": ["AB", "BA", "ABCD", "CDAB", "BADC", "DCBA"], "description": "Only when it differs from the map default"},
                "byte": {"enum": ["high", "low"], "description": "For 8-bit types"},
                "length": {"type": "integer", "description": "Bytes, for strings"},
                "scale": {"type": "number", "description": "value = raw * scale + offset"},
                "offset": {"type": "number"},
                "unit": {"type": "string"},
                "description": {"type": "string"},
                "access": {"enum": ["r", "rw"]},
                "bits": {"type": "array", "items": {"type": "object", "properties": {
                    "name": {"type": "string"}, "bit": {"type": "integer"}, "width": {"type": "integer"},
                    "labels": {"type": "object", "additionalProperties": {"type": "string"}}
                }, "required": ["name", "bit"]}},
                "source": {"type": "object", "description": "Generated value in scaled units. fixed: value. sine, saw, square: min, max, periodSec. random: min, max. walk, counter: min, max, step",
                    "properties": {"kind": {"enum": ["fixed", "sine", "saw", "square", "random", "walk", "counter"]}}, "required": ["kind"]}
            }, "required": ["name", "type"]}});
    let map = json!({
        "type": "object",
        "description": "A map with points, or a variant with base (a map id) and ops instead of points",
        "properties": {
            "id": {"type": "string", "description": "Lowercase letters, digits, - and _. Also the file name"},
            "name": {"type": "string"},
            "description": {"type": "string", "description": "Notes for people: what the device is and where the addresses come from"},
            "created": {"type": "string", "description": "Set by FieldMock. Cannot be changed"},
            "family": {"type": "string", "description": "Address family from list_protocols. Leave out for Modbus"},
            "notation": {"enum": ["zero", "one", "modicon", "hex"], "description": "How addresses are shown to people. Stored addresses stay 0-based"},
            "unmapped": {"enum": ["error", "zero"], "description": "Reply for addresses not in the map"},
            "order": {"enum": ["ABCD", "CDAB", "BADC", "DCBA"], "description": "Default order for 32/64-bit points"},
            "order16": {"enum": ["AB", "BA"], "description": "Default order for 16-bit and string points"},
            "points": points,
            "base": {"type": "string"},
            "ops": {"type": "array", "items": {"type": "object"}}
        },
        "required": ["id", "name"]
    });
    let op = json!({"type": "object", "properties": {
        "op": {"enum": ["shift", "order", "scale", "retype", "move", "remove"]},
        "by": {"type": "integer", "description": "shift: addresses to move by"},
        "area": areas,
        "times": {"type": "number", "description": "scale: multiplies the current scale"},
        "from": {"type": "string", "description": "retype: current type. move: current area"},
        "to": {"type": "string", "description": "order: new order. retype: new type. move: new area"},
        "points": names
    }, "required": ["op"]});
    let tool = |name: &str, description: &str, schema: Json, read_only: bool| json!({"name": name, "description": description, "inputSchema": schema, "annotations": {"readOnlyHint": read_only, "destructiveHint": false}});
    vec![
        tool(
            "list_maps",
            "List memory maps and variants, with how many problems each has",
            none.clone(),
            true,
        ),
        tool(
            "get_map",
            "Get one map: the stored form, the resolved points and its problems",
            id("Map id"),
            true,
        ),
        tool(
            "create_map",
            "Create a memory map file",
            json!({"type": "object", "properties": {"map": map}, "required": ["map"]}),
            false,
        ),
        tool(
            "update_map",
            "Replace a map. Running devices pick it up at once. Call get_map first and pass its rev as expectedRev",
            json!({"type": "object", "properties": {"map": map, "expectedRev": {"type": "string"}}, "required": ["map", "expectedRev"]}),
            false,
        ),
        tool(
            "validate_map",
            "Check a stored map by id, or an unsaved map, for overlaps and other mistakes",
            json!({"type": "object", "properties": {"id": {"type": "string"}, "map": map}}),
            true,
        ),
        tool(
            "create_variants",
            "Create every combination of changes to a base map, up to 100. Each axis is a list of alternatives; leaving an axis unchanged is always included. Use preview to only list them",
            json!({"type": "object", "properties": {
                "base": {"type": "string"},
                "axes": {"type": "array", "items": {"type": "array", "items": op}},
                "preview": {"type": "boolean"},
                "devices": {"type": "object", "description": "Also add one device per variant, with increasing unit ids",
                    "properties": {"port": {"type": "integer"}, "protocol": {"type": "string", "description": "Only when the map family has several, such as modbus-rtu"}, "firstUnit": {"type": "integer"}, "start": {"type": "boolean"}}, "required": ["port"]}
            }, "required": ["base", "axes"]}),
            false,
        ),
        tool(
            "list_protocols",
            "List the protocols FieldMock can simulate. With an id, also the address syntax, ports and device options",
            json!({"type": "object", "properties": {"id": {"type": "string", "description": "Protocol or family id"}}}),
            true,
        ),
        tool(
            "list_devices",
            "List devices with address, unit id and whether they run",
            none.clone(),
            true,
        ),
        tool(
            "create_device",
            "Add a simulated device and start it. It listens on 127.0.0.1. Only the user can open it to the network, attach it to a serial port or point it at another computer, in the app",
            json!({"type": "object", "properties": {
                "id": {"type": "string"}, "name": {"type": "string"}, "map": {"type": "string", "description": "Map id"},
                "protocol": {"type": "string", "default": "modbus-tcp", "description": "Id from list_protocols. Its family must match the map"},
                "options": {"type": "object", "description": "Protocol settings, as the fields of list_protocols with that id describe"},
                "port": {"type": "integer", "description": "Leave out for the protocol's default"}, "unitId": {"type": "integer", "default": 1}, "start": {"type": "boolean", "default": true}
            }, "required": ["id", "name", "map"]}),
            false,
        ),
        tool("start_device", "Start a device", id("Device id"), false),
        tool("stop_device", "Stop a device", id("Device id"), false),
        tool(
            "read_points",
            "Current values and raw registers of a running device",
            id("Device id"),
            true,
        ),
        tool(
            "write_point",
            "Set a point of a running device to a scaled value and hold it there",
            json!({"type": "object", "properties": {"device": {"type": "string"}, "point": {"type": "string"}, "value": {"type": ["number", "string", "boolean"]}}, "required": ["device", "point", "value"]}),
            false,
        ),
        tool(
            "verify",
            "Read devices the way a collector configured with the reader map would, and explain every wrong value. Modbus TCP devices are really read; for other protocols the two maps are compared without communicating",
            json!({"type": "object", "properties": {"reader": {"type": "string", "description": "Map id"}, "devices": {"type": "array", "items": {"type": "string"}, "description": "Leave out for running devices whose map shares the reader's base map"}}, "required": ["reader"]}),
            true,
        ),
        tool(
            "compare_readings",
            "Compare values a real collector read with the device. Call freeze_values before collecting. Causes are guesses",
            json!({"type": "object", "properties": {
                "readings": {"type": "array", "items": {"type": "object", "properties": {"device": {"type": "string"}, "point": {"type": "string"}, "value": {"type": ["number", "string", "boolean"]}}, "required": ["device", "point", "value"]}},
                "tolerance": {"type": "number"}
            }, "required": ["readings"]}),
            true,
        ),
        tool(
            "freeze_values",
            "Stop values from changing, for one device or all",
            json!({"type": "object", "properties": {"device": {"type": "string"}}}),
            false,
        ),
        tool(
            "unfreeze_values",
            "Let values change again",
            json!({"type": "object", "properties": {"device": {"type": "string"}}}),
            false,
        ),
        tool(
            "set_fault",
            "Make a running device misbehave to test how its client copes: answer late, never answer, answer with an error, or drop the connection. Leave out fault to end it. It is not saved and ends when the device stops. Returns the kinds this device can do",
            json!({"type": "object", "properties": {
                "device": {"type": "string"},
                "fault": {"type": ["object", "null"], "properties": {
                    "kind": {"type": "string", "enum": ["delay", "silent", "refuse", "close"]},
                    "seconds": {"type": "number", "minimum": 0.1, "maximum": 60, "description": "For delay. Default 3"},
                    "code": {"type": "integer", "minimum": 1, "maximum": 11, "description": "Modbus exception code for refuse. Default 4"},
                    "percent": {"type": "integer", "minimum": 1, "maximum": 100, "description": "Share of requests it hits. Default 100"},
                    "scope": {"type": "string", "enum": ["both", "read", "write"]}
                }, "required": ["kind"]}
            }, "required": ["device"]}),
            false,
        ),
        tool(
            "get_frames",
            "Recent requests and replies in hex, including requests that got no reply and why",
            json!({"type": "object", "properties": {"device": {"type": "string"}, "after": {"type": "integer"}, "limit": {"type": "integer"}}}),
            true,
        ),
    ]
}
