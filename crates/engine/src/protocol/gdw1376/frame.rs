//! 링크 계층과 응용 계층의 머리 (Q/GDW 376.1-2009 4.3): `68 L L 68 | C A AFN SEQ 자료 | CS 16`

use crate::protocol::dlt698::stream::Look;

/// 사용자 데이터(C 부터 CS 앞까지)의 최대 길이
pub const MAX_BODY: usize = 4096;
/// 길이 필드의 아래 두 비트. 2 는 이 규약을 뜻한다
const PROTOCOL: u16 = 2;

const UP: u8 = 0x80;
const STARTER: u8 = 0x40;
const HAS_TIME: u8 = 0x80;
/// 한 프레임으로 끝나는 메시지 (FIR, FIN)
pub const SINGLE: u8 = 0x60;
const CONFIRM: u8 = 0x10;

/// 링크 기능 코드 (4.3.3.1)
pub const TEST_LINK: u8 = 9;
pub const ACCEPTED: u8 = 0;
pub const USER_DATA: u8 = 8;
pub const NO_DATA: u8 = 9;

/// 기기 주소: 행정구역 코드 BCD 두 바이트와 단말 번호, 모두 낮은 바이트 먼저
pub type Address = [u8; 4];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub control: u8,
    pub address: Address,
    /// 주국 주소와 그룹 주소 표시
    pub master: u8,
    pub afn: u8,
    pub seq: u8,
    pub data: Vec<u8>,
    /// 요청의 시각표 Tp. 답에 그대로 돌려준다
    pub time: Vec<u8>,
}

fn body_length(bytes: &[u8]) -> Option<usize> {
    let word = |at: usize| Some(u16::from_le_bytes([*bytes.get(at)?, *bytes.get(at + 1)?]));
    let (first, second) = (word(1)?, word(3)?);
    (first == second && first & 3 == PROTOCOL).then_some(usize::from(first >> 2))
}

fn sum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |sum, byte| sum.wrapping_add(*byte))
}

pub fn look(bytes: &[u8]) -> Look {
    if bytes.first() != Some(&0x68) {
        return Look::Bad;
    }
    if bytes.len() < 6 {
        return Look::More;
    }
    let length = body_length(bytes).filter(|length| (8..=MAX_BODY).contains(length) && bytes.get(5) == Some(&0x68));
    let Some(length) = length else { return Look::Bad };
    let Some(tail) = bytes.get(6 + length..8 + length) else {
        return Look::More;
    };
    if bytes.get(6..6 + length).is_some_and(|body| tail == [sum(body), 0x16]) {
        Look::Frame(length + 8)
    } else {
        Look::Bad
    }
}

impl Frame {
    /// `look` 이 통과시킨 프레임을 푼다. 시각표가 있다고 해 놓고 모자라면 `None`.
    pub fn parse(bytes: &[u8]) -> Option<Frame> {
        let body = bytes.get(6..6 + body_length(bytes)?)?;
        let [control, a, b, c, d, master, afn, seq, rest @ ..] = body else {
            return None;
        };
        let split = if seq & HAS_TIME != 0 {
            rest.len().checked_sub(6)?
        } else {
            rest.len()
        };
        Some(Frame {
            control: *control,
            address: [*a, *b, *c, *d],
            master: *master,
            afn: *afn,
            seq: *seq,
            data: rest.get(..split)?.to_vec(),
            time: rest.get(split..)?.to_vec(),
        })
    }

    pub fn build(&self) -> Vec<u8> {
        let mut body = vec![self.control];
        body.extend(self.address);
        body.extend([self.master, self.afn, self.seq]);
        body.extend(&self.data);
        body.extend(&self.time);
        let length = ((body.len() as u16) << 2 | PROTOCOL).to_le_bytes();
        let mut out = vec![0x68, length[0], length[1], length[0], length[1], 0x68];
        out.extend(&body);
        out.extend([sum(&body), 0x16]);
        out
    }

    pub fn is_down(&self) -> bool {
        self.control & UP == 0
    }

    pub fn is_request(&self) -> bool {
        self.control & STARTER != 0
    }

    pub fn function(&self) -> u8 {
        self.control & 15
    }

    pub fn wants_confirmation(&self) -> bool {
        self.seq & CONFIRM != 0
    }

    /// 전부 확인 (AFN 00 F1)
    pub fn confirm(&self, function: u8) -> Frame {
        Frame {
            control: function,
            master: 0,
            afn: 0,
            seq: SINGLE | self.seq & 15,
            data: unit(0, 1).to_vec(),
            time: Vec::new(),
            ..self.clone()
        }
    }

    pub fn is_whole(&self) -> bool {
        self.seq & SINGLE == SINGLE
    }

    /// 그룹 주소와 방송에는 답하지 않는다.
    pub fn is_for(&self, address: Address) -> bool {
        self.address == address && self.master & 1 == 0
    }

    pub fn reply(&self, function: u8, afn: u8, data: Vec<u8>) -> Frame {
        Frame {
            control: UP | function,
            afn,
            seq: self.seq & (HAS_TIME | 15) | SINGLE,
            data,
            ..self.clone()
        }
    }

