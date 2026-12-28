//! 계량기 프로토콜(DL/T 645, CJ/T 188)이 함께 쓰는 압축 BCD. 바이트는 낮은 자리부터 보낸다.

use fieldmock_core::codec::{decode, tidy};
use fieldmock_core::{Point, Value};

use crate::bank::{Bank, Fault};
use crate::workspace::DeviceConfig;

/// `options.address` 의 숫자. `size` 바이트가 되게 앞을 0 으로 채운다. 따옴표 없이 숫자로 적은 것도 받는다.
pub fn station(device: &DeviceConfig, size: usize) -> String {
    let digits = match (device.text("address"), device.number("address")) {
        (Some(text), _) => text.to_string(),
        (None, Some(number)) => format!("{number}"),
        (None, None) => "1".into(),
    };
    format!("{digits:0>width$}", width = size * 2)
}

/// 전송 순서(낮은 자리부터)의 주소
pub fn address(device: &DeviceConfig, size: usize) -> Result<Vec<u8>, String> {
    let digits = station(device, size);
    (digits.len() == size * 2 && digits.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| digits.parse().ok())
        .flatten()
        .map(|number| encode(number, size))
        .ok_or_else(|| format!("the meter address is up to {} decimal digits", size * 2))
}

/// 배율을 풀지 않은 정수. 이 숫자를 그대로 BCD 로 보낸다.
pub fn raw(bank: &Bank, point: &Point) -> Option<i128> {
    let plain = Point {
        scale: 1.0,
        offset: 0.0,
        ..point.clone()
    };
    decode(&bank.map, &plain, &bank.window(point, 0)?).as_i128()
}

/// 통신으로 받은 배율 전의 정수를 쓴다.
pub fn set_raw(bank: &mut Bank, point: &Point, raw: i128) -> Result<(), Fault> {
    let value = if point.is_scaled() {
        Value::Float(tidy(raw as f64 * point.scale + point.offset))
    } else {
        Value::from_i128(raw)
    };
    bank.set(&point.name, &value)
}

/// 자리를 넘으면 계량기처럼 0 부터 다시 센다. 음수는 맨 위 비트를 1 로 한다.
pub fn encode(raw: i128, size: usize) -> Vec<u8> {
    let mut rest = raw.unsigned_abs();
    let mut bytes: Vec<u8> = (0..size)
        .map(|_| {
            let pair = (rest % 100) as u8;
            rest /= 100;
            ((pair / 10) << 4) | (pair % 10)
        })
        .collect();
    if let Some(top) = bytes.last_mut().filter(|_| raw < 0) {
        *top |= 0x80;
    }
    bytes
}

/// 부호 없는 BCD. 9 를 넘는 자리가 있으면 `None`.
pub fn decode_unsigned(bytes: &[u8]) -> Option<i128> {
    bytes.iter().rev().try_fold(0i128, |sum, byte| {
        let (high, low) = (byte >> 4, byte & 15);
        (high < 10 && low < 10)
            .then_some(())
            .and_then(|()| sum.checked_mul(100)?.checked_add(i128::from(high * 10 + low)))
    })
}

/// 맨 위 비트가 부호인 BCD
pub fn decode_signed(bytes: &[u8]) -> Option<i128> {
    let mut bytes = bytes.to_vec();
    let top = bytes.last_mut()?;
    let negative = *top & 0x80 != 0;
    *top &= 0x7f;
    decode_unsigned(&bytes).map(|raw| if negative { -raw } else { raw })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_digits_go_first() {
        assert_eq!(encode(123_456, 4), [0x56, 0x34, 0x12, 0x00]);
        assert_eq!(encode(-2201, 2), [0x01, 0xa2]);
        assert_eq!(encode(12_345, 2), [0x45, 0x23]);
        assert_eq!(decode_unsigned(&[0x56, 0x34, 0x12, 0x00]), Some(123_456));
        assert_eq!(decode_unsigned(&[0x5a]), None);
        assert_eq!(decode_signed(&[0x01, 0xa2]), Some(-2201));
        assert_eq!(decode_signed(&[]), None);
        assert_eq!(decode_unsigned(&[0x99; 200]), None);
    }
}
