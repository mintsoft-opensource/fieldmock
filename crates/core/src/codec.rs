use crate::{ByteSlot, DataType, Map, Order, Point, Value};

/// 실제 값을 레지스터 값으로 바꾼다. `current` 는 지금 레지스터 값이며 8비트 항목이 나머지 바이트를 보존하는 데 쓴다.
pub fn encode(map: &Map, point: &Point, value: &Value, current: &[u16]) -> Result<Vec<u16>, String> {
    encode_with(point, map.order_of(point), value, current)
}

pub fn decode(map: &Map, point: &Point, words: &[u16]) -> Value {
    decode_with(point, map.order_of(point), words)
}

pub fn encode_with(point: &Point, order: Order, value: &Value, current: &[u16]) -> Result<Vec<u16>, String> {
    let kind = point.data_type;
    let refuse = |reason: &str| Err(format!("{}: \"{value}\" {reason}", point.name));
    let bytes: Vec<u8> = match kind {
        DataType::Bool => match value.as_bool() {
            Some(on) if point.area.is_bit() => return Ok(vec![u16::from(on)]),
            Some(on) => u16::from(on).to_be_bytes().to_vec(),
            None => return refuse("is not a true/false value"),
        },
        DataType::String => {
            let mut bytes = value.to_string().into_bytes();
            let length = usize::from(point.length.unwrap_or(2));
            if bytes.len() > length {
                return refuse(&format!("is longer than {length} bytes"));
            }
            bytes.resize(point.span() * 2, 0);
            bytes
        }
        DataType::Float32 | DataType::Float64 => {
            let Some(number) = value.as_f64().filter(|number| number.is_finite()) else {
                return refuse("is not a number");
            };
            let raw = if point.is_scaled() {
                (number - point.offset) / point.scale
            } else {
                number
            };
            if kind == DataType::Float64 {
                raw.to_be_bytes().to_vec()
            } else if (raw as f32).is_finite() {
                (raw as f32).to_be_bytes().to_vec()
            } else {
                return refuse("does not fit in float32");
            }
        }
        _ => {
            let raw = if point.is_scaled() {
                value
                    .as_f64()
                    .map(|number| ((number - point.offset) / point.scale).round())
                    .filter(|raw| raw.is_finite())
                    .map(|raw| raw as i128)
            } else {
                value.as_i128()
            };
            let Some(raw) = raw else { return refuse("is not a whole number") };
            let (min, max) = kind.int_range().expect("integer type");
            if raw < min || raw > max {
                return refuse(&format!("does not fit in {}", type_name(kind)));
            }
            raw.to_be_bytes()[16 - kind.bytes()..].to_vec()
        }
    };
    if bytes.len() == 1 {
        let word = current.first().copied().unwrap_or(0);
        return Ok(vec![match point.byte.unwrap_or_default() {
            ByteSlot::High => (word & 0x00ff) | (u16::from(bytes[0]) << 8),
            ByteSlot::Low => (word & 0xff00) | u16::from(bytes[0]),
        }]);
    }
    let words = bytes.chunks(2).map(|pair| u16::from_be_bytes([pair[0], pair[1]])).collect();
    Ok(reorder(words, order))
}

pub fn decode_with(point: &Point, order: Order, words: &[u16]) -> Value {
    let first = words.first().copied().unwrap_or(0);
    let kind = point.data_type;
    if point.area.is_bit() {
        return Value::Bool(first != 0);
    }
    if kind.bytes() == 1 {
        let byte = if point.byte.unwrap_or_default() == ByteSlot::High {
            (first >> 8) as u8
        } else {
            first as u8
        };
        return scaled(
            point,
            if kind == DataType::Int8 {
                i128::from(byte as i8)
            } else {
                i128::from(byte)
            },
        );
    }
    let bytes: Vec<u8> = reorder(words.to_vec(), order).into_iter().flat_map(u16::to_be_bytes).collect();
    match kind {
        DataType::Bool => Value::Bool(bytes.iter().any(|byte| *byte != 0)),
        DataType::String => {
            let end = usize::from(point.length.unwrap_or(2)).min(bytes.len());
            let text = &bytes[..end];
            let text = &text[..text.iter().position(|byte| *byte == 0).unwrap_or(end)];
            Value::Text(String::from_utf8_lossy(text).into_owned())
        }
        DataType::Float32 => {
            let raw = f32::from_be_bytes(array(&bytes));
            float(point, raw.to_string().parse().unwrap_or(f64::from(raw)))
        }
        DataType::Float64 => float(point, f64::from_be_bytes(array(&bytes))),
        _ => {
            let negative =
                matches!(kind, DataType::Int16 | DataType::Int32 | DataType::Int64) && bytes.first().is_some_and(|byte| byte & 0x80 != 0);
            let mut wide = if negative { [0xff; 16] } else { [0; 16] };
            let start = 16 - bytes.len().min(16);
            wide[start..].copy_from_slice(&bytes[..16 - start]);
            scaled(point, i128::from_be_bytes(wide))
        }
    }
}

/// 순서 변환은 두 번 적용하면 원래대로 돌아온다.
fn reorder(mut words: Vec<u16>, order: Order) -> Vec<u16> {
    if order.reverses_words() {
        words.reverse();
    }
    if order.swaps_bytes() {
        for word in &mut words {
            *word = word.swap_bytes();
        }
    }
    words
}

