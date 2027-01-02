//! 명령 처리. 요청 데이터는 감시 타이머부터이고, 결과는 종료 코드와 응답 데이터다.

use std::collections::HashSet;

use fieldmock_core::{Access, Unmapped};

use super::device::{Device, by_code, by_name};
use crate::bank::{Bank, Fault};
use crate::fault::Want;

pub const BAD_ASCII: u16 = 0xC050;
const WORD_COUNT: u16 = 0xC051;
const BIT_COUNT: u16 = 0xC052;
const RANDOM_WORD_COUNT: u16 = 0xC053;
const RANDOM_BIT_COUNT: u16 = 0xC054;
pub const ADDRESS: u16 = 0xC056;
const COMMAND: u16 = 0xC059;
const DEVICE: u16 = 0xC05B;
const REQUEST: u16 = 0xC05C;
const LENGTH: u16 = 0xC061;

const MODEL: &str = "Q03UDECPU";
const MODEL_CODE: u32 = 0x0268;

pub struct Outcome {
    pub end_code: u16,
    pub data: Vec<u8>,
    pub summary: String,
}

pub fn hex(digits: &[u8]) -> Option<u32> {
    digits
        .iter()
        .try_fold(0u32, |total, digit| Some(total.checked_mul(16)? + char::from(*digit).to_digit(16)?))
}

/// 바이너리는 하위 바이트부터, ASCII 는 16진 글자를 상위 자리부터 싣는다.
pub struct Reader<'a> {
    data: &'a [u8],
    ascii: bool,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8], ascii: bool) -> Self {
        Reader { data, ascii }
    }

    fn take(&mut self, size: usize) -> Result<&'a [u8], u16> {
        let (taken, rest) = self.data.split_at_checked(size).ok_or(LENGTH)?;
        self.data = rest;
        Ok(taken)
    }

    /// 바이너리로 `size` 바이트(4 이하)인 수
    pub fn number(&mut self, size: usize) -> Result<u32, u16> {
        if self.ascii {
            hex(self.take(size * 2)?).ok_or(BAD_ASCII)
        } else {
            Ok(self.take(size)?.iter().rev().fold(0, |total, byte| total << 8 | u32::from(*byte)))
        }
    }

    /// 디바이스 코드와 번호. `wide` 는 iQ-R 형식(서브커맨드 0002, 0003)이다.
    fn device(&mut self, wide: bool) -> Result<(&'static Device, u32), u16> {
        if !self.ascii {
            let number = self.number(if wide { 4 } else { 3 })?;
            let code = self.number(if wide { 2 } else { 1 })?;
            return Ok((by_code(code).ok_or(DEVICE)?, number));
        }
        let name = self.take(if wide { 4 } else { 2 })?;
        let digits = self.take(if wide { 8 } else { 6 })?;
        let name = std::str::from_utf8(name).map_err(|_| BAD_ASCII)?;
        let device = by_name(name.trim_end_matches(['*', ' '])).ok_or(DEVICE)?;
        let digits = std::str::from_utf8(digits).map_err(|_| BAD_ASCII)?.trim_start_matches(' ');
        if digits.is_empty() || !digits.bytes().all(|digit| digit.is_ascii_hexdigit()) {
            return Err(BAD_ASCII);
        }
        let number = u32::from_str_radix(digits, device.wire_radix).map_err(|_| BAD_ASCII)?;
        Ok((device, number))
    }

    /// 비트 `count` 개. 바이너리는 한 바이트에 둘, ASCII 는 글자 하나씩이다.
    pub fn bits(&mut self, count: usize) -> Result<Vec<u16>, u16> {
        if self.ascii {
            let digits = self.take(count)?;
            return digits
                .iter()
                .map(|digit| match digit {
                    b'0' => Ok(0),
                    b'1' => Ok(1),
                    _ => Err(REQUEST),
                })
                .collect();
        }
        let packed = self.take(count.div_ceil(2))?;
        let nibbles = packed.iter().flat_map(|byte| [byte >> 4 & 1, byte & 1]);
        Ok(nibbles.take(count).map(u16::from).collect())
    }

    pub fn end(&self) -> Result<(), u16> {
        if self.data.is_empty() { Ok(()) } else { Err(LENGTH) }
    }
}

pub struct Writer {
    pub bytes: Vec<u8>,
    ascii: bool,
}

impl Writer {
    pub fn new(ascii: bool) -> Self {
        Writer { bytes: Vec::new(), ascii }
    }

    pub fn number(&mut self, value: u32, size: usize) {
        if self.ascii {
            self.bytes.extend(format!("{value:0width$X}", width = size * 2).bytes());
        } else {
            self.bytes.extend(value.to_le_bytes().iter().take(size));
        }
    }

