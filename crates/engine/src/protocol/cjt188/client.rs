//! CJ/T 188 의 주국이 보내는 요청과 받은 응답. 프레임을 주고받는 것은 DL/T 645 와 같다.

use fieldmock_core::{Point, Value};

use super::{CLOCK, METERING, PRESET, Shape, Step, UNITS, bcd, code_of, field, layout, unit_of};
use crate::client::Failure;

pub(crate) use super::kind;

const READ: u8 = 0x01;
const WRITE: u8 = 0x04;

/// 제어 코드와 데이터. 순번 자리는 `seal` 이 채운다
pub fn read() -> Vec<u8> {
    vec![READ, METERING[0], METERING[1], 0]
}

/// 표준에 쓰는 방법이 있는 것은 시각과 누적 유량뿐이다
pub fn writable(point: &Point, kind: u8) -> bool {
    place(point, kind).is_ok_and(|(index, shape)| shape == Shape::Time || index == flow(kind))
}

fn flow(kind: u8) -> usize {
    if kind >> 4 == 2 { 4 } else { 0 }
}

pub const OTHER_UNIT: &str = "the meter counts in";

fn place(point: &Point, kind: u8) -> Result<(usize, Shape), String> {
    let index = field(&point.at).ok_or("not a field of 901F")?;
    let shape = layout(kind).get(index).ok_or("this meter type has no such field")?;
    Ok((index, *shape))
}

pub fn write(point: &Point, value: &Value, kind: u8) -> Result<Vec<u8>, String> {
    let (_, shape) = place(point, kind)?;
    let raw = value.as_i128().ok_or("the value is not a number")?;
    let (id, size, unit) = match shape {
        Shape::Amount(unit) => (PRESET, 4, Some(unit_of(point, unit))),
        _ => (CLOCK, 7, None),
    };
    let digits = bcd::encode(raw, size);
    if bcd::decode_unsigned(&digits) != Some(raw) {
        return Err(format!("{}: the value is too large for {}", point.name, point.at.trim()));
    }
    Ok([&[WRITE, id[0], id[1], 0][..], &digits, unit.as_slice()].concat())
}

pub fn seal(kind: u8, address: &[u8], serial: u8, request: &[u8]) -> Vec<u8> {
    let mut data = request[1..].to_vec();
    data[2] = serial;
    super::seal(kind, address, request[0], &data)
}

pub fn parse(bytes: &[u8]) -> Step {
    super::parse(bytes)
}

/// 응답 프레임의 데이터. 이 요청의 응답이 아니면 `None`
pub fn open(frame: &[u8], address: &[u8], serial: u8, request: &[u8]) -> Option<Result<Vec<u8>, Failure>> {
    let data = &frame[11..frame.len() - 2];
    let control = frame[9];
    if frame[2..9] != *address || control & 0x9f != request[0] | 0x80 {
        return None;
    }
    if control & 0x40 != 0 {
        return (data.first() == Some(&serial)).then(|| Err(Failure::Exception(control.into())));
    }
    let rest = data.strip_prefix(&[request[1], request[2], serial])?;
    Some(Ok(rest.to_vec()))
}

pub fn value(data: &[u8], point: &Point, kind: u8) -> Result<Value, Failure> {
    let (index, shape) = place(point, kind).map_err(|_| Failure::Unmapped)?;
    let layout = layout(kind);
    let sizes = || layout.iter().map(|shape| shape.size());
    if data.len() != sizes().sum::<usize>() {
        return Err(Failure::WrongType);
    }
    let start: usize = sizes().take(index).sum();
    let bytes = &data[start..start + shape.size()];
    if let (Shape::Amount(_), Some(wanted)) = (shape, code_of(&point.unit))
        && bytes[4] != wanted
    {
        let unit = UNITS.iter().find(|unit| code_of(unit) == Some(bytes[4]));
        let unit = unit.map_or_else(|| format!("unit {:02X}", bytes[4]), ToString::to_string);
        return Err(Failure::Io(format!("{OTHER_UNIT} {unit}, not {}", point.unit.trim())));
    }
    let raw = match shape {
        Shape::Status => Some(i128::from(bytes[0]) | i128::from(bytes[1]) << 8),
        Shape::Amount(_) => digits(point, &bytes[..4]),
        _ => digits(point, bytes),
    };
    raw.map(Value::from_i128).ok_or(Failure::WrongType)
}

fn digits(point: &Point, bytes: &[u8]) -> Option<i128> {
    use fieldmock_core::DataType::{Int8, Int16, Int32, Int64};
    if matches!(point.data_type, Int8 | Int16 | Int32 | Int64) {
        bcd::decode_signed(bytes)
    } else {
        bcd::decode_unsigned(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_match_the_published_example() {
        let address = [0x44, 0x33, 0x22, 0x11, 0x00, 0x33, 0x78];
        let request = seal(0x10, &address, 0, &read());
        let published = [
            0x68, 0x10, 0x44, 0x33, 0x22, 0x11, 0x00, 0x33, 0x78, 0x01, 0x03, 0x1f, 0x90, 0x00, 0x80, 0x16,
        ];
        assert_eq!(request, published);
        assert_eq!(open(&published, &address, 0, &read()), None, "an echo is not a reply");
    }

    #[test]
    fn a_meter_that_counts_in_another_unit_is_told() {
        let point: Point =
            serde_json::from_value(serde_json::json!({"name": "p", "at": "901F.0", "type": "uint32", "unit": "m3"})).unwrap();
        let size: usize = layout(0x10).iter().map(|shape| shape.size()).sum();
        let mut data = vec![0; size];
        (data[0], data[4]) = (0x12, 0x2c);
        assert_eq!(value(&data, &point, 0x10), Ok(Value::from_i128(12)));
        data[4] = 0x29;
        assert_eq!(value(&data, &point, 0x10), Err(Failure::Io("the meter counts in L, not m3".into())));
    }
}
