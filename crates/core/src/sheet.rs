//! 맵을 표로 바꾼다. 다시 가져오면(`import`) 같은 맵이 된다.

use serde::{Deserialize, Serialize};

use crate::import::{Row, Settings};
use crate::{Access, BitField, DataType, Map, Notation, Order, Source, Unmapped, Value, address};

/// 설정 시트의 첫 칸
const MARK: &str = "FieldMock";

const COLUMNS: [(&str, &str); 14] = [
    ("주소", "Address"),
    ("이름", "Name"),
    ("영역", "Area"),
    ("타입", "Type"),
    ("길이(바이트)", "Length (bytes)"),
    ("바이트 위치", "Byte position"),
    ("순서", "Order"),
    ("배율", "Scale"),
    ("오프셋", "Offset"),
    ("단위", "Unit"),
    ("읽기/쓰기", "Read/Write"),
    ("설명", "Description"),
    ("비트", "Bits"),
    ("값", "Value"),
];

#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Empty,
    Number(f64),
    Text(String),
}

impl Cell {
    fn text(text: &str) -> Self {
        if text.is_empty() { Cell::Empty } else { Cell::Text(text.into()) }
    }

    /// CSV 에 적을 글자. 엑셀이 수식으로 읽을 글자는 앞에 작은따옴표를 둔다
    pub fn plain(&self) -> String {
        match self {
            Cell::Empty => String::new(),
            Cell::Number(number) => number.to_string(),
            Cell::Text(text) if text.starts_with(GUARDED) => format!("'{text}"),
            Cell::Text(text) => text.clone(),
        }
    }
}

const GUARDED: [char; 5] = ['=', '+', '-', '@', '\''];

/// `plain` 이 붙인 작은따옴표를 뗀다
pub fn unguard(text: &str) -> &str {
    text.strip_prefix('\'').filter(|rest| rest.starts_with(GUARDED)).unwrap_or(text)
}

pub fn headers(korean: bool) -> Vec<&'static str> {
    COLUMNS.iter().map(|(ko, en)| if korean { *ko } else { *en }).collect()
}

/// 열 이름을 뺀 줄들
pub fn rows(map: &Map) -> Vec<Vec<Cell>> {
    let modbus = map.is_modbus();
    let row = |point: &crate::Point| {
        let place = if modbus {
            address::format(point.area, point.address, map.notation)
        } else {
            point.at.trim().to_string()
        };
        vec![
            // 00001 의 0 이 사라지지 않게 주소는 글자로 둔다
            Cell::text(&place),
            Cell::text(&point.name),
            if modbus { Cell::text(&word(&point.area)) } else { Cell::Empty },
            Cell::text(&word(&point.data_type)),
            point.length.map_or(Cell::Empty, |length| Cell::Number(length.into())),
            Cell::text(&point.byte.map(|byte| word(&byte)).unwrap_or_default()),
            Cell::text(&point.order.map(|order| word(&order)).unwrap_or_default()),
            Cell::Number(point.scale),
            Cell::Number(point.offset),
            Cell::text(&point.unit),
            Cell::text(if point.access == Access::R { "R" } else { "R/W" }),
            Cell::text(&point.description),
            Cell::text(&write_bits(&point.bits)),
            point
                .source
                .as_ref()
                .map_or(Cell::Empty, |source| write_source(source, point.data_type)),
        ]
    };
    map.points.iter().map(row).collect()
}

/// serde 로 적는 이름
fn word<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(text)) => text,
        _ => String::new(),
    }
}

fn parse<T: for<'a> Deserialize<'a>>(text: &str) -> Option<T> {
    serde_json::from_value(text.trim().into()).ok()
}

