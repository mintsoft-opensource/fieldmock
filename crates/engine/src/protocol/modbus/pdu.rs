use fieldmock_core::Area;

use crate::bank::Bank;
use crate::fault::{Act, Want};

pub const ILLEGAL_FUNCTION: u8 = 1;
pub const ILLEGAL_ADDRESS: u8 = 2;
pub const ILLEGAL_VALUE: u8 = 3;

fn read(bank: &Bank, area: Area, start: u16, count: u16) -> Result<Vec<u16>, u8> {
    if usize::from(start) + usize::from(count) > 65536 {
        return Err(ILLEGAL_ADDRESS);
    }
    bank.read(area as u16, start.into(), count.into()).map_err(|_| ILLEGAL_ADDRESS)
}

fn write(bank: &mut Bank, area: Area, start: u16, values: &[u16]) -> Result<(), u8> {
    if usize::from(start) + values.len() > 65536 {
        return Err(ILLEGAL_ADDRESS);
    }
    bank.write(area as u16, start.into(), values).map_err(|_| ILLEGAL_ADDRESS)
}

/// 프레임 로그에 쓰는 한 줄 설명
pub fn summary(pdu: &[u8]) -> String {
    let word = |at: usize| pdu.get(at..at + 2).map(|pair| u16::from_be_bytes([pair[0], pair[1]]));
    let Some(function) = pdu.first() else { return "empty".into() };
    match (function, word(1), word(3)) {
        (1..=4 | 15 | 16, Some(start), Some(count)) => format!("FC{function:02} @{start} ×{count}"),
        (5 | 6, Some(start), Some(value)) => format!("FC{function:02} @{start} = {value}"),
        _ => format!("FC{function:02}"),
    }
}

/// 값을 다루는 요청인지
pub fn want(pdu: &[u8]) -> Option<Want> {
    match pdu.first()? {
        1..=4 => Some(Want::Read),
        5 | 6 | 15 | 16 => Some(Want::Write),
        _ => None,
    }
}

/// 거절하는 장애면 답을 정해 둔 예외 코드로 바꾼다
pub fn refuse(act: Act, pdu: &[u8], answer: (Vec<u8>, Option<u8>)) -> (Vec<u8>, Option<u8>) {
    match act {
        Act::Refuse(code) => (vec![pdu.first().copied().unwrap_or(0) | 0x80, code], Some(code)),
        _ => answer,
    }
}

/// 요청 PDU 하나를 처리해 응답 PDU 를 만든다. 오류면 예외 코드도 돌려준다.
pub fn handle(bank: &mut Bank, pdu: &[u8]) -> (Vec<u8>, Option<u8>) {
    match answer(bank, pdu) {
        Ok(reply) => (reply, None),
        Err(code) => (vec![pdu.first().copied().unwrap_or(0) | 0x80, code], Some(code)),
    }
}

fn answer(bank: &mut Bank, pdu: &[u8]) -> Result<Vec<u8>, u8> {
    let function = *pdu.first().ok_or(ILLEGAL_FUNCTION)?;
    let word = |at: usize| {
        pdu.get(at..at + 2)
            .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
            .ok_or(ILLEGAL_VALUE)
    };
    let exact = |length: usize| if pdu.len() == length { Ok(()) } else { Err(ILLEGAL_VALUE) };
    let within = |count: u16, max: u16| if (1..=max).contains(&count) { Ok(()) } else { Err(ILLEGAL_VALUE) };
    match function {
        1 | 2 => {
            exact(5)?;
            let (start, count) = (word(1)?, word(3)?);
            within(count, 2000)?;
            let bits = read(bank, if function == 1 { Area::Coil } else { Area::Discrete }, start, count)?;
            let bytes = pack(&bits);
            Ok([vec![function, bytes.len() as u8], bytes].concat())
        }
        3 | 4 => {
            exact(5)?;
            let (start, count) = (word(1)?, word(3)?);
            within(count, 125)?;
            let words = read(bank, if function == 3 { Area::Holding } else { Area::Input }, start, count)?;
            let bytes: Vec<u8> = words.into_iter().flat_map(u16::to_be_bytes).collect();
            Ok([vec![function, bytes.len() as u8], bytes].concat())
        }
        5 => {
            exact(5)?;
            let on = match word(3)? {
                0xff00 => 1,
                0 => 0,
                _ => return Err(ILLEGAL_VALUE),
            };
            write(bank, Area::Coil, word(1)?, &[on])?;
            Ok(pdu.to_vec())
        }
        6 => {
            exact(5)?;
            write(bank, Area::Holding, word(1)?, &[word(3)?])?;
            Ok(pdu.to_vec())
        }
        15 | 16 => {
            let (start, count) = (word(1)?, word(3)?);
            within(count, if function == 15 { 1968 } else { 123 })?;
            let size = if function == 15 {
                usize::from(count).div_ceil(8)
            } else {
                usize::from(count) * 2
            };
            exact(6 + size)?;
            if usize::from(pdu[5]) != size {
                return Err(ILLEGAL_VALUE);
            }
            let data = &pdu[6..];
            if function == 15 {
                let bits: Vec<u16> = (0..usize::from(count))
                    .map(|bit| u16::from(data[bit / 8] >> (bit % 8) & 1))
                    .collect();
                write(bank, Area::Coil, start, &bits)?;
            } else {
                let words: Vec<u16> = data.chunks(2).map(|pair| u16::from_be_bytes([pair[0], pair[1]])).collect();
                write(bank, Area::Holding, start, &words)?;
            }
            Ok(pdu[..5].to_vec())
        }
        _ => Err(ILLEGAL_FUNCTION),
    }
}

