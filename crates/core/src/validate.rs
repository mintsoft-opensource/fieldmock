use std::collections::HashSet;

use serde::Serialize;

use crate::codec::encode;
use crate::{Area, ByteSlot, DataType, Map, Point, Source, valid_id};

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Issue {
    /// 화면이 번역에 쓰는 식별자
    pub code: &'static str,
    /// 문제가 있는 항목의 순번
    pub rows: Vec<usize>,
    pub detail: String,
    pub message: String,
}

pub fn issue(code: &'static str, rows: Vec<usize>, detail: impl Into<String>, message: impl Into<String>) -> Issue {
    Issue {
        code,
        rows,
        detail: detail.into(),
        message: message.into(),
    }
}

pub fn validate(map: &Map) -> Vec<Issue> {
    let mut issues = Vec::new();
    if !valid_id(&map.id) {
        issues.push(issue("id", vec![], &map.id, "id must be 1-64 lowercase letters, digits, - or _"));
    }
    if !map.order.is_multi() {
        issues.push(issue("order", vec![], "", "the map order must be ABCD, CDAB, BADC or DCBA"));
    }
    if map.order16.is_multi() {
        issues.push(issue("order", vec![], "", "the 16-bit map order must be AB or BA"));
    }
    let mut names = HashSet::new();
    for (row, point) in map.points.iter().enumerate() {
        if point.name.trim().is_empty() {
            issues.push(issue("nameEmpty", vec![row], "", "a point has no name"));
        } else if !names.insert(point.name.as_str()) {
            issues.push(issue(
                "nameDuplicate",
                vec![row],
                &point.name,
                format!("{} is used more than once", point.name),
            ));
        }
        check_point(map, point, row, &mut issues);
    }
    // 다른 주소 체계의 주소와 겹침은 엔진이 프로토콜에 물어 검사한다
    if map.is_modbus() {
        check_overlap(map, &mut issues);
    }
    issues
}

fn check_point(map: &Map, point: &Point, row: usize, issues: &mut Vec<Issue>) {
    let name = &point.name;
    let before = issues.len();
    let mut add = |code, detail: String, message: String| issues.push(issue(code, vec![row], detail, format!("{name}: {message}")));
    if map.is_modbus() != point.at.is_empty() {
        let message = if map.is_modbus() {
            "a Modbus point takes an area and an address, not a protocol address"
        } else {
            "the point needs an address"
        };
        add("at", String::new(), message.into());
    }
    if point.area.is_bit() && point.data_type != DataType::Bool {
        add("bitArea", String::new(), "coils and discrete inputs hold bool points only".into());
    }
    if point.end() > 65536 {
        add("addressRange", String::new(), "the point runs past address 65535".into());
    }
    if point.scale == 0.0 || !point.scale.is_finite() || !point.offset.is_finite() {
        add("scale", String::new(), "scale must be a number other than 0".into());
    }
    if point.is_scaled() && !point.data_type.is_numeric() {
        add("scaleType", String::new(), "scale and offset apply to numbers only".into());
    }
    if let Some(order) = point.order
        && order.is_multi() != point.data_type.is_multi_word()
    {
        add(
            "order",
            String::new(),
            "ABCD orders are for 32/64-bit types, AB/BA for 16-bit types and strings".into(),
        );
    }
    if point.data_type == DataType::String && !(1..=250).contains(&point.length.unwrap_or(0)) {
        add("length", String::new(), "a string needs a length of 1-250 bytes".into());
    }
    if !point.bits.is_empty() {
        if point.data_type != DataType::Uint16 || point.is_scaled() {
            add("bitsType", String::new(), "bit fields need an unscaled uint16 point".into());
        }
        let (mut used, mut seen) = (0u32, HashSet::new());
        for bit in &point.bits {
            if bit.width == 0 || u32::from(bit.bit) + u32::from(bit.width) > 16 {
                add(
                    "bitsRange",
                    bit.name.clone(),
                    format!("bit field {} does not fit in 16 bits", bit.name),
                );
                continue;
            }
            let mask = ((1u32 << bit.width) - 1) << bit.bit;
            if used & mask != 0 || bit.name.trim().is_empty() || !seen.insert(&bit.name) {
                add(
                    "bitsOverlap",
                    bit.name.clone(),
                    format!("bit field {} overlaps or repeats another", bit.name),
                );
            }
            used |= mask;
        }
    }
    if issues.len() == before {
        check_source(map, point, row, issues);
    }
}

fn check_source(map: &Map, point: &Point, row: usize, issues: &mut Vec<Issue>) {
    use crate::Value;
    let Some(source) = &point.source else { return };
    let (values, sane) = match source {
        Source::Fixed { value } => (vec![value.clone()], true),
        Source::Sine { min, max, period_sec } | Source::Saw { min, max, period_sec } | Source::Square { min, max, period_sec } => (
            vec![Value::Float(*min), Value::Float(*max)],
            min <= max && *period_sec > 0.0 && period_sec.is_finite(),
        ),
        Source::Random { min, max } => (vec![Value::Float(*min), Value::Float(*max)], min <= max),
        Source::Walk { min, max, step } | Source::Counter { min, max, step } => (
            vec![Value::Float(*min), Value::Float(*max)],
            min <= max && *step > 0.0 && (step * 2.0).is_finite(),
        ),
    };
    // 범위의 폭이 무한대가 되면 난수를 만들 수 없다
    let sane = sane
        && match source {
            Source::Fixed { .. } => true,
            Source::Sine { min, max, .. }
            | Source::Saw { min, max, .. }
            | Source::Square { min, max, .. }
            | Source::Random { min, max }
            | Source::Walk { min, max, .. }
            | Source::Counter { min, max, .. } => (max - min).is_finite(),
        };
    let ranged = !matches!(source, Source::Fixed { .. });
    if !sane || (ranged && point.data_type == DataType::String) {
        issues.push(issue(
            "source",
            vec![row],
            "",
            format!("{}: the generated value needs min <= max and a positive period or step", point.name),
        ));
        return;
    }
    let values = values.into_iter().map(|value| match value {
        Value::Float(number) if ranged && point.data_type.is_integer() && !point.is_scaled() => Value::Float(number.round()),
        other => other,
    });
    if let Some(error) = values.filter_map(|value| encode(map, point, &value, &[0]).err()).next() {
        issues.push(issue("sourceRange", vec![row], "", error));
    }
}

