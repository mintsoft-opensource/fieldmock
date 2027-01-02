use serde::Serialize;

use crate::codec::{decode_with, tidy, type_name};
use crate::{Map, Order, Point, Value};

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Cause {
    pub kind: &'static str,
    /// 읽는 쪽 설정
    pub reader: String,
    /// 기기 쪽 설정
    pub device: String,
}

/// 기대값과 읽은 값이 같은지 본다. `tolerance` 를 주면 절대 오차로 쓴다.
pub fn same(point: &Point, expected: &Value, actual: &Value, tolerance: Option<f64>) -> bool {
    use crate::DataType::{Bool, Float32, Float64, String};
    match point.data_type {
        String => expected.to_string() == actual.to_string(),
        Bool => expected.as_bool().is_some() && expected.as_bool() == actual.as_bool(),
        kind => {
            if tolerance.is_none()
                && !point.is_scaled()
                && kind.is_integer()
                && let (Some(expected), Some(actual)) = (expected.as_i128(), actual.as_i128())
            {
                return expected == actual;
            }
            let (Some(expected), Some(actual)) = (expected.as_f64(), actual.as_f64()) else {
                return false;
            };
            if expected == actual || (expected.is_nan() && actual.is_nan()) {
                return true;
            }
            let allowed = tolerance.unwrap_or_else(|| match kind {
                Float32 | Float64 => (expected.abs() * 1e-6).max(1e-9),
                _ if point.is_scaled() => point.scale.abs() / 2.0,
                _ => 0.0,
            });
            (expected - actual).abs() <= allowed
        }
    }
}

/// 양쪽 맵을 모두 알 때의 확정 원인
pub fn differences(reader: &Map, read: &Point, device: &Map, real: &Point) -> Vec<Cause> {
    let mut causes = Vec::new();
    let mut check = |kind, reader: String, device: String| {
        if reader != device {
            causes.push(Cause { kind, reader, device });
        }
    };
    if read.at.is_empty() && real.at.is_empty() {
        check(
            "area",
            format!("{:?}", read.area).to_lowercase(),
            format!("{:?}", real.area).to_lowercase(),
        );
        check("address", read.address.to_string(), real.address.to_string());
    } else {
        check("address", read.at.trim().to_string(), real.at.trim().to_string());
    }
    check("type", type_name(read.data_type), type_name(real.data_type));
    let ordered = |point: &Point| point.data_type != crate::DataType::Bool && point.data_type.bytes() != 1;
    if ordered(read) && ordered(real) && read.data_type.is_multi_word() == real.data_type.is_multi_word() {
        check("order", order_name(reader.order_of(read)), order_name(device.order_of(real)));
    }
    if read.data_type == crate::DataType::String && real.data_type == crate::DataType::String {
        check("length", read.length.unwrap_or(2).to_string(), real.length.unwrap_or(2).to_string());
    }
    check("scale", read.scale.to_string(), real.scale.to_string());
    check("offset", read.offset.to_string(), real.offset.to_string());
    if read.data_type.bytes() == 1 && real.data_type.bytes() == 1 {
        let slot = |point: &Point| format!("{:?}", point.byte.unwrap_or_default()).to_lowercase();
        check("byte", slot(read), slot(real));
    }
    causes
}

pub fn order_name(order: Order) -> String {
    format!("{order:?}").to_uppercase()
}

