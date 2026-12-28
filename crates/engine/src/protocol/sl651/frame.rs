//! HEX/BCD 프레임 (SL 651-2014 6.5, 표 20·21): `7E7E 주소 암호 기능 길이 STX 본문 끝 CRC`

use crate::protocol::dlt698::stream::Look;

/// 길이 필드가 12비트다
pub const MAX_BODY: usize = 4095;
const HEAD: usize = 14;
const STX: u8 = 0x02;
const ETX: u8 = 0x03;
pub const EOT: u8 = 0x04;
pub const ESC: u8 = 0x1b;
const DOWN: u8 = 8;

/// 다항식 X16+X15+X2+1, 초기값 FFFF. 높은 바이트가 먼저 간다
pub fn crc(bytes: &[u8]) -> [u8; 2] {
    bytes
        .iter()
        .fold(0xffffu16, |crc, byte| {
            (0..8).fold(
                crc ^ u16::from(*byte),
                |crc, _| if crc & 1 == 1 { (crc >> 1) ^ 0xa001 } else { crc >> 1 },
            )
        })
        .to_be_bytes()
}

/// 원격 측정소의 주소와 암호
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Site {
    pub centre: u8,
    pub station: [u8; 5],
    pub password: [u8; 2],
}

/// 중심국이 보낸 프레임
#[derive(Debug, PartialEq, Eq)]
pub struct Down<'a> {
    pub site: Site,
    pub function: u8,
    pub body: &'a [u8],
    pub end: u8,
}

fn body_length(bytes: &[u8]) -> Option<usize> {
    let [high, low, start] = *bytes.get(11..HEAD)? else { return None };
    // 여러 패킷으로 나눈 전송(SYN)은 다루지 않는다
    (high >> 4 == DOWN && start == STX).then_some(usize::from(u16::from_be_bytes([high & 15, low])))
}

pub fn look(bytes: &[u8]) -> Look {
    match bytes {
        [0x7e] => return Look::More,
        [0x7e, 0x7e, ..] => {}
        _ => return Look::Bad,
    }
    if bytes.len() < HEAD {
        return Look::More;
    }
    let Some(length) = body_length(bytes) else { return Look::Bad };
    let end = HEAD + length + 1;
    let (Some(covered), Some(sum)) = (bytes.get(..end), bytes.get(end..end + 2)) else {
        return Look::More;
    };
    if crc(covered) == sum { Look::Frame(end + 2) } else { Look::Bad }
}

/// `look` 이 통과시킨 프레임을 푼다.
pub fn parse(bytes: &[u8]) -> Option<Down<'_>> {
    let [_, _, a, b, c, d, e, centre, p, q, function, ..] = *bytes else {
        return None;
    };
    let end = HEAD + body_length(bytes)?;
    Some(Down {
        site: Site {
            centre,
            station: [a, b, c, d, e],
            password: [p, q],
        },
        function,
        body: bytes.get(HEAD..end)?,
        end: *bytes.get(end)?,
    })
}

pub fn build(site: Site, function: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![0x7e, 0x7e, site.centre];
    out.extend(site.station);
    out.extend(site.password);
    out.push(function);
    out.extend((body.len().min(MAX_BODY) as u16).to_be_bytes());
    out.push(STX);
    out.extend(body.iter().take(MAX_BODY));
    out.push(ETX);
    out.extend(crc(&out));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(hex: &str) -> Vec<u8> {
        hex.split_whitespace().map(|byte| u8::from_str_radix(byte, 16).unwrap()).collect()
    }

    /// 표 21 의 배치로 만든 확인 프레임. CRC 는 다른 구현(파이썬)으로 구했다.
    #[test]
    fn a_confirmation_is_parsed_by_table_21() {
        let frame = bytes(CONFIRM);
        assert_eq!(look(&frame), Look::Frame(frame.len()));
        let down = parse(&frame).unwrap();
        assert_eq!(down.site.station, [0, 0x12, 0x34, 0x56, 0x78]);
        assert_eq!((down.site.centre, down.site.password), (1, [0x12, 0x34]));
        assert_eq!((down.function, down.end), (0x30, ESC));
        assert_eq!(down.body, bytes("00 03 59 10 11 15 49 48"));
    }

    const CONFIRM: &str = "7E 7E 00 12 34 56 78 01 12 34 30 80 08 02 00 03 59 10 11 15 49 48 1B 85 D1";

    #[test]
    fn damaged_cut_and_upward_frames_are_not_accepted() {
        let good = bytes(CONFIRM);
        for end in 1..good.len() {
            assert_eq!(look(&good[..end]), Look::More, "{end}");
        }
        for index in 0..good.len() {
            let mut bad = good.clone();
            bad[index] ^= 0x04;
            assert_ne!(look(&bad), Look::Frame(good.len()), "{index}");
        }
        // 공개된 링크 유지 보고: 올라가는 방향이라 받지 않는다
        let up = bytes("7E 7E 01 00 12 34 56 78 12 34 2F 00 08 02 00 03 59 10 11 15 51 11 03 6B CA");
        assert_eq!(look(&up), Look::Bad);
        // 길이 0 과 여러 패킷 전송
        let mut empty = bytes("7E 7E 00 12 34 56 78 01 12 34 37 80 00 02 05");
        empty.extend(crc(&empty));
        assert_eq!(look(&empty), Look::Frame(17));
        assert!(parse(&empty).unwrap().body.is_empty());
        assert_eq!(look(&bytes("7E 7E 00 12 34 56 78 01 12 34 37 80 08 16")), Look::Bad);
    }
}
