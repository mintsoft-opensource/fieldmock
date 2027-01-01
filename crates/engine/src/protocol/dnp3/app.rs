//! 애플리케이션 계층: 요청 조각 하나를 읽고 응답 조각들을 만든다.

use std::time::{Duration, Instant};

use fieldmock_core::codec::encode;
use fieldmock_core::{Access, DataType, Point, Value};

use super::link::MAX_FRAGMENT;
use crate::bank::Bank;
use crate::protocol::iec104::{physical, raw, widen};

pub const FIR: u8 = 0x80;
pub const FIN: u8 = 0x40;
pub const CON: u8 = 0x20;

pub const CONFIRM: u8 = 0;
pub const READ: u8 = 1;
const WRITE: u8 = 2;
const SELECT: u8 = 3;
const OPERATE: u8 = 4;
pub const DIRECT_OPERATE: u8 = 5;
const DIRECT_OPERATE_NO_REPLY: u8 = 6;
pub const RESPONSE: u8 = 129;

const BROADCAST: u8 = 0x01;
const DEVICE_RESTART: u8 = 0x80;
pub const NO_FUNCTION: u8 = 0x01;
const OBJECT_UNKNOWN: u8 = 0x02;
const PARAMETER_ERROR: u8 = 0x04;

const SUCCESS: u8 = 0;
const TIMEOUT: u8 = 1;
const NO_SELECT: u8 = 2;
const NOT_SUPPORTED: u8 = 4;
const NOT_AUTHORIZED: u8 = 9;
const OUT_OF_RANGE: u8 = 12;

const ONLINE: u8 = 0x01;
const COMM_LOST: u8 = 0x04;
const OVER_RANGE: u8 = 0x20;
const STATE: u8 = 0x80;

/// 선택이 유효한 시간
const SELECT_TIME: Duration = Duration::from_secs(10);
/// 같은 객체를 거듭 요청해 응답을 부풀리지 못하게 하는 한도
const MAX_FRAGMENTS: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    BinaryInput,
    BinaryOutput,
    Counter,
    AnalogInput,
    AnalogOutput,
}

const KINDS: [(Kind, &str, u8); 5] = [
    (Kind::BinaryInput, "BI", 1),
    (Kind::BinaryOutput, "BO", 10),
    (Kind::Counter, "CTR", 20),
    (Kind::AnalogInput, "AI", 30),
    (Kind::AnalogOutput, "AO", 40),
];

impl Kind {
    fn row(self) -> (Kind, &'static str, u8) {
        KINDS.into_iter().find(|(kind, _, _)| *kind == self).unwrap_or(KINDS[0])
    }

    pub fn name(self) -> &'static str {
        self.row().1
    }

    pub fn is_output(self) -> bool {
        matches!(self, Kind::BinaryOutput | Kind::AnalogOutput)
    }

    fn group(self) -> u8 {
        self.row().2
    }

    /// 요청이 변형 0(아무거나)일 때와 클래스 0 에서 쓰는 변형. 값을 잃지 않는 가장 작은 것을 고른다.
    fn default_variation(self, point: &Point) -> u8 {
        match (self, point.data_type) {
            (Kind::BinaryInput | Kind::BinaryOutput, _) => 2,
            (Kind::Counter, _) => 1,
            (_, DataType::Int8 | DataType::Uint8 | DataType::Int16) => 2,
            (_, DataType::Uint16 | DataType::Int32) => 1,
            (Kind::AnalogInput, DataType::Float32) => 5,
            (Kind::AnalogInput, _) => 6,
            (_, DataType::Float32) => 3,
            _ => 4,
        }
    }

    fn supports(self, variation: u8) -> bool {
        match self {
            Kind::BinaryInput => matches!(variation, 1 | 2),
            Kind::BinaryOutput => variation == 2,
            Kind::Counter => matches!(variation, 1 | 2 | 5 | 6),
            Kind::AnalogInput => (1..=6).contains(&variation),
            Kind::AnalogOutput => (1..=4).contains(&variation),
        }
    }
}

/// `AI:0`
pub fn parse(at: &str) -> Result<(Kind, u16), String> {
    let (name, index) = at.trim().split_once(':').ok_or("write the address as <group>:<index>")?;
    let (kind, _, _) = KINDS
        .into_iter()
        .find(|(_, short, _)| short.eq_ignore_ascii_case(name.trim()))
        .ok_or_else(|| format!("{} is not BI, BO, AI, AO or CTR", name.trim()))?;
    let index = index.trim().parse().map_err(|_| "the index must be 0 to 65535")?;
    Ok((kind, index))
}

pub fn check(point: &Point) -> Result<(), String> {
    use DataType::{Bool, Uint8, Uint16, Uint32, Uint64};
    let (kind, _) = parse(&point.at)?;
    let (fits, expected) = match kind {
        Kind::BinaryInput | Kind::BinaryOutput => (point.data_type == Bool, "a bool point"),
        Kind::Counter => (
            matches!(point.data_type, Uint8 | Uint16 | Uint32 | Uint64),
            "an unsigned integer point",
        ),
        Kind::AnalogInput | Kind::AnalogOutput => (point.data_type.is_numeric(), "a numeric point"),
    };
    if fits {
        Ok(())
    } else {
        Err(format!("{} needs {expected}", kind.name()))
    }
}

