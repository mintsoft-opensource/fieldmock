//! 링크 계층 (DL/T 698.45-2017 5장): `68 L C SA CA HCS … FCS 16`

use super::stream::Look;

/// 받아들이고 보내는 APDU 의 최대 길이. CONNECT 응답에서 알린다.
pub const MAX_APDU: usize = 2048;
const MAX_LENGTH: usize = MAX_APDU + 32;

const FROM_SERVER: u8 = 0x80;
pub const BY_CLIENT: u8 = 0x40;
const FRAGMENT: u8 = 0x20;
const SCRAMBLED: u8 = 0x08;
pub const LINK: u8 = 1;
pub const DATA: u8 = 3;

/// 부속서 A 의 CRC-16 (초기값·최종 반전 FFFF, 뒤집은 다항식 8408)
pub fn crc(bytes: &[u8]) -> u16 {
    !bytes.iter().fold(0xffff, |crc, byte| {
        (0..8).fold(
            crc ^ u16::from(*byte),
            |crc, _| if crc & 1 == 1 { crc >> 1 ^ 0x8408 } else { crc >> 1 },
        )
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub control: u8,
    /// 주소 종류: 0 단일, 1 와일드카드, 2 그룹, 3 방송
    pub kind: u8,
    pub logical: u8,
    /// 서버 주소. 낮은 자리가 앞에 온다
    pub server: Vec<u8>,
    pub client: u8,
    pub apdu: Vec<u8>,
}

fn checked(bytes: &[u8], end: usize) -> Option<bool> {
    let sum = bytes.get(end..end + 2)?;
    Some(crc(bytes.get(1..end)?).to_le_bytes() == sum)
}

/// 머리의 길이(HCS 앞까지)와 프레임 전체 길이
fn measure(bytes: &[u8]) -> Option<(usize, usize)> {
    let length = usize::from(u16::from_le_bytes([*bytes.get(1)?, *bytes.get(2)?]));
    let head = usize::from(bytes.get(4)? & 0x0f) + 7;
    Some((head, length + 2))
}

pub fn look(bytes: &[u8]) -> Look {
    if bytes.first() != Some(&0x68) {
        return Look::Bad;
    }
    if let (Some(low), Some(high)) = (bytes.get(1), bytes.get(2))
        && !(10..=MAX_LENGTH).contains(&usize::from(u16::from_le_bytes([*low, *high])))
    {
        return Look::Bad;
    }
    let Some((head, total)) = measure(bytes) else { return Look::More };
    if head + 5 > total {
        return Look::Bad;
    }
    match checked(bytes, head) {
        None => return Look::More,
        Some(false) => return Look::Bad,
        Some(true) => {}
    }
    match (checked(bytes, total - 3), bytes.get(total - 1)) {
        (Some(true), Some(0x16)) => Look::Frame(total),
        (_, None) => Look::More,
        _ => Look::Bad,
    }
}

impl Frame {
    /// `look` 이 통과시킨 프레임을 푼다.
    pub fn parse(bytes: &[u8]) -> Option<Frame> {
        let (head, total) = measure(bytes)?;
        let control = *bytes.get(3)?;
        let flags = *bytes.get(4)?;
        let shift = if control & SCRAMBLED != 0 { 0x33 } else { 0 };
        Some(Frame {
            control,
            kind: flags >> 6,
            logical: flags >> 4 & 3,
            server: bytes.get(5..head - 1)?.to_vec(),
            client: *bytes.get(head - 1)?,
            apdu: bytes
                .get(head + 2..total.checked_sub(3)?)?
                .iter()
                .map(|byte| byte.wrapping_sub(shift))
                .collect(),
        })
    }

    pub fn build(&self) -> Vec<u8> {
        let shift = if self.control & SCRAMBLED != 0 { 0x33 } else { 0 };
        let count = self.server.len().clamp(1, 16);
        let mut out = vec![0x68];
        out.extend(((count + 9 + self.apdu.len()) as u16).to_le_bytes());
        out.extend([self.control, self.kind << 6 | (self.logical & 3) << 4 | (count - 1) as u8]);
        out.extend(self.server.iter().take(count));
        out.push(self.client);
        out.extend(crc(out.get(1..).unwrap_or_default()).to_le_bytes());
        out.extend(self.apdu.iter().map(|byte| byte.wrapping_add(shift)));
        out.extend(crc(out.get(1..).unwrap_or_default()).to_le_bytes());
        out.push(0x16);
        out
    }

    pub fn is_from_client(&self) -> bool {
        self.control & FROM_SERVER == 0
    }

    pub fn is_fragment(&self) -> bool {
        self.control & FRAGMENT != 0
    }

    pub fn function(&self) -> u8 {
        self.control & 7
    }

    /// 단일 주소는 그대로, 와일드카드 주소는 `A` 자리를 아무 숫자로 보고 비교한다. 그룹과 방송에는 답하지 않는다.
    pub fn is_for(&self, address: &[u8]) -> bool {
        let same = |a: u8, b: u8| a == b || (self.kind == 1 && a == 0xa);
        self.kind < 2
            && self.server.len() == address.len()
            && self
                .server
                .iter()
                .zip(address)
                .all(|(a, b)| same(a >> 4, b >> 4) && same(a & 15, b & 15))
    }

    pub fn reply(&self, address: &[u8], apdu: Vec<u8>) -> Frame {
        Frame {
            control: FROM_SERVER | self.control,
            kind: 0,
            server: address.to_vec(),
            apdu,
            ..*self
        }
    }

    /// 서버가 먼저 보내는 링크 관리 프레임 (로그인·심박)
    pub fn link(address: &[u8], apdu: Vec<u8>) -> Frame {
        Frame {
            control: FROM_SERVER | LINK,
            kind: 0,
            logical: 0,
            server: address.to_vec(),
            client: 0,
            apdu,
        }
    }
}

/// 짝수 자리의 십진 주소를 전송 순서(낮은 자리 먼저)의 BCD 로
pub fn address(text: &str) -> Result<Vec<u8>, String> {
    let digits = text.as_bytes();
    if digits.is_empty() || digits.len() > 32 || digits.len() % 2 == 1 || !digits.iter().all(u8::is_ascii_digit) {
        return Err("the server address must be 2-32 decimal digits, an even count".into());
    }
    Ok(digits
        .rchunks(2)
        .map(|pair| pair.iter().fold(0, |byte, digit| byte << 4 | (digit - b'0')))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 5장의 프레임 형식, 부속서 A 의 CRC, 부속서 D.1 의 주소(201605190907), D.3.1 의 APDU
    const GET: [u8; 25] = [
        0x68, 0x17, 0x00, 0x43, 0x05, 0x07, 0x09, 0x19, 0x05, 0x16, 0x20, 0x00, 0x15, 0x60, 0x05, 0x01, 0x01, 0x40, 0x01, 0x02, 0x00, 0x00,
        0xc6, 0x07, 0x16,
    ];

    #[test]
    fn the_checksum_matches_the_reference_value() {
        assert_eq!(crc(b"123456789"), 0x906e);
    }

    #[test]
    fn a_get_frame_parses_and_builds_to_the_same_bytes() {
        assert_eq!(look(&GET), Look::Frame(25));
        let frame = Frame::parse(&GET).unwrap();
        assert_eq!(frame.apdu, [5, 1, 1, 0x40, 1, 2, 0, 0]);
        assert_eq!(frame.server, address("201605190907").unwrap());
        assert!(frame.is_from_client() && frame.is_for(&frame.server) && frame.function() == DATA);
        assert_eq!(frame.build(), GET);
    }

    #[test]
    fn any_damage_or_cut_is_noticed() {
        for end in 0..GET.len() {
            let expected = if end == 0 { Look::Bad } else { Look::More };
            assert_eq!(look(&GET[..end]), expected, "{end}");
        }
        for index in 0..GET.len() {
            let mut bytes = GET;
            bytes[index] ^= 0x10;
            assert_ne!(look(&bytes), Look::Frame(25), "{index}");
        }
        assert_eq!(look(&[0x68, 0, 0]), Look::Bad);
        assert_eq!(look(&[0x68, 0xff, 0xff]), Look::Bad);
        // 주소 길이가 프레임보다 길다
        assert_eq!(look(&[0x68, 10, 0, 0x43, 0x0f]), Look::Bad);
    }

    #[test]
    fn wildcards_match_digit_by_digit() {
        let mut frame = Frame::parse(&GET).unwrap();
        let own = frame.server.clone();
        frame.server = vec![0xa7, 0xaa, 0xaa, 0xaa, 0xaa, 0xaa];
        assert!(!frame.is_for(&own));
        frame.kind = 1;
        assert!(frame.is_for(&own));
        frame.server[0] = 0xa8;
        assert!(!frame.is_for(&own));
        frame.server = own.clone();
        frame.kind = 3;
        assert!(!frame.is_for(&own));
        assert!(address("123").is_err() && address("").is_err() && address("12ab").is_err());
    }
}
