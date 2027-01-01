//! Logix 태그 서비스 (1756-PM020 1, 2장). 심벌 목록은 맵이 바뀔 때만 다시 만든다.

use std::collections::{BTreeMap, HashMap};

use fieldmock_core::codec::{decode_with, encode_with};
use fieldmock_core::{Access, DataType, Point, Unmapped, Value};

use super::cip::{Failure, Reply, fail, fail_with};
use super::wire::{Bytes, Path};
use crate::bank::{Bank, Fault};

const PATH_SYNTAX: u8 = 0x04;
const PATH_UNKNOWN: u8 = 0x05;
const MORE_DATA: u8 = 0x06;
const BAD_VALUE: u8 = 0x09;
const DENIED: u8 = 0x0F;
pub const TOO_SHORT: u8 = 0x13;
const NO_ATTRIBUTE: u8 = 0x14;
const TOO_LONG: u8 = 0x15;
const BAD_PARAMETER: u8 = 0x03;

const BEYOND_END: Failure = fail_with(0xFF, 0x2105);
const OFFSET_BEYOND_END: Failure = fail_with(0xFF, 0x2104);
const WRONG_TYPE: Failure = fail_with(0xFF, 0x2107);

const MAX_ELEMENT: u32 = 65_535;

/// 별칭이 아닌 태그라는 표시
const BASE_TAG: u32 = 1 << 26;

pub struct Tag {
    /// 범위를 뺀 이름
    name: String,
    /// `Program:Main` 처럼 프로그램 범위의 태그면 그 이름
    program: Option<String>,
    array: bool,
    /// 원소 번호와 맵의 행. 배열이 아니면 0번 하나다
    elements: BTreeMap<u32, usize>,
}

impl Tag {
    fn size(&self) -> u32 {
        self.elements.last_key_value().map_or(0, |(last, _)| last + 1)
    }
}

/// 태그 목록에 나오는 심벌 하나
struct Symbol {
    name: String,
    kind: u16,
    size: u32,
    access: u8,
    tag: Option<usize>,
}

#[derive(Default)]
pub struct Index {
    tags: Vec<Tag>,
    names: HashMap<String, usize>,
    /// 범위(소문자 프로그램 이름, 컨트롤러는 빈 글자)마다의 심벌. 인스턴스 번호는 순서 + 1 이다
    scopes: HashMap<String, Vec<Symbol>>,
}

fn code(kind: DataType) -> Option<u16> {
    Some(match kind {
        DataType::Bool => 0xC1,
        DataType::Int8 => 0xC2,
        DataType::Int16 => 0xC3,
        DataType::Int32 => 0xC4,
        DataType::Int64 => 0xC5,
        DataType::Uint8 => 0xC6,
        DataType::Uint16 => 0xC7,
        DataType::Uint32 => 0xC8,
        DataType::Uint64 => 0xC9,
        DataType::Float32 => 0xCA,
        DataType::Float64 => 0xCB,
        DataType::String => return None,
    })
}

pub fn size(kind: DataType) -> usize {
    if kind == DataType::Bool { 1 } else { kind.bytes() }
}

/// 범위, 이름, 원소 번호로 나눈다.
pub fn split(at: &str) -> Result<(Option<&str>, &str, Option<u32>), String> {
    let at = at.trim();
    let bad = |reason: &str| format!("\"{at}\": {reason}");
    let (program, rest) = match at.get(..8) {
        Some(prefix) if prefix.eq_ignore_ascii_case("program:") => {
            let (program, rest) = at
                .split_once('.')
                .ok_or_else(|| bad("a program needs a tag name, such as Program:Main.Counter"))?;
            check_name(&program[8..]).map_err(bad)?;
            (Some(program), rest)
        }
        _ => (None, at),
    };
    for part in rest.split('.') {
        check_name(part.split_once('[').map_or(part, |(name, _)| name)).map_err(bad)?;
        if let Some((_, index)) = part.split_once('[') {
            index
                .strip_suffix(']')
                .and_then(number)
                .ok_or_else(|| bad("an array index is one number from 0 to 65535"))?;
        }
    }
    match rest.strip_suffix(']').and_then(|rest| rest.rsplit_once('[')) {
        Some((name, index)) => Ok((program, name, number(index))),
        None => Ok((program, rest, None)),
    }
}

