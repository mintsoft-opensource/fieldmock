//! 요소 식별자와 수치 (SL 651-2014 6.6.3, 부속서 C 표 C.1)

use fieldmock_core::{DataType, Point};

/// 요소 하나를 담는 방식
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// 표 C.1 의 N(D,d): 자릿수와 소수 자릿수
    Digits(u8, u8),
    /// 45: 상태와 경보, 4바이트 HEX
    Status,
    /// F4: 한 시간의 5분 강수량 12개, 0.1 mm, 한 바이트씩
    Rain,
    /// F5–FC: 한 시간의 5분 상대 수위 12개, 0.01 m, 두 바이트씩
    Levels,
}

/// 식별자 (사용자 정의 영역은 FF 뒤에 한 바이트가 더 온다)
pub type Id = [u8; 2];

fn standard(id: u8) -> Option<(u8, u8)> {
    Some(match id {
        0x01 => (8, 2),
        0x02 | 0x03 | 0x0d => (3, 1),
        0x05 | 0x38 | 0x46 | 0x4f | 0x57 => (4, 2),
        0x06 | 0x07 | 0x1a..=0x25 | 0x4b => (5, 1),
        0x08 | 0x48 => (5, 0),
        0x09 | 0x0f | 0x4e | 0x58..=0x5f => (5, 2),
        0x0a | 0x0c | 0x49 => (3, 0),
        0x0b => (1, 0),
        0x0e | 0x4c => (6, 2),
        0x10..=0x18 | 0x35 | 0x47 | 0x4a | 0x70..=0x75 => (4, 1),
        0x19 | 0x33 | 0x34 => (2, 0),
        0x26 => (6, 1),
        0x27..=0x31 | 0x44 => (9, 3),
        0x32 | 0x60..=0x67 => (11, 3),
        0x36 | 0x37 | 0x4d => (5, 3),
        0x39..=0x43 => (7, 3),
        0x50 => (7, 4),
        0x51 => (6, 4),
        0x52..=0x56 => (7, 5),
        0x68..=0x6f => (10, 2),
        _ => return None,
    })
}

/// 표에 없는 요소는 여덟 자리로 보내고 소수 자리는 배율에서 정한다 (0.001 → 3).
fn custom(point: &Point) -> Format {
    let decimals = (0..=7u8).find(|digits| (point.scale * 10f64.powi((*digits).into()) - 1.0).abs() < 1e-9);
    let float = matches!(point.data_type, DataType::Float32 | DataType::Float64);
    Format::Digits(8, if float && point.scale == 1.0 { 2 } else { decimals.unwrap_or(0) })
}

