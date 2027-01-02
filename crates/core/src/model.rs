use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub const SCHEMA: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Area {
    Coil,
    Discrete,
    Input,
    Holding,
}

impl Area {
    pub fn is_bit(self) -> bool {
        matches!(self, Area::Coil | Area::Discrete)
    }

    pub fn is_client_writable(self) -> bool {
        matches!(self, Area::Coil | Area::Holding)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Notation {
    Zero,
    One,
    #[default]
    Modicon,
    Hex,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Unmapped {
    #[default]
    Error,
    Zero,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    R,
    #[default]
    Rw,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DataType {
    Bool,
    Int8,
    Uint8,
    Int16,
    Uint16,
    Int32,
    Uint32,
    Int64,
    Uint64,
    Float32,
    Float64,
    String,
}

impl DataType {
    /// 바이트 길이. 문자열은 항목의 `length` 를 따른다.
    pub fn bytes(self) -> usize {
        match self {
            DataType::Bool | DataType::Int16 | DataType::Uint16 => 2,
            DataType::Int8 | DataType::Uint8 => 1,
            DataType::Int32 | DataType::Uint32 | DataType::Float32 => 4,
            DataType::Int64 | DataType::Uint64 | DataType::Float64 => 8,
            DataType::String => 0,
        }
    }

    pub fn is_integer(self) -> bool {
        self.int_range().is_some()
    }

    pub fn is_numeric(self) -> bool {
        !matches!(self, DataType::Bool | DataType::String)
    }

    pub fn is_multi_word(self) -> bool {
        self.bytes() >= 4
    }

    pub fn int_range(self) -> Option<(i128, i128)> {
        Some(match self {
            DataType::Int8 => (i8::MIN as i128, i8::MAX as i128),
            DataType::Uint8 => (0, u8::MAX as i128),
            DataType::Int16 => (i16::MIN as i128, i16::MAX as i128),
            DataType::Uint16 => (0, u16::MAX as i128),
            DataType::Int32 => (i32::MIN as i128, i32::MAX as i128),
            DataType::Uint32 => (0, u32::MAX as i128),
            DataType::Int64 => (i64::MIN as i128, i64::MAX as i128),
            DataType::Uint64 => (0, u64::MAX as i128),
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Order {
    Ab,
    Ba,
    Abcd,
    Cdab,
    Badc,
    Dcba,
}

impl Order {
    pub const MULTI: [Order; 4] = [Order::Abcd, Order::Cdab, Order::Badc, Order::Dcba];

    pub fn is_multi(self) -> bool {
        !matches!(self, Order::Ab | Order::Ba)
    }

    pub fn swaps_bytes(self) -> bool {
        matches!(self, Order::Ba | Order::Badc | Order::Dcba)
    }

    pub fn reverses_words(self) -> bool {
        matches!(self, Order::Cdab | Order::Dcba)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ByteSlot {
    High,
    #[default]
    Low,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BitField {
    pub name: String,
    pub bit: u8,
    #[serde(default = "one_u8", skip_serializing_if = "is_one_u8")]
    pub width: u8,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<u16, String>,
}

/// 값 생성 방식. 값은 모두 배율을 적용한 실제 값이다.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum Source {
    Fixed { value: Value },
    Sine { min: f64, max: f64, period_sec: f64 },
    Saw { min: f64, max: f64, period_sec: f64 },
    Square { min: f64, max: f64, period_sec: f64 },
    Random { min: f64, max: f64 },
    Walk { min: f64, max: f64, step: f64 },
    Counter { min: f64, max: f64, step: f64 },
}

pub const MODBUS: &str = "modbus";

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Point {
    pub name: String,
    #[serde(default = "holding")]
    pub area: Area,
    #[serde(default)]
    pub address: u16,
    /// Modbus 가 아닌 맵의 주소. 표기는 프로토콜이 정한다(`DB1.DBW0`, `ns=2;s=Temp` 등). 이 값이 있으면 `area`·`address` 는 쓰지 않는다.
    #[serde(default)]
    pub at: String,
    #[serde(rename = "type")]
    pub data_type: DataType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<Order>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byte: Option<ByteSlot>,
    /// 문자열의 바이트 길이
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<u16>,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub scale: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub offset: f64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub unit: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default)]
    pub access: Access,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bits: Vec<BitField>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
}

/// `at` 으로 주소를 적은 항목은 `area`·`address` 를 파일에 남기지 않는다.
impl Serialize for Point {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Out<'a> {
            name: &'a String,
            #[serde(skip_serializing_if = "Option::is_none")]
            area: Option<Area>,
            #[serde(skip_serializing_if = "Option::is_none")]
            address: Option<u16>,
            #[serde(skip_serializing_if = "String::is_empty")]
            at: &'a String,
            #[serde(rename = "type")]
            data_type: DataType,
            #[serde(skip_serializing_if = "Option::is_none")]
            order: Option<Order>,
            #[serde(skip_serializing_if = "Option::is_none")]
            byte: Option<ByteSlot>,
            #[serde(skip_serializing_if = "Option::is_none")]
            length: Option<u16>,
            #[serde(skip_serializing_if = "is_one")]
            scale: f64,
            #[serde(skip_serializing_if = "is_zero")]
            offset: f64,
            #[serde(skip_serializing_if = "String::is_empty")]
            unit: &'a String,
            #[serde(skip_serializing_if = "String::is_empty")]
            description: &'a String,
            access: Access,
            #[serde(skip_serializing_if = "Vec::is_empty")]
            bits: &'a Vec<BitField>,
            #[serde(skip_serializing_if = "Option::is_none")]
            source: &'a Option<Source>,
        }
        let modbus = self.at.is_empty();
        Out {
            name: &self.name,
            area: modbus.then_some(self.area),
            address: modbus.then_some(self.address),
            at: &self.at,
            data_type: self.data_type,
            order: self.order,
            byte: self.byte,
            length: self.length,
            scale: self.scale,
            offset: self.offset,
            unit: &self.unit,
            description: &self.description,
            access: self.access,
            bits: &self.bits,
            source: &self.source,
        }
        .serialize(serializer)
    }
}

impl Point {
    pub fn new(name: &str, area: Area, address: u16, data_type: DataType) -> Self {
        Point {
            name: name.into(),
            area,
            address,
            at: String::new(),
            data_type,
            order: None,
            byte: None,
            length: None,
            scale: 1.0,
            offset: 0.0,
            unit: String::new(),
            description: String::new(),
            access: Access::Rw,
            bits: Vec::new(),
            source: None,
        }
    }

    /// Modbus 가 아닌 프로토콜의 항목
    pub fn tag(name: &str, at: &str, data_type: DataType) -> Self {
        Point {
            at: at.into(),
            ..Point::new(name, Area::Holding, 0, data_type)
        }
    }

    /// 차지하는 주소 개수 (코일은 비트 1개, 레지스터는 16비트 단위)
    pub fn span(&self) -> usize {
        match self.data_type {
            DataType::String => usize::from(self.length.unwrap_or(2)).div_ceil(2).max(1),
            other => other.bytes().div_ceil(2),
        }
    }

    pub fn end(&self) -> usize {
        usize::from(self.address) + self.span()
    }

    pub fn is_scaled(&self) -> bool {
        self.scale != 1.0 || self.offset != 0.0
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Map {
    #[serde(default = "schema")]
    pub schema: u32,
    pub id: String,
    pub name: String,
    /// 사람이 적어 두는 메모
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// 맵을 만든 때(UTC, ISO 8601). 엔진이 적으며, 0.0.3 전에 만든 맵에는 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<String>,
    /// 주소 체계. 같은 체계의 프로토콜끼리 맵을 함께 쓴다(`modbus` 는 TCP·RTU·ASCII).
    #[serde(default = "modbus", skip_serializing_if = "is_modbus")]
    pub family: String,
    #[serde(default)]
    pub notation: Notation,
    #[serde(default)]
    pub unmapped: Unmapped,
    /// 32·64비트 항목의 기본 순서
    #[serde(default = "abcd")]
    pub order: Order,
    /// 16비트·문자열 항목의 기본 순서
    #[serde(default = "ab", skip_serializing_if = "is_ab")]
    pub order16: Order,
    pub points: Vec<Point>,
}

impl Map {
    pub fn is_modbus(&self) -> bool {
        self.family == MODBUS
    }

    pub fn order_of(&self, point: &Point) -> Order {
        point.order.unwrap_or(if point.data_type.is_multi_word() {
            self.order
        } else {
            self.order16
        })
    }

    pub fn point(&self, name: &str) -> Option<&Point> {
        self.points.iter().find(|point| point.name == name)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Variant {
    #[serde(default = "schema")]
    pub schema: u32,
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<String>,
    pub base: String,
    pub ops: Vec<crate::variant::Op>,
}

/// 맵 파일 하나의 내용. `base` 가 있으면 변형이다.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum MapDoc {
    Variant(Variant),
    Base(Map),
}

impl MapDoc {
    pub fn id(&self) -> &str {
        match self {
            MapDoc::Variant(variant) => &variant.id,
            MapDoc::Base(map) => &map.id,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            MapDoc::Variant(variant) => &variant.name,
            MapDoc::Base(map) => &map.name,
        }
    }

    pub fn description(&self) -> &str {
        match self {
            MapDoc::Variant(variant) => &variant.description,
            MapDoc::Base(map) => &map.description,
        }
    }

    pub fn created(&self) -> Option<&str> {
        match self {
            MapDoc::Variant(variant) => variant.created.as_deref(),
            MapDoc::Base(map) => map.created.as_deref(),
        }
    }

    pub fn set_created(&mut self, created: Option<String>) {
        match self {
            MapDoc::Variant(variant) => variant.created = created,
            MapDoc::Base(map) => map.created = created,
        }
    }

    pub fn base(&self) -> Option<&str> {
        match self {
            MapDoc::Variant(variant) => Some(&variant.base),
            MapDoc::Base(_) => None,
        }
    }

    pub fn from_json(value: serde_json::Value) -> Result<Self, String> {
        let schema = value.get("schema").and_then(serde_json::Value::as_u64).unwrap_or(u64::from(SCHEMA));
        if schema != u64::from(SCHEMA) {
            return Err(format!("unsupported schema {schema}; this version reads schema {SCHEMA}"));
        }
        let text = value.to_string();
        let mut de = serde_json::Deserializer::from_str(&text);
        if value.get("base").is_some() {
            Variant::deserialize(&mut de).map(MapDoc::Variant).map_err(|error| clean(&error))
        } else {
            Map::deserialize(&mut de).map(MapDoc::Base).map_err(|error| clean(&error))
        }
    }
}

fn clean(error: &serde_json::Error) -> String {
    let text = error.to_string();
    text.split(" at line ").next().unwrap_or(&text).to_string()
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Value {
    Bool(bool),
    Int(i64),
    Uint(u64),
    Float(f64),
    Text(String),
}

/// 화면(JavaScript)은 2^53 을 넘는 정수를 정확히 담지 못하므로 그런 값은 문자열로 내보낸다.
impl Serialize for Value {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        const EXACT: u64 = 1 << 53;
        match self {
            Value::Bool(value) => serializer.serialize_bool(*value),
            Value::Int(value) if value.unsigned_abs() > EXACT => serializer.serialize_str(&value.to_string()),
            Value::Int(value) => serializer.serialize_i64(*value),
            Value::Uint(value) if *value > EXACT => serializer.serialize_str(&value.to_string()),
            Value::Uint(value) => serializer.serialize_u64(*value),
            Value::Float(value) => serializer.serialize_f64(*value),
            Value::Text(value) => serializer.serialize_str(value),
        }
    }
}

impl Value {
    pub fn from_i128(value: i128) -> Self {
        i64::try_from(value)
            .map(Value::Int)
            .or_else(|_| u64::try_from(value).map(Value::Uint))
            .unwrap_or(Value::Float(value as f64))
    }

    pub fn as_i128(&self) -> Option<i128> {
        match self {
            Value::Bool(value) => Some(i128::from(*value)),
            Value::Int(value) => Some(i128::from(*value)),
            Value::Uint(value) => Some(i128::from(*value)),
            Value::Float(value) if value.fract() == 0.0 && value.abs() < 9.0e15 => Some(*value as i128),
            Value::Float(_) => None,
            Value::Text(text) => {
                let text = text.trim();
                text.parse().ok().or_else(|| Value::Float(text.parse().ok()?).as_i128())
            }
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Bool(value) => Some(f64::from(u8::from(*value))),
            Value::Int(value) => Some(*value as f64),
            Value::Uint(value) => Some(*value as f64),
            Value::Float(value) => Some(*value),
            Value::Text(text) => text.trim().parse().ok(),
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(value) => Some(*value),
            Value::Text(text) => match text.trim().to_ascii_lowercase().as_str() {
                "true" | "on" | "yes" | "1" => Some(true),
                "false" | "off" | "no" | "0" => Some(false),
                _ => None,
            },
            other => match other.as_f64()? {
                0.0 => Some(false),
                1.0 => Some(true),
                _ => None,
            },
        }
    }
}

impl std::fmt::Display for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Value::Bool(value) => write!(f, "{value}"),
            Value::Int(value) => write!(f, "{value}"),
            Value::Uint(value) => write!(f, "{value}"),
            Value::Float(value) if *value != 0.0 && value.is_finite() && !(1e-6..1e15).contains(&value.abs()) => write!(f, "{value:e}"),
            Value::Float(value) => write!(f, "{value}"),
            Value::Text(value) => write!(f, "{value}"),
        }
    }
}

/// 파일 이름으로 쓰이므로 소문자·숫자·`-`·`_` 만 받는다.
pub fn valid_id(id: &str) -> bool {
    const RESERVED: [&str; 4] = ["con", "prn", "aux", "nul"];
    let device = id.len() == 4 && (id.starts_with("com") || id.starts_with("lpt")) && id.as_bytes()[3].is_ascii_digit();
    (1..=64).contains(&id.len())
        && id.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        && !RESERVED.contains(&id)
        && !device
}

fn modbus() -> String {
    MODBUS.into()
}
fn is_modbus(family: &String) -> bool {
    family == MODBUS
}
fn holding() -> Area {
    Area::Holding
}
fn schema() -> u32 {
    SCHEMA
}
fn abcd() -> Order {
    Order::Abcd
}
fn ab() -> Order {
    Order::Ab
}
fn is_ab(order: &Order) -> bool {
    *order == Order::Ab
}
fn one() -> f64 {
    1.0
}
fn is_one(value: &f64) -> bool {
    *value == 1.0
}
fn is_zero(value: &f64) -> bool {
    *value == 0.0
}
fn one_u8() -> u8 {
    1
}
fn is_one_u8(value: &u8) -> bool {
    *value == 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn base(value: serde_json::Value) -> Map {
        match MapDoc::from_json(value).unwrap() {
            MapDoc::Base(map) => map,
            MapDoc::Variant(_) => unreachable!(),
        }
    }

    #[test]
    fn a_modbus_map_from_0_0_1_reads_and_writes_back_unchanged() {
        let old = json!({"schema": 1, "id": "meter", "name": "Meter", "notation": "modicon", "unmapped": "error", "order": "ABCD", "points": [
            {"name": "voltage", "area": "holding", "address": 0, "type": "uint16", "scale": 0.1, "access": "rw"},
            {"name": "run", "area": "coil", "address": 3, "type": "bool", "access": "r"}
        ]});
        let map = base(old.clone());
        assert!(map.is_modbus() && map.points[0].at.is_empty());
        assert_eq!(serde_json::to_value(&map).unwrap(), old);
    }

    #[test]
    fn a_point_of_another_protocol_keeps_only_its_own_address() {
        let map =
            base(json!({"id": "plc", "name": "PLC", "family": "s7", "points": [{"name": "speed", "at": "DB1.DBW0", "type": "int16"}]}));
        assert_eq!((map.family.as_str(), map.points[0].at.as_str()), ("s7", "DB1.DBW0"));
        let saved = serde_json::to_value(&map).unwrap();
        assert_eq!(
            saved["points"][0],
            json!({"name": "speed", "at": "DB1.DBW0", "type": "int16", "access": "rw"})
        );
        assert_eq!(base(saved), map);
    }
}