fn number(digits: &str) -> Option<u32> {
    let plain = !digits.is_empty() && digits.bytes().all(|digit| digit.is_ascii_digit());
    plain.then(|| digits.parse().ok()).flatten().filter(|index| *index <= MAX_ELEMENT)
}

fn check_name(name: &str) -> Result<(), &'static str> {
    let mut letters = name.bytes();
    let starts = letters.next().is_some_and(|first| first.is_ascii_alphabetic() || first == b'_');
    if starts && name.len() <= 40 && letters.all(|letter| letter.is_ascii_alphanumeric() || letter == b'_') {
        Ok(())
    } else {
        Err("a tag name has up to 40 letters, digits and _, and does not start with a digit")
    }
}

pub fn check(point: &Point) -> Result<(), String> {
    let (_, _, element) = split(&point.at)?;
    match point.data_type {
        DataType::String => Err("STRING tags are structures, which are not simulated".into()),
        DataType::Bool if element.is_some() => Err("BOOL arrays are not simulated".into()),
        _ => Ok(()),
    }
}

impl Index {
    pub fn build(bank: &Bank) -> Index {
        let mut index = Index::default();
        for (row, point) in bank.map.points.iter().enumerate() {
            let Ok((program, name, element)) = split(&point.at) else { continue };
            if check(point).is_err() {
                continue;
            }
            let full = program.map_or(name.to_string(), |program| format!("{program}.{name}"));
            let slot = *index.names.entry(full.to_ascii_lowercase()).or_insert_with(|| {
                index.tags.push(Tag {
                    name: name.into(),
                    program: program.map(String::from),
                    array: false,
                    elements: BTreeMap::new(),
                });
                index.tags.len() - 1
            });
            if let Some(tag) = index.tags.get_mut(slot) {
                tag.array |= element.is_some();
                tag.elements.entry(element.unwrap_or(0)).or_insert(row);
            }
        }
        for (row, tag) in index.tags.iter().enumerate() {
            let scope = tag.program.as_deref().unwrap_or_default();
            if let Some(program) = &tag.program
                && !index.scopes.contains_key(&program.to_ascii_lowercase())
            {
                index.scopes.entry(String::new()).or_default().push(Symbol {
                    name: program.clone(),
                    kind: 0x1068,
                    size: 0,
                    access: 0,
                    tag: None,
                });
            }
            let symbols = index.scopes.entry(scope.to_ascii_lowercase()).or_default();
            // 구조체의 멤버는 심벌이 아니다
            if tag.name.contains(['.', '[']) {
                continue;
            }
            let points = || tag.elements.values().filter_map(|row| bank.map.points.get(*row));
            let Some(kind) = points().next().and_then(|point| code(point.data_type)) else {
                continue;
            };
            let locked = points().all(|point| point.access == Access::R);
            symbols.push(Symbol {
                name: tag.name.clone(),
                kind: kind | if tag.array { 0x2000 } else { 0 },
                size: if tag.array { tag.size() } else { 0 },
                access: if locked { 2 } else { 0 },
                tag: Some(row),
            });
        }
        index
    }

    fn find(&self, path: &Path) -> Result<Target<'_>, Failure> {
        let tag = if path.class.is_some() {
            let symbols = self.scopes.get(&path.name).ok_or(fail(PATH_UNKNOWN))?;
            let row = path
                .instance
                .and_then(|id| (id as usize).checked_sub(1))
                .and_then(|row| symbols.get(row));
            row.and_then(|symbol| symbol.tag).ok_or(fail(PATH_UNKNOWN))?
        } else {
            *self.names.get(&path.name).ok_or(fail_with(PATH_SYNTAX, 0))?
        };
        let tag = self.tags.get(tag).ok_or(fail(PATH_UNKNOWN))?;
        if path.element.is_some() && !tag.array {
            return Err(BEYOND_END);
        }
        Ok(Target {
            tag,
            start: path.element.unwrap_or(0),
        })
    }
}