/// 읽는 쪽 설정을 모를 때 값만 보고 원인을 추정한다. `registers` 는 기기의 레지스터를 읽는 함수다.
pub fn guess(device: &Map, point: &Point, actual: &Value, registers: impl Fn(usize, usize) -> Option<Vec<u16>>) -> Vec<Cause> {
    if !point.data_type.is_numeric() || actual.as_f64().is_none() {
        return Vec::new();
    }
    let real_order = device.order_of(point);
    let orders: Vec<Order> = match point.data_type.bytes() {
        1 => vec![real_order],
        2 => vec![Order::Ab, Order::Ba],
        _ => Order::MULTI.to_vec(),
    };
    let address = usize::from(point.address);
    let mut found: Vec<Vec<Cause>> = Vec::new();
    for shift in [0i64, 1, -1] {
        let Some(words) = usize::try_from(address as i64 + shift)
            .ok()
            .and_then(|start| registers(start, point.span()))
        else {
            continue;
        };
        for &order in &orders {
            for power in [0, -1, 1, -2, 2, -3, 3] {
                let mut causes = Vec::new();
                if shift != 0 {
                    let (reader, device) = if point.at.is_empty() {
                        ((address as i64 + shift).to_string(), address.to_string())
                    } else {
                        (format!("{} {shift:+}", point.at), point.at.clone())
                    };
                    causes.push(Cause {
                        kind: "address",
                        reader,
                        device,
                    });
                }
                if order != real_order {
                    causes.push(Cause {
                        kind: "order",
                        reader: order_name(order),
                        device: order_name(real_order),
                    });
                }
                let factor = 10f64.powi(power);
                if power != 0 {
                    causes.push(Cause {
                        kind: "scale",
                        reader: tidy(point.scale * factor).to_string(),
                        device: point.scale.to_string(),
                    });
                }
                if causes.is_empty() || causes.len() > 2 {
                    continue;
                }
                let mut read = point.clone();
                read.scale = tidy(point.scale * factor);
                let value = decode_with(&read, order, &words);
                let zero = value.as_f64().is_none_or(|value| value == 0.0);
                if !zero && same(&read, &value, actual, None) {
                    found.push(causes);
                }
            }
        }
    }
    found.sort_by_key(Vec::len);
    found.into_iter().next().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::encode;
    use crate::validate::tests::map;
    use crate::{Area, DataType};

    fn kinds(causes: &[Cause]) -> Vec<&str> {
        causes.iter().map(|cause| cause.kind).collect()
    }

    #[test]
    fn tolerances_follow_the_type() {
        let mut point = Point::new("p", Area::Holding, 0, DataType::Uint16);
        assert!(!same(&point, &Value::Int(100), &Value::Float(100.4), None));
        assert!(same(&point, &Value::Int(100), &Value::Text("100".into()), None));
        assert!(same(&point, &Value::Int(100), &Value::Float(100.4), Some(0.5)));
        point.scale = 0.1;
        assert!(same(&point, &Value::Float(220.1), &Value::Float(220.14), None));
        assert!(!same(&point, &Value::Float(220.1), &Value::Float(220.2), None));
        let big = Point::new("p", Area::Holding, 0, DataType::Uint64);
        assert!(!same(&big, &Value::Uint(u64::MAX), &Value::Uint(u64::MAX - 1), None));
        let float = Point::new("p", Area::Holding, 0, DataType::Float32);
        assert!(same(&float, &Value::Float(12.4), &Value::Float(12.399999618530273), None));
    }

    #[test]
    fn guesses_order_scale_and_address() {
        let mut voltage = Point::new("voltage", Area::Holding, 4, DataType::Uint16);
        voltage.scale = 0.1;
        let device = map(vec![
            Point::new("current", Area::Holding, 2, DataType::Float32),
            voltage.clone(),
            Point::new("next", Area::Holding, 5, DataType::Uint16),
        ]);
        let mut store = [0u16; 8];
        store[2..4].copy_from_slice(&encode(&device, &device.points[0], &Value::Float(12.4), &[]).unwrap());
        store[4] = 2201;
        store[5] = 77;
        let read = |start: usize, count: usize| store.get(start..start + count).map(<[u16]>::to_vec);
        let current = &device.points[0];
        let swapped = decode_with(current, Order::Cdab, &store[2..4]);
        assert_eq!(kinds(&guess(&device, current, &swapped, read)), ["order"]);
        assert_eq!(kinds(&guess(&device, &voltage, &Value::Float(22.01), read)), ["scale"]);
        assert_eq!(kinds(&guess(&device, &voltage, &Value::Float(7.7), read)), ["address"]);
        assert!(guess(&device, &voltage, &Value::Float(5.5), read).is_empty());
    }

    #[test]
    fn names_every_definition_difference() {
        let device = map(vec![Point::new("a", Area::Holding, 10, DataType::Float32)]);
        let mut reader = map(vec![Point::new("a", Area::Input, 9, DataType::Float32)]);
        reader.order = Order::Cdab;
        assert_eq!(
            kinds(&differences(&reader, &reader.points[0], &device, &device.points[0])),
            ["area", "address", "order"]
        );
        assert!(differences(&device, &device.points[0], &device, &device.points[0]).is_empty());
    }
}
