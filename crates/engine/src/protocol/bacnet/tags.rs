//! ASHRAE 135 20.2 의 태그 부호화

pub const OBJECT_ID: u8 = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tag<'a> {
    Application(u8, &'a [u8]),
    /// 애플리케이션 태그의 불리언은 내용 없이 태그에 값을 담는다
    Boolean(bool),
    Context(u8, &'a [u8]),
    Open(u8),
    Close(u8),
}

/// 받은 바이트의 앞에서 태그를 하나씩 꺼낸다. 깨진 태그는 `None` 이다.
#[derive(Clone, Copy)]
pub struct Reader<'a>(pub &'a [u8]);

impl<'a> Reader<'a> {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(head)
    }

    pub fn next(&mut self) -> Option<Tag<'a>> {
        let first = *self.take(1)?.first()?;
        let context = first & 0x08 != 0;
        let number = match first >> 4 {
            15 => *self.take(1)?.first()?,
            number => number,
        };
        let length = match first & 0x07 {
            6 if context => return Some(Tag::Open(number)),
            7 if context => return Some(Tag::Close(number)),
            value if !context && number == 1 => return (value <= 1).then_some(Tag::Boolean(value == 1)),
            5 => match *self.take(1)?.first()? {
                254 => unsigned(self.take(2)?)? as usize,
                255 => unsigned(self.take(4)?)? as usize,
                length => usize::from(length),
            },
            6 | 7 => return None,
            length => usize::from(length),
        };
        let content = self.take(length)?;
        Some(if context {
            Tag::Context(number, content)
        } else {
            Tag::Application(number, content)
        })
    }

    /// 다음 태그가 기대한 문맥 태그일 때만 꺼낸다.
    pub fn context(&mut self, number: u8) -> Option<&'a [u8]> {
        let mut ahead = *self;
        match ahead.next()? {
            Tag::Context(found, content) if found == number => {
                *self = ahead;
                Some(content)
            }
            _ => None,
        }
    }

    pub fn expect(&mut self, tag: Tag) -> Option<()> {
        let mut ahead = *self;
        (ahead.next()? == tag).then(|| *self = ahead)
    }
}

pub fn unsigned(content: &[u8]) -> Option<u32> {
    if content.is_empty() || content.len() > 4 {
        return None;
    }
    Some(content.iter().fold(0, |sum, byte| sum << 8 | u32::from(*byte)))
}

fn put(out: &mut Vec<u8>, number: u8, class: u8, content: &[u8]) {
    let length = content.len();
    out.push(number << 4 | class | length.min(5) as u8);
    match length {
        0..=4 => {}
        5..=253 => out.push(length as u8),
        254..=65535 => {
            out.push(254);
            out.extend((length as u16).to_be_bytes());
        }
        _ => {
            out.push(255);
            out.extend((length as u32).to_be_bytes());
        }
    }
    out.extend_from_slice(content);
}

fn trimmed(value: u32) -> Vec<u8> {
    let bytes = value.to_be_bytes();
    let skip = bytes.iter().take(3).take_while(|byte| **byte == 0).count();
    bytes.into_iter().skip(skip).collect()
}

pub fn application(out: &mut Vec<u8>, number: u8, content: &[u8]) {
    put(out, number, 0, content);
}

pub fn context(out: &mut Vec<u8>, number: u8, content: &[u8]) {
    put(out, number, 8, content);
}

pub fn context_unsigned(out: &mut Vec<u8>, number: u8, value: u32) {
    context(out, number, &trimmed(value));
}

pub fn open(out: &mut Vec<u8>, number: u8) {
    out.push(number << 4 | 0x0e);
}

pub fn close(out: &mut Vec<u8>, number: u8) {
    out.push(number << 4 | 0x0f);
}

pub fn put_boolean(out: &mut Vec<u8>, value: bool) {
    out.push(0x10 | u8::from(value));
}

pub fn put_unsigned(out: &mut Vec<u8>, value: u32) {
    application(out, 2, &trimmed(value));
}

pub fn put_real(out: &mut Vec<u8>, value: f32) {
    application(out, 4, &value.to_be_bytes());
}

pub fn put_text(out: &mut Vec<u8>, text: &str) {
    application(out, 7, &[&[0], text.as_bytes()].concat());
}

/// 켜진 비트의 번호로 만든 비트열
pub fn put_bits(out: &mut Vec<u8>, count: usize, set: &[usize]) {
    let mut content = vec![0u8; 1 + count.div_ceil(8)];
    content[0] = (content.len() * 8 - 8 - count) as u8;
    for bit in set {
        if let Some(byte) = content.get_mut(1 + bit / 8) {
            *byte |= 0x80 >> (bit % 8);
        }
    }
    application(out, 8, &content);
}

pub fn put_enumerated(out: &mut Vec<u8>, value: u32) {
    application(out, 9, &trimmed(value));
}

pub fn put_object(out: &mut Vec<u8>, id: u32) {
    application(out, OBJECT_ID, &id.to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    // ASHRAE 135 20.2 의 예
    #[test]
    fn known_encodings() {
        let encoded = |write: &dyn Fn(&mut Vec<u8>)| {
            let mut out = Vec::new();
            write(&mut out);
            out
        };
        assert_eq!(encoded(&|out| put_unsigned(out, 72)), [0x21, 0x48]);
        assert_eq!(encoded(&|out| put_unsigned(out, 1476)), [0x22, 0x05, 0xc4]);
        assert_eq!(encoded(&|out| put_unsigned(out, 0)), [0x21, 0]);
        assert_eq!(encoded(&|out| put_real(out, 72.0)), [0x44, 0x42, 0x90, 0, 0]);
        assert_eq!(encoded(&|out| put_bits(out, 5, &[0, 2, 4])), [0x82, 0x03, 0xa8]);
        assert_eq!(encoded(&|out| put_object(out, 0x00c0_000f)), [0xc4, 0, 0xc0, 0, 0x0f]);
        let text = "This is a BACnet string!";
        assert_eq!(encoded(&|out| put_text(out, text)), [&[0x75, 0x19, 0], text.as_bytes()].concat());
        assert_eq!(encoded(&|out| application(out, 6, &[7; 300]))[..4], [0x65, 0xfe, 1, 0x2c]);
    }

    #[test]
    fn broken_tags_are_refused() {
        for bad in [
            &[][..],
            &[0x44, 0, 0],
            &[0x65],
            &[0x65, 254, 1],
            &[0x65, 255, 255, 255, 255, 255],
            &[0xf9],
            &[0x26],
            &[0x12],
        ] {
            assert_eq!(Reader(bad).next(), None, "{bad:02X?}");
        }
        assert_eq!(Reader(&[0xf9, 0x55, 1]).next(), Some(Tag::Context(0x55, &[1])));
    }
}