struct Target<'a> {
    tag: &'a Tag,
    start: u32,
}

impl Target<'_> {
    /// 시작 원소의 타입. 맵에 없는 원소면 배열의 첫 항목을 따른다.
    fn kind(&self, bank: &Bank) -> Result<DataType, Failure> {
        let row = self.tag.elements.get(&self.start).or_else(|| self.tag.elements.values().next());
        row.and_then(|row| bank.map.points.get(*row))
            .map(|point| point.data_type)
            .ok_or(fail(PATH_UNKNOWN))
    }

    /// `count` 개가 태그 안에 있는지 본다.
    fn fits(&self, count: u16) -> Result<(), Failure> {
        let end = self.start.checked_add(count.into()).ok_or(BEYOND_END)?;
        if count == 0 || end > self.tag.size() {
            Err(BEYOND_END)
        } else {
            Ok(())
        }
    }

    fn point<'a>(&self, bank: &'a Bank, index: usize) -> Option<&'a Point> {
        let element = self.start.checked_add(u32::try_from(index).ok()?)?;
        bank.map.points.get(*self.tag.elements.get(&element)?)
    }

    /// 배열의 빈 원소는 PLC 에서처럼 0 이다.
    fn read(&self, bank: &Bank, kind: DataType, index: usize) -> Result<Vec<u8>, Failure> {
        match self.point(bank, index) {
            None => Ok(vec![0; size(kind)]),
            Some(point) if point.data_type != kind => Err(WRONG_TYPE),
            Some(point) => Ok(load(bank, point)),
        }
    }

    /// `offset` 부터 `length` 바이트에 걸친 원소들의 바이트. 원소 단위로 시작하고 끝난다.
    fn span(&self, bank: &Bank, kind: DataType, offset: usize, length: usize) -> Result<Vec<u8>, Failure> {
        let width = size(kind);
        let mut out = Vec::new();
        for index in offset / width..(offset + length).div_ceil(width) {
            out.extend(self.read(bank, kind, index)?);
        }
        Ok(out)
    }

    /// 모든 원소를 쓸 수 있을 때만 쓴다.
    fn write(&self, bank: &mut Bank, kind: DataType, first: usize, data: &[u8]) -> Result<(), Failure> {
        let mut writes = Vec::new();
        for (index, bytes) in (first..).zip(data.chunks(size(kind))) {
            let Some(point) = self.point(bank, index) else {
                if bank.map.unmapped == Unmapped::Zero {
                    continue;
                }
                return Err(BEYOND_END);
            };
            if point.data_type != kind {
                return Err(WRONG_TYPE);
            }
            if point.access == Access::R {
                return Err(fail(DENIED));
            }
            let slot = bank.slot(point).ok_or(fail(PATH_UNKNOWN))?;
            let current = bank.words_for(point, slot).unwrap_or_default();
            let words = encode_with(&raw(point), bank.map.order_of(point), &value(kind, bytes), &current).map_err(|_| fail(BAD_VALUE))?;
            writes.push((slot, words));
        }
        for (slot, words) in writes {
            bank.write(slot.space, slot.offset, &words).map_err(|fault| match fault {
                Fault::ReadOnly => fail(DENIED),
                Fault::Unmapped => fail(PATH_UNKNOWN),
                Fault::Invalid => fail(BAD_VALUE),
            })?;
        }
        Ok(())
    }
}

/// 통신에는 배율을 적용하지 않은 원시 값이 실린다.
fn raw(point: &Point) -> Point {
    Point {
        scale: 1.0,
        offset: 0.0,
        ..point.clone()
    }
}

fn load(bank: &Bank, point: &Point) -> Vec<u8> {
    let words = bank.slot(point).and_then(|slot| bank.words_for(point, slot)).unwrap_or_default();
    let value = decode_with(&raw(point), bank.map.order_of(point), &words);
    let kind = point.data_type;
    match kind {
        DataType::Bool => vec![if value.as_bool().unwrap_or(false) { 0xFF } else { 0 }],
        DataType::Float32 => (value.as_f64().unwrap_or(0.0) as f32).to_le_bytes().to_vec(),
        DataType::Float64 => value.as_f64().unwrap_or(0.0).to_le_bytes().to_vec(),
        _ => value.as_i128().unwrap_or(0).to_le_bytes().into_iter().take(size(kind)).collect(),
    }
}