struct Entry<'a> {
    kind: Kind,
    index: u16,
    point: &'a Point,
}

fn entries(bank: &Bank) -> Vec<Entry<'_>> {
    let mut entries: Vec<Entry> = bank
        .map
        .points
        .iter()
        .filter_map(|point| parse(&point.at).ok().map(|(kind, index)| Entry { kind, index, point }))
        .collect();
    entries.sort_by_key(|entry| (entry.kind, entry.index));
    entries.dedup_by_key(|entry| (entry.kind, entry.index));
    entries
}

/// 객체 하나의 바이트. 압축 비트(g1v1)는 여기서 다루지 않는다.
fn object(bank: &Bank, entry: &Entry, variation: u8) -> Vec<u8> {
    let value = raw(bank, entry.point);
    let number = value.as_f64().unwrap_or(0.0);
    let integer = |min: f64, max: f64| {
        let rounded = number.round();
        let flag = if (min..=max).contains(&rounded) {
            ONLINE
        } else {
            ONLINE | OVER_RANGE
        };
        (rounded.clamp(min, max) as i64, flag)
    };
    let wide = || integer(f64::from(i32::MIN), f64::from(i32::MAX));
    let narrow = || integer(f64::from(i16::MIN), f64::from(i16::MAX));
    let analog_input = entry.kind == Kind::AnalogInput;
    match (entry.kind, variation) {
        (Kind::BinaryInput | Kind::BinaryOutput, _) => vec![if number != 0.0 { ONLINE | STATE } else { ONLINE }],
        (Kind::Counter, _) => {
            // 계수기는 자릿수를 넘으면 0 으로 돌아간다
            let count = value.as_i128().unwrap_or(0) as u32;
            match variation {
                1 => [&[ONLINE], &count.to_le_bytes()[..]].concat(),
                2 => [&[ONLINE], &(count as u16).to_le_bytes()[..]].concat(),
                5 => count.to_le_bytes().to_vec(),
                _ => (count as u16).to_le_bytes().to_vec(),
            }
        }
        (_, 1) => {
            let (number, flag) = wide();
            [&[flag], &(number as i32).to_le_bytes()[..]].concat()
        }
        (_, 2) => {
            let (number, flag) = narrow();
            [&[flag], &(number as i16).to_le_bytes()[..]].concat()
        }
        (Kind::AnalogInput, 3) => (wide().0 as i32).to_le_bytes().to_vec(),
        (Kind::AnalogInput, 4) => (narrow().0 as i16).to_le_bytes().to_vec(),
        (_, 3 | 5) if analog_input == (variation == 5) => {
            let single = number.clamp(f64::from(f32::MIN), f64::from(f32::MAX));
            let flag = if single == number { ONLINE } else { ONLINE | OVER_RANGE };
            [&[flag], &(single as f32).to_le_bytes()[..]].concat()
        }
        _ => [&[ONLINE], &number.to_le_bytes()[..]].concat(),
    }
}

/// 이어지는 번호를 한 머리로 묶어 조각에 담는다.
struct Packer {
    fragments: Vec<Vec<u8>>,
    run: Option<Run>,
}

struct Run {
    group: u8,
    variation: u8,
    next: u32,
    count: usize,
    /// 끝 번호를 고쳐 쓸 자리
    stop: usize,
    wide: bool,
}

impl Packer {
    fn new() -> Self {
        Packer {
            fragments: vec![Vec::new()],
            run: None,
        }
    }

    fn push(&mut self, group: u8, variation: u8, index: u16, object: &[u8], bit: Option<bool>) {
        const ROOM: usize = MAX_FRAGMENT - 4;
        let wide = index > 255;
        let continues = self
            .run
            .as_ref()
            .is_some_and(|run| (run.group, run.variation, run.next, run.wide) == (group, variation, index.into(), wide));
        let size = object.len() + usize::from(bit.is_some());
        let header = if continues { 0 } else { 7 };
        if self.fragments.last().is_none_or(|fragment| fragment.len() + header + size > ROOM) {
            self.fragments.push(Vec::new());
            self.run = None;
        }
        let Some(fragment) = self.fragments.last_mut() else { return };
        if !continues || self.run.is_none() {
            let [low, high] = index.to_le_bytes();
            fragment.extend([group, variation, u8::from(wide)]);
            fragment.extend(if wide { vec![low, high, low, high] } else { vec![low, low] });
            self.run = Some(Run {
                group,
                variation,
                next: index.into(),
                count: 0,
                stop: fragment.len() - if wide { 2 } else { 1 },
                wide,
            });
        }
        let Some(run) = &mut self.run else { return };
        let [low, high] = index.to_le_bytes();
        if let Some(byte) = fragment.get_mut(run.stop) {
            *byte = low;
        }
        if let Some(byte) = fragment.get_mut(run.stop + 1).filter(|_| run.wide) {
            *byte = high;
        }
        match bit {
            Some(on) => {
                if run.count.is_multiple_of(8) {
                    fragment.push(0);
                }
                if let Some(byte) = fragment.last_mut() {
                    *byte |= u8::from(on) << (run.count % 8);
                }
            }
            None => fragment.extend_from_slice(object),
        }
        run.count += 1;
        run.next += 1;
    }
}

