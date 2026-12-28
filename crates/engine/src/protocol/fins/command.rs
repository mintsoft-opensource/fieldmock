//! FINS 명령 (W342 5-3). 결과는 종료 코드(W342 5-1-3)와 응답 데이터다.

use fieldmock_core::Value;

use super::area::Area;
use crate::bank::{Bank, Fault};

const UNDEFINED: u16 = 0x0401;
const TOO_LONG: u16 = 0x1001;
const TOO_SHORT: u16 = 0x1002;
const COUNT_MISMATCH: u16 = 0x1003;
const NO_AREA: u16 = 0x1101;
const BAD_START: u16 = 0x1103;
const BAD_END: u16 = 0x1104;
const RESPONSE_TOO_LONG: u16 = 0x110B;
const BAD_PARAMETER: u16 = 0x110C;
const READ_ONLY: u16 = 0x2101;

/// 응답 데이터의 최대 길이: 프레임 2012바이트에서 머리 12, 종료 코드 2를 뺀 것
const MAX_DATA: usize = 1998;
const MAX_MULTIPLE: usize = 167;

const MODEL: &str = "CJ2H-CPU68";
const VERSION: &str = "01.40";

pub struct Outcome {
    pub end_code: u16,
    pub data: Vec<u8>,
    pub summary: String,
}

pub fn handle(bank: &mut Bank, command: [u8; 2], data: &[u8]) -> Outcome {
    let mut summary = format!("Command {:02X}{:02X}", command[0], command[1]);
    let result = run(bank, command, data, &mut summary);
    let (end_code, data) = match result {
        Ok(data) => (0, data),
        Err(end_code) => (end_code, Vec::new()),
    };
    Outcome { end_code, data, summary }
}

/// 영역 코드, 워드(2바이트), 비트
struct Place {
    area: Area,
    bits: bool,
    word: u32,
    bit: u32,
}

impl Place {
    fn parse([code, high, low, bit]: [u8; 4]) -> Result<Place, u16> {
        let (area, bits) = Area::from_code(code).ok_or(NO_AREA)?;
        let place = Place {
            area,
            bits,
            word: u16::from_be_bytes([high, low]).into(),
            bit: if bits { bit.into() } else { 0 },
        };
        if place.word >= area.words() || place.bit > 15 {
            return Err(BAD_START);
        }
        Ok(place)
    }

    fn show(&self) -> String {
        if self.bits {
            format!("{}.{:02}", self.area.show(self.word), self.bit)
        } else {
            self.area.show(self.word)
        }
    }

    /// `count` 개를 담는 워드 수. 영역의 끝을 넘으면 오류다.
    fn words(&self, count: usize) -> Result<usize, u16> {
        let words = if self.bits {
            (self.bit as usize + count).div_ceil(16)
        } else {
            count
        };
        if self.word as usize + words > self.area.words() as usize {
            return Err(BAD_END);
        }
        Ok(words)
    }

    fn end_code(&self, bank: &Bank, fault: Fault) -> u16 {
        match fault {
            Fault::Unmapped if bank.read(self.area.code.into(), self.word, 1).is_err() => BAD_START,
            Fault::Unmapped => BAD_END,
            Fault::ReadOnly => READ_ONLY,
            Fault::Invalid => BAD_PARAMETER,
        }
    }

    fn cells(&self, bank: &Bank, count: usize) -> Result<Vec<u16>, u16> {
        bank.read(self.area.code.into(), self.word, self.words(count)?)
            .map_err(|fault| self.end_code(bank, fault))
    }

    fn read(&self, bank: &Bank, count: usize) -> Result<Vec<u8>, u16> {
        let cells = self.cells(bank, count)?;
        if !self.bits {
            return Ok(cells.into_iter().flat_map(u16::to_be_bytes).collect());
        }
        let bits = cells.iter().flat_map(|cell| (0..16).map(move |bit| (cell >> bit & 1) as u8));
        Ok(bits.skip(self.bit as usize).take(count).collect())
    }

    fn write(&self, bank: &mut Bank, count: usize, data: &[u8]) -> Result<(), u16> {
        let mut cells = self.cells(bank, count)?;
        if self.area.is_locked(self.word) {
            return Err(READ_ONLY);
        }
        if !self.bits {
            cells = data
                .chunks_exact(2)
                .map(|pair| pair.iter().fold(0, |word, byte| word << 8 | u16::from(*byte)))
                .collect();
        } else {
            if let Some(names) = self.flags(bank, count) {
                let refused = names.iter().find(|(_, writable)| !writable);
                if refused.is_some() {
                    return Err(READ_ONLY);
                }
                for ((name, _), value) in names.iter().zip(data) {
                    bank.set(name, &Value::Bool(value & 1 != 0))
                        .map_err(|fault| self.end_code(bank, fault))?;
                }
                return Ok(());
            }
            for (index, value) in (self.bit as usize..).zip(data) {
                if let Some(cell) = cells.get_mut(index / 16) {
                    let mask = 1u16 << (index % 16);
                    *cell = if value & 1 != 0 { *cell | mask } else { *cell & !mask };
                }
            }
        }
        bank.write(self.area.code.into(), self.word, &cells)
            .map_err(|fault| self.end_code(bank, fault))
    }