fn value(kind: DataType, bytes: &[u8]) -> Value {
    let mut wide = [0u8; 8];
    for (to, from) in wide.iter_mut().zip(bytes) {
        *to = *from;
    }
    let bits = u64::from_le_bytes(wide);
    match kind {
        DataType::Bool => Value::Bool(bits != 0),
        DataType::Int8 => Value::Int((bits as i8).into()),
        DataType::Int16 => Value::Int((bits as i16).into()),
        DataType::Int32 => Value::Int((bits as i32).into()),
        DataType::Int64 => Value::Int(bits as i64),
        DataType::Float32 => Value::Float(f32::from_bits(bits as u32).into()),
        DataType::Float64 => Value::Float(f64::from_bits(bits)),
        _ => Value::Uint(bits),
    }
}

/// `4C` 와 `52`. `room` 은 응답 데이터에 쓸 수 있는 바이트 수다.
pub fn read(bank: &Bank, index: &Index, path: &Path, mut data: Bytes, fragmented: bool, room: usize) -> Reply {
    let target = index.find(path)?;
    let kind = target.kind(bank)?;
    let count = data.u16().ok_or(fail(TOO_SHORT))?;
    let offset = if fragmented {
        data.u32().ok_or(fail(TOO_SHORT))? as usize
    } else {
        0
    };
    if !data.0.is_empty() {
        return Err(fail(TOO_LONG));
    }
    target.fits(count)?;
    let width = size(kind);
    let left = (usize::from(count) * width)
        .checked_sub(offset)
        .filter(|left| *left > 0)
        .ok_or(BEYOND_END)?;
    // 원소가 쪼개지지 않게 돌려준다. 이어 읽는 위치는 클라이언트가 정하므로 원소 중간일 수도 있다
    let fitting = left.min(room.saturating_sub(2) / width * width);
    let mut out = code(kind).ok_or(fail(PATH_UNKNOWN))?.to_le_bytes().to_vec();
    out.extend(
        target
            .span(bank, kind, offset, fitting)?
            .into_iter()
            .skip(offset % width)
            .take(fitting),
    );
    Ok((if fitting < left { MORE_DATA } else { 0 }, out))
}

/// `4D` 와 `53`
pub fn write(bank: &mut Bank, index: &Index, path: &Path, mut data: Bytes, fragmented: bool) -> Reply {
    let target = index.find(path)?;
    let kind = target.kind(bank)?;
    let given = data.u16().ok_or(fail(TOO_SHORT))?;
    let count = data.u16().ok_or(fail(TOO_SHORT))?;
    let offset = if fragmented {
        data.u32().ok_or(fail(TOO_SHORT))? as usize
    } else {
        0
    };
    if Some(given) != code(kind) {
        return Err(WRONG_TYPE);
    }
    target.fits(count)?;
    let width = size(kind);
    let left = (usize::from(count) * width)
        .checked_sub(offset)
        .filter(|left| *left > 0)
        .ok_or(OFFSET_BEYOND_END)?;
    let values = if fragmented {
        if data.0.len() > left {
            return Err(BEYOND_END);
        }
        data.0
    } else {
        // 홀수 길이 뒤에 채움 바이트 하나를 붙이는 클라이언트가 있다
        if data.0.len() > left + left % 2 {
            return Err(fail(TOO_LONG));
        }
        data.take(left).ok_or(fail(TOO_SHORT))?
    };
    if values.is_empty() {
        return Err(fail(TOO_SHORT));
    }
    // 조각은 원소 중간에서 시작하거나 끝날 수 있다. 걸친 원소의 나머지 바이트는 그대로 둔다
    let mut bytes = target.span(bank, kind, offset, values.len())?;
    for (byte, new) in bytes.iter_mut().skip(offset % width).zip(values) {
        *byte = *new;
    }
    target.write(bank, kind, offset / width, &bytes)?;
    Ok((0, Vec::new()))
}

