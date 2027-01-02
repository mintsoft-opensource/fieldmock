//! 1류 자료 (Q/GDW 376.1-2009 5.12)와 부속서 A 의 자료 형식

use std::collections::HashMap;

use fieldmock_core::{DataType, Point};

use crate::bank::Bank;
use crate::protocol::dlt698::clock::{Moment, bcd};

/// 부속서 A 의 BCD 수치 형식: 바이트 수, 소수 자리, 부호 유무
#[derive(Clone, Copy, Debug, PartialEq)]
struct Format {
    bytes: usize,
    decimals: i32,
    signed: bool,
}

const fn format(bytes: usize, decimals: i32, signed: bool) -> Format {
    Format { bytes, decimals, signed }
}

const PERCENT: Format = format(2, 1, true); // A.5
const VOLTAGE: Format = format(2, 1, false); // A.7
const POWER: Format = format(3, 4, true); // A.9
const REACTIVE_ENERGY: Format = format(4, 2, false); // A.11
const ACTIVE_ENERGY: Format = format(5, 4, false); // A.14
const CURRENT: Format = format(3, 3, true); // A.25

/// 값이 없는 자리는 EE 로 채운다
const MISSING: u8 = 0xee;

impl Format {
    /// 낮은 바이트 먼저인 BCD. 음수는 맨 윗비트로 적는다. 담을 수 없으면 `None`.
    fn encode(self, value: f64) -> Option<Vec<u8>> {
        let digits = (value.abs() * 10f64.powi(self.decimals)).round();
        let room = 10f64.powi(self.bytes as i32 * 2) * if self.signed { 0.8 } else { 1.0 };
        let negative = value < 0.0 && digits > 0.0;
        if digits.is_nan() || digits >= room || (negative && !self.signed) {
            return None;
        }
        let mut rest = digits as u64;
        let mut out: Vec<u8> = (0..self.bytes)
            .map(|_| {
                let byte = bcd((rest % 100) as u8);
                rest /= 100;
                byte
            })
            .collect();
        if negative {
            *out.last_mut()? |= 0x80;
        }
        Some(out)
    }
}

impl Format {
    fn decode(self, bytes: &[u8]) -> Option<f64> {
        let mut bytes = bytes.to_vec();
        let negative = self.signed && *bytes.last()? & 0x80 != 0;
        if self.signed {
            *bytes.last_mut()? &= 0x7f;
        }
        let digits = bytes.iter().rev().try_fold(0u64, |sum, byte| {
            (byte >> 4 < 10 && byte & 15 < 10).then(|| sum * 100 + u64::from(byte >> 4) * 10 + u64::from(byte & 15))
        })?;
        let value = digits as f64 / 10f64.powi(self.decimals);
        Some(if negative { -value } else { value })
    }
}

/// 표시 다음에 온 자료에서 값 하나를 꺼낸다. 단말에 없는 값(EE)이면 안쪽이 `None` 이다.
pub fn find((kind, _, field): Key, data: &[u8]) -> Option<Option<f64>> {
    let rest = data.get(5..)?;
    let (tariffs, rest) = if kind == 25 { (0, rest) } else { (*rest.first()?, &rest[1..]) };
    let formats = fields(kind, tariffs.min(12).into());
    // 요율 수가 적은 단말에는 그 순번의 값이 없다
    let Some(format) = formats.get(usize::from(field)) else {
        return Some(None);
    };
    let start: usize = formats[..usize::from(field)].iter().map(|format| format.bytes).sum();
    let bytes = rest.get(start..start + format.bytes)?;
    if bytes.iter().all(|byte| *byte == MISSING) {
        return Some(None);
    }
    format.decode(bytes).map(Some)
}

/// 항목 주소 `0C.F25.P1.0` 의 정보 종류, 측정점, 값 순번
pub type Key = (u8, u16, u16);

const CLOCK: u8 = 2;

fn supported(kind: u8) -> bool {
    matches!(kind, 25 | 33 | 34 | 129..=136)
}

/// 검침 시각과 요율 수를 뺀 값들의 형식
fn fields(kind: u8, tariffs: usize) -> Vec<Format> {
    let each = |blocks: &[Format]| blocks.iter().flat_map(|format| vec![*format; tariffs + 1]).collect();
    match kind {
        25 => [(POWER, 8), (PERCENT, 4), (VOLTAGE, 3), (CURRENT, 4), (POWER, 4)]
            .iter()
            .flat_map(|(format, count)| vec![*format; *count])
            .collect(),
        33 | 34 => each(&[ACTIVE_ENERGY, REACTIVE_ENERGY, REACTIVE_ENERGY, REACTIVE_ENERGY]),
        129 | 131 => each(&[ACTIVE_ENERGY]),
        130 | 132..=136 => each(&[REACTIVE_ENERGY]),
        _ => Vec::new(),
    }
}