    /// 비트마다 bool 항목이 따로 있으면 그 이름들과 쓸 수 있는지. 같은 워드의 다른 비트를 건드리지 않으려고 이름으로 쓴다.
    fn flags(&self, bank: &Bank, count: usize) -> Option<Vec<(String, bool)>> {
        let space = u16::from(self.area.code);
        let mut found = vec![None; count];
        for point in &bank.map.points {
            let Some(slot) = bank.slot(point).filter(|slot| slot.space == space) else {
                continue;
            };
            let Some(bit) = slot.bit else { continue };
            let index = (i64::from(slot.offset) - i64::from(self.word)) * 16 + i64::from(bit) - i64::from(self.bit);
            if let Some(entry) = usize::try_from(index).ok().and_then(|index| found.get_mut(index)) {
                let writable = point.access != fieldmock_core::Access::R && !slot.locked;
                *entry = Some((point.name.clone(), writable));
            }
        }
        found.into_iter().collect()
    }
}

/// 영역, 시작 주소, 개수가 앞에 오는 명령의 나머지 데이터
fn target(data: &[u8]) -> Result<(Place, usize, &[u8]), u16> {
    let (&[code, high, low, bit, count_high, count_low], rest) = data.split_first_chunk::<6>().ok_or(TOO_SHORT)?;
    let count = usize::from(u16::from_be_bytes([count_high, count_low]));
    Ok((Place::parse([code, high, low, bit])?, count, rest))
}

fn run(bank: &mut Bank, command: [u8; 2], data: &[u8], summary: &mut String) -> Result<Vec<u8>, u16> {
    match command {
        [0x01, 0x01] => {
            let (place, count, rest) = target(data)?;
            *summary = format!("Read {} x{count}", place.show());
            if !rest.is_empty() {
                return Err(TOO_LONG);
            }
            if count * if place.bits { 1 } else { 2 } > MAX_DATA {
                return Err(RESPONSE_TOO_LONG);
            }
            if count == 0 {
                return Ok(Vec::new());
            }
            place.read(bank, count)
        }
        [0x01, 0x02] => {
            let (place, count, rest) = target(data)?;
            *summary = format!("Write {} x{count}", place.show());
            if rest.len() != count * if place.bits { 1 } else { 2 } {
                return Err(COUNT_MISMATCH);
            }
            if count > 0 {
                place.write(bank, count, rest)?;
            }
            Ok(Vec::new())
        }
        [0x01, 0x03] => {
            let (place, count, rest) = target(data)?;
            *summary = format!("Fill {} x{count}", place.show());
            if place.bits {
                return Err(NO_AREA);
            }
            match rest.len() {
                0 | 1 => return Err(TOO_SHORT),
                2 => {}
                _ => return Err(TOO_LONG),
            }
            // 영역을 넘는 개수는 채울 데이터를 만들기 전에 거른다
            place.words(count)?;
            if count > 0 {
                place.write(bank, count, &rest.repeat(count))?;
            }
            Ok(Vec::new())
        }
        [0x01, 0x04] => {
            let (items, rest) = data.as_chunks::<4>();
            *summary = format!("Read {} separate items", items.len());
            if !rest.is_empty() {
                return Err(TOO_SHORT);
            }
            if items.len() > MAX_MULTIPLE {
                return Err(TOO_LONG);
            }
            let mut out = Vec::new();
            for item in items {
                out.push(item[0]);
                out.extend(Place::parse(*item)?.read(bank, 1)?);
            }
            Ok(out)
        }
        [0x05, 0x01] => {
            *summary = "Read CPU unit data".into();
            match data {
                [] => Ok([identity(), configuration()].concat()),
                [0] => Ok(identity()),
                [1] => Ok(configuration()),
                [_] => Err(BAD_PARAMETER),
                _ => Err(TOO_LONG),
            }
        }
        [0x06, 0x01] => {
            *summary = "Read CPU unit status".into();
            if !data.is_empty() {
                return Err(TOO_LONG);
            }
            // 운전 중, RUN 모드, 오류와 메시지 없음
            let mut out = vec![0x01, 0x04];
            out.resize(10, 0);
            out.resize(26, b' ');
            Ok(out)
        }
        _ => Err(UNDEFINED),
    }
}

/// 형명 20, 내부 시스템 버전 20, 시스템용 40, 영역 정보 12바이트
fn identity() -> Vec<u8> {
    let mut out = format!("{MODEL:<20}{VERSION}").into_bytes();
    out.resize(40, 0);
    // DIP 스위치, 가장 큰 EM 뱅크 번호
    out.extend([0, 0x18]);
    out.resize(80, 0);
    // 프로그램 400K, I/O 메모리 23K, DM 32768, 타이머·카운터 8K, EM 25뱅크, 메모리 카드 없음
    out.extend([0x01, 0x90, 23, 0x80, 0x00, 8, 25, 0, 0, 0, 0, 0]);
    out
}

/// CPU 버스 유닛 64, 원격 I/O 2, CPU 유닛 정보(랙 하나) 1바이트
fn configuration() -> Vec<u8> {
    let mut out = vec![0; 66];
    out.push(1);
    out
}
