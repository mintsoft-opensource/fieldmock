//! CoAP 메시지(RFC 7252 3절)와 옵션

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Con = 0,
    Non = 1,
    Ack = 2,
    Rst = 3,
}

pub const EMPTY: u8 = 0;
pub const GET: u8 = 1;
pub const PUT: u8 = 3;

/// `c.dd` 로 적는 코드
pub const fn code(class: u8, detail: u8) -> u8 {
    class << 5 | detail
}

pub const IF_MATCH: u16 = 1;
pub const IF_NONE_MATCH: u16 = 5;
pub const OBSERVE: u16 = 6;
pub const URI_PATH: u16 = 11;
pub const CONTENT_FORMAT: u16 = 12;
pub const ACCEPT: u16 = 17;
pub const BLOCK2: u16 = 23;
pub const PROXY_URI: u16 = 35;
pub const PROXY_SCHEME: u16 = 39;

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub kind: Kind,
    pub code: u8,
    pub id: u16,
    pub token: Vec<u8>,
    /// 번호 순서로 정렬돼 있다
    pub options: Vec<(u16, Vec<u8>)>,
    pub payload: Vec<u8>,
}

#[derive(Debug, PartialEq)]
pub enum Bad {
    /// 우리가 읽을 메시지가 아니다. 답하지 않는다
    Ignore,
    /// 형식 오류. CON 이었으면 이 번호로 RST 를 보낸다(4.2절)
    Format(Kind, u16),
}

/// 13·14 는 뒤따르는 1·2바이트로 이어지고 15 는 쓸 수 없다.
fn extended(nibble: u8, rest: &mut &[u8]) -> Option<usize> {
    let mut take = |count: usize| {
        let (head, tail) = rest.split_at_checked(count)?;
        *rest = tail;
        Some(head.iter().fold(0usize, |value, byte| value << 8 | usize::from(*byte)))
    };
    match nibble {
        13 => Some(take(1)? + 13),
        14 => Some(take(2)? + 269),
        15 => None,
        small => Some(small.into()),
    }
}

pub fn parse(bytes: &[u8]) -> Result<Message, Bad> {
    let [first, code, high, low, rest @ ..] = bytes else {
        return Err(Bad::Ignore);
    };
    if first >> 6 != 1 {
        return Err(Bad::Ignore);
    }
    let kind = match first >> 4 & 3 {
        0 => Kind::Con,
        1 => Kind::Non,
        2 => Kind::Ack,
        _ => Kind::Rst,
    };
    let id = u16::from_be_bytes([*high, *low]);
    let length = usize::from(first & 0x0f);
    parse_rest(rest, length, *code)
        .map(|(token, options, payload)| Message {
            kind,
            code: *code,
            id,
            token,
            options,
            payload,
        })
        .ok_or(Bad::Format(kind, id))
}

type Rest = (Vec<u8>, Vec<(u16, Vec<u8>)>, Vec<u8>);

fn parse_rest(rest: &[u8], token_length: usize, code: u8) -> Option<Rest> {
    if token_length > 8 || (code == EMPTY && !rest.is_empty()) || (code == EMPTY && token_length > 0) {
        return None;
    }
    let (token, mut rest) = rest.split_at_checked(token_length)?;
    let mut options = Vec::new();
    let mut number = 0u16;
    while let Some((head, tail)) = rest.split_first() {
        rest = tail;
        if *head == 0xff {
            // 표시 뒤가 비어 있으면 형식 오류다
            return (!rest.is_empty()).then(|| (token.to_vec(), options, rest.to_vec()));
        }
        let delta = extended(head >> 4, &mut rest)?;
        let length = extended(head & 0x0f, &mut rest)?;
        number = number.checked_add(u16::try_from(delta).ok()?)?;
        let (value, tail) = rest.split_at_checked(length)?;
        rest = tail;
        options.push((number, value.to_vec()));
    }
    Some((token.to_vec(), options, Vec::new()))
}

impl Message {
    pub fn empty(kind: Kind, id: u16) -> Self {
        Message {
            kind,
            code: EMPTY,
            id,
            token: Vec::new(),
            options: Vec::new(),
            payload: Vec::new(),
        }
    }

    pub fn option(&self, number: u16) -> Option<&[u8]> {
        self.options
            .iter()
            .find(|(one, _)| *one == number)
            .map(|(_, value)| value.as_slice())
    }