fn pack(bits: &[u16]) -> Vec<u8> {
    bits.chunks(8)
        .map(|chunk| {
            chunk
                .iter()
                .enumerate()
                .fold(0, |byte, (index, bit)| byte | (u8::from(*bit != 0) << index))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use fieldmock_core::{Access, DataType, Map, MapDoc, Point, Unmapped, Value};

    use super::*;

    fn bank(unmapped: Unmapped) -> Bank {
        let mut locked = Point::new("locked", Area::Holding, 2, DataType::Uint16);
        locked.access = Access::R;
        let points = vec![
            Point::new("a", Area::Holding, 0, DataType::Uint16),
            Point::new("b", Area::Holding, 1, DataType::Uint16),
            locked,
            Point::new("c0", Area::Coil, 0, DataType::Bool),
            Point::new("c1", Area::Coil, 1, DataType::Bool),
            Point::new("last", Area::Input, 65535, DataType::Uint16),
        ];
        let MapDoc::Base(mut map) = MapDoc::from_json(serde_json::json!({"id": "m", "name": "m", "points": []})).unwrap() else {
            unreachable!()
        };
        map = Map { points, unmapped, ..map };
        Bank::new(map, false)
    }

    #[test]
    fn answers_every_supported_function() {
        let mut bank = bank(Unmapped::Error);
        assert_eq!(handle(&mut bank, &[16, 0, 0, 0, 2, 4, 0x12, 0x34, 0, 5]).0, [16, 0, 0, 0, 2]);
        assert_eq!(handle(&mut bank, &[3, 0, 0, 0, 2]).0, [3, 4, 0x12, 0x34, 0, 5]);
        assert_eq!(handle(&mut bank, &[6, 0, 1, 0, 9]).0, [6, 0, 1, 0, 9]);
        assert_eq!(handle(&mut bank, &[5, 0, 1, 0xff, 0]).0, [5, 0, 1, 0xff, 0]);
        assert_eq!(handle(&mut bank, &[1, 0, 0, 0, 2]).0, [1, 1, 0b10]);
        assert_eq!(handle(&mut bank, &[15, 0, 0, 0, 2, 1, 0b01]).0, [15, 0, 0, 0, 2]);
        assert_eq!(handle(&mut bank, &[1, 0, 0, 0, 2]).0, [1, 1, 0b01]);
        assert_eq!(handle(&mut bank, &[4, 0xff, 0xff, 0, 1]).0, [4, 2, 0, 0]);
    }

    #[test]
    fn refuses_with_the_right_exception() {
        let mut bank = bank(Unmapped::Error);
        assert_eq!(handle(&mut bank, &[0x2b, 0]).0, [0xab, 1]);
        assert_eq!(handle(&mut bank, &[3, 0, 3, 0, 1]).0, [0x83, 2]);
        assert_eq!(handle(&mut bank, &[6, 0, 2, 0, 1]).0, [0x86, 2]);
        assert_eq!(handle(&mut bank, &[3, 0, 0, 0, 0]).0, [0x83, 3]);
        assert_eq!(handle(&mut bank, &[3, 0, 0, 0, 126]).0, [0x83, 3]);
        assert_eq!(handle(&mut bank, &[4, 0xff, 0xff, 0, 2]).0, [0x84, 2]);
        assert_eq!(handle(&mut bank, &[5, 0, 0, 0x12, 0]).0, [0x85, 3]);
        assert_eq!(handle(&mut bank, &[3, 0]).0, [0x83, 3]);
        assert_eq!(handle(&mut bank, &[16, 0, 0, 0, 2, 2, 0, 1]).0, [0x90, 3]);
    }

    #[test]
    fn a_partly_refused_write_changes_nothing() {
        let mut bank = bank(Unmapped::Error);
        assert_eq!(handle(&mut bank, &[16, 0, 1, 0, 2, 4, 0, 7, 0, 7]).0, [0x90, 2]);
        assert_eq!(handle(&mut bank, &[3, 0, 1, 0, 1]).0, [3, 2, 0, 0]);
    }

    #[test]
    fn unmapped_addresses_can_read_as_zero() {
        let mut bank = bank(Unmapped::Zero);
        assert_eq!(handle(&mut bank, &[3, 0, 50, 0, 1]).0, [3, 2, 0, 0]);
        assert_eq!(handle(&mut bank, &[6, 0, 50, 0, 1]).0, [6, 0, 50, 0, 1]);
        assert_eq!(handle(&mut bank, &[3, 0, 50, 0, 1]).0, [3, 2, 0, 0]);
    }

    #[test]
    fn changing_the_map_keeps_values_by_name() {
        let mut bank = bank(Unmapped::Error);
        bank.hold("a", &Value::Int(500)).unwrap();
        let mut map = bank.map.clone();
        map.points[0].address = 10;
        map.points[0].data_type = DataType::Float32;
        assert!(bank.replace_map(map.clone()).is_empty());
        assert_eq!(bank.value(&map.points[0]), Value::Float(500.0));
        map.points[0].data_type = DataType::Uint8;
        assert_eq!(bank.replace_map(map.clone()), ["a"]);
        assert_eq!(bank.value(&map.points[0]), Value::Int(0));
    }
}