/// 객체 머리 뒤의 범위
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Range {
    All,
    Span(u16, u16),
    Count(u16),
    /// 객체마다 번호가 붙는다. 번호의 바이트 수와 객체의 개수
    Prefixed(usize, u16),
}

struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(head)
    }

    fn number(&mut self, size: usize) -> Option<u16> {
        Some(self.take(size)?.iter().rev().fold(0, |sum, byte| sum << 8 | u16::from(*byte)))
    }

    fn header(&mut self) -> Option<(u8, u8, Range)> {
        let &[group, variation, qualifier] = self.take(3)?.first_chunk()?;
        let range = match qualifier {
            0x00 | 0x01 => {
                let size = 1 + usize::from(qualifier);
                let (start, stop) = (self.number(size)?, self.number(size)?);
                if start > stop {
                    return None;
                }
                Range::Span(start, stop)
            }
            0x06 => Range::All,
            0x07 => Range::Count(self.number(1)?),
            0x08 => Range::Count(self.number(2)?),
            // 위 자리는 번호의 크기, 아래 자리는 개수의 크기다
            0x17 | 0x27 => Range::Prefixed(usize::from(qualifier >> 4), self.number(1)?),
            0x18 | 0x28 => Range::Prefixed(usize::from(qualifier >> 4), self.number(2)?),
            _ => return None,
        };
        Some((group, variation, range))
    }
}

struct Selected {
    objects: Vec<u8>,
    sequence: u8,
    at: Instant,
}