pub fn key(point: &Point) -> Result<Key, String> {
    let text = point.at.trim().to_ascii_uppercase();
    let wrong = || format!("{text} is not an address such as 0C.F25.P1.0");
    let parts: Vec<&str> = text.split('.').collect();
    let (afn, kind, pn, field) = match parts[..] {
        [afn, kind, pn] => (afn, kind, pn, "0"),
        [afn, kind, pn, field] => (afn, kind, pn, field),
        _ => return Err(wrong()),
    };
    let number = |text: &str| text.parse::<u16>().ok().filter(|_| text.bytes().all(|byte| byte.is_ascii_digit()));
    let kind = kind.strip_prefix('F').and_then(number).ok_or_else(wrong)?;
    let pn = pn.strip_prefix('P').and_then(number).ok_or_else(wrong)?;
    let field = number(field).ok_or_else(wrong)?;
    if afn != "0C" {
        return Err("only class 1 data (AFN 0C) is supported".into());
    }
    let kind = u8::try_from(kind)
        .ok()
        .filter(|kind| supported(*kind))
        .ok_or("supported: F25, F33, F34 and F129-F136 (F2, the clock, needs no point)")?;
    if !(1..=2040).contains(&pn) {
        return Err("the measuring point must be P1-P2040".into());
    }
    let count = fields(kind, 12).len();
    if usize::from(field) >= count {
        return Err(format!("F{kind} has at most {count} values, numbered from 0"));
    }
    if point.data_type == DataType::String {
        return Err("this data is a number, not a string".into());
    }
    Ok((kind, pn, field))
}

/// 요청 하나 동안 쓰는 주소 → 항목 순번
pub fn index(bank: &Bank) -> HashMap<Key, usize> {
    let points = bank.map.points.iter().enumerate().rev();
    points.filter_map(|(row, point)| Some((key(point).ok()?, row))).collect()
}

/// (Fn, pn) 하나의 자료. 그 측정점에 항목이 하나도 없으면 `None`.
pub fn read(bank: &Bank, index: &HashMap<Key, usize>, (pn, kind): (u16, u8), tariffs: u8, now: Moment) -> Option<Vec<u8>> {
    let time = [now.minute, now.hour, now.day, now.month, (now.year % 100) as u8].map(bcd);
    if kind == CLOCK && pn == 0 {
        // A.1: 초, 분, 시, 일, 요일(1-7)·월, 년
        let weekday = if now.weekday == 0 { 7 } else { now.weekday };
        let [minute, hour, day, month, year] = time;
        return Some(vec![bcd(now.second), minute, hour, day, weekday << 5 | month, year]);
    }
    let mut out = time.to_vec();
    if kind != 25 {
        out.push(tariffs);
    }
    let mut any = false;
    for (field, format) in (0..).zip(fields(kind, tariffs.into())) {
        let point = index.get(&(kind, pn, field)).and_then(|row| bank.map.points.get(*row));
        any |= point.is_some();
        let value = point
            .and_then(|point| bank.value(point).as_f64())
            .and_then(|value| format.encode(value));
        out.extend(value.unwrap_or_else(|| vec![MISSING; format.bytes]));
    }
    any.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_use_the_formats_of_annex_a() {
        assert_eq!(POWER.encode(12.3456), Some(vec![0x56, 0x34, 0x12]));
        assert_eq!(POWER.encode(-1.5), Some(vec![0x00, 0x50, 0x81]));
        assert_eq!(POWER.encode(80.0), None);
        assert_eq!(VOLTAGE.encode(242.7), Some(vec![0x27, 0x24]));
        assert_eq!(VOLTAGE.encode(-1.0), None);
        assert_eq!(VOLTAGE.encode(f64::NAN), None);
        assert_eq!(PERCENT.encode(100.0), Some(vec![0x00, 0x10]));
        assert_eq!(CURRENT.encode(5.125), Some(vec![0x25, 0x51, 0x00]));
        assert_eq!(REACTIVE_ENERGY.encode(4000.0), Some(vec![0, 0, 0x40, 0]));
        assert_eq!(ACTIVE_ENERGY.encode(2412.95), Some(vec![0x00, 0x95, 0x12, 0x24, 0x00]));
        assert_eq!(ACTIVE_ENERGY.encode(1e6), None);
    }

    #[test]
    fn addresses_name_a_kind_a_point_and_a_value() {
        let parse = |at: &str| key(&Point::tag("p", at, DataType::Float64));
        assert_eq!(parse("0C.F25.P1.0"), Ok((25, 1, 0)));
        assert_eq!(parse("0c.f129.p2040"), Ok((129, 2040, 0)));
        for bad in [
            "",
            "0C",
            "0C.F25",
            "0D.F25.P1",
            "0C.F1.P1",
            "0C.F25.P0",
            "0C.F25.P2041",
            "0C.F25.P1.23",
            "0C.F+25.P1",
            "0C.F25.P1.0.0",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(key(&Point::tag("p", "0C.F25.P1", DataType::String)).is_err());
    }
}
