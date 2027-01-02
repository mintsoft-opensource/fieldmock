//! ADS 명령 처리. 접속 하나가 `Session` 하나이고, 심벌 핸들은 접속과 함께 사라진다.

use std::collections::HashMap;

use super::le32;
use super::symbols::{INVALID_DATA, INVALID_GROUP, INVALID_SIZE, SYMBOL_NOT_FOUND, Symbol, find, read_range, table, write_range};
use crate::bank::Bank;
use crate::fault::Want;

/// 응답 하나에 담는 데이터의 최대 길이
const MAX_REPLY: usize = 1024 * 1024;
const MAX_HANDLES: usize = 8192;

const UNKNOWN_COMMAND: u32 = 8;
const NOT_SUPPORTED: u32 = 0x701;
const NO_MEMORY: u32 = 0x70a;

const HANDLE_BY_NAME: u32 = 0xf003;
const VALUE_BY_NAME: u32 = 0xf004;
const VALUE_BY_HANDLE: u32 = 0xf005;
const RELEASE_HANDLE: u32 = 0xf006;
const INFO_BY_NAME: u32 = 0xf007;
const VERSION: u32 = 0xf008;
const INFO_BY_NAME_EX: u32 = 0xf009;
const UPLOAD: u32 = 0xf00b;
const UPLOAD_INFO: u32 = 0xf00c;
const UPLOAD_INFO_2: u32 = 0xf00f;
const SUM_READ: u32 = 0xf080;
const SUM_WRITE: u32 = 0xf081;
const SUM_READ_WRITE: u32 = 0xf082;

pub struct Answer {
    pub data: Vec<u8>,
    pub summary: String,
    pub error: u32,
    /// AMS 머리에 적는 오류. 명령까지 닿지 못했을 때만 쓴다
    pub header_error: u32,
}

/// 명령을 처리하지 않고 거부한다. 결과 칸은 명령의 응답 모양대로 채운다.
pub fn refuse(command: u16, reason: &str, error: u32) -> Answer {
    let size = match command {
        1 => 24,
        2 | 4 | 6 | 9 => 8,
        _ => 4,
    };
    let mut data = error.to_le_bytes().to_vec();
    data.resize(size, 0);
    Answer {
        data,
        summary: reason.into(),
        error,
        header_error: error,
    }
}

/// 값을 다루는 명령인지. 심볼과 핸들을 찾는 것은 아니다
pub fn want(command: u16, data: &[u8]) -> Option<Want> {
    let group = u32::from_le_bytes(*data.first_chunk()?);
    match (command, group) {
        (2, _) | (9, SUM_READ) => Some(Want::Read),
        (3, RELEASE_HANDLE) => None,
        (3, _) | (9, SUM_WRITE | SUM_READ_WRITE) => Some(Want::Write),
        _ => None,
    }
}

#[derive(Default)]
pub struct Session {
    handles: HashMap<u32, String>,
    next: u32,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Read,
    Write,
    ReadWrite,
}

/// Read, Write, ReadWrite 명령 하나나 합계 명령의 항목 하나
struct Request<'a> {
    kind: Kind,
    group: u32,
    offset: u32,
    /// 받을 수 있는 길이
    room: usize,
    data: &'a [u8],
}

impl Session {
    pub fn handle(&mut self, bank: &mut Bank, command: u16, data: &[u8]) -> Answer {
        let done = |summary: String, result: Result<Vec<u8>, u32>| {
            let error = result.as_ref().err().copied().unwrap_or(0);
            Answer {
                data: [&error.to_le_bytes()[..], &result.unwrap_or_default()].concat(),
                summary,
                error,
                header_error: 0,
            }
        };
        let kind = match command {
            1 => {
                let mut info = vec![3, 1];
                info.extend(4024u16.to_le_bytes());
                info.extend(b"FieldMock");
                info.resize(20, 0);
                return done("read device info".into(), Ok(info));
            }
            // ADSSTATE_RUN
            4 => return done("read state".into(), Ok(vec![5, 0, 0, 0])),
            2 => Kind::Read,
            3 => Kind::Write,
            9 => Kind::ReadWrite,
            5..=7 => {
                let mut answer = refuse(command, &format!("command {command}, not supported"), NOT_SUPPORTED);
                answer.header_error = 0;
                return answer;
            }
            _ => return refuse(command, &format!("command {command}, unknown"), UNKNOWN_COMMAND),
        };
        let Some(request) = Request::parse(kind, data) else {
            let mut answer = refuse(command, "wrong length", INVALID_SIZE);
            answer.header_error = 0;
            return answer;
        };
        let symbols = table(bank);
        let summary = self.describe(&request);
        let result = self.run(bank, &symbols, &request, true);
        if kind == Kind::Write {
            return done(summary, result.map(|_| Vec::new()));
        }
        // 오류여도 길이 칸은 있다
        let (error, out) = match result {
            Ok(out) => (0, out),
            Err(error) => (error, Vec::new()),
        };
        Answer {
            data: [&error.to_le_bytes()[..], &(out.len() as u32).to_le_bytes(), &out].concat(),
            summary,
            error,
            header_error: 0,
        }
    }