/// 접속 하나의 상태
#[derive(Default)]
pub struct Session {
    selected: Option<Selected>,
    /// 확인을 기다리는 나머지 응답 조각
    waiting: std::collections::VecDeque<Vec<u8>>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Answer {
    pub fragment: Option<Vec<u8>>,
    /// 오류를 알린 IIN2
    pub refused: Option<u8>,
    pub malformed: bool,
}

/// 모든 접속이 함께 보는 표시
pub struct Flags {
    pub restart: bool,
    pub broadcast: bool,
}

impl Session {
    pub fn handle(&mut self, bank: &mut Bank, flags: &mut Flags, request: &[u8], broadcast: bool, now: Instant) -> Answer {
        let Some((&[control, function], objects)) = request.split_first_chunk::<2>() else {
            return Answer {
                malformed: true,
                ..Answer::default()
            };
        };
        let sequence = control & 0x0f;
        if function == CONFIRM {
            let expected = self
                .waiting
                .front()
                .and_then(|fragment| fragment.first())
                .map(|next| next.wrapping_sub(1) & 0x0f);
            return Answer {
                fragment: (control & 0x10 == 0 && expected == Some(sequence))
                    .then(|| self.waiting.pop_front())
                    .flatten(),
                ..Answer::default()
            };
        }
        // 요청은 한 조각이어야 한다
        if control & (FIR | FIN) != FIR | FIN || function >= RESPONSE {
            return Answer {
                malformed: true,
                ..Answer::default()
            };
        }
        self.waiting.clear();
        let mut error = 0;
        let mut bodies = vec![Vec::new()];
        match function {
            READ => bodies = read(bank, objects, &mut error),
            WRITE => write(objects, flags, &mut error),
            SELECT => {
                bodies = vec![control_objects(bank, objects, Step::Check, &mut error)];
                self.selected = (error == 0).then(|| Selected {
                    objects: objects.to_vec(),
                    sequence,
                    at: now,
                });
            }
            OPERATE => {
                let step = match self.selected.take() {
                    Some(selected) if selected.objects != objects || (selected.sequence + 1) & 0x0f != sequence => Step::Refuse(NO_SELECT),
                    Some(selected) if now >= selected.at + SELECT_TIME => Step::Refuse(TIMEOUT),
                    Some(_) => Step::Execute,
                    None => Step::Refuse(NO_SELECT),
                };
                bodies = vec![control_objects(bank, objects, step, &mut error)];
            }
            DIRECT_OPERATE | DIRECT_OPERATE_NO_REPLY => bodies = vec![control_objects(bank, objects, Step::Execute, &mut error)],
            _ => error = NO_FUNCTION,
        }
        if broadcast {
            flags.broadcast = true;
        }
        if broadcast || function == DIRECT_OPERATE_NO_REPLY {
            return Answer::default();
        }
        let first = if flags.restart { DEVICE_RESTART } else { 0 } | if flags.broadcast { BROADCAST } else { 0 };
        flags.broadcast = false;
        let count = bodies.len();
        let mut fragments = bodies.into_iter().enumerate().map(|(index, body)| {
            let edge = if index == 0 { FIR } else { 0 };
            let last = if index + 1 == count { FIN } else { CON };
            let number = (usize::from(sequence) + index) as u8 & 0x0f;
            [&[edge | last | number, RESPONSE, first, error], &body[..]].concat()
        });
        let fragment = fragments.next();
        self.waiting = fragments.collect();
        Answer {
            fragment,
            refused: (error != 0).then_some(error),
            malformed: false,
        }
    }
}

fn read(bank: &Bank, objects: &[u8], error: &mut u8) -> Vec<Vec<u8>> {
    let entries = entries(bank);
    let mut packer = Packer::new();
    let mut cursor = Cursor(objects);
    while !cursor.0.is_empty() {
        let Some((group, variation, range)) = cursor.header() else {
            *error |= PARAMETER_ERROR;
            break;
        };
        // 클래스 1–3 은 이벤트다. 이벤트를 만들지 않으므로 언제나 비어 있다
        let kind = KINDS.into_iter().find(|(_, _, code)| *code == group).map(|(kind, _, _)| kind);
        let wanted = match (group, variation, kind) {
            (60, 1, _) => None,
            (60, 2..=4, _) => continue,
            (_, _, Some(kind)) if variation == 0 || kind.supports(variation) => Some(kind),
            _ => {
                *error |= OBJECT_UNKNOWN;
                continue;
            }
        };
        let matching = entries.iter().filter(|entry| wanted.is_none_or(|kind| entry.kind == kind));
        let picked: Vec<&Entry> = match range {
            Range::All => matching.collect(),
            Range::Count(count) => matching.take(count.into()).collect(),
            Range::Span(start, stop) if wanted.is_some() => {
                let picked: Vec<&Entry> = matching.filter(|entry| (start..=stop).contains(&entry.index)).collect();
                if picked.len() != usize::from(stop - start) + 1 {
                    *error |= PARAMETER_ERROR;
                }
                picked
            }
            _ => {
                *error |= PARAMETER_ERROR;
                break;
            }
        };
        packer.run = None;
        for entry in picked {
            let variation = if wanted.is_none() || variation == 0 {
                entry.kind.default_variation(entry.point)
            } else {
                variation
            };
            let object = object(bank, entry, variation);
            if (entry.kind, variation) == (Kind::BinaryInput, 1) {
                let on = object.first().is_some_and(|flags| flags & STATE != 0);
                packer.push(entry.kind.group(), variation, entry.index, &[], Some(on));
            } else {
                packer.push(entry.kind.group(), variation, entry.index, &object, None);
            }
        }
        if packer.fragments.len() > MAX_FRAGMENTS {
            packer.fragments.truncate(MAX_FRAGMENTS);
            *error |= PARAMETER_ERROR;
            break;
        }
    }
    packer.fragments
}

/// 쓸 수 있는 것은 IIN1.7(재시작)을 지우는 것뿐이다.
fn write(objects: &[u8], flags: &mut Flags, error: &mut u8) {
    let mut cursor = Cursor(objects);
    match cursor.header() {
        Some((80, 1, Range::Span(7, 7))) if cursor.0 == [0] => flags.restart = false,
        Some((80, 1, _)) | None => *error |= PARAMETER_ERROR,
        Some(_) => *error |= OBJECT_UNKNOWN,
    }
}

#[derive(Clone, Copy)]
enum Step {
    /// 선택: 실행할 수 있는지만 본다
    Check,
    Execute,
    Refuse(u8),
}

/// 제어 객체를 처리하고 상태를 채워 그대로 돌려준다. 형식이 틀리면 아무것도 실행하지 않는다.
fn control_objects(bank: &mut Bank, objects: &[u8], step: Step, error: &mut u8) -> Vec<u8> {
    let mut commands = Vec::new();
    let mut cursor = Cursor(objects);
    let mut echo = objects.to_vec();
    while !cursor.0.is_empty() || commands.is_empty() {
        let Some((group, variation, range)) = cursor.header() else {
            *error |= PARAMETER_ERROR;
            return Vec::new();
        };
        let size = match (group, variation) {
            (12, 1) => 11,
            (41, 1 | 3) => 5,
            (41, 2) => 3,
            (41, 4) => 9,
            _ => {
                *error |= OBJECT_UNKNOWN;
                return Vec::new();
            }
        };
        let Range::Prefixed(prefix, count) = range else {
            *error |= PARAMETER_ERROR;
            return Vec::new();
        };
        for _ in 0..count.max(1) {
            let command = cursor.number(prefix).zip(cursor.take(size)).filter(|_| count > 0);
            let Some((index, body)) = command.filter(|_| echo.len() + 4 <= MAX_FRAGMENT) else {
                *error |= PARAMETER_ERROR;
                return Vec::new();
            };
            commands.push((group, variation, index, body, objects.len() - cursor.0.len() - 1));
        }
    }
    for (group, variation, index, body, status) in commands {
        let result = match step {
            Step::Refuse(status) => status,
            Step::Check => operate(bank, group, variation, index, body, false),
            Step::Execute => operate(bank, group, variation, index, body, true),
        };
        if let Some(byte) = echo.get_mut(status) {
            *byte = result;
        }
    }
    echo
}

fn operate(bank: &mut Bank, group: u8, variation: u8, index: u16, body: &[u8], execute: bool) -> u8 {
    let kind = if group == 12 { Kind::BinaryOutput } else { Kind::AnalogOutput };
    let point = bank.map.points.iter().find(|point| parse(&point.at) == Ok((kind, index))).cloned();
    let Some(point) = point else { return NOT_SUPPORTED };
    let value = match (group, variation, body) {
        // 래치 켜기·끄기, 펄스 닫기·열기. 한 번만 실행하는 것만 받는다
        (12, _, &[0x03 | 0x41, 1, ..]) => Value::Bool(true),
        (12, _, &[0x04 | 0x81, 1, ..]) => Value::Bool(false),
        (41, 1, &[a, b, c, d, _]) => physical(&point, i32::from_le_bytes([a, b, c, d]).into()),
        (41, 2, &[a, b, _]) => physical(&point, i16::from_le_bytes([a, b]).into()),
        (41, 3, &[a, b, c, d, _]) => physical(&point, widen(f32::from_le_bytes([a, b, c, d]))),
        (41, 4, &[a, b, c, d, e, f, g, h, _]) => physical(&point, f64::from_le_bytes([a, b, c, d, e, f, g, h])),
        _ => return NOT_SUPPORTED,
    };
    if point.access == Access::R {
        return NOT_AUTHORIZED;
    }
    if encode(&bank.map, &point, &value, &[]).is_err() {
        return OUT_OF_RANGE;
    }
    match execute {
        true if bank.set(&point.name, &value).is_err() => NOT_AUTHORIZED,
        _ => SUCCESS,
    }
}

/// 주국이 보내는 읽기 요청: 기능 코드와, 항목 하나를 변형 0(아무거나)으로 청하는 객체 머리
pub fn read_request(point: &Point) -> Result<Vec<u8>, String> {
    let (kind, index) = parse(&point.at)?;
    let [low, high] = index.to_le_bytes();
    Ok(match high {
        0 => vec![READ, kind.group(), 0, 0x00, low, low],
        _ => vec![READ, kind.group(), 0, 0x01, low, high, low, high],
    })
}

/// 주국이 보내는 제어 요청. 켜고 끄는 것은 래치, 수치는 항목의 타입을 담는 변형으로 보낸다.
pub fn write_request(point: &Point, value: &Value) -> Result<Vec<u8>, String> {
    let (kind, index) = parse(&point.at)?;
    let number = value.as_f64().unwrap_or(0.0);
    let (group, variation, body) = if kind == Kind::BinaryOutput {
        let code = if value.as_bool().unwrap_or(false) { 3 } else { 4 };
        (12, 1, [&[code, 1][..], &[0; 8]].concat())
    } else {
        let variation = kind.default_variation(point);
        let body = match variation {
            1 => (number as i32).to_le_bytes().to_vec(),
            2 => (number as i16).to_le_bytes().to_vec(),
            3 => (number as f32).to_le_bytes().to_vec(),
            _ => number.to_le_bytes().to_vec(),
        };
        (41, variation, body)
    };
    // 번호와 개수가 두 바이트씩이고, 끝의 상태는 종국이 채운다
    let [low, high] = index.to_le_bytes();
    Ok([&[DIRECT_OPERATE, group, variation, 0x28, 1, 0, low, high][..], &body, &[0]].concat())
}

/// 응답의 객체들에서 항목의 값을 찾는다. 배율은 적용하지 않는다.
/// 종국이 믿을 수 없다고 표시한 값이면 안쪽이 그 이유다.
pub fn value(objects: &[u8], point: &Point) -> Option<Result<Value, &'static str>> {
    let (kind, wanted) = parse(&point.at).ok()?;
    let mut cursor = Cursor(objects);
    while !cursor.0.is_empty() {
        let (group, variation, range) = cursor.header()?;
        let packed = matches!((group, variation), (1 | 10, 1));
        let size = match (group, variation) {
            (1 | 10, _) => 1,
            (20, 1) | (30, 1 | 5) | (40, 1 | 3) => 5,
            (20, 2) | (30, 2) | (40, 2) => 3,
            (20, 5) | (30, 3) => 4,
            (20, 6) | (30, 4) => 2,
            (30, 6) | (40, 4) => 9,
            _ => return None,
        };
        let (indexes, prefix) = match range {
            Range::Span(start, stop) => (start..=stop, 0),
            Range::Prefixed(prefix, count) => (1..=count, prefix),
            _ => return None,
        };
        let bits = if packed { cursor.take(indexes.len().div_ceil(8))? } else { &[] };
        for (order, index) in indexes.enumerate() {
            if packed {
                if group == kind.group() && index == wanted {
                    return Some(Ok(Value::Bool(bits[order / 8] >> (order % 8) & 1 != 0)));
                }
                continue;
            }
            let index = if prefix > 0 { cursor.number(prefix)? } else { index };
            let object = cursor.take(size)?;
            if group == kind.group() && index == wanted {
                let flagged = !matches!((group, variation), (20, 5 | 6) | (30, 3 | 4));
                let doubt = flagged.then(|| doubt(kind, object[0])).flatten();
                return Some(doubt.map_or_else(|| Ok(number(kind, variation, object)), Err));
            }
        }
    }
    None
}

