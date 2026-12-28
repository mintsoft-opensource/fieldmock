//! 심벌 표와 값의 바이트 배치. 이름으로 적은 항목은 인덱스 그룹 0x4040 에 차례로 놓는다.

use fieldmock_core::codec::decode_with;
use fieldmock_core::{Access, ByteSlot, DataType, Point, Value};

use crate::bank::{Bank, Fault};

pub const NAMED: u32 = 0x4040;

pub const INVALID_GROUP: u32 = 0x702;
pub const INVALID_OFFSET: u32 = 0x703;
pub const ACCESS_DENIED: u32 = 0x704;
pub const INVALID_SIZE: u32 = 0x705;
pub const INVALID_DATA: u32 = 0x706;
pub const SYMBOL_NOT_FOUND: u32 = 0x710;

#[derive(Debug, PartialEq)]
pub enum Address {
    Name(String),
    Index(u32, u32),
}

impl Address {
    pub fn parse(text: &str) -> Result<Address, String> {
        let text = text.trim();
        if let Some((group, offset)) = text.split_once(':') {
            let hex = |part: &str| {
                let digits = part.strip_prefix("0x").or_else(|| part.strip_prefix("0X")).unwrap_or(part);
                digits
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit())
                    .then(|| u32::from_str_radix(digits, 16).ok())
                    .flatten()
            };
            return match (hex(group), hex(offset)) {
                (Some(NAMED), _) => Err("index group 0x4040 is used for the named symbols".into()),
                (Some(0xf000..=0xf01f | 0xf080..=0xf08f), _) => Err("this index group is used by ADS itself".into()),
                (Some(group), Some(offset)) => Ok(Address::Index(group, offset)),
                _ => Err(format!("\"{text}\" is not an index address such as 0x4020:0x10")),
            };
        }
        if text.is_empty() || text.len() > 255 || text.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(format!("\"{text}\" is not a symbol name such as MAIN.temperature"));
        }
        Ok(Address::Name(text.into()))
    }
}

pub struct Symbol {
    pub name: String,
    pub group: u32,
    pub offset: u32,
    pub size: u32,
    row: usize,
}

fn size(point: &Point) -> u32 {
    match point.data_type {
        DataType::Bool => 1,
        DataType::String => u32::from(point.length.unwrap_or(2)) + 1,
        kind => kind.bytes() as u32,
    }
}

/// 맵의 항목 순서대로 만든 표. 주소를 읽을 수 없는 항목은 빠진다.
pub fn table(bank: &Bank) -> Vec<Symbol> {
    let mut next = 0u32;
    let mut symbols = Vec::with_capacity(bank.map.points.len());
    for (row, point) in bank.map.points.iter().enumerate() {
        let size = size(point);
        let (name, group, offset) = match Address::parse(&point.at) {
            Ok(Address::Index(group, offset)) => (point.name.clone(), group, offset),
            Ok(Address::Name(name)) => {
                let offset = next;
                next = next.saturating_add(size.next_multiple_of(8));
                (name, NAMED, offset)
            }
            Err(_) => continue,
        };
        symbols.push(Symbol {
            name,
            group,
            offset,
            size,
            row,
        });
    }
    symbols
}

/// 이름으로 찾는다. TwinCAT 처럼 대소문자를 가리지 않는다.
pub fn find<'a>(symbols: &'a [Symbol], name: &str) -> Result<&'a Symbol, u32> {
    symbols
        .iter()
        .find(|symbol| symbol.group == NAMED && symbol.name.eq_ignore_ascii_case(name))
        .ok_or(SYMBOL_NOT_FOUND)
}

