//! Sparkplug B 페이로드(규격 6.4)와 값 변환. 우리가 쓰지 않는 필드는 읽을 때 건너뛴다.

use fieldmock_core::{DataType, Point, Value};
use prost::Message;

pub const INT64: u32 = 4;
pub const DOUBLE: u32 = 10;
pub const BOOLEAN: u32 = 11;

#[derive(Clone, PartialEq, Message)]
pub struct Payload {
    #[prost(uint64, optional, tag = "1")]
    pub timestamp: Option<u64>,
    #[prost(message, repeated, tag = "2")]
    pub metrics: Vec<Metric>,
    #[prost(uint64, optional, tag = "3")]
    pub seq: Option<u64>,
}

#[derive(Clone, PartialEq, Message)]
pub struct Metric {
    #[prost(string, optional, tag = "1")]
    pub name: Option<String>,
    #[prost(uint64, optional, tag = "3")]
    pub timestamp: Option<u64>,
    #[prost(uint32, optional, tag = "4")]
    pub datatype: Option<u32>,
    #[prost(oneof = "Raw", tags = "10, 11, 12, 13, 14, 15")]
    pub value: Option<Raw>,
}

#[derive(Clone, PartialEq, prost::Oneof)]
pub enum Raw {
    #[prost(uint32, tag = "10")]
    Int(u32),
    #[prost(uint64, tag = "11")]
    Long(u64),
    #[prost(float, tag = "12")]
    Float(f32),
    #[prost(double, tag = "13")]
    Double(f64),
    #[prost(bool, tag = "14")]
    Boolean(bool),
    #[prost(string, tag = "15")]
    Text(String),
}

/// 배율이 있는 항목은 실제 값을 Double 로 보낸다.
pub fn datatype(point: &Point) -> u32 {
    if point.is_scaled() {
        return DOUBLE;
    }
    match point.data_type {
        DataType::Int8 => 1,
        DataType::Int16 => 2,
        DataType::Int32 => 3,
        DataType::Int64 => INT64,
        DataType::Uint8 => 5,
        DataType::Uint16 => 6,
        DataType::Uint32 => 7,
        DataType::Uint64 => 8,
        DataType::Float32 => 9,
        DataType::Float64 => DOUBLE,
        DataType::Bool => BOOLEAN,
        DataType::String => 12,
    }
}

/// 음수는 그 타입의 폭으로 자른 2의 보수를 부호 없는 필드에 넣는다.
pub fn encode(datatype: u32, value: &Value) -> Option<Raw> {
    let whole = || value.as_i128();
    Some(match datatype {
        1 => Raw::Int((whole()? as u8).into()),
        2 => Raw::Int((whole()? as u16).into()),
        3 | 5..=7 => Raw::Int(whole()? as u32),
        INT64 | 8 => Raw::Long(whole()? as u64),
        9 => Raw::Float(value.as_f64()? as f32),
        DOUBLE => Raw::Double(value.as_f64()?),
        BOOLEAN => Raw::Boolean(value.as_bool()?),
        _ => Raw::Text(value.to_string()),
    })
}

/// 명령에 타입이 없으면 항목의 타입으로 읽는다. 음수를 32비트로 늘려 보내는 구현도 받아들인다.
pub fn decode(metric: &Metric, point: &Point) -> Option<Value> {
    let datatype = metric.datatype.filter(|kind| *kind != 0).unwrap_or(datatype(point));
    let bits = match datatype {
        1 => 8,
        2 => 16,
        3 => 32,
        INT64 => 64,
        _ => 0,
    };
    let signed = |raw: u64, wide: i64| {
        if bits == 0 {
            return Some(Value::from_i128(raw.into()));
        }
        let shift = 64 - bits;
        let narrow = ((raw << shift) as i64) >> shift;
        (narrow == wide || raw >> (bits - 1) == 1).then_some(Value::Int(narrow))
    };
    match metric.value.as_ref()? {
        Raw::Int(raw) => signed((*raw).into(), (*raw as i32).into()),
        Raw::Long(raw) => signed(*raw, *raw as i64),
        // 0.1f32 가 0.10000000149011612 로 보이지 않게 가장 짧은 십진 표기를 거친다
        Raw::Float(raw) => raw.to_string().parse().ok().map(Value::Float),
        Raw::Double(raw) => Some(Value::Float(*raw)),
        Raw::Boolean(raw) => Some(Value::Bool(*raw)),
        Raw::Text(raw) => Some(Value::Text(raw.clone())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(kind: DataType) -> Point {
        Point::tag("p", "p", kind)
    }

    #[test]
    fn payloads_match_hand_made_protobuf() {
        let payload = Payload {
            timestamp: Some(300),
            metrics: vec![Metric {
                name: Some("a".into()),
                timestamp: None,
                datatype: Some(9),
                value: Some(Raw::Float(1.5)),
            }],
            seq: Some(0),
        };
        // 1: varint 300 · 2: 길이 10 { 1: "a", 4: varint 9, 12: fixed32 1.5 } · 3: varint 0
        let bytes = b"\x08\xac\x02\x12\x0a\x0a\x01a\x20\x09\x65\x00\x00\xc0\x3f\x18\x00";
        assert_eq!(payload.encode_to_vec(), bytes);
        assert_eq!(Payload::decode(&bytes[..]).unwrap(), payload);
        // 모르는 필드(별칭 2, uuid 4)는 건너뛴다
        let more = b"\x12\x05\x0a\x01a\x10\x07\x22\x01u";
        assert_eq!(Payload::decode(&more[..]).unwrap().metrics[0].name.as_deref(), Some("a"));
        for cut in [1, 4, 8, 12, 14] {
            assert!(Payload::decode(&bytes[..cut]).is_err(), "{cut}");
        }
    }

    #[test]
    fn integers_keep_their_sign_and_width() {
        for (kind, value, raw) in [
            (DataType::Int8, -5, Raw::Int(251)),
            (DataType::Int16, -5, Raw::Int(65531)),
            (DataType::Int32, -5, Raw::Int(0xffff_fffb)),
            (DataType::Int64, -5, Raw::Long(0xffff_ffff_ffff_fffb)),
            (DataType::Uint32, 4_000_000_000, Raw::Int(4_000_000_000)),
        ] {
            let point = point(kind);
            let encoded = encode(datatype(&point), &Value::Int(value));
            assert_eq!(encoded, Some(raw));
            let metric = Metric {
                value: encoded,
                ..Metric::default()
            };
            assert_eq!(decode(&metric, &point), Some(Value::Int(value)));
        }
        let int = |datatype, raw| Metric {
            datatype,
            value: Some(raw),
            ..Metric::default()
        };
        let small = point(DataType::Int8);
        assert_eq!(decode(&int(None, Raw::Int(0xffff_fffb)), &small), Some(Value::Int(-5)));
        assert_eq!(decode(&int(None, Raw::Int(300)), &small), None);
        assert_eq!(decode(&int(Some(INT64), Raw::Long(300)), &small), Some(Value::Int(300)));
        assert_eq!(decode(&int(Some(8), Raw::Long(u64::MAX)), &small), Some(Value::Uint(u64::MAX)));
        assert_eq!(decode(&Metric::default(), &small), None);
    }
}