/// 맵 설정을 적은 시트
pub fn settings(map: &Map, korean: bool) -> Vec<[String; 2]> {
    let say = |ko: &str, en: &str| if korean { ko.to_string() } else { en.to_string() };
    vec![
        [MARK.into(), "1".into()],
        [say(NAMES[0].0, NAMES[0].1), map.name.clone()],
        [say(NAMES[1].0, NAMES[1].1), map.family.clone()],
        [say(NAMES[2].0, NAMES[2].1), word(&map.notation)],
        [say(NAMES[3].0, NAMES[3].1), word(&map.unmapped)],
        [say(NAMES[4].0, NAMES[4].1), word(&map.order)],
        [say(NAMES[5].0, NAMES[5].1), word(&map.order16)],
        [say(NAMES[6].0, NAMES[6].1), map.description.clone()],
    ]
}

const NAMES: [(&str, &str); 7] = [
    ("맵 이름", "Map name"),
    ("주소 체계", "Address family"),
    ("주소 표기", "Address style"),
    ("없는 주소를 읽으면", "Unmapped addresses"),
    ("32·64비트 순서", "32/64-bit order"),
    ("16비트 순서", "16-bit order"),
    ("설명", "Description"),
];

/// 내보낸 파일의 설정 시트면 읽는다
pub fn read_settings(rows: &[Row]) -> Option<Settings> {
    if rows.first()?.1.first()? != MARK {
        return None;
    }
    let find = |index: usize| {
        let (ko, en) = NAMES[index];
        let row = rows
            .iter()
            .find(|(_, cells)| cells.first().is_some_and(|cell| cell == ko || cell == en))?;
        row.1.get(1).cloned()
    };
    Some(Settings {
        name: find(0)?,
        family: find(1)?,
        notation: parse::<Notation>(&find(2)?)?,
        unmapped: parse::<Unmapped>(&find(3)?)?,
        order: parse::<Order>(&find(4)?).filter(|order| order.is_multi())?,
        order16: parse::<Order>(&find(5)?).filter(|order| !order.is_multi())?,
        description: find(6).unwrap_or_default(),
    })
}

/// 한 줄에 하나씩 `0 run`, `3-4 mode: 0=stop, 1=go`. 이렇게 적어 되읽을 수 없는 이름이면 JSON 으로 적는다
fn write_bits(bits: &[BitField]) -> String {
    let line = |field: &BitField| {
        let last = u16::from(field.bit) + u16::from(field.width).max(1) - 1;
        let place = if field.width == 1 {
            field.bit.to_string()
        } else {
            format!("{}-{last}", field.bit)
        };
        let labels: Vec<_> = field.labels.iter().map(|(value, label)| format!("{value}={label}")).collect();
        let mark = if labels.is_empty() { "" } else { ": " };
        format!("{place} {}{mark}{}", field.name, labels.join(", "))
    };
    let text = bits.iter().map(line).collect::<Vec<_>>().join("\n");
    if read_bits(&text).as_deref() == Some(bits) || bits.is_empty() {
        return text;
    }
    serde_json::to_string(bits).unwrap_or_default()
}

pub fn read_bits(text: &str) -> Option<Vec<BitField>> {
    let text = text.trim();
    if text.starts_with('[') {
        return serde_json::from_str(text).ok();
    }
    text.lines()
        .map(|line| {
            let (place, rest) = line.trim().split_once(' ')?;
            let (bit, last): (u8, u8) = match place.split_once('-') {
                Some((first, last)) => (first.parse().ok()?, last.parse().ok()?),
                None => (place.parse().ok()?, place.parse().ok()?),
            };
            let (name, labels) = rest.split_once(": ").map_or((rest, None), |(name, labels)| (name, Some(labels)));
            let labels = labels.map(|labels| {
                let one = |label: &str| {
                    let (value, text) = label.split_once('=')?;
                    Some((value.trim().parse().ok()?, text.to_string()))
                };
                labels.split(", ").map(one).collect::<Option<_>>()
            });
            Some(BitField {
                name: Some(name.trim()).filter(|name| !name.is_empty())?.into(),
                bit: Some(bit).filter(|bit| *bit < 64)?,
                width: last.checked_sub(bit)?.checked_add(1)?,
                labels: labels.unwrap_or(Some(Default::default()))?,
            })
        })
        .collect()
}