fn array<const N: usize>(bytes: &[u8]) -> [u8; N] {
    let mut out = [0; N];
    let length = bytes.len().min(N);
    out[..length].copy_from_slice(&bytes[..length]);
    out
}

fn scaled(point: &Point, raw: i128) -> Value {
    if point.is_scaled() {
        Value::Float(tidy(raw as f64 * point.scale + point.offset))
    } else {
        Value::from_i128(raw)
    }
}

fn float(point: &Point, raw: f64) -> Value {
    Value::Float(if point.is_scaled() {
        tidy(raw * point.scale + point.offset)
    } else {
        raw
    })
}

/// 2201 × 0.1 이 220.10000000000002 로 보이지 않게 유효숫자 15자리로 정리한다.
pub fn tidy(value: f64) -> f64 {
    if value.is_finite() {
        format!("{value:.14e}").parse().unwrap_or(value)
    } else {
        value
    }
}

pub fn type_name(kind: DataType) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|value| value.as_str().map(String::from))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Area;

    fn point(kind: DataType) -> Point {
        Point::new("p", Area::Holding, 0, kind)
    }

    #[test]
    fn known_bytes_for_each_order() {
        let float = point(DataType::Float32);
        let expected = [
            (Order::Abcd, vec![0x4146, 0x6666]),
            (Order::Cdab, vec![0x6666, 0x4146]),
            (Order::Badc, vec![0x4641, 0x6666]),
            (Order::Dcba, vec![0x6666, 0x4641]),
        ];
        for (order, words) in expected {
            assert_eq!(encode_with(&float, order, &Value::Float(12.4), &[]), Ok(words.clone()), "{order:?}");
            assert_eq!(decode_with(&float, order, &words), Value::Float(12.4), "{order:?}");
        }
        let long = point(DataType::Uint64);
        let value = Value::Uint(0x0102_0304_0506_0708);
        assert_eq!(
            encode_with(&long, Order::Cdab, &value, &[]),
            Ok(vec![0x0708, 0x0506, 0x0304, 0x0102])
        );
        assert_eq!(
            encode_with(&long, Order::Badc, &value, &[]),
            Ok(vec![0x0201, 0x0403, 0x0605, 0x0807])
        );
        assert_eq!(
            encode_with(&point(DataType::Uint16), Order::Ba, &Value::Int(0x0102), &[]),
            Ok(vec![0x0201])
        );
    }

    #[test]
    fn limits_round_trip_in_every_order() {
        for kind in [
            DataType::Int16,
            DataType::Uint16,
            DataType::Int32,
            DataType::Uint32,
            DataType::Int64,
            DataType::Uint64,
        ] {
            let (min, max) = kind.int_range().unwrap();
            for order in [Order::Ab, Order::Ba, Order::Abcd, Order::Cdab, Order::Badc, Order::Dcba] {
                for raw in [min, max, 0, 1, max / 3] {
                    let value = Value::from_i128(raw);
                    let words = encode_with(&point(kind), order, &value, &[]).unwrap();
                    assert_eq!(decode_with(&point(kind), order, &words).as_i128(), Some(raw), "{kind:?} {order:?}");
                }
            }
            assert!(encode_with(&point(kind), Order::Abcd, &Value::Float(1.5), &[]).is_err());
            if kind != DataType::Uint64 && kind != DataType::Int64 {
                assert!(encode_with(&point(kind), Order::Abcd, &Value::from_i128(max + 1), &[]).is_err());
            }
        }
        for value in [0.0, -1.5, 1e300] {
            let words = encode_with(&point(DataType::Float64), Order::Dcba, &Value::Float(value), &[]).unwrap();
            assert_eq!(decode_with(&point(DataType::Float64), Order::Dcba, &words), Value::Float(value));
        }
    }

    #[test]
    fn scaled_values_are_tidy() {
        let mut voltage = point(DataType::Uint16);
        voltage.scale = 0.1;
        assert_eq!(decode_with(&voltage, Order::Ab, &[2201]).to_string(), "220.1");
        assert_eq!(encode_with(&voltage, Order::Ab, &Value::Float(220.1), &[]), Ok(vec![2201]));
        assert!(encode_with(&voltage, Order::Ab, &Value::Float(6553.6), &[]).is_err());
        voltage.offset = -40.0;
        assert_eq!(decode_with(&voltage, Order::Ab, &[653]).to_string(), "25.3");
    }

    #[test]
    fn eight_bit_points_keep_the_other_byte() {
        let mut high = point(DataType::Int8);
        high.byte = Some(ByteSlot::High);
        assert_eq!(encode_with(&high, Order::Ab, &Value::Int(-1), &[0x1234]), Ok(vec![0xff34]));
        assert_eq!(decode_with(&high, Order::Ab, &[0xff34]), Value::Int(-1));
        assert_eq!(decode_with(&point(DataType::Uint8), Order::Ab, &[0xff34]), Value::Int(0x34));
    }

    #[test]
    fn strings_pad_and_swap() {
        let mut text = point(DataType::String);
        text.length = Some(5);
        let words = encode_with(&text, Order::Ba, &Value::Text("PM1".into()), &[]).unwrap();
        assert_eq!(words, vec![0x4d50, 0x0031, 0]);
        assert_eq!(decode_with(&text, Order::Ba, &words), Value::Text("PM1".into()));
        assert!(encode_with(&text, Order::Ab, &Value::Text("PM1000".into()), &[]).is_err());
    }
}
