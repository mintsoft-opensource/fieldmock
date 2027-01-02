//! MQTT·HTTP·CoAP 가 함께 쓰는 값 표기. `json` 은 `{"name", "value", "unit"}`, `plain` 은 값의 글자 그대로다.

use fieldmock_core::{Point, Value};
use serde_json::{Value as Json, json};

use crate::bank::{Bank, Fault};

/// 2^53 을 넘는 정수도 숫자로 쓴다. 화면용 직렬화(`Value: Serialize`)와 다르다.
pub fn number(value: &Value) -> Json {
    match value {
        Value::Bool(value) => json!(value),
        Value::Int(value) => json!(value),
        Value::Uint(value) => json!(value),
        Value::Float(value) => json!(value),
        Value::Text(value) => json!(value),
    }
}

pub fn object(bank: &Bank, point: &Point) -> Json {
    let mut out = json!({"name": point.name, "value": number(&bank.value(point))});
    if !point.unit.is_empty() {
        out["unit"] = json!(point.unit);
    }
    out
}

pub fn encode(bank: &Bank, point: &Point, plain: bool) -> Vec<u8> {
    if plain {
        bank.value(point).to_string().into_bytes()
    } else {
        object(bank, point).to_string().into_bytes()
    }
}

/// JSON 은 값 하나이거나 `value` 가 든 객체다.
pub fn parse_json(payload: &[u8]) -> Result<Value, Fault> {
    let mut json: Json = serde_json::from_slice(payload).map_err(|_| Fault::Invalid)?;
    if let Some(value) = json.get_mut("value") {
        json = value.take();
    }
    match json {
        Json::Bool(value) => Ok(Value::Bool(value)),
        Json::String(value) => Ok(Value::Text(value)),
        Json::Number(number) => number
            .as_i64()
            .map(Value::Int)
            .or_else(|| number.as_u64().map(Value::Uint))
            .or_else(|| number.as_f64().map(Value::Float))
            .ok_or(Fault::Invalid),
        _ => Err(Fault::Invalid),
    }
}

pub fn decode(payload: &[u8], plain: bool) -> Result<Value, Fault> {
    if !plain {
        return parse_json(payload);
    }
    std::str::from_utf8(payload)
        .map(|text| Value::Text(text.into()))
        .map_err(|_| Fault::Invalid)
}

pub fn reason(fault: Fault) -> &'static str {
    match fault {
        Fault::Unmapped => "no such point",
        Fault::ReadOnly => "the point is read only",
        Fault::Invalid => "the value does not fit the point",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_writes_take_a_bare_value_or_an_object() {
        assert_eq!(parse_json(b"21.5"), Ok(Value::Float(21.5)));
        assert_eq!(parse_json(b"{\"value\": 18446744073709551615}"), Ok(Value::Uint(u64::MAX)));
        assert_eq!(parse_json(b"\"on\""), Ok(Value::Text("on".into())));
        for bad in [&b""[..], b"{}", b"[1]", b"null", b"{\"value\": [1]}", b"abc", b"\xff"] {
            assert_eq!(parse_json(bad), Err(Fault::Invalid), "{bad:?}");
        }
        assert_eq!(decode(b"abc", true), Ok(Value::Text("abc".into())));
        assert_eq!(decode(b"\xff", true), Err(Fault::Invalid));
    }
}