/// `4E`. OR 마스크를 먼저, AND 마스크를 나중에 적용한다.
pub fn modify(bank: &mut Bank, index: &Index, path: &Path, mut data: Bytes) -> Reply {
    let target = index.find(path)?;
    let kind = target.kind(bank)?;
    let mask = usize::from(data.u16().ok_or(fail(TOO_SHORT))?);
    if !kind.is_integer() || !matches!(mask, 1 | 2 | 4 | 8) || mask > size(kind) {
        return Err(fail(BAD_PARAMETER));
    }
    // 뒤에 남는 바이트는 보지 않는다. pycomm3 는 AND 마스크를 늘 8바이트로 보낸다
    let or = data.take(mask).ok_or(fail(TOO_SHORT))?;
    let and = data.take(mask).ok_or(fail(TOO_SHORT))?;
    target.fits(1)?;
    let mut bytes = target.read(bank, kind, 0)?;
    for (byte, (or, and)) in bytes.iter_mut().zip(or.iter().zip(and)) {
        *byte = (*byte | or) & and;
    }
    target.write(bank, kind, 0, &bytes)?;
    Ok((0, Vec::new()))
}

/// `55`. 경로의 인스턴스부터 들어가는 만큼 돌려준다.
pub fn list(index: &Index, path: &Path, mut data: Bytes, room: usize) -> Reply {
    let symbols = match index.scopes.get(&path.name) {
        Some(symbols) => symbols.as_slice(),
        None if path.name.is_empty() => &[],
        None => return Err(fail_with(PATH_SYNTAX, 0)),
    };
    let count = data.u16().ok_or(fail(TOO_SHORT))?;
    let attributes: Vec<u16> = (0..count.min(16)).map_while(|_| data.u16()).collect();
    if attributes.len() != usize::from(count) {
        return Err(fail(TOO_SHORT));
    }
    let mut out = Vec::new();
    for (id, symbol) in (1u32..).zip(symbols).skip((path.instance.unwrap_or(0) as usize).saturating_sub(1)) {
        let mut entry = id.to_le_bytes().to_vec();
        for attribute in &attributes {
            match attribute {
                1 => {
                    entry.extend((symbol.name.len() as u16).to_le_bytes());
                    entry.extend(symbol.name.bytes());
                }
                2 => entry.extend(symbol.kind.to_le_bytes()),
                // 심벌 주소와 객체 주소는 쓰이지 않는다
                3 | 5 => entry.extend([0; 4]),
                6 => entry.extend(BASE_TAG.to_le_bytes()),
                8 => {
                    entry.extend(symbol.size.to_le_bytes());
                    entry.extend([0; 8]);
                }
                10 => entry.push(symbol.access),
                _ => return Err(fail(NO_ATTRIBUTE)),
            }
        }
        if out.len() + entry.len() > room {
            return Ok((MORE_DATA, out));
        }
        out.extend(entry);
    }
    Ok((0, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_names_are_checked() {
        let check = |at: &str, kind| check(&Point::tag("p", at, kind));
        for good in [
            "Line1_Speed",
            "Program:Main.Counter",
            "Recipe[3]",
            "_x",
            "Motor.Speed",
            "Motor[2].Speed[1]",
        ] {
            assert_eq!(check(good, DataType::Int32), Ok(()), "{good}");
        }
        for bad in [
            "",
            "1st",
            "a b",
            "a..b",
            "a.",
            "Program:Main",
            "Program:.x",
            "a[1,2]",
            "a[",
            "a[]",
            "a[-1]",
            "a[65536]",
            "a[1]b",
            "Counter.5",
            "한글",
            "프로그램이름",
        ] {
            assert!(check(bad, DataType::Int32).is_err(), "{bad}");
        }
        assert!(check("Name", DataType::String).is_err() && check("Bits[3]", DataType::Bool).is_err());
        let long = "a".repeat(41);
        assert!(check(&long, DataType::Int32).is_err());
    }
}