/// 고정값은 값 그대로, 바뀌는 값은 `sine(0, 100, 60)` 처럼 적는다
fn write_source(source: &Source, data_type: DataType) -> Cell {
    let text = match source {
        Source::Fixed { value } => value.to_string(),
        Source::Sine { min, max, period_sec } => format!("sine({min}, {max}, {period_sec})"),
        Source::Saw { min, max, period_sec } => format!("saw({min}, {max}, {period_sec})"),
        Source::Square { min, max, period_sec } => format!("square({min}, {max}, {period_sec})"),
        Source::Random { min, max } => format!("random({min}, {max})"),
        Source::Walk { min, max, step } => format!("walk({min}, {max}, {step})"),
        Source::Counter { min, max, step } => format!("counter({min}, {max}, {step})"),
    };
    if read_source(&text, data_type).is_some_and(|read| same(&read, source, data_type)) {
        return match text.parse::<f64>() {
            Ok(number) if data_type.is_numeric() && number.to_string() == text => Cell::Number(number),
            _ => Cell::Text(text),
        };
    }
    Cell::Text(serde_json::to_string(source).unwrap_or_default())
}

/// 3 과 3.0 처럼 적는 꼴만 다른 값은 같은 것으로 본다
fn same(left: &Source, right: &Source, data_type: DataType) -> bool {
    match (left, right) {
        (Source::Fixed { value: left }, Source::Fixed { value: right }) => {
            let whole = left.as_i128().filter(|_| data_type != DataType::String);
            left.to_string() == right.to_string() || whole.is_some() && whole == right.as_i128()
        }
        _ => left == right,
    }
}

pub fn read_source(text: &str, data_type: DataType) -> Option<Source> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if text.starts_with('{')
        && let Ok(source) = serde_json::from_str(text)
    {
        return Some(source);
    }
    if let Some((kind, rest)) = text.split_once('(')
        && let Some(list) = rest.strip_suffix(')')
        && let Some(numbers) = list
            .split(',')
            .map(|number| number.trim().parse().ok())
            .collect::<Option<Vec<f64>>>()
    {
        let made = match (kind, numbers[..].as_ref()) {
            ("sine", &[min, max, period_sec]) => Some(Source::Sine { min, max, period_sec }),
            ("saw", &[min, max, period_sec]) => Some(Source::Saw { min, max, period_sec }),
            ("square", &[min, max, period_sec]) => Some(Source::Square { min, max, period_sec }),
            ("random", &[min, max]) => Some(Source::Random { min, max }),
            ("walk", &[min, max, step]) => Some(Source::Walk { min, max, step }),
            ("counter", &[min, max, step]) => Some(Source::Counter { min, max, step }),
            _ => None,
        };
        if made.is_some() {
            return made;
        }
    }
    let value = match data_type {
        DataType::String => Value::Text(text.into()),
        DataType::Bool => match text.to_lowercase().as_str() {
            "true" | "1" | "on" => Value::Bool(true),
            "false" | "0" | "off" => Value::Bool(false),
            _ => return None,
        },
        _ => match text.parse::<i64>() {
            Ok(number) => Value::Int(number),
            Err(_) => text
                .parse::<u64>()
                .map(Value::Uint)
                .or_else(|_| text.parse().map(Value::Float))
                .ok()
                .filter(|value| value.as_f64().is_some_and(f64::is_finite))?,
        },
    };
    Some(Source::Fixed { value })
}

