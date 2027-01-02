//! A-XDR 자료 (DL/T 698.45-2017 6.3.4 와 7장의 Data 표)

use fieldmock_core::codec::{decode_with, encode_with};
use fieldmock_core::{ByteSlot, DataType, Order, Point, Value};

/// 요청의 바이트를 앞에서부터 읽는다. 모자라면 `None`.
pub struct Reader<'a>(pub &'a [u8]);

impl<'a> Reader<'a> {
    pub fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (head, rest) = (self.0.get(..count)?, self.0.get(count..)?);
        self.0 = rest;
        Some(head)
    }

    pub fn byte(&mut self) -> Option<u8> {
        self.take(1)?.first().copied()
    }

    pub fn oad(&mut self) -> Option<[u8; 4]> {
        self.take(4)?.try_into().ok()
    }

    /// 짧은 꼴 한 바이트 또는 81·82 로 시작하는 긴 꼴의 길이
    pub fn length(&mut self) -> Option<usize> {
        match self.byte()? {
            short @ 0..=0x7f => Some(usize::from(short)),
            0x81 => self.byte().map(usize::from),
            0x82 => Some(usize::from(u16::from_be_bytes(self.take(2)?.try_into().ok()?))),
            _ => None,
        }
    }

    /// 자료 하나를 통째로 읽어 태그와 내용을 돌려준다. 모르는 태그면 `None`.
    pub fn data(&mut self) -> Option<(u8, &'a [u8])> {
        let tag = self.byte()?;
        let whole = self.0;
        self.skip(tag, 0)?;
        let mut inner = Reader(whole.get(..whole.len() - self.0.len())?);
        if matches!(tag, 9 | 10 | 12) {
            inner.length()?;
        }
        Some((tag, inner.0))
    }

    fn skip(&mut self, tag: u8, depth: usize) -> Option<()> {
        let count = match tag {
            0 => 0,
            1 | 2 if depth < 8 => {
                for _ in 0..self.length()? {
                    let tag = self.byte()?;
                    self.skip(tag, depth + 1)?;
                }
                0
            }
            4 => self.length()?.div_ceil(8),
            9 | 10 | 12 | 85 => self.length()?,
            3 | 15 | 17 | 22 => 1,
            16 | 18 | 80 | 89 => 2,
            27 | 84 => 3,
            5 | 6 | 23 | 81 | 83 => 4,
            26 => 5,
            28 => 7,
            20 | 21 | 24 => 8,
            25 => 10,
            _ => return None,
        };
        self.take(count).map(|_| ())
    }
}

pub fn put_length(out: &mut Vec<u8>, length: usize) {
    match length {
        0..=0x7f => out.push(length as u8),
        0x80..=0xff => out.extend([0x81, length as u8]),
        _ => {
            out.push(0x82);
            out.extend((length as u16).to_be_bytes());
        }
    }
}

/// 글자 항목을 담는 방식은 객체가 정한다.
#[derive(Clone, Copy, PartialEq)]
enum Text {
    Visible,
    /// 주소·표번호·고객번호 (4001–4003): 숫자를 두 자리씩 담은 octet-string
    Digits,
    /// 시계 (4000): date_time_s, 글자로는 `YYYY-MM-DD hh:mm:ss`
    Clock,
}

fn text_kind(oad: [u8; 4]) -> Text {
    match oad {
        [0x40, 0x00, 2, 0] => Text::Clock,
        [0x40, 0x01..=0x03, 2, 0] => Text::Digits,
        _ => Text::Visible,
    }
}

fn tag(kind: DataType) -> u8 {
    match kind {
        DataType::Bool => 3,
        DataType::Int8 => 15,
        DataType::Uint8 => 17,
        DataType::Int16 => 16,
        DataType::Uint16 => 18,
        DataType::Int32 => 5,
        DataType::Uint32 => 6,
        DataType::Int64 => 20,
        DataType::Uint64 => 21,
        DataType::Float32 => 23,
        DataType::Float64 => 24,
        DataType::String => 10,
    }
}