fn doubt(kind: Kind, flags: u8) -> Option<&'static str> {
    let analog = !matches!(kind, Kind::BinaryInput | Kind::BinaryOutput | Kind::Counter);
    match flags {
        flags if flags & COMM_LOST != 0 => Some("COMM_LOST"),
        flags if flags & ONLINE == 0 => Some("OFFLINE"),
        flags if analog && flags & OVER_RANGE != 0 => Some("OVER_RANGE"),
        _ => None,
    }
}

fn number(kind: Kind, variation: u8, object: &[u8]) -> Value {
    let analog_input = kind == Kind::AnalogInput;
    match (kind, variation, object) {
        (Kind::BinaryInput | Kind::BinaryOutput, _, _) => Value::Bool(object[0] & STATE != 0),
        (Kind::Counter, _, &[_, a, b, c, d] | &[a, b, c, d]) => Value::Int(u32::from_le_bytes([a, b, c, d]).into()),
        (Kind::Counter, _, &[_, a, b] | &[a, b]) => Value::Int(u16::from_le_bytes([a, b]).into()),
        (_, 1, &[_, a, b, c, d]) => Value::Int(i32::from_le_bytes([a, b, c, d]).into()),
        (_, 3, &[a, b, c, d]) if analog_input => Value::Int(i32::from_le_bytes([a, b, c, d]).into()),
        (_, _, &[_, a, b] | &[a, b]) => Value::Int(i16::from_le_bytes([a, b]).into()),
        (_, _, &[_, a, b, c, d]) => Value::Float(widen(f32::from_le_bytes([a, b, c, d]))),
        (_, _, &[_, a, b, c, d, e, f, g, h]) => Value::Float(f64::from_le_bytes([a, b, c, d, e, f, g, h])),
        _ => Value::Int(0),
    }
}