    fn run(&mut self, bank: &mut Bank, symbols: &[Symbol], request: &Request, outer: bool) -> Result<Vec<u8>, u32> {
        let Request { group, offset, data, .. } = *request;
        match (request.kind, group) {
            (Kind::ReadWrite, HANDLE_BY_NAME) => {
                request.fit(4)?;
                let symbol = find(symbols, &name(data))?;
                if self.handles.len() >= MAX_HANDLES {
                    return Err(NO_MEMORY);
                }
                loop {
                    self.next = self.next.wrapping_add(1).max(1);
                    if !self.handles.contains_key(&self.next) {
                        break;
                    }
                }
                self.handles.insert(self.next, symbol.name.clone());
                Ok(self.next.to_le_bytes().to_vec())
            }
            (Kind::ReadWrite, VALUE_BY_NAME) => request.whole(find(symbols, &name(data))?.read(bank)?),
            (Kind::Read, VALUE_BY_HANDLE) => request.whole(self.symbol(symbols, offset)?.read(bank)?),
            (Kind::Write, VALUE_BY_HANDLE) => {
                let symbol = self.symbol(symbols, offset)?;
                let size = symbol.size as usize;
                // 문자열은 끝의 0 까지만 보내도 된다
                if data.len() != size && !(symbol.is_text(bank) && (1..size).contains(&data.len())) {
                    return Err(INVALID_SIZE);
                }
                if data.len() < size && !data.contains(&0) {
                    return symbol.write(bank, 0, &[data, &[0]].concat()).map(|()| Vec::new());
                }
                symbol.write(bank, 0, data).map(|()| Vec::new())
            }
            (Kind::Write, RELEASE_HANDLE) => {
                let handle = le32(data, 0).ok_or(INVALID_SIZE)?;
                self.handles.remove(&handle).map(|_| Vec::new()).ok_or(SYMBOL_NOT_FOUND)
            }
            (Kind::ReadWrite, INFO_BY_NAME) => {
                let symbol = find(symbols, &name(data))?;
                let fields = [symbol.group, symbol.offset, symbol.size];
                request.whole(fields.iter().flat_map(|field| field.to_le_bytes()).collect())
            }
            (Kind::ReadWrite, INFO_BY_NAME_EX) => request.whole(find(symbols, &name(data))?.entry(bank)?),
            (Kind::Read, VERSION) => request.whole(vec![bank.revision as u8]),
            (Kind::Read, UPLOAD | UPLOAD_INFO | UPLOAD_INFO_2) if outer => {
                let mut entries = Vec::new();
                for symbol in symbols {
                    entries.extend(symbol.entry(bank)?);
                }
                if group == UPLOAD {
                    return request.whole(entries);
                }
                let mut info = [symbols.len() as u32, entries.len() as u32].map(u32::to_le_bytes).concat();
                info.resize(if group == UPLOAD_INFO { 8 } else { 24 }, 0);
                request.whole(info)
            }
            (Kind::ReadWrite, SUM_READ | SUM_WRITE | SUM_READ_WRITE) if outer => self.sum(bank, symbols, request),
            (_, 0xf000..=0xf01f | 0xf080..=0xf08f) => Err(NOT_SUPPORTED),
            (Kind::Read, _) => {
                if request.room > MAX_REPLY {
                    return Err(INVALID_SIZE);
                }
                read_range(bank, symbols, group, offset, request.room)
            }
            (Kind::Write, _) => write_range(bank, symbols, group, offset, data).map(|()| Vec::new()),
            (Kind::ReadWrite, _) => Err(INVALID_GROUP),
        }
    }

