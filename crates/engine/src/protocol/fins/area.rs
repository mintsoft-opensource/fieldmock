//! I/O 메모리 영역 코드 (W342 5-2-2, CS/CJ 모드)

use crate::bank::Slot;

const DM: u8 = 0x82;
const AUXILIARY: u8 = 0xB3;
/// A0-A447 은 PLC 가 쓰는 읽기 전용 영역이다
const AUXILIARY_WRITABLE: u32 = 448;

/// 워드 코드가 값 저장소의 공간 번호다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub code: u8,
}

impl Area {
    /// 요청의 영역 코드와 비트 접근인지
    pub fn from_code(code: u8) -> Option<(Area, bool)> {
        let (code, bits) = match code {
            0xB0..=0xB3 | DM | 0xA0..=0xAF | 0x60..=0x68 => (code, false),
            // CJ2 는 EM 뱅크 0-F 의 워드를 50-5F 로도 받는다
            0x50..=0x5F => (code + 0x50, false),
            0x30..=0x33 | 0x02 | 0x20..=0x2F | 0xE0..=0xE8 => (code ^ 0x80, true),
            _ => return None,
        };
        Some((Area { code }, bits))
    }

    /// 이 영역을 비트로 접근하는 코드
    pub fn bit_code(self) -> u8 {
        self.code ^ 0x80
    }

    fn bank(bank: u8) -> Option<Area> {
        match bank {
            0..=0x0F => Some(Area { code: 0xA0 + bank }),
            0x10..=0x18 => Some(Area { code: 0x50 + bank }),
            _ => None,
        }
    }

    pub fn words(self) -> u32 {
        match self.code {
            0xB0 => 6144,
            0xB1 | 0xB2 => 512,
            AUXILIARY => 960,
            _ => 32768,
        }
    }

    pub fn is_locked(self, word: u32) -> bool {
        self.code == AUXILIARY && word < AUXILIARY_WRITABLE
    }

    pub fn show(self, word: u32) -> String {
        match self.code {
            0xB0 => format!("CIO{word}"),
            0xB1 => format!("W{word}"),
            0xB2 => format!("H{word}"),
            AUXILIARY => format!("A{word}"),
            DM => format!("D{word}"),
            code @ 0xA0..=0xAF => format!("E{:X}_{word}", code - 0xA0),
            code => format!("E{:X}_{word}", code.wrapping_sub(0x50)),
        }
    }
}

#[derive(Debug)]
pub struct Address {
    pub area: Area,
    pub word: u32,
    pub bit: Option<u8>,
}

impl Address {
    pub fn slot(&self) -> Slot {
        let slot = Slot::word(self.area.code.into(), self.word);
        let slot = self.bit.map_or(slot, |bit| slot.bit_of(bit));
        if self.area.is_locked(self.word) { slot.locked() } else { slot }
    }

    pub fn shift(&self, by: i64) -> Option<String> {
        let word = u32::try_from(i64::from(self.word).checked_add(by)?).ok()?;
        let bit = self.bit.map(|bit| format!(".{bit:02}")).unwrap_or_default();
        (word < self.area.words()).then(|| self.area.show(word) + &bit)
    }
}

fn digits(text: &str) -> Option<u32> {
    (!text.is_empty() && text.bytes().all(|digit| digit.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

pub fn parse(at: &str) -> Result<Address, String> {
    let text = at.trim().to_ascii_uppercase();
    let (area, rest) = if let Some(rest) = text.strip_prefix('E') {
        let (bank, rest) = rest
            .split_once('_')
            .ok_or_else(|| format!("\"{at}\": an EM address needs its bank, such as E0_200"))?;
        let bank = Some(bank)
            .filter(|bank| !bank.starts_with('+'))
            .and_then(|bank| u8::from_str_radix(bank, 16).ok())
            .and_then(Area::bank)
            .ok_or_else(|| format!("\"{at}\": the EM bank is 0 to 18, hexadecimal"))?;
        (bank, rest)
    } else {
        [("CIO", 0xB0), ("W", 0xB1), ("H", 0xB2), ("A", AUXILIARY), ("D", DM)]
            .into_iter()
            .find_map(|(name, code)| Some((Area { code }, text.strip_prefix(name)?)))
            .ok_or_else(|| format!("\"{at}\" does not start with an area: CIO, W, H, A, D or E<bank>_"))?
    };
    let (word, bit) = match rest.split_once('.') {
        Some((word, bit)) => (word, Some(bit)),
        None => (rest, None),
    };
    let last = area.words() - 1;
    let word = digits(word)
        .filter(|word| *word <= last)
        .ok_or_else(|| format!("\"{at}\": the word is a number from 0 to {last}"))?;
    let bit = match bit {
        None => None,
        Some(bit) => Some(
            digits(bit)
                .filter(|bit| *bit < 16)
                .ok_or_else(|| format!("\"{at}\": the bit is 00 to 15"))? as u8,
        ),
    };
    Ok(Address { area, word, bit })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_name_an_area_a_word_and_a_bit() {
        let place = |at: &str| parse(at).map(|address| (address.area.code, address.word, address.bit));
        assert_eq!(place("D100"), Ok((0x82, 100, None)));
        assert_eq!(place("cio10.03"), Ok((0xB0, 10, Some(3))));
        assert_eq!(place("W511.15"), Ok((0xB1, 511, Some(15))));
        assert_eq!(place("H0"), Ok((0xB2, 0, None)));
        assert_eq!(place("A448"), Ok((0xB3, 448, None)));
        assert_eq!(place("E0_200"), Ok((0xA0, 200, None)));
        assert_eq!(place("EC_1"), Ok((0xAC, 1, None)));
        assert_eq!(place("E18_1"), Ok((0x68, 1, None)));
        for bad in [
            "", "D", "D-1", "D32768", "W512", "CIO1.16", "CIO1.", "E200", "E19_0", "E_1", "T1", "D+1", "한",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(parse("A447").unwrap().slot().locked && !parse("A448").unwrap().slot().locked);
    }

    #[test]
    fn shifting_moves_the_word() {
        let shift = |at: &str, by| parse(at).unwrap().shift(by);
        assert_eq!(shift("CIO10.03", 1).as_deref(), Some("CIO11.03"));
        assert_eq!(shift("E18_9", 1).as_deref(), Some("E18_10"));
        assert_eq!((shift("D0", -1), shift("W511", 1)), (None, None));
    }

    #[test]
    fn area_codes_follow_the_manual() {
        let code = |code| Area::from_code(code).map(|(area, bits)| (area.show(0), bits));
        for (wire, name, bits) in [
            (0x30, "CIO0", true),
            (0xB0, "CIO0", false),
            (0x31, "W0", true),
            (0xB2, "H0", false),
            (0x33, "A0", true),
            (0x02, "D0", true),
            (0x82, "D0", false),
            (0x2F, "EF_0", true),
            (0xA1, "E1_0", false),
            (0x51, "E1_0", false),
            (0xE0, "E10_0", true),
            (0x68, "E18_0", false),
        ] {
            assert_eq!(code(wire), Some((name.into(), bits)), "{wire:02X}");
        }
        assert_eq!((code(0x80), code(0x89), code(0xFF)), (None, None, None));
    }
}