fn order(point: &Point) -> Order {
    if point.data_type.is_multi_word() { Order::Abcd } else { Order::Ab }
}

fn hex_digits(text: &str) -> Option<Vec<u8>> {
    let digits: Option<Vec<u8>> = text.chars().map(|c| c.to_digit(16).map(|digit| digit as u8)).collect();
    let digits = digits.filter(|digits| !digits.is_empty() && digits.len() % 2 == 0)?;
    Some(
        digits
            .chunks(2)
            .map(|pair| pair.iter().fold(0, |byte, digit| byte << 4 | digit))
            .collect(),
    )
}

fn clock_bytes(text: &str) -> Option<Vec<u8>> {
    let parts: Option<Vec<u16>> = text.split(['-', ' ', ':', 'T']).map(|part| part.parse().ok()).collect();
    let [year, month @ 1..=12, day @ 1..=31, hour @ 0..=23, minute @ 0..=59, second @ 0..=59] = parts?[..] else {
        return None;
    };
    let mut out = year.to_be_bytes().to_vec();
    out.extend([month, day, hour, minute, second].map(|part| part as u8));
    Some(out)
}

/// 항목의 원시값(배율 적용 전)을 타입에 맞는 Data 로 쓴다.
pub fn write(out: &mut Vec<u8>, point: &Point, value: &Value, oad: [u8; 4]) -> Option<()> {
    if point.data_type == DataType::String {
        let text = value.to_string();
        let (tag, bytes) = match text_kind(oad) {
            Text::Clock if let Some(bytes) = clock_bytes(&text) => {
                out.push(28);
                out.extend(bytes);
                return Some(());
            }
            Text::Digits if let Some(bytes) = hex_digits(&text) => (9, bytes),
            _ => (10, text.into_bytes()),
        };
        out.push(tag);
        put_length(out, bytes.len());
        out.extend(bytes);
        return Some(());
    }
    if point.data_type == DataType::Bool {
        out.extend([3, u8::from(value.as_bool()?)]);
        return Some(());
    }
    let words = encode_with(point, order(point), value, &[]).ok()?;
    out.push(tag(point.data_type));
    match (point.data_type.bytes(), point.byte.unwrap_or_default()) {
        (1, ByteSlot::High) => out.push((words.first()? >> 8) as u8),
        (1, ByteSlot::Low) => out.push(*words.first()? as u8),
        _ => out.extend(words.into_iter().flat_map(u16::to_be_bytes)),
    }
    Some(())
}

/// 받은 Data 를 항목의 값으로 읽는다. 타입이 다르면 `None`.
pub fn read(point: &Point, got: u8, bytes: &[u8], oad: [u8; 4]) -> Option<Value> {
    if point.data_type == DataType::String {
        return Some(Value::Text(match (text_kind(oad), got, bytes) {
            (Text::Clock, 28, [high, low, month, day, hour, minute, second]) => {
                let year = u16::from_be_bytes([*high, *low]);
                format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
            }
            (Text::Digits, 9, _) => bytes.iter().map(|byte| format!("{byte:02X}")).collect(),
            (Text::Visible, 9 | 10 | 12, _) => String::from_utf8(bytes.to_vec()).ok()?,
            _ => return None,
        }));
    }
    if got != tag(point.data_type) && !(got == 22 && point.data_type == DataType::Uint8) {
        return None;
    }
    let words = match bytes {
        [on] if point.data_type == DataType::Bool => return Some(Value::Bool(*on != 0)),
        [one] => vec![u16::from_be_bytes([*one, *one])],
        _ => bytes
            .chunks(2)
            .map(|pair| u16::from_be_bytes([pair.first().copied().unwrap_or(0), pair.get(1).copied().unwrap_or(0)]))
            .collect(),
    };
    Some(decode_with(point, order(point), &words))
}