    fn symbol<'a>(&self, symbols: &'a [Symbol], handle: u32) -> Result<&'a Symbol, u32> {
        find(symbols, self.handles.get(&handle).ok_or(SYMBOL_NOT_FOUND)?)
    }

    /// 합계 명령. `offset` 이 항목 수이고, 항목마다 오류 코드가 따로 나간다.
    fn sum(&mut self, bank: &mut Bank, symbols: &[Symbol], request: &Request) -> Result<Vec<u8>, u32> {
        let (kind, head, result) = match request.group {
            SUM_READ => (Kind::Read, 12, 4),
            SUM_WRITE => (Kind::Write, 12, 4),
            _ => (Kind::ReadWrite, 16, 8),
        };
        let count = request.offset as usize;
        let split = count.checked_mul(head).ok_or(INVALID_SIZE)?;
        let (heads, mut data) = request.data.split_at_checked(split).ok_or(INVALID_SIZE)?;
        let mut items = Vec::with_capacity(count);
        let mut total = count * result;
        for item in heads.chunks_exact(head) {
            let field = |at| le32(item, at).ok_or(INVALID_SIZE);
            let (room, sent) = match kind {
                Kind::Read => (field(8)?, 0),
                Kind::Write => (0, field(8)?),
                Kind::ReadWrite => (field(8)?, field(12)?),
            };
            let (part, rest) = data.split_at_checked(sent as usize).ok_or(INVALID_DATA)?;
            data = rest;
            total = total.saturating_add(room as usize);
            items.push(Request {
                kind,
                group: field(0)?,
                offset: field(4)?,
                room: room as usize,
                data: part,
            });
        }
        if total > MAX_REPLY {
            return Err(INVALID_SIZE);
        }
        request.fit(total)?;
        let (mut results, mut values) = (Vec::with_capacity(count * result), Vec::new());
        for item in &items {
            let (error, mut out) = match self.run(bank, symbols, item, false) {
                Ok(out) => (0, out),
                Err(error) => (error, Vec::new()),
            };
            results.extend(error.to_le_bytes());
            if kind == Kind::ReadWrite {
                results.extend((out.len() as u32).to_le_bytes());
            } else {
                // 합계 읽기의 값은 요청한 길이만큼씩 자리를 차지한다
                out.resize(item.room, 0);
            }
            values.extend(out);
        }
        results.extend(values);
        Ok(results)
    }

    fn describe(&self, request: &Request) -> String {
        let named = |handle: &u32| self.handles.get(handle).cloned().unwrap_or_else(|| format!("handle {handle}"));
        let what = match request.group {
            HANDLE_BY_NAME => return format!("get handle {}", name(request.data)),
            VALUE_BY_NAME => name(request.data),
            VALUE_BY_HANDLE => named(&request.offset),
            RELEASE_HANDLE => return format!("release {}", le32(request.data, 0).as_ref().map(named).unwrap_or_default()),
            INFO_BY_NAME | INFO_BY_NAME_EX => return format!("get symbol {}", name(request.data)),
            VERSION => "symbol version".into(),
            UPLOAD | UPLOAD_INFO | UPLOAD_INFO_2 => "symbol list".into(),
            SUM_READ => return format!("sum read x{}", request.offset),
            SUM_WRITE => return format!("sum write x{}", request.offset),
            SUM_READ_WRITE => return format!("sum read-write x{}", request.offset),
            group => format!("0x{group:X}:0x{:X}", request.offset),
        };
        match request.kind {
            Kind::Read => format!("read {what}"),
            Kind::Write => format!("write {what}"),
            Kind::ReadWrite => format!("read-write {what}"),
        }
    }
}

impl<'a> Request<'a> {
    fn parse(kind: Kind, data: &'a [u8]) -> Option<Self> {
        let length = le32(data, 8)?;
        let (room, sent, start) = match kind {
            Kind::Read => (length, 0, 12),
            Kind::Write => (0, length, 12),
            Kind::ReadWrite => (length, le32(data, 12)?, 16),
        };
        let rest = data.get(start..)?;
        (rest.len() == sent as usize).then_some(Request {
            kind,
            group: le32(data, 0)?,
            offset: le32(data, 4)?,
            room: room as usize,
            data: rest,
        })
    }

    fn fit(&self, size: usize) -> Result<(), u32> {
        if size <= self.room { Ok(()) } else { Err(INVALID_SIZE) }
    }

    /// 값 전체가 들어갈 자리가 있을 때만 돌려준다. 자리가 남으면 실제 길이만 간다.
    fn whole(&self, value: Vec<u8>) -> Result<Vec<u8>, u32> {
        self.fit(value.len()).map(|()| value)
    }
}

/// 요청에 담긴 이름. 끝의 0 은 있을 수도 없을 수도 있다.
fn name(data: &[u8]) -> String {
    let end = data.iter().position(|byte| *byte == 0).unwrap_or(data.len());
    String::from_utf8_lossy(data.get(..end).unwrap_or_default())
        .trim()
        .chars()
        .take(255)
        .collect()
}