    pub fn bits(&mut self, bits: &[u16]) {
        if self.ascii {
            self.bytes.extend(bits.iter().map(|bit| b'0' + u8::from(*bit != 0)));
        } else {
            let nibble = |bit: Option<&u16>| u8::from(bit.is_some_and(|bit| *bit != 0));
            self.bytes
                .extend(bits.chunks(2).map(|pair| nibble(pair.first()) << 4 | nibble(pair.get(1))));
        }
    }
}

/// 값을 다루는 명령인지. `body` 는 감시 타이머부터다
pub fn want(body: &[u8], ascii: bool) -> Option<Want> {
    let command = if ascii {
        hex(body.get(4..8)?)?
    } else {
        u16::from_le_bytes([*body.get(2)?, *body.get(3)?]).into()
    };
    match command >> 8 {
        0x04 => Some(Want::Read),
        0x14 => Some(Want::Write),
        _ => None,
    }
}

pub fn handle(bank: &mut Bank, body: &[u8], ascii: bool) -> Outcome {
    let mut reader = Reader::new(body, ascii);
    let mut data = Writer::new(ascii);
    let mut summary = String::from("Unreadable command");
    let end_code = run(bank, &mut reader, &mut data, &mut summary).err().unwrap_or(0);
    Outcome {
        end_code,
        data: data.bytes,
        summary,
    }
}

fn run(bank: &mut Bank, reader: &mut Reader, out: &mut Writer, summary: &mut String) -> Result<(), u16> {
    let _timer = reader.number(2)?;
    let command = reader.number(2)?;
    let sub = reader.number(2)?;
    *summary = format!("Command {command:04X} {sub:04X}");
    let wide = sub & 2 != 0;
    match (command, sub) {
        (0x0101, 0) => {
            *summary = "Read CPU model".into();
            reader.end()?;
            out.bytes.extend(format!("{MODEL:<16}").bytes());
            out.number(MODEL_CODE, 2);
            Ok(())
        }
        (0x0401 | 0x1401, 1 | 3) => {
            let (device, start) = reader.device(wide)?;
            let count = reader.number(2)? as usize;
            let verb = if command == 0x0401 { "Read" } else { "Write" };
            *summary = format!("{verb} {} x{count} bits", device.show(start));
            if !device.bits {
                return Err(REQUEST);
            }
            if count == 0 || count > if reader.ascii { 3584 } else { 7168 } {
                return Err(BIT_COUNT);
            }
            let space = u16::from(device.code);
            if command == 0x0401 {
                reader.end()?;
                out.bits(&bank.read(space, start, count).map_err(end_code)?);
                return Ok(());
            }
            let bits = reader.bits(count)?;
            reader.end()?;
            bank.write(space, start, &bits).map_err(end_code)
        }
        (0x0401 | 0x1401, 0 | 2) => {
            let (device, start) = reader.device(wide)?;
            let count = reader.number(2)?;
            let verb = if command == 0x0401 { "Read" } else { "Write" };
            *summary = format!("{verb} {} x{count}", device.show(start));
            if !(1..=960).contains(&count) {
                return Err(WORD_COUNT);
            }
            if command == 0x0401 {
                reader.end()?;
                for index in 0..count {
                    out.number(u32::from(word(bank, device, start, index)?), 2);
                }
                return Ok(());
            }
            let mut cells = Vec::new();
            for index in 0..count {
                let value = reader.number(2)? as u16;
                put_word(bank, device, start, index, value, &mut cells)?;
            }
            reader.end()?;
            apply(bank, &cells)
        }
        (0x0403, 0 | 2) => {
            let words = reader.number(1)?;
            let doubles = reader.number(1)?;
            *summary = format!("Random read of {words} words and {doubles} double words");
            if !(1..=if wide { 96 } else { 192 }).contains(&(words + doubles)) {
                return Err(RANDOM_WORD_COUNT);
            }
            for index in 0..words + doubles {
                let (device, start) = reader.device(wide)?;
                let low = u32::from(word(bank, device, start, 0)?);
                if index < words {
                    out.number(low, 2);
                } else {
                    // 번호가 낮은 디바이스가 하위 워드다
                    out.number(u32::from(word(bank, device, start, 1)?) << 16 | low, 4);
                }
            }
            reader.end()
        }
        (0x1402, 0 | 2) => {
            let words = reader.number(1)?;
            let doubles = reader.number(1)?;
            *summary = format!("Random write of {words} words and {doubles} double words");
            if !(1..=if wide { 960 } else { 1920 }).contains(&(words * 12 + doubles * 14)) {
                return Err(RANDOM_WORD_COUNT);
            }
            let mut cells = Vec::new();
            for index in 0..words + doubles {
                let (device, start) = reader.device(wide)?;
                if index < words {
                    let value = reader.number(2)?;
                    put_word(bank, device, start, 0, value as u16, &mut cells)?;
                } else {
                    let value = reader.number(4)?;
                    put_word(bank, device, start, 0, value as u16, &mut cells)?;
                    put_word(bank, device, start, 1, (value >> 16) as u16, &mut cells)?;
                }
            }
            reader.end()?;
            apply(bank, &cells)
        }
        (0x1402, 1 | 3) => {
            let count = reader.number(1)?;
            *summary = format!("Random write of {count} bits");
            if !(1..=if wide { 94 } else { 188 }).contains(&count) {
                return Err(RANDOM_BIT_COUNT);
            }
            let mut cells = Vec::new();
            for _ in 0..count {
                let (device, number) = reader.device(wide)?;
                let value = reader.number(if wide { 2 } else { 1 })?;
                if !device.bits || value > 1 {
                    return Err(REQUEST);
                }
                cells.push((u16::from(device.code), number, value as u16));
            }
            reader.end()?;
            apply(bank, &cells)
        }
        _ => Err(COMMAND),
    }
}

