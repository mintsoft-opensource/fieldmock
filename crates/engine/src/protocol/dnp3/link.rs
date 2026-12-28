//! IEEE 1815 의 데이터 링크 프레임(CRC)과 전송 기능(분할·재조립)

pub const MAX_FRAGMENT: usize = 2048;
/// 링크 프레임 하나가 나르는 애플리케이션 바이트. 전송 머리 1바이트를 더하면 250 이다.
const SEGMENT: usize = 249;
const BLOCK: usize = 16;
const HEADER: usize = 10;

const FIN: u8 = 0x80;
const FIR: u8 = 0x40;

/// CRC-16/DNP: 다항식 0x3D65 를 뒤집은 0xA6BC, 결과를 반전하고 낮은 바이트부터 보낸다.
fn crc(bytes: &[u8]) -> [u8; 2] {
    let sum = bytes.iter().fold(0u16, |sum, byte| {
        (0..8).fold(
            sum ^ u16::from(*byte),
            |sum, _| if sum & 1 != 0 { sum >> 1 ^ 0xa6bc } else { sum >> 1 },
        )
    });
    (!sum).to_le_bytes()
}

#[derive(Debug, PartialEq, Eq)]
pub struct Frame {
    pub control: u8,
    pub destination: u16,
    pub source: u16,
    pub data: Vec<u8>,
    pub raw: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Taken {
    More,
    /// 버린 바이트
    Broken(Vec<u8>),
    Frame(Frame),
}

/// 버퍼의 맨 앞 프레임을 꺼낸다. 깨진 바이트는 버리고 다음 시작 표시(05 64)부터 다시 맞춘다.
pub fn take(buffer: &mut Vec<u8>) -> Taken {
    let start = buffer
        .iter()
        .enumerate()
        .position(|(index, byte)| *byte == 0x05 && buffer.get(index + 1).is_none_or(|next| *next == 0x64))
        .unwrap_or(buffer.len());
    if start > 0 {
        return Taken::Broken(buffer.drain(..start).collect());
    }
    let Some(&[_, _, length, control, d1, d2, s1, s2, c1, c2]) = buffer.first_chunk::<HEADER>() else {
        return Taken::More;
    };
    if length < 5 || crc(&buffer[..HEADER - 2]) != [c1, c2] {
        return Taken::Broken(buffer.drain(..2).collect());
    }
    let size = usize::from(length) - 5;
    let total = HEADER + size + 2 * size.div_ceil(BLOCK);
    if buffer.len() < total {
        return Taken::More;
    }
    let raw: Vec<u8> = buffer.drain(..total).collect();
    let mut data = Vec::with_capacity(size);
    for block in raw.get(HEADER..).unwrap_or_default().chunks(BLOCK + 2) {
        match block.split_last_chunk::<2>() {
            Some((bytes, sum)) if crc(bytes) == *sum => data.extend_from_slice(bytes),
            _ => return Taken::Broken(raw),
        }
    }
    Taken::Frame(Frame {
        control,
        destination: u16::from_le_bytes([d1, d2]),
        source: u16::from_le_bytes([s1, s2]),
        data,
        raw,
    })
}

/// `data` 는 250바이트를 넘지 않는다.
pub fn build(control: u8, destination: u16, source: u16, data: &[u8]) -> Vec<u8> {
    let [d1, d2] = destination.to_le_bytes();
    let [s1, s2] = source.to_le_bytes();
    let mut frame = vec![0x05, 0x64, (5 + data.len()) as u8, control, d1, d2, s1, s2];
    frame.extend(crc(&frame));
    for block in data.chunks(BLOCK) {
        frame.extend_from_slice(block);
        frame.extend(crc(block));
    }
    frame
}

/// 애플리케이션 조각 하나를 링크 프레임에 담을 크기로 나눈다. `sequence` 는 접속 동안 이어진다.
pub fn segments(fragment: &[u8], sequence: &mut u8) -> Vec<Vec<u8>> {
    let count = fragment.chunks(SEGMENT).count();
    fragment
        .chunks(SEGMENT)
        .enumerate()
        .map(|(index, chunk)| {
            let first = if index == 0 { FIR } else { 0 };
            let last = if index + 1 == count { FIN } else { 0 };
            let header = first | last | (*sequence & 0x3f);
            *sequence = (*sequence + 1) & 0x3f;
            [&[header], chunk].concat()
        })
        .collect()
}

#[derive(Default)]
pub struct Reassembler {
    fragment: Vec<u8>,
    next: Option<u8>,
}

impl Reassembler {
    /// 조각이 완성되면 돌려준다. 순서가 어긋나거나 너무 길면 처음부터 다시 받는다.
    pub fn push(&mut self, segment: &[u8]) -> Option<Vec<u8>> {
        let (header, data) = segment.split_first()?;
        let sequence = header & 0x3f;
        if header & FIR != 0 {
            self.fragment.clear();
        } else if self.next != Some(sequence) {
            self.next = None;
            return None;
        }
        if self.fragment.len() + data.len() > MAX_FRAGMENT {
            self.next = None;
            return None;
        }
        self.fragment.extend_from_slice(data);
        self.next = (header & FIN == 0).then_some((sequence + 1) & 0x3f);
        (header & FIN != 0).then(|| std::mem::take(&mut self.fragment))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_check_value() {
        // CRC-16/DNP 의 공개된 검사 값: "123456789" → 0xEA82
        assert_eq!(crc(b"123456789"), [0x82, 0xea]);
    }

    // 링크 초기화와 ACK (주국 1024, 종국 1)
    #[test]
    fn known_frames() {
        let reset = [0x05, 0x64, 0x05, 0xc0, 0x01, 0x00, 0x00, 0x04, 0xe9, 0x21];
        assert_eq!(build(0xc0, 1, 1024, &[]), reset);
        assert_eq!(
            build(0x00, 1024, 1, &[]),
            [0x05, 0x64, 0x05, 0x00, 0x00, 0x04, 0x01, 0x00, 0x19, 0xa6]
        );
        let mut buffer = reset.to_vec();
        let Taken::Frame(frame) = take(&mut buffer) else {
            panic!("no frame")
        };
        assert_eq!(
            (frame.control, frame.destination, frame.source, frame.data),
            (0xc0, 1, 1024, vec![])
        );
        assert!(buffer.is_empty());
    }

    #[test]
    fn broken_bytes_are_skipped_up_to_the_next_frame() {
        let good = build(0xc4, 1, 2, &[7; 20]);
        let mut bad = good.clone();
        bad[12] ^= 1;
        let mut buffer = [&[1, 2, 5, 9][..], &bad, &good, &[0x05]].concat();
        assert_eq!(take(&mut buffer), Taken::Broken(vec![1, 2, 5, 9]));
        assert_eq!(take(&mut buffer), Taken::Broken(bad));
        let Taken::Frame(frame) = take(&mut buffer) else {
            panic!("no frame")
        };
        assert_eq!(frame.data, [7; 20]);
        assert_eq!(take(&mut buffer), Taken::More);
        for length in 0..5 {
            let mut buffer = vec![0x05, 0x64, length, 0xc0, 1, 0, 2, 0];
            buffer.extend(crc(&buffer));
            assert_eq!(take(&mut buffer), Taken::Broken(vec![0x05, 0x64]));
        }
    }

    #[test]
    fn long_fragments_are_split_and_put_together() {
        let fragment: Vec<u8> = (0..600).map(|index| index as u8).collect();
        let mut sequence = 63;
        let parts = segments(&fragment, &mut sequence);
        assert_eq!(
            parts.iter().map(|part| (part[0], part.len())).collect::<Vec<_>>(),
            [(0x7f, 250), (0, 250), (0x81, 103)]
        );
        assert_eq!(sequence, 2);
        let mut whole = Reassembler::default();
        assert_eq!(whole.push(&parts[0]), None);
        assert_eq!(whole.push(&parts[1]), None);
        assert_eq!(whole.push(&parts[2]), Some(fragment));
        // 가운데가 빠지면 버린다
        assert_eq!(whole.push(&parts[0]), None);
        assert_eq!(whole.push(&parts[2]), None);
        assert_eq!(whole.push(&[]), None);
        assert_eq!(whole.push(&[0xc5, 1]), Some(vec![1]));
        whole.push(&[0x40, 0]);
        for sequence in 1..20 {
            assert_eq!(whole.push(&[&[sequence], &[0; 249][..]].concat()), None);
        }
        assert!(whole.fragment.len() <= MAX_FRAGMENT);
    }
}