pub fn summary(request: &[u8]) -> String {
    let Some((&[control, function], objects)) = request.split_first_chunk::<2>() else {
        return String::new();
    };
    let name = match function {
        CONFIRM => "CONFIRM".into(),
        READ => "READ".into(),
        WRITE => "WRITE".into(),
        SELECT => "SELECT".into(),
        OPERATE => "OPERATE".into(),
        DIRECT_OPERATE => "DIRECT OPERATE".into(),
        DIRECT_OPERATE_NO_REPLY => "DIRECT OPERATE NR".into(),
        other => format!("function {other}"),
    };
    let first = match objects {
        [group, variation, ..] => format!(" g{group}v{variation}"),
        _ => String::new(),
    };
    format!("{name} seq {}{first}", control & 0x0f)
}

#[cfg(test)]
mod tests {
    use fieldmock_core::MapDoc;
    use serde_json::json;

    use super::*;

    fn bank(points: serde_json::Value) -> Bank {
        let MapDoc::Base(map) = MapDoc::from_json(json!({"id": "m", "name": "m", "family": "dnp3", "points": points})).unwrap() else {
            unreachable!()
        };
        Bank::new(map, true)
    }

    fn plant() -> Bank {
        let fixed = |value: serde_json::Value| json!({"kind": "fixed", "value": value});
        bank(json!([
            {"name": "a0", "at": "AI:0", "type": "float32", "source": fixed(json!(12.5))},
            {"name": "a1", "at": "AI:1", "type": "int16", "scale": 0.1, "source": fixed(json!(-5))},
            {"name": "a2", "at": "AI:2", "type": "int16", "source": fixed(json!(7))},
            {"name": "b0", "at": "BI:0", "type": "bool", "source": fixed(json!(true))},
            {"name": "b1", "at": "BI:1", "type": "bool"},
            {"name": "b2", "at": "BI:2", "type": "bool", "source": fixed(json!(true))},
            {"name": "total", "at": "CTR:300", "type": "uint32", "source": fixed(json!(70000))},
            {"name": "relay", "at": "BO:2", "type": "bool"},
            {"name": "locked", "at": "BO:3", "type": "bool", "access": "r"},
            {"name": "setpoint", "at": "AO:1", "type": "int16"}
        ]))
    }

    struct Fixture(Bank, Session, Flags);

    impl Fixture {
        fn new(bank: Bank) -> Self {
            let flags = Flags {
                restart: false,
                broadcast: false,
            };
            Fixture(bank, Session::default(), flags)
        }

        fn ask(&mut self, request: &[u8]) -> Vec<u8> {
            self.at(request, Instant::now())
        }

        fn at(&mut self, request: &[u8], now: Instant) -> Vec<u8> {
            let answer = self.1.handle(&mut self.0, &mut self.2, request, false, now);
            answer.fragment.unwrap_or_else(|| panic!("no answer to {request:02X?}"))
        }
    }

    // IEEE 1815 4.2(머리)와 부속서 A(객체)의 배치를 따라 손으로 만든 바이트
    #[test]
    fn class_0_returns_every_static_point() {
        let mut fixture = Fixture::new(plant());
        let expected = [
            &[0xc3, 0x81, 0, 0][..],
            &[1, 2, 0, 0, 2, 0x81, 0x01, 0x81],
            &[10, 2, 0, 2, 3, 0x01, 0x01],
            &[20, 1, 1, 0x2c, 1, 0x2c, 1, 0x01, 0x70, 0x11, 0x01, 0x00],
            &[30, 5, 0, 0, 0, 0x01, 0, 0, 0x48, 0x41],
            &[30, 2, 0, 1, 2, 0x01, 0xce, 0xff, 0x01, 7, 0],
            &[40, 2, 0, 1, 1, 0x01, 0, 0],
        ]
        .concat();
        assert_eq!(fixture.ask(&[0xc3, 1, 60, 1, 6]), expected);
        // 이벤트 클래스는 비어 있다
        let integrity = [0xc3, 1, 60, 2, 6, 60, 3, 6, 60, 4, 6, 60, 1, 6];
        assert_eq!(fixture.ask(&integrity), expected);
        assert_eq!(fixture.ask(&[0xc4, 1, 60, 2, 6]), [0xc4, 0x81, 0, 0]);
    }