    /// 부호 없는 정수 옵션. 네 바이트보다 길면 `None`
    pub fn number(&self, number: u16) -> Option<u32> {
        let value = self.option(number).filter(|value| value.len() <= 4)?;
        Some(value.iter().fold(0, |out, byte| out << 8 | u32::from(*byte)))
    }

    pub fn path(&self) -> String {
        let parts = self.options.iter().filter(|(number, _)| *number == URI_PATH);
        parts.fold(String::new(), |path, (_, part)| path + "/" + &String::from_utf8_lossy(part))
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![0x40 | (self.kind as u8) << 4 | self.token.len() as u8, self.code];
        out.extend(self.id.to_be_bytes());
        out.extend(&self.token);
        let mut previous = 0;
        for (number, value) in &self.options {
            let (delta, more_delta) = split(usize::from(number - previous));
            let (length, more_length) = split(value.len());
            out.push(delta << 4 | length);
            out.extend(more_delta);
            out.extend(more_length);
            out.extend(value);
            previous = *number;
        }
        if !self.payload.is_empty() {
            out.push(0xff);
            out.extend(&self.payload);
        }
        out
    }
}

fn split(value: usize) -> (u8, Vec<u8>) {
    match value {
        0..=12 => (value as u8, Vec::new()),
        13..=268 => (13, vec![(value - 13) as u8]),
        _ => (14, ((value - 269) as u16).to_be_bytes().to_vec()),
    }
}

/// 앞의 0 을 뺀 정수 (3.2절)
pub fn uint(value: u32) -> Vec<u8> {
    let bytes = value.to_be_bytes();
    bytes.into_iter().skip_while(|byte| *byte == 0).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_match_the_examples_of_rfc_7252_appendix_a() {
        // 그림 16: CON GET /temperature, MID 0x7d34 와 그 응답
        let request = b"\x40\x01\x7d\x34\xbbtemperature";
        let parsed = parse(request).unwrap();
        assert_eq!(
            (parsed.kind, parsed.code, parsed.id, parsed.path()),
            (Kind::Con, GET, 0x7d34, "/temperature".into())
        );
        assert_eq!(parsed.encode(), request);
        let answer = Message {
            kind: Kind::Ack,
            code: code(2, 5),
            payload: b"22.3 C".to_vec(),
            ..Message::empty(Kind::Ack, 0x7d34)
        };
        assert_eq!(answer.encode(), b"\x60\x45\x7d\x34\xff22.3 C");
        // 그림 17: 토큰 0x20
        let request = b"\x41\x01\x7d\x35\x20\xbbtemperature";
        assert_eq!(parse(request).unwrap().token, [0x20]);
    }

    #[test]
    fn long_options_use_the_extended_form() {
        let message = Message {
            options: vec![(OBSERVE, uint(0)), (URI_PATH, vec![b'a'; 20]), (300, vec![b'b'; 300])],
            code: GET,
            ..Message::empty(Kind::Non, 1)
        };
        let bytes = message.encode();
        assert_eq!(bytes[..7], [0x50, 1, 0, 1, 0x60, 0x5d, 7]);
        // 300 - 11 = 289 = 269 + 20, 300 = 269 + 31
        assert_eq!(bytes[27..32], [0xee, 0, 20, 0, 31]);
        assert_eq!(parse(&bytes), Ok(message));
        assert_eq!((uint(0), uint(60), uint(0x10000)), (vec![], vec![60], vec![1, 0, 0]));
    }

    #[test]
    fn damaged_messages_are_told_apart() {
        for bytes in [&b""[..], b"\x40", b"\x40\x01\x00", b"\x00\x01\x00\x01", b"\x80\x01\x00\x01"] {
            assert_eq!(parse(bytes), Err(Bad::Ignore), "{bytes:x?}");
        }
        for bytes in [
            &b"\x49\x01\x00\x01123456789"[..],
            b"\x42\x01\x00\x01x",
            b"\x40\x00\x00\x01x",
            b"\x40\x01\x00\x01\xff",
            b"\x40\x01\x00\x01\xf0",
            b"\x40\x01\x00\x01\x0f",
            b"\x40\x01\x00\x01\xb5ab",
            b"\x40\x01\x00\x01\xd0",
            b"\x40\x01\x00\x01\xe0\x01",
            b"\x40\x01\x00\x01\xe0\xff\xff",
            b"\x40\x01\x00\x01\xe0\xfe\x00\xe0\xfe\x00",
        ] {
            assert_eq!(parse(bytes), Err(Bad::Format(Kind::Con, 1)), "{bytes:x?}");
        }
    }
}