fn check_overlap(map: &Map, issues: &mut Vec<Issue>) {
    for area in [Area::Coil, Area::Discrete, Area::Input, Area::Holding] {
        let mut rows: Vec<(usize, &Point)> = map.points.iter().enumerate().filter(|(_, point)| point.area == area).collect();
        rows.sort_by_key(|(row, point)| (point.address, *row));
        for (index, (row, point)) in rows.iter().enumerate() {
            for (other_row, other) in &rows[index + 1..] {
                if usize::from(other.address) >= point.end() {
                    break;
                }
                if !share_a_register(point, other) {
                    let message = format!("{} and {} overlap at address {}", point.name, other.name, other.address);
                    issues.push(issue(
                        "overlap",
                        vec![*row, *other_row],
                        format!("{} · {}", point.name, other.name),
                        message,
                    ));
                }
            }
        }
    }
}

fn share_a_register(a: &Point, b: &Point) -> bool {
    let slot = |point: &Point| (point.data_type.bytes() == 1).then(|| point.byte.unwrap_or(ByteSlot::Low));
    a.address == b.address && matches!((slot(a), slot(b)), (Some(a), Some(b)) if a != b)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{BitField, Notation, Order, Unmapped, Value};

    pub fn map(points: Vec<Point>) -> Map {
        Map {
            schema: 1,
            id: "m".into(),
            name: "M".into(),
            description: String::new(),
            created: None,
            family: crate::MODBUS.into(),
            notation: Notation::Modicon,
            unmapped: Unmapped::Error,
            order: Order::Abcd,
            order16: Order::Ab,
            points,
        }
    }

    fn codes(points: Vec<Point>) -> Vec<&'static str> {
        validate(&map(points)).into_iter().map(|issue| issue.code).collect()
    }

    fn holding(name: &str, address: u16, kind: DataType) -> Point {
        Point::new(name, Area::Holding, address, kind)
    }

    #[test]
    fn finds_overlaps_only_inside_one_area() {
        assert_eq!(
            codes(vec![holding("a", 0, DataType::Float32), holding("b", 1, DataType::Uint16)]),
            ["overlap"]
        );
        assert!(codes(vec![holding("a", 0, DataType::Float32), holding("b", 2, DataType::Uint16)]).is_empty());
        assert!(
            codes(vec![
                holding("a", 0, DataType::Uint16),
                Point::new("b", Area::Input, 0, DataType::Uint16)
            ])
            .is_empty()
        );
    }

    #[test]
    fn two_bytes_may_share_one_register() {
        let (mut high, low) = (holding("h", 0, DataType::Uint8), holding("l", 0, DataType::Uint8));
        assert_eq!(codes(vec![high.clone(), low.clone()]), ["overlap"]);
        high.byte = Some(ByteSlot::High);
        assert!(codes(vec![high, low]).is_empty());
    }

    #[test]
    fn rejects_bad_points() {
        assert_eq!(codes(vec![holding("a", 65535, DataType::Uint32)]), ["addressRange"]);
        assert_eq!(
            codes(vec![holding("a", 0, DataType::Uint16), holding("a", 1, DataType::Uint16)]),
            ["nameDuplicate"]
        );
        assert_eq!(codes(vec![Point::new("a", Area::Coil, 0, DataType::Uint16)]), ["bitArea"]);
        assert_eq!(codes(vec![holding("a", 0, DataType::String)]), ["length"]);
        let mut point = holding("a", 0, DataType::Uint16);
        point.scale = 0.0;
        assert_eq!(codes(vec![point.clone()]), ["scale"]);
        point.scale = 0.1;
        point.source = Some(Source::Fixed {
            value: Value::Float(7000.0),
        });
        assert_eq!(codes(vec![point.clone()]), ["sourceRange"]);
        point.source = Some(Source::Sine {
            min: 2.0,
            max: 1.0,
            period_sec: 1.0,
        });
        assert_eq!(codes(vec![point.clone()]), ["source"]);
        point = holding("a", 0, DataType::Uint16);
        point.order = Some(Order::Cdab);
        assert_eq!(codes(vec![point.clone()]), ["order"]);
        point.order = None;
        let bit = |name: &str, bit, width| BitField {
            name: name.into(),
            bit,
            width,
            labels: Default::default(),
        };
        point.bits = vec![bit("x", 0, 2), bit("y", 1, 1)];
        assert_eq!(codes(vec![point.clone()]), ["bitsOverlap"]);
        point.bits = vec![bit("x", 15, 2)];
        assert_eq!(codes(vec![point]), ["bitsRange"]);
    }
}