pub fn locate(point: &Point) -> Result<(Id, Format), String> {
    let at = point.at.trim();
    let bytes = u16::from_str_radix(at, 16)
        .ok()
        .filter(|_| at.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .map(u16::to_be_bytes);
    let (id, format) = match (at.len(), bytes) {
        (2, Some([_, 0x45])) => ([0x45, 0], Format::Status),
        (2, Some([_, 0xf4])) => ([0xf4, 0], Format::Rain),
        (2, Some([_, id @ 0xf5..=0xfc])) => ([id, 0], Format::Levels),
        (2, Some([_, id @ 0x76..=0xef])) => ([id, 0], custom(point)),
        (2, Some([_, id])) => match standard(id) {
            Some((digits, decimals)) => ([id, 0], Format::Digits(digits, decimals)),
            None => return Err(format!("{at} is not the identifier of a measured element")),
        },
        (4, Some([0xff, extra])) => ([0xff, extra], custom(point)),
        _ => return Err("the address is an element identifier of 2 hex digits such as 39, or FFxx".into()),
    };
    if point.data_type == DataType::String {
        return Err("an element is a number, not a string".into());
    }
    Ok((id, format))
}

/// 식별자, 자료 정의 바이트(길이와 소수 자리), 값을 덧붙인다.
pub fn write(out: &mut Vec<u8>, id: Id, format: Format, value: f64) {
    out.push(id[0]);
    if id[0] == 0xff {
        out.push(id[1]);
    }
    let (decimals, data) = match format {
        Format::Digits(digits, decimals) => (decimals, bcd(value, digits.into(), decimals)),
        Format::Status => (0, (value as u32).to_be_bytes().to_vec()),
        Format::Rain => (0, [scaled(value, 10.0, 254.0).map_or(0xff, |raw| raw as u8); 12].to_vec()),
        Format::Levels => {
            let raw = scaled(value, 100.0, 65534.0).map_or(0xffff, |raw| raw as u16);
            (0, raw.to_be_bytes().repeat(12))
        }
    };
    out.push(((data.len() as u8) << 3) | decimals);
    out.extend(data);
}

/// 표 C.1 의 주: 담을 수 없는 값은 모두 1 인 "틀린 자료" 로 보낸다.
fn scaled(value: f64, factor: f64, most: f64) -> Option<f64> {
    Some((value * factor).round()).filter(|raw| (0.0..=most).contains(raw))
}

/// 높은 자리 먼저인 BCD. 음수는 앞에 FF 한 바이트를 더 붙인다 (6.6.3.3). 자리가 넘치면 모두 F 로 채운다.
fn bcd(value: f64, digits: usize, decimals: u8) -> Vec<u8> {
    let raw = (value.abs() * 10f64.powi(decimals.into())).round();
    let bytes = digits.div_ceil(2);
    if raw.is_nan() || raw >= 10f64.powi(digits as i32) {
        return vec![0xff; bytes];
    }
    let mut rest = raw as u64;
    let mut out = vec![0; bytes];
    for byte in out.iter_mut().rev() {
        *byte = (((rest / 10 % 10) << 4) | (rest % 10)) as u8;
        rest /= 100;
    }
    if value < 0.0 && raw > 0.0 {
        out.insert(0, 0xff);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(at: &str, value: f64) -> Vec<u8> {
        let (id, format) = locate(&Point::tag("p", at, DataType::Float64)).unwrap();
        let mut out = Vec::new();
        write(&mut out, id, format, value);
        out
    }

    /// 표 26 의 식별자 구조와 표 C.1 의 자릿수
    #[test]
    fn values_carry_their_length_and_decimals() {
        assert_eq!(encoded("20", 0.5), [0x20, 0x19, 0, 0, 5]);
        assert_eq!(encoded("39", 0.127), [0x39, 0x23, 0, 0, 1, 0x27]);
        assert_eq!(encoded("38", 11.15), [0x38, 0x12, 0x11, 0x15]);
        assert_eq!(encoded("27", 43.2), [0x27, 0x2b, 0, 0, 4, 0x32, 0]);
        assert_eq!(encoded("45", 4.0), [0x45, 0x20, 0, 0, 0, 4]);
        // 6.6.3.3 a) 음수는 앞에 FF, 자릿수가 홀수면 FF0
        assert_eq!(encoded("02", -5.6), [0x02, 0x19, 0xff, 0x00, 0x56]);
        assert_eq!(encoded("35", -12.3), [0x35, 0x19, 0xff, 0x01, 0x23]);
        assert_eq!(encoded("38", 100.0), [0x38, 0x12, 0xff, 0xff]);
        assert_eq!(encoded("ff05", 1.25), [0xff, 0x05, 0x22, 0, 0, 1, 0x25]);
        // 표 C.1 의 F4, F5
        assert_eq!(encoded("F4", 1.2), [vec![0xf4, 0x60], vec![12; 12]].concat());
        assert_eq!(encoded("F5", 1.07), [vec![0xf5, 0xc0], [0, 0x6b].repeat(12)].concat());
        assert_eq!(encoded("F5", -1.0)[2..], [0xff; 24]);
    }

    #[test]
    fn only_measured_elements_have_an_address() {
        for bad in ["", "3", "039", "F0", "F1", "F3", "FD", "04", "FF", "FE01", "0x39", "+9", "GG"] {
            assert!(locate(&Point::tag("p", bad, DataType::Float64)).is_err(), "{bad}");
        }
        assert!(locate(&Point::tag("p", "39", DataType::String)).is_err());
        let mut point = Point::tag("p", "80", DataType::Int32);
        point.scale = 0.001;
        assert_eq!(locate(&point), Ok(([0x80, 0], Format::Digits(8, 3))));
    }
}