impl Symbol {
    fn point<'a>(&self, bank: &'a Bank) -> Result<&'a Point, u32> {
        bank.map.points.get(self.row).ok_or(SYMBOL_NOT_FOUND)
    }

    pub fn is_text(&self, bank: &Bank) -> bool {
        self.point(bank).is_ok_and(|point| point.data_type == DataType::String)
    }

    /// 전송되는 바이트. 수치는 리틀엔디언, 문자열은 0 으로 끝난다.
    pub fn read(&self, bank: &Bank) -> Result<Vec<u8>, u32> {
        let point = self.point(bank)?;
        let slot = bank.slot(point).ok_or(SYMBOL_NOT_FOUND)?;
        let words = bank.words_for(point, slot).ok_or(SYMBOL_NOT_FOUND)?;
        let mut bytes: Vec<u8> = words.iter().flat_map(|word| word.to_be_bytes()).collect();
        match point.data_type {
            DataType::Bool => bytes = vec![u8::from(words.iter().any(|word| *word != 0))],
            DataType::String => bytes.truncate(usize::from(point.length.unwrap_or(2))),
            DataType::Int8 | DataType::Uint8 => {
                let first = words.first().copied().unwrap_or(0);
                bytes = vec![match point.byte.unwrap_or_default() {
                    ByteSlot::High => (first >> 8) as u8,
                    ByteSlot::Low => first as u8,
                }];
            }
            _ => bytes.reverse(),
        }
        bytes.resize(self.size as usize, 0);
        Ok(bytes)
    }

    /// 앞에서부터 `bytes` 만큼 덮어쓴다. 짧으면 나머지는 지금 값이다.
    pub fn write(&self, bank: &mut Bank, start: usize, bytes: &[u8]) -> Result<(), u32> {
        let mut image = self.read(bank)?;
        let end = start.checked_add(bytes.len()).ok_or(INVALID_SIZE)?;
        image.get_mut(start..end).ok_or(INVALID_SIZE)?.copy_from_slice(bytes);
        let point = self.point(bank)?;
        let value = match point.data_type {
            DataType::Bool => Value::Bool(image.iter().any(|byte| *byte != 0)),
            DataType::String => {
                let end = image.iter().position(|byte| *byte == 0).unwrap_or(image.len());
                let text = image.get(..end.min(image.len() - 1)).unwrap_or_default();
                Value::Text(String::from_utf8(text.to_vec()).map_err(|_| INVALID_DATA)?)
            }
            kind => {
                let words: Vec<u16> = if kind.bytes() == 1 {
                    image.iter().map(|byte| u16::from_be_bytes([*byte, *byte])).collect()
                } else {
                    image.reverse();
                    image.as_chunks().0.iter().copied().map(u16::from_be_bytes).collect()
                };
                decode_with(point, bank.map.order_of(point), &words)
            }
        };
        let name = point.name.clone();
        bank.set(&name, &value).map_err(|fault| match fault {
            Fault::Unmapped => SYMBOL_NOT_FOUND,
            Fault::ReadOnly => ACCESS_DENIED,
            Fault::Invalid => INVALID_DATA,
        })
    }

    /// AdsSymbolEntry: 길이, 그룹, 오프셋, 크기, 타입, 플래그, 글자 길이 셋, 이름, 타입 이름, 설명
    pub fn entry(&self, bank: &Bank) -> Result<Vec<u8>, u32> {
        let point = self.point(bank)?;
        let (id, kind) = match point.data_type {
            DataType::Bool => (33, "BOOL".to_string()),
            DataType::Int8 => (16, "SINT".into()),
            DataType::Uint8 => (17, "USINT".into()),
            DataType::Int16 => (2, "INT".into()),
            DataType::Uint16 => (18, "UINT".into()),
            DataType::Int32 => (3, "DINT".into()),
            DataType::Uint32 => (19, "UDINT".into()),
            DataType::Int64 => (20, "LINT".into()),
            DataType::Uint64 => (21, "ULINT".into()),
            DataType::Float32 => (4, "REAL".into()),
            DataType::Float64 => (5, "LREAL".into()),
            DataType::String => (30, format!("STRING({})", self.size - 1)),
        };
        let mut comment = point.description.as_str();
        while comment.len() > 255 {
            comment = comment.char_indices().next_back().map_or("", |(end, _)| &comment[..end]);
        }
        let texts = [self.name.as_str(), &kind, comment];
        let length = 30 + texts.iter().map(|text| text.len() + 1).sum::<usize>();
        // 읽기 전용이면 ADSSYMBOLFLAG_READONLY
        let flags = if point.access == Access::R { 0x20 } else { 0 };
        let mut entry: Vec<u8> = [length as u32, self.group, self.offset, self.size, id, flags]
            .iter()
            .flat_map(|field| field.to_le_bytes())
            .collect();
        entry.extend(texts.iter().flat_map(|text| (text.len() as u16).to_le_bytes()));
        for text in texts {
            entry.extend(text.as_bytes());
            entry.push(0);
        }
        Ok(entry)
    }
}

/// 인덱스 그룹의 한 구간에 걸친 심벌들과, 심벌마다 겹치는 범위(심벌 안의 시작, 길이). 빈 곳이 있으면 오류다.
fn span(symbols: &[Symbol], group: u32, offset: u32, length: usize) -> Result<Vec<(&Symbol, usize, usize)>, u32> {
    if !symbols.iter().any(|symbol| symbol.group == group) {
        return Err(INVALID_GROUP);
    }
    if length == 0 {
        return Err(INVALID_SIZE);
    }
    let end = u64::from(offset) + length as u64;
    let mut at = u64::from(offset);
    let mut parts = Vec::new();
    while at < end {
        let (symbol, start) = symbols
            .iter()
            .filter(|symbol| symbol.group == group)
            .find_map(|symbol| {
                let start = at.checked_sub(symbol.offset.into())?;
                (start < u64::from(symbol.size)).then_some((symbol, start))
            })
            .ok_or(INVALID_OFFSET)?;
        let count = (u64::from(symbol.size) - start).min(end - at);
        parts.push((symbol, start as usize, count as usize));
        at += count;
    }
    Ok(parts)
}

pub fn read_range(bank: &Bank, symbols: &[Symbol], group: u32, offset: u32, length: usize) -> Result<Vec<u8>, u32> {
    let mut out = Vec::new();
    for (symbol, start, count) in span(symbols, group, offset, length)? {
        out.extend(symbol.read(bank)?.iter().skip(start).take(count));
    }
    Ok(out)
}

/// 읽기 전용 항목이 끼어 있으면 아무것도 쓰지 않는다.
pub fn write_range(bank: &mut Bank, symbols: &[Symbol], group: u32, offset: u32, mut data: &[u8]) -> Result<(), u32> {
    let parts = span(symbols, group, offset, data.len())?;
    for (symbol, ..) in &parts {
        if symbol.point(bank)?.access == Access::R {
            return Err(ACCESS_DENIED);
        }
    }
    for (symbol, start, count) in parts {
        let (part, rest) = data.split_at_checked(count).ok_or(INVALID_SIZE)?;
        symbol.write(bank, start, part)?;
        data = rest;
    }
    Ok(())
}