    #[test]
    fn ranges_and_variations() {
        let mut fixture = Fixture::new(plant());
        assert_eq!(fixture.ask(&[0xc0, 1, 1, 1, 0, 0, 2]), [0xc0, 0x81, 0, 0, 1, 1, 0, 0, 2, 0b101]);
        assert_eq!(
            fixture.ask(&[0xc0, 1, 30, 4, 1, 1, 0, 2, 0]),
            [0xc0, 0x81, 0, 0, 30, 4, 0, 1, 2, 0xce, 0xff, 7, 0]
        );
        assert_eq!(
            fixture.ask(&[0xc0, 1, 30, 1, 7, 1]),
            [0xc0, 0x81, 0, 0, 30, 1, 0, 0, 0, 1, 13, 0, 0, 0]
        );
        assert_eq!(
            fixture.ask(&[0xc0, 1, 20, 6, 6]),
            [0xc0, 0x81, 0, 0, 20, 6, 1, 0x2c, 1, 0x2c, 1, 0x70, 0x11]
        );
        // 없는 번호가 섞이면 있는 것만 주고 IIN2.2 를 켠다
        assert_eq!(fixture.ask(&[0xc0, 1, 30, 2, 0, 2, 9]), [0xc0, 0x81, 0, 4, 30, 2, 0, 2, 2, 1, 7, 0]);
        assert_eq!(fixture.ask(&[0xc0, 1, 32, 0, 6]), [0xc0, 0x81, 0, 2]);
        assert_eq!(fixture.ask(&[0xc0, 1, 30, 9, 6]), [0xc0, 0x81, 0, 2]);
        for broken in [
            &[30, 0][..],
            &[30, 0, 0, 1],
            &[30, 0, 0, 2, 1],
            &[30, 0, 0x5b, 1],
            &[30, 0, 0x17, 1, 0],
        ] {
            assert_eq!(fixture.ask(&[&[0xc0, 1], broken].concat()), [0xc0, 0x81, 0, 4], "{broken:?}");
        }
    }

    #[test]
    fn select_before_operate() {
        let mut fixture = Fixture::new(plant());
        let crob = |status| [&[12, 1, 0x17, 1, 2, 0x03, 1, 0x64, 0, 0, 0, 0x64, 0, 0, 0][..], &[status]].concat();
        let ask = |head: [u8; 2]| [&head[..], &crob(0)].concat();
        let reply = |sequence: u8, status| [&[sequence, 0x81, 0, 0][..], &crob(status)].concat();
        assert_eq!(fixture.ask(&ask([0xc1, 3])), reply(0xc1, 0));
        assert_eq!(fixture.0.get("relay"), Some(Value::Bool(false)));
        assert_eq!(fixture.ask(&ask([0xc2, 4])), reply(0xc2, 0));
        assert_eq!(fixture.0.get("relay"), Some(Value::Bool(true)));
        // 선택 없음, 순번 건너뜀, 시간 초과
        assert_eq!(fixture.ask(&ask([0xc3, 4])), reply(0xc3, 2));
        fixture.ask(&ask([0xc4, 3]));
        assert_eq!(fixture.ask(&ask([0xc6, 4])), reply(0xc6, 2));
        let now = Instant::now();
        fixture.at(&ask([0xcf, 3]), now);
        assert_eq!(fixture.at(&ask([0xc0, 4]), now + SELECT_TIME), reply(0xc0, 1));
    }