/// CSV 로 내보낸다. 엑셀이 한글을 깨뜨리지 않게 BOM 을 붙인다
pub fn csv(map: &Map, korean: bool) -> Result<Vec<u8>, String> {
    let mut writer = csv::Writer::from_writer(b"\xef\xbb\xbf".to_vec());
    let failed = |error: csv::Error| error.to_string();
    writer.write_record(headers(korean)).map_err(failed)?;
    for row in rows(map) {
        writer.write_record(row.iter().map(Cell::plain)).map_err(failed)?;
    }
    writer.into_inner().map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::{Options, preview};
    use crate::{MODBUS, Point};
    use serde_json::json;

    fn options(map: &Map) -> Options {
        Options {
            notation: map.is_modbus().then_some(map.notation),
            columns: None,
            area: None,
            family: Some(map.family.clone()),
            sheet: None,
            header: None,
        }
    }

    fn again(map: &Map) -> Vec<Point> {
        for korean in [true, false] {
            let out = preview(&csv(map, korean).unwrap(), &options(map)).unwrap();
            assert!(out.skipped.is_empty(), "{:?}", out.skipped);
            assert_eq!(out.columns.len(), COLUMNS.len());
            assert_eq!(out.points, map.points);
        }
        map.points.clone()
    }

    #[test]
    fn every_setting_of_a_point_comes_back() {
        for notation in ["zero", "one", "modicon", "hex"] {
            let map: Map = serde_json::from_value(json!({"id": "m", "name": "M", "notation": notation, "points": [
                {"name": "=SUM(A1)", "address": 0, "type": "uint16", "scale": 0.1, "offset": -40, "unit": "-5", "description": "두 줄\n\"따옴표\", 쉼표",
                 "bits": [{"name": "run", "bit": 0, "labels": {"0": "멈춤", "1": "운전"}}, {"name": "mode", "bit": 3, "width": 2}],
                 "source": {"kind": "sine", "min": -0.5, "max": 1e20, "periodSec": 60}},
                {"name": "odd", "address": 1, "type": "uint16", "bits": [{"name": "a: b=c", "bit": 1, "labels": {"1": "x, 2=y"}}],
                 "source": {"kind": "fixed", "value": 7}},
                {"name": "coil", "area": "coil", "address": 9999, "type": "bool", "access": "r", "source": {"kind": "fixed", "value": true}},
                {"name": "'@mark", "area": "input", "address": 65535, "type": "int8", "byte": "high", "source": {"kind": "fixed", "value": -3}},
                {"name": "text", "address": 10, "type": "string", "length": 7, "order": "BA", "source": {"kind": "fixed", "value": "sine(1, 2, 3)"}},
                {"name": "number text", "address": 20, "type": "string", "source": {"kind": "fixed", "value": "007"}},
                {"name": "empty text", "address": 22, "type": "string", "length": 2, "source": {"kind": "fixed", "value": ""}},
                {"name": "big", "address": 30, "type": "uint64", "order": "CDAB", "source": {"kind": "fixed", "value": 18446744073709551615u64}},
                {"name": "counter", "area": "discrete", "address": 3, "type": "bool", "source": {"kind": "counter", "min": 0, "max": 1, "step": 1}}
            ]})).unwrap();
            again(&map);
        }
    }

    #[test]
    fn other_addresses_come_back() {
        let map: Map = serde_json::from_value(json!({"id": "m", "name": "M", "family": "opcua", "points": [
            {"name": "a", "at": "ns=2;s=a,b", "type": "float32"}, {"name": "b", "at": "-x", "type": "bool"}]}))
        .unwrap();
        again(&map);
        assert!(!map.is_modbus() && MODBUS != map.family);
    }

    #[test]
    fn equal_numbers_are_written_plainly() {
        let source = Source::Fixed { value: Value::Float(3.0) };
        assert_eq!(write_source(&source, DataType::Float32), Cell::Number(3.0));
        assert_eq!(
            write_source(&Source::Fixed { value: Value::Int(1) }, DataType::Bool),
            Cell::Text("1".into())
        );
    }
}