fn end_code(fault: Fault) -> u16 {
    match fault {
        Fault::Unmapped => ADDRESS,
        Fault::ReadOnly => DEVICE,
        Fault::Invalid => REQUEST,
    }
}

/// `start` 에서 `index` 워드 떨어진 자리. 비트 디바이스는 16점이 한 워드다.
fn offset(device: &Device, start: u32, index: u32) -> Result<u32, u16> {
    let step = if device.bits { 16 } else { 1 };
    index.checked_mul(step).and_then(|step| start.checked_add(step)).ok_or(ADDRESS)
}

/// 비트 디바이스 16점. 하나라도 맵에 있으면 나머지는 꺼진 것으로 본다.
fn sixteen(bank: &Bank, space: u16, first: u32) -> Result<Vec<Option<u16>>, u16> {
    let bits: Vec<_> = (0..16)
        .map(|bit| Some(bank.peek(space, first.checked_add(bit)?, 1)?.first().copied().unwrap_or(0)))
        .collect();
    if bits.iter().all(Option::is_none) && bank.map.unmapped == Unmapped::Error {
        return Err(ADDRESS);
    }
    Ok(bits)
}

fn word(bank: &Bank, device: &Device, start: u32, index: u32) -> Result<u16, u16> {
    let space = u16::from(device.code);
    let first = offset(device, start, index)?;
    if !device.bits {
        return bank
            .read(space, first, 1)
            .map(|cells| cells.first().copied().unwrap_or(0))
            .map_err(end_code);
    }
    let bits = sixteen(bank, space, first)?;
    Ok((0..).zip(bits).fold(0, |word, (bit, value)| word | (value.unwrap_or(0) & 1) << bit))
}

type Cell = (u16, u32, u16);

fn put_word(bank: &Bank, device: &Device, start: u32, index: u32, value: u16, cells: &mut Vec<Cell>) -> Result<(), u16> {
    let space = u16::from(device.code);
    let first = offset(device, start, index)?;
    if !device.bits {
        cells.push((space, first, value));
        return Ok(());
    }
    for (bit, present) in (0..).zip(sixteen(bank, space, first)?) {
        if present.is_some() {
            cells.push((space, first + bit, value >> bit & 1));
        }
    }
    Ok(())
}

/// 모두 쓸 수 있는지 먼저 보고 한꺼번에 쓴다. 하나라도 안 되면 아무것도 바꾸지 않는다.
fn apply(bank: &mut Bank, cells: &[Cell]) -> Result<(), u16> {
    let mut locked = HashSet::new();
    for point in bank.map.points.iter().filter(|point| point.access == Access::R) {
        if let Some(slot) = bank.slot(point) {
            let cells = (slot.offset..).take(slot.cells(point));
            locked.extend(cells.map(|offset| (slot.space, offset)));
        }
    }
    for (space, offset, _) in cells {
        bank.read(*space, *offset, 1).map_err(end_code)?;
        if locked.contains(&(*space, *offset)) {
            return Err(DEVICE);
        }
    }
    for run in cells.chunk_by(|a, b| a.0 == b.0 && a.1.checked_add(1) == Some(b.1)) {
        let values: Vec<u16> = run.iter().map(|cell| cell.2).collect();
        if let Some((space, start, _)) = run.first() {
            bank.write(*space, *start, &values).map_err(end_code)?;
        }
    }
    Ok(())
}
