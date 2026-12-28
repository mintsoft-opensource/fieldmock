//! S7 PDU: 통신 설정(F0), 변수 읽기(04)·쓰기(05), 사용자 데이터(SZL).

use fieldmock_core::Value;

use super::{FLAGS, INPUTS, MAX_DB, OUTPUTS, be16, szl};
use crate::bank::{Bank, Fault};
use crate::workspace::DeviceConfig;

const JOB: u8 = 1;
const ACK_DATA: u8 = 3;
const USERDATA: u8 = 7;

/// 항목마다 돌려주는 코드
const OK: u8 = 0xff;
const NOT_ALLOWED: u8 = 0x03;
const OUT_OF_RANGE: u8 = 0x05;
const TYPE_NOT_SUPPORTED: u8 = 0x06;
const TYPE_INCONSISTENT: u8 = 0x07;
const NO_OBJECT: u8 = 0x0a;

/// PDU 전체를 거부하는 오류(클래스, 코드)
const NOT_IMPLEMENTED: [u8; 2] = [0x81, 0x04];
const WRONG_PDU_SIZE: [u8; 2] = [0x85, 0x00];

const MAX_JOBS: u16 = 8;

/// 접속 하나의 상태
pub struct Session {
    /// 합의한 PDU 길이. 통신 설정 전에는 가장 작은 CPU 의 값이다
    pdu: usize,
    /// 한 PDU 에 다 담지 못한 SZL 의 나머지
    pub rest: Vec<u8>,
}

impl Default for Session {
    fn default() -> Self {
        Session {
            pdu: 240,
            rest: Vec::new(),
        }
    }
}

pub struct Answer {
    pub reply: Vec<u8>,
    pub summary: String,
    pub error: Option<u8>,
}

impl Session {
    /// 요청 하나를 처리한다. S7 PDU 로 읽을 수 없으면 `None`.
    pub fn handle(&mut self, device: &DeviceConfig, bank: &mut Bank, pdu: &[u8]) -> Option<Answer> {
        let head = pdu.get(..10).filter(|head| head[0] == 0x32)?;
        let split = 10 + usize::from(be16(head, 6)?);
        let params = pdu.get(10..split)?;
        let data = pdu.get(split..)?;
        if data.len() != usize::from(be16(head, 8)?) {
            return None;
        }
        let reference = [head[4], head[5]];
        match head[1] {
            JOB => {
                let (summary, result) = self.job(device, bank, pdu.len(), params, data);
                let (error, params, data, code) = match result {
                    Ok((params, data, code)) => ([0, 0], params, data, code),
                    Err(error) => (error, params.first().copied().into_iter().collect(), Vec::new(), Some(error[0])),
                };
                Some(Answer {
                    reply: frame(ACK_DATA, reference, &error, &params, &data),
                    summary,
                    error: code,
                })
            }
            USERDATA => {
                let limit = self.pdu;
                let (summary, params, data, error) = szl::answer(&mut self.rest, limit, device, params, data)?;
                Some(Answer {
                    reply: frame(USERDATA, reference, &[], &params, &data),
                    summary,
                    error,
                })
            }
            _ => None,
        }
    }

    fn job(&mut self, device: &DeviceConfig, bank: &mut Bank, size: usize, params: &[u8], data: &[u8]) -> (String, JobResult) {
        match params {
            [0xf0, _, calling @ .., _, _] if calling.len() == 4 => {
                let jobs = |at| be16(params, at).unwrap_or(1).clamp(1, MAX_JOBS).to_be_bytes();
                let wanted = be16(params, 6).unwrap_or(0);
                let largest = device.number("pduSize").unwrap_or(480.0).clamp(240.0, 960.0) as u16;
                let agreed = wanted.min(largest);
                self.pdu = agreed.into();
                let reply = [&[0xf0, 0], &jobs(2)[..], &jobs(4), &agreed.to_be_bytes()].concat();
                (
                    format!("setup communication, PDU {wanted} -> {agreed}"),
                    Ok((reply, Vec::new(), None)),
                )
            }
            _ if size > self.pdu => ("request longer than the agreed PDU".into(), Err(WRONG_PDU_SIZE)),
            [function @ (4 | 5), count, rest @ ..] => {
                let Some(items) = items(rest, *count) else {
                    return (format!("function {function:02X}, malformed items"), Err(NOT_IMPLEMENTED));
                };
                let name = if *function == 4 { "read" } else { "write" };
                let list: Vec<String> = items.iter().map(Item::describe).collect();
                let summary = format!("{name} {}", list.join(", "));
                let head = vec![*function, *count];
                let result = if *function == 4 {
                    self.read(bank, &items)
                } else {
                    write(bank, &items, data)
                };
                (summary, result.map(|(data, code)| (head, data, code)))
            }
            _ => {
                let function = params.first().copied().unwrap_or(0);
                (format!("function {function:02X}, not implemented"), Err(NOT_IMPLEMENTED))
            }
        }
    }