    #[test]
    fn direct_operate_reports_a_status_for_every_object() {
        let mut fixture = Fixture::new(plant());
        let mut one = |body: &[u8]| {
            let reply = fixture.ask(&[&[0xc0, 5], body].concat());
            assert_eq!(reply[..4], [0xc0, 0x81, 0, 0]);
            assert_eq!(reply[4..reply.len() - 1], body[..body.len() - 1]);
            *reply.last().unwrap()
        };
        let crob = |index: u8, code: u8, count: u8| [12, 1, 0x28, 1, 0, index, 0, code, count, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(one(&crob(2, 0x41, 1)), SUCCESS);
        assert_eq!(one(&crob(2, 0x01, 1)), NOT_SUPPORTED);
        assert_eq!(one(&crob(2, 0x03, 2)), NOT_SUPPORTED);
        assert_eq!(one(&crob(3, 0x03, 1)), NOT_AUTHORIZED);
        assert_eq!(one(&[41, 2, 0x27, 1, 1, 0, 5, 0, 0]), SUCCESS);
        assert_eq!(one(&crob(9, 0x03, 1)), NOT_SUPPORTED);
        assert_eq!(one(&[41, 2, 0x17, 1, 1, 0x2e, 0xfb, 0]), SUCCESS);
        assert_eq!(one(&[41, 1, 0x17, 1, 1, 0, 0, 1, 0, 0]), OUT_OF_RANGE);
        assert_eq!(one(&[41, 3, 0x17, 1, 1, 0, 0, 0xc0, 0x7f, 0]), OUT_OF_RANGE);
        assert_eq!(fixture.0.get("relay"), Some(Value::Bool(true)));
        assert_eq!(fixture.0.get("setpoint"), Some(Value::Int(-1234)));

        // 뒤의 객체가 잘렸으면 앞의 것도 실행하지 않는다
        let cut = [0xc0, 5, 41, 2, 0x17, 2, 1, 1, 0, 0, 1, 2];
        assert_eq!(fixture.ask(&cut), [0xc0, 0x81, 0, 4]);
        assert_eq!(fixture.ask(&[0xc0, 5]), [0xc0, 0x81, 0, 4]);
        assert_eq!(fixture.ask(&[0xc0, 5, 41, 2, 0x17, 0]), [0xc0, 0x81, 0, 4]);
        assert_eq!(fixture.0.get("setpoint"), Some(Value::Int(-1234)));
        let silent = [0xc0, 6, 41, 2, 0x17, 1, 1, 9, 0, 0];
        let answer = fixture.1.handle(&mut fixture.0, &mut fixture.2, &silent, false, Instant::now());
        assert_eq!(answer, Answer::default());
        assert_eq!(fixture.0.get("setpoint"), Some(Value::Int(9)));
    }

    #[test]
    fn internal_indications() {
        let mut fixture = Fixture::new(plant());
        fixture.2.restart = true;
        assert_eq!(fixture.ask(&[0xc0, 1, 60, 2, 6]), [0xc0, 0x81, 0x80, 0]);
        assert_eq!(fixture.ask(&[0xc1, 2, 80, 1, 0, 7, 7, 1]), [0xc1, 0x81, 0x80, 4]);
        assert_eq!(fixture.ask(&[0xc1, 2, 80, 1, 0, 7, 7, 0]), [0xc1, 0x81, 0, 0]);
        assert_eq!(fixture.ask(&[0xc1, 2, 50, 1, 7, 1, 0, 0, 0, 0, 0, 0]), [0xc1, 0x81, 0, 2]);
        assert_eq!(fixture.ask(&[0xc2, 21, 60, 2, 6]), [0xc2, 0x81, 0, 1]);
        let all = fixture
            .1
            .handle(&mut fixture.0, &mut fixture.2, &[0xc0, 1, 60, 1, 6], true, Instant::now());
        assert_eq!(all, Answer::default());
        assert_eq!(fixture.ask(&[0xc0, 1, 60, 2, 6]), [0xc0, 0x81, 1, 0]);
        assert_eq!(fixture.ask(&[0xc0, 1, 60, 2, 6]), [0xc0, 0x81, 0, 0]);
        for broken in [&[][..], &[0xc0], &[0x80, 1, 60, 1, 6], &[0xc0, 129, 0, 0]] {
            let answer = fixture.1.handle(&mut fixture.0, &mut fixture.2, broken, false, Instant::now());
            assert!(answer.malformed && answer.fragment.is_none(), "{broken:?}");
        }
    }

    #[test]
    fn long_responses_continue_after_each_confirm() {
        let points: Vec<_> = (0..600)
            .map(|index| json!({"name": format!("p{index}"), "at": format!("AI:{index}"), "type": "float32"}))
            .collect();
        let mut fixture = Fixture::new(bank(json!(points)));
        let first = fixture.ask(&[0xcf, 1, 60, 1, 6]);
        assert_eq!(first[..9], [0xaf, 0x81, 0, 0, 30, 5, 0, 0, 255]);
        assert!(first.len() <= MAX_FRAGMENT);
        // 순번이 다른 확인은 무시한다
        let mut confirm = |request: &[u8]| {
            fixture
                .1
                .handle(&mut fixture.0, &mut fixture.2, request, false, Instant::now())
                .fragment
        };
        assert_eq!(confirm(&[0xc3, 0]), None);
        // 첫 조각은 2048바이트에 들어가는 405번까지다
        assert_eq!(first[1284..1296], [1, 0, 0, 0, 0, 30, 5, 1, 0, 1, 0x95, 1]);
        let second = confirm(&[0xcf, 0]).unwrap();
        assert_eq!(second[..11], [0x40, 0x81, 0, 0, 30, 5, 1, 0x96, 1, 0x57, 2]);
        assert_eq!(second.len(), 11 + 194 * 5);
        assert_eq!(confirm(&[0xc0, 0]), None);
    }

    #[test]
    fn addresses() {
        assert_eq!(parse(" ai : 65535 "), Ok((Kind::AnalogInput, 65535)));
        for bad in ["", "AI", "AI:65536", "AI:-1", "DI:0"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(check(&Point::tag("p", "CTR:0", DataType::Int32)).is_err());
        assert!(check(&Point::tag("p", "BO:0", DataType::Uint8)).is_err());
        assert!(check(&Point::tag("p", "AO:0", DataType::Float64)).is_ok());
    }
}
