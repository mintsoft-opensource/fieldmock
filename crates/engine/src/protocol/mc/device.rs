//! 디바이스 이름, 코드, 번호 진법

use crate::bank::Slot;

const MAX_NUMBER: u32 = 0xFF_FFFF;

#[derive(Debug, PartialEq, Eq)]
pub struct Device {
    pub name: &'static str,
    pub code: u8,
    pub bits: bool,
    /// 사람이 적는 번호의 진법
    pub radix: u32,
    /// ASCII 프레임에 실리는 번호의 진법. ZR 만 표기(10진)와 다르다
    pub wire_radix: u32,
}

const fn device(name: &'static str, code: u8, bits: bool, radix: u32, wire_radix: u32) -> Device {
    Device {
        name,
        code,
        bits,
        radix,
        wire_radix,
    }
}

/// 두 글자 이름을 먼저 둔다.
const DEVICES: [Device; 11] = [
    device("SM", 0x91, true, 10, 10),
    device("SD", 0xA9, false, 10, 10),
    device("ZR", 0xB0, false, 10, 16),
    device("D", 0xA8, false, 10, 10),
    device("W", 0xB4, false, 16, 16),
    device("R", 0xAF, false, 10, 10),
    device("M", 0x90, true, 10, 10),
    device("X", 0x9C, true, 16, 16),
    device("Y", 0x9D, true, 16, 16),
    device("B", 0xA0, true, 16, 16),
    device("L", 0x92, true, 10, 10),
];

pub fn by_code(code: u32) -> Option<&'static Device> {
    DEVICES.iter().find(|device| u32::from(device.code) == code)
}

pub fn by_name(name: &str) -> Option<&'static Device> {
    DEVICES.iter().find(|device| device.name == name)
}

impl Device {
    pub fn show(&self, number: u32) -> String {
        if self.radix == 16 {
            format!("{}{number:X}", self.name)
        } else {
            format!("{}{number}", self.name)
        }
    }
}

#[derive(Debug)]
pub struct Address {
    pub device: &'static Device,
    pub number: u32,
    pub bit: Option<u8>,
}

impl Address {
    pub fn slot(&self) -> Slot {
        let space = u16::from(self.device.code);
        let slot = if self.device.bits {
            Slot::bit(space, self.number)
        } else {
            Slot::word(space, self.number)
        };
        self.bit.map_or(slot, |bit| slot.bit_of(bit))
    }

    pub fn shift(&self, by: i64) -> Option<String> {
        let number = i64::from(self.number).checked_add(by)?;
        let number = u32::try_from(number).ok().filter(|number| *number <= MAX_NUMBER)?;
        let bit = self.bit.map(|bit| format!(".{bit:X}")).unwrap_or_default();
        Some(self.device.show(number) + &bit)
    }
}

pub fn parse(at: &str) -> Result<Address, String> {
    let text = at.trim().to_ascii_uppercase();
    let (device, rest) = DEVICES
        .iter()
        .find_map(|device| Some((device, text.strip_prefix(device.name)?)))
        .ok_or_else(|| format!("\"{at}\" does not start with a device: D, W, R, ZR, M, X, Y, B, L, SM or SD"))?;
    let (digits, bit) = match rest.split_once('.') {
        Some((digits, bit)) => (digits, Some(bit)),
        None => (rest, None),
    };
    let base = if device.radix == 16 { "hexadecimal" } else { "decimal" };
    let number = Some(digits)
        .filter(|digits| !digits.starts_with('+'))
        .and_then(|digits| u32::from_str_radix(digits, device.radix).ok())
        .filter(|number| *number <= MAX_NUMBER)
        .ok_or_else(|| format!("\"{at}\": {} needs a {base} number", device.name))?;
    let bit = match bit {
        None => None,
        Some(_) if device.bits => return Err(format!("\"{at}\": {} is a bit device already", device.name)),
        Some(bit) => match bit.as_bytes() {
            [digit] if digit.is_ascii_hexdigit() => char::from(*digit).to_digit(16).map(|bit| bit as u8),
            _ => return Err(format!("\"{at}\": the bit is one hexadecimal digit, 0 to F")),
        },
    };
    Ok(Address { device, number, bit })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_numbers_use_the_radix_of_the_device() {
        let place = |at: &str| parse(at).map(|address| (address.device.code, address.number, address.bit));
        assert_eq!(place("D100"), Ok((0xA8, 100, None)));
        assert_eq!(place("x1f"), Ok((0x9C, 0x1F, None)));
        assert_eq!(place("Y10"), Ok((0x9D, 16, None)));
        assert_eq!(place("B1A0"), Ok((0xA0, 0x1A0, None)));
        assert_eq!(place(" W1A0 "), Ok((0xB4, 0x1A0, None)));
        assert_eq!(place("ZR100"), Ok((0xB0, 100, None)));
        assert_eq!(place("SM400"), Ok((0x91, 400, None)));
        assert_eq!(place("D50.A"), Ok((0xA8, 50, Some(10))));
        for bad in [
            "",
            "D",
            "D1F",
            "Q1",
            "M10.1",
            "D1.10",
            "D1.",
            "D-1",
            "D+1",
            "D16777216",
            "X1G",
            "한1",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn shifting_keeps_the_radix() {
        let shift = |at: &str, by| parse(at).unwrap().shift(by);
        assert_eq!(shift("X1F", 1).as_deref(), Some("X20"));
        assert_eq!(shift("D9", 1).as_deref(), Some("D10"));
        assert_eq!(shift("D50.A", -1).as_deref(), Some("D49.A"));
        assert_eq!(shift("D0", -1), None);
    }
}