    fn read(&self, bank: &Bank, items: &[Item]) -> Result<(Vec<u8>, Option<u8>), [u8; 2]> {
        let room = self.pdu.saturating_sub(14);
        let mut out = Vec::new();
        let mut failed = None;
        for item in items {
            // 마지막이 아닌 항목은 짝수 길이로 채운다
            out.resize(out.len().next_multiple_of(2), 0);
            if out.len() + 4 + item.bytes() > room && item.area.is_ok() {
                return Err(WRONG_PDU_SIZE);
            }
            match item.read(bank) {
                Ok(bytes) => {
                    let (size, length) = item.data_size(bytes.len());
                    out.extend([OK, size]);
                    out.extend(length.to_be_bytes());
                    out.extend(bytes);
                }
                Err(code) => {
                    failed.get_or_insert(code);
                    out.extend([code, 0, 0, 0]);
                }
            }
        }
        if out.len() > room { Err(WRONG_PDU_SIZE) } else { Ok((out, failed)) }
    }
}

type JobResult = Result<(Vec<u8>, Vec<u8>, Option<u8>), [u8; 2]>;

fn frame(kind: u8, reference: [u8; 2], error: &[u8], params: &[u8], data: &[u8]) -> Vec<u8> {
    let sizes = [params.len() as u16, data.len() as u16].map(u16::to_be_bytes).concat();
    [&[0x32, kind, 0, 0], &reference[..], &sizes, error, params, data].concat()
}

/// 변수 지정 하나. 읽을 수 없는 지정은 `area` 에 돌려줄 코드를 담는다.
struct Item {
    area: Result<u16, u8>,
    kind: u8,
    count: u16,
    byte: u32,
    bit: u8,
}

/// 읽기·쓰기 파라미터의 항목 목록. 개수나 길이가 맞지 않으면 `None`.
fn items(mut rest: &[u8], count: u8) -> Option<Vec<Item>> {
    let mut items = Vec::with_capacity(count.into());
    for index in 1..=count {
        let [0x12, length, tail @ ..] = rest else { return None };
        let length = usize::from(*length);
        items.push(Item::parse(tail.get(..length)?));
        let padded = if index < count { length.next_multiple_of(2) } else { length };
        rest = tail.get(padded..)?;
    }
    (rest.is_empty() && !items.is_empty()).then_some(items)
}

impl Item {
    fn parse(spec: &[u8]) -> Item {
        // S7ANY 지정: 10, 타입, 개수(2), DB(2), 영역, 비트 주소(3)
        let [0x10, kind, c1, c0, d1, d0, area, a2, a1, a0] = *spec else {
            return Item {
                area: Err(TYPE_NOT_SUPPORTED),
                kind: 0,
                count: 0,
                byte: 0,
                bit: 0,
            };
        };
        let db = u16::from_be_bytes([d1, d0]);
        let address = u32::from_be_bytes([0, a2, a1, a0]);
        let item = Item {
            area: match area {
                0x81 => Ok(INPUTS),
                0x82 => Ok(OUTPUTS),
                0x83 => Ok(FLAGS),
                0x84 if (1..=MAX_DB).contains(&db) => Ok(db),
                _ => Err(NO_OBJECT),
            },
            kind,
            count: u16::from_be_bytes([c1, c0]),
            byte: address >> 3,
            bit: (address & 7) as u8,
        };
        let area = match (item.width(), item.count) {
            (None, _) => Err(TYPE_NOT_SUPPORTED),
            // 비트는 항목마다 하나만 읽고 쓴다
            (Some(_), 0) => Err(OUT_OF_RANGE),
            (Some(_), 2..) if item.is_bit() => Err(TYPE_NOT_SUPPORTED),
            (Some(_), _) if !item.is_bit() && item.bit != 0 => Err(OUT_OF_RANGE),
            _ => item.area,
        };
        Item { area, ..item }
    }

    fn is_bit(&self) -> bool {
        self.kind == 1
    }

    /// 한 개의 바이트 수
    fn width(&self) -> Option<usize> {
        Some(match self.kind {
            // BIT, BYTE, CHAR
            1..=3 => 1,
            // WORD, INT, DATE, S5TIME
            4 | 5 | 9 | 0x0c => 2,
            // DWORD, DINT, REAL, TOD, TIME
            6 | 7 | 8 | 0x0a | 0x0b => 4,
            // DATE_AND_TIME
            0x0f => 8,
            _ => return None,
        })
    }

