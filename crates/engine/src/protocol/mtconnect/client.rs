//! MTConnect 클라이언트. `/current` 의 XML 에서 항목 하나의 지금 값을 찾는다. HTTP 는 `http::client` 가 맡는다.

use fieldmock_core::{DataType, Point, Value};
use quick_xml::Reader;
use quick_xml::escape::unescape;
use quick_xml::events::{BytesStart, Event};

use super::agent::{Address, Category, address};
use crate::client::{Failure, mismatch};

pub const CURRENT: &str = "/current";

fn is_about(tag: &BytesStart, id: &str) -> bool {
    let found = tag.attributes().flatten().find(|attribute| attribute.key.as_ref() == "dataItemId");
    found.is_some_and(|attribute| attribute.value == id)
}

/// 상태는 여럿이 함께 올 수 있어 가장 나쁜 것을 쓴다
fn severity(name: &str) -> Option<u8> {
    match name {
        "Normal" => Some(0),
        "Warning" => Some(1),
        "Fault" => Some(2),
        _ => None,
    }
}

pub fn value(body: &[u8], point: &Point) -> Result<Value, Failure> {
    let Address { category, id, .. } = address(&point.at).map_err(Failure::Io)?;
    let xml = std::str::from_utf8(body).map_err(|_| mismatch())?;
    let mut reader = Reader::from_str(xml);
    let (mut seen, mut worst) = (false, None);
    loop {
        let start = match reader.read_event().map_err(|_| mismatch())? {
            Event::Eof => break,
            Event::Start(tag) if is_about(&tag, id) => {
                if category != Category::Condition {
                    return plain(&reader.read_text(tag.name()).map_err(|_| mismatch())?.into_inner());
                }
                tag
            }
            Event::Empty(tag) if is_about(&tag, id) => {
                if category != Category::Condition {
                    return plain("");
                }
                tag
            }
            _ => continue,
        };
        seen = true;
        worst = worst.max(severity(start.local_name().as_ref()));
    }
    match worst {
        Some(level) => Ok(match point.data_type {
            DataType::Bool => Value::Bool(level == 2),
            DataType::String => Value::Text(["NORMAL", "WARNING", "FAULT"][usize::from(level)].into()),
            _ => Value::Uint(level.into()),
        }),
        None if seen => Err(unavailable()),
        None => Err(Failure::Unmapped),
    }
}

fn unavailable() -> Failure {
    Failure::Status("UNAVAILABLE".into())
}

fn plain(text: &str) -> Result<Value, Failure> {
    let text = unescape(text).map_err(|_| mismatch())?;
    if text.trim() == "UNAVAILABLE" {
        return Err(unavailable());
    }
    Ok(Value::Text(text.into_owned()))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn point(at: &str, kind: &str) -> Point {
        serde_json::from_value(json!({"name": "p", "at": at, "type": kind, "length": 10})).unwrap()
    }

    #[test]
    fn values_are_found_in_a_document_of_another_agent() {
        // 이름공간 접두어, 여러 장치, 겹친 상태, 시각만 다른 속성 순서
        let body = br#"<?xml version="1.0" encoding="UTF-8"?>
<m:MTConnectStreams xmlns:m="urn:mtconnect.org:MTConnectStreams:1.5"><m:Streams><m:DeviceStream name="a" uuid="1">
<m:ComponentStream component="Linear" componentId="x"><m:Samples>
<m:Position timestamp="2026-01-01T00:00:00Z" sequence="3" dataItemId="x1" subType="ACTUAL">-12.5</m:Position>
<m:Position timestamp="2026-01-01T00:00:00Z" sequence="4" dataItemId="x2">UNAVAILABLE</m:Position></m:Samples>
<m:Events><m:Program dataItemId="prog" sequence="5" timestamp="2026-01-01T00:00:00Z">O&lt;1&gt;&amp;</m:Program></m:Events>
<m:Condition><m:Warning dataItemId="sys" type="SYSTEM" sequence="6" timestamp="2026-01-01T00:00:00Z">low</m:Warning>
<m:Fault dataItemId="sys" type="SYSTEM" sequence="7" timestamp="2026-01-01T00:00:00Z">oil</m:Fault>
<m:Normal dataItemId="ok" type="SYSTEM" sequence="8" timestamp="2026-01-01T00:00:00Z"/>
<m:Unavailable dataItemId="off" type="SYSTEM" sequence="9" timestamp="2026-01-01T00:00:00Z"/></m:Condition>
</m:ComponentStream></m:DeviceStream></m:Streams></m:MTConnectStreams>"#;
        let read = |at: &str, kind: &str| value(body, &point(at, kind));
        assert_eq!(read("sample/POSITION/x1", "float32"), Ok(Value::Text("-12.5".into())));
        assert_eq!(read("event/PROGRAM/prog", "string"), Ok(Value::Text("O<1>&".into())));
        assert_eq!(read("condition/SYSTEM/sys", "uint16"), Ok(Value::Uint(2)));
        assert_eq!(read("condition/SYSTEM/sys", "bool"), Ok(Value::Bool(true)));
        assert_eq!(read("condition/SYSTEM/ok", "string"), Ok(Value::Text("NORMAL".into())));
        for at in ["sample/POSITION/x2", "condition/SYSTEM/off"] {
            assert_eq!(read(at, "float32"), Err(unavailable()));
        }
        assert_eq!(read("sample/POSITION/x3", "float32"), Err(Failure::Unmapped));
        assert!(matches!(value(b"<a", &point("sample/POSITION/x1", "float32")), Err(Failure::Io(_))));
    }
}