    /// 단말이 먼저 보내는 링크 시험 (AFN 02, 확인을 요구한다)
    pub fn link(address: Address, count: u8, kind: u8) -> Frame {
        Frame {
            control: UP | STARTER | TEST_LINK,
            address,
            master: 0,
            afn: 2,
            seq: SINGLE | CONFIRM | count & 15,
            data: unit(0, kind).to_vec(),
            time: Vec::new(),
        }
    }
}

/// 데이터 단위 표시 하나 (4.3.4.4): 측정점 pn 과 정보 종류 Fn
pub fn unit(pn: u16, kind: u8) -> [u8; 4] {
    let bit = |number: u16| (1u8 << (number % 8), (number / 8) as u8);
    let (da1, da2) = match pn.checked_sub(1) {
        None => (0, 0),
        Some(index) => {
            let (mask, group) = bit(index);
            (mask, group.wrapping_add(1))
        }
    };
    let (dt1, dt2) = bit(u16::from(kind.saturating_sub(1)));
    [da1, da2, dt1, dt2]
}

/// 표시 하나가 가리키는 (pn, Fn) 들. 비트마다 하나씩이다.
pub fn units(mark: [u8; 4]) -> Vec<(u16, u8)> {
    let [da1, da2, dt1, dt2] = mark;
    let bits = |mask: u8| (0..8u16).filter(move |bit| mask >> bit & 1 == 1);
    let points: Vec<u16> = match (da1, da2) {
        (0, 0) => vec![0],
        (_, 0) => vec![],
        _ => bits(da1).map(|bit| (u16::from(da2) - 1) * 8 + bit + 1).collect(),
    };
    let kinds: Vec<u8> = bits(dt1)
        .filter_map(|bit| u8::try_from(u16::from(dt2) * 8 + bit + 1).ok())
        .collect();
    points.iter().flat_map(|pn| kinds.iter().map(|kind| (*pn, *kind))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(hex: &str) -> Vec<u8> {
        hex.split_whitespace().map(|byte| u8::from_str_radix(byte, 16).unwrap()).collect()
    }

    /// 행정구역 4403, 단말 4 의 로그인·심박과 주국의 확인 (공개된 376.1 해설의 예; 5.2 와 5.1.3)
    #[test]
    fn login_and_heartbeat_match_published_frames() {
        let address = [0x03, 0x44, 0x04, 0x00];
        let login = bytes("68 32 00 32 00 68 C9 03 44 04 00 00 02 71 00 00 01 00 88 16");
        assert_eq!(Frame::link(address, 1, 1).build(), login);
        assert_eq!(look(&login), Look::Frame(login.len()));
        let heartbeat = bytes("68 32 00 32 00 68 C9 03 44 04 00 00 02 72 00 00 04 00 8C 16");
        assert_eq!(Frame::link(address, 2, 3).build(), heartbeat);

        let confirm = bytes("68 32 00 32 00 68 0B 03 44 04 00 00 00 61 00 00 01 00 B8 16");
        assert_eq!(look(&confirm), Look::Frame(confirm.len()));
        let frame = Frame::parse(&confirm).unwrap();
        assert!(frame.is_down() && !frame.is_request() && frame.is_for(address) && frame.is_whole());
        assert_eq!((frame.afn, frame.function(), &frame.data[..]), (0, 11, &[0, 0, 1, 0][..]));
        assert_eq!(frame.build(), confirm);
    }

    #[test]
    fn data_unit_marks_follow_the_group_tables() {
        assert_eq!(unit(2, 33), [2, 1, 1, 4]);
        assert_eq!(unit(1, 129), [1, 1, 1, 16]);
        assert_eq!(unit(0, 2), [0, 0, 2, 0]);
        assert_eq!(unit(2040, 248), [0x80, 0xff, 0x80, 30]);
        assert_eq!(units([2, 1, 1, 4]), [(2, 33)]);
        assert_eq!(units([3, 2, 0x81, 0]), [(9, 1), (9, 8), (10, 1), (10, 8)]);
        assert_eq!(units([0x80, 0xff, 0x80, 30]), [(2040, 248)]);
        assert_eq!(units([1, 0, 1, 0]), []);
        assert_eq!(units([1, 1, 0xff, 0xff]), []);
    }

    #[test]
    fn damaged_frames_are_not_accepted() {
        let good = bytes("68 32 00 32 00 68 0B 03 44 04 00 00 00 61 00 00 01 00 B8 16");
        for end in 1..good.len() {
            assert_eq!(look(&good[..end]), Look::More, "{end}");
        }
        for index in [0, 1, 3, 5, 6, 12, 18, 19] {
            let mut bad = good.clone();
            bad[index] ^= 0x10;
            assert_ne!(look(&bad), Look::Frame(good.len()), "{index}");
        }
        assert_eq!(look(&bytes("68 02 00 02 00 68")), Look::Bad);
        assert_eq!(look(&bytes("68 FE FF FE FF 68")), Look::Bad);
        // 시각표가 있다고 하지만 여섯 바이트가 없다
        let mut short = Frame::parse(&good).unwrap();
        short.seq |= 0x80;
        assert_eq!(Frame::parse(&short.build()), None);
    }
}