    fn bytes(&self) -> usize {
        self.width().unwrap_or(0) * usize::from(self.count)
    }

    /// 응답 데이터의 타입 코드와 길이. 비트·바이트·INT 는 비트로, REAL 은 바이트로 센다.
    fn data_size(&self, bytes: usize) -> (u8, u16) {
        match self.kind {
            1 => (3, 1),
            5 => (5, bytes as u16 * 8),
            8 => (7, bytes as u16),
            _ => (4, bytes as u16 * 8),
        }
    }

    fn fault(&self, bank: &Bank, space: u16, fault: Fault) -> u8 {
        let exists = || {
            bank.map
                .points
                .iter()
                .any(|point| bank.slot(point).is_some_and(|slot| slot.space == space))
        };
        match fault {
            Fault::ReadOnly => NOT_ALLOWED,
            Fault::Unmapped if space <= MAX_DB && !exists() => NO_OBJECT,
            Fault::Unmapped => OUT_OF_RANGE,
            Fault::Invalid => TYPE_INCONSISTENT,
        }
    }

    fn read(&self, bank: &Bank) -> Result<Vec<u8>, u8> {
        let space = self.area?;
        let cells = bank
            .read(space, self.byte, self.bytes())
            .map_err(|fault| self.fault(bank, space, fault))?;
        Ok(if self.is_bit() {
            cells.iter().map(|cell| (cell >> self.bit & 1) as u8).collect()
        } else {
            cells.iter().map(|cell| *cell as u8).collect()
        })
    }

    fn write(&self, bank: &mut Bank, data: &[u8]) -> Result<(), u8> {
        let space = self.area?;
        if data.len() != self.bytes() {
            return Err(TYPE_INCONSISTENT);
        }
        let result = if self.is_bit() {
            self.write_bit(bank, space, data.first().is_some_and(|byte| byte & 1 != 0))
        } else {
            let cells: Vec<u16> = data.iter().copied().map(u16::from).collect();
            bank.write(space, self.byte, &cells)
        };
        result.map_err(|fault| self.fault(bank, space, fault))
    }

    fn write_bit(&self, bank: &mut Bank, space: u16, on: bool) -> Result<(), Fault> {
        // 같은 바이트의 다른 비트가 읽기 전용이거나 값 생성 중이어도 건드리지 않게 항목으로 쓴다
        let here = |slot: crate::bank::Slot| (slot.space, slot.offset, slot.bit) == (space, self.byte, Some(self.bit));
        let point = bank.map.points.iter().find(|point| bank.slot(point).is_some_and(here));
        if let Some(name) = point.map(|point| point.name.clone()) {
            return bank.set(&name, &Value::Bool(on));
        }
        let old = bank.read(space, self.byte, 1)?.first().copied().unwrap_or(0);
        bank.write(space, self.byte, &[old & !(1 << self.bit) | u16::from(on) << self.bit])
    }

    fn describe(&self) -> String {
        let Ok(space) = self.area else { return "unsupported item".into() };
        let area = match space {
            INPUTS => "I".to_string(),
            OUTPUTS => "Q".to_string(),
            FLAGS => "M".to_string(),
            db => format!("DB{db}.DB"),
        };
        if self.is_bit() {
            let mark = if space <= MAX_DB { "X" } else { "" };
            return format!("{area}{mark}{}.{}", self.byte, self.bit);
        }
        format!("{area}B{} x{}", self.byte, self.bytes())
    }
}

/// 항목마다 코드 하나를 돌려준다. 거부된 항목이 있어도 나머지는 쓴다.
fn write(bank: &mut Bank, items: &[Item], mut data: &[u8]) -> Result<(Vec<u8>, Option<u8>), [u8; 2]> {
    let mut parts = Vec::with_capacity(items.len());
    for index in 1..=items.len() {
        let [_, size, l1, l0, tail @ ..] = data else {
            return Err(NOT_IMPLEMENTED);
        };
        let length = usize::from(u16::from_be_bytes([*l1, *l0]));
        // 3·4·5 (비트, 바이트·워드, INT)는 길이를 비트로 센다
        let length = if (3..=5).contains(size) { length.div_ceil(8) } else { length };
        parts.push(tail.get(..length).ok_or(NOT_IMPLEMENTED)?);
        let padded = if index < items.len() { length.next_multiple_of(2) } else { length };
        data = tail.get(padded..).ok_or(NOT_IMPLEMENTED)?;
    }
    let codes: Vec<u8> = items
        .iter()
        .zip(parts)
        .map(|(item, part)| item.write(bank, part).err().unwrap_or(OK))
        .collect();
    let failed = codes.iter().copied().find(|code| *code != OK);
    Ok((codes, failed))
}
