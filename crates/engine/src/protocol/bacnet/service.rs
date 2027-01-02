//! APDU 와 서비스, 객체의 속성. 바이트와 `Bank` 만 다룬다.

use std::collections::HashMap;

use fieldmock_core::{Access, Point};

use super::tags::{self, Reader, Tag};
use crate::bank::{Bank, Fault};
use crate::fault::Want;
use crate::protocol::iec104::{physical, raw, widen};

/// 분할이 없으므로 BACnet/IP 의 가장 큰 APDU 까지만 주고받는다.
pub const MAX_APDU: usize = 1476;
pub const MAX_INSTANCE: u32 = 4_194_302;
const DEVICE: u32 = 8;

const READ_PROPERTY: u8 = 12;
const READ_PROPERTY_MULTIPLE: u8 = 14;
const WRITE_PROPERTY: u8 = 15;
const I_AM: u8 = 0;
const I_HAVE: u8 = 1;
const WHO_HAS: u8 = 7;
const WHO_IS: u8 = 8;

const INVALID_PARAMETER_TYPE: u8 = 3;
const INVALID_TAG: u8 = 4;
const MISSING_PARAMETER: u8 = 5;
const PARAMETER_OUT_OF_RANGE: u8 = 6;
const TOO_MANY_ARGUMENTS: u8 = 7;
const UNRECOGNIZED_SERVICE: u8 = 9;
const SEGMENTATION_NOT_SUPPORTED: u8 = 4;

mod property {
    pub const ALL: u32 = 8;
    pub const APDU_TIMEOUT: u32 = 11;
    pub const SOFTWARE_VERSION: u32 = 12;
    pub const DESCRIPTION: u32 = 28;
    pub const DEVICE_ADDRESS_BINDING: u32 = 30;
    pub const EVENT_STATE: u32 = 36;
    pub const FIRMWARE_REVISION: u32 = 44;
    pub const MAX_APDU_LENGTH: u32 = 62;
    pub const MODEL_NAME: u32 = 70;
    pub const APDU_RETRIES: u32 = 73;
    pub const NUMBER_OF_STATES: u32 = 74;
    pub const OBJECT_IDENTIFIER: u32 = 75;
    pub const OBJECT_LIST: u32 = 76;
    pub const OBJECT_NAME: u32 = 77;
    pub const OBJECT_TYPE: u32 = 79;
    pub const OPTIONAL: u32 = 80;
    pub const OUT_OF_SERVICE: u32 = 81;
    pub const POLARITY: u32 = 84;
    pub const PRESENT_VALUE: u32 = 85;
    pub const PRIORITY_ARRAY: u32 = 87;
    pub const OBJECT_TYPES_SUPPORTED: u32 = 96;
    pub const SERVICES_SUPPORTED: u32 = 97;
    pub const PROTOCOL_VERSION: u32 = 98;
    pub const RELIABILITY: u32 = 103;
    pub const RELINQUISH_DEFAULT: u32 = 104;
    pub const REQUIRED: u32 = 105;
    pub const SEGMENTATION: u32 = 107;
    pub const STATUS_FLAGS: u32 = 111;
    pub const SYSTEM_STATUS: u32 = 112;
    pub const UNITS: u32 = 117;
    pub const VENDOR_IDENTIFIER: u32 = 120;
    pub const VENDOR_NAME: u32 = 121;
    pub const PROTOCOL_REVISION: u32 = 139;
    pub const DATABASE_REVISION: u32 = 155;
    pub const PROPERTY_LIST: u32 = 371;
}
use property::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure {
    pub class: u8,
    pub code: u8,
}

pub const UNKNOWN_OBJECT: Failure = Failure { class: 1, code: 31 };
pub const UNKNOWN_PROPERTY: Failure = Failure { class: 2, code: 32 };
pub const INVALID_DATA_TYPE: Failure = Failure { class: 2, code: 9 };
const VALUE_OUT_OF_RANGE: Failure = Failure { class: 2, code: 37 };
const WRITE_ACCESS_DENIED: Failure = Failure { class: 2, code: 40 };
const INVALID_ARRAY_INDEX: Failure = Failure { class: 2, code: 42 };
const NOT_AN_ARRAY: Failure = Failure { class: 2, code: 50 };

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Analog,
    Binary,
    Multistate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Input,
    Output,
    Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kind {
    pub code: u32,
    pub short: &'static str,
    long: &'static str,
    pub shape: Shape,
    role: Role,
}

const fn kind(code: u32, short: &'static str, long: &'static str, shape: Shape, role: Role) -> Kind {
    Kind {
        code,
        short,
        long,
        shape,
        role,
    }
}

const KINDS: [Kind; 9] = [
    kind(0, "AI", "analog-input", Shape::Analog, Role::Input),
    kind(1, "AO", "analog-output", Shape::Analog, Role::Output),
    kind(2, "AV", "analog-value", Shape::Analog, Role::Value),
    kind(3, "BI", "binary-input", Shape::Binary, Role::Input),
    kind(4, "BO", "binary-output", Shape::Binary, Role::Output),
    kind(5, "BV", "binary-value", Shape::Binary, Role::Value),
    kind(13, "MSI", "multi-state-input", Shape::Multistate, Role::Input),
    kind(14, "MSO", "multi-state-output", Shape::Multistate, Role::Output),
    kind(19, "MSV", "multi-state-value", Shape::Multistate, Role::Value),
];

/// `AI:1`, `analog-value:7`
pub fn parse(at: &str) -> Result<(Kind, u32), String> {
    let (name, instance) = at.trim().split_once(':').ok_or("write the address as <object type>:<instance>")?;
    let name = name.trim();
    let kind = KINDS
        .iter()
        .find(|kind| kind.short.eq_ignore_ascii_case(name) || kind.long.eq_ignore_ascii_case(name))
        .ok_or_else(|| format!("{name} is not a supported object type"))?;
    match instance.trim().parse::<u32>() {
        Ok(instance) if instance <= MAX_INSTANCE => Ok((*kind, instance)),
        _ => Err(format!("the object instance must be 0 to {MAX_INSTANCE}")),
    }
}

pub fn object_id(kind: u32, instance: u32) -> u32 {
    kind << 22 | instance
}

fn id_of(point: &Point) -> Option<(Kind, u32)> {
    let (kind, instance) = parse(&point.at).ok()?;
    Some((kind, object_id(kind.code, instance)))
}

/// 우선순위 배열을 쓰는 항목의 상태. 명령이 하나도 남지 않으면 지운다.
pub struct Commanded {
    slots: [Option<f64>; 16],
    default: f64,
}

pub type Priorities = HashMap<String, Commanded>;

/// 요청 하나를 처리할 때 보는 것
pub struct Station<'a> {
    pub instance: u32,
    pub name: &'a str,
    pub bank: &'a mut Bank,
    pub priorities: &'a mut Priorities,
}

#[derive(Clone)]
enum Object {
    Device,
    Point(Kind, Box<Point>),
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Answer {
    pub apdu: Option<Vec<u8>>,
    /// 오류·거부·중단 코드
    pub refused: Option<u8>,
    pub malformed: bool,
}

/// 받은 APDU 하나. 응답이 아닌 것과 다른 기기 앞으로 온 것에는 답하지 않는다.
/// 속성을 읽거나 쓰는 확인 요청인지
pub fn want(apdu: &[u8]) -> Option<Want> {
    match apdu {
        [first, _, _, service, ..] if first >> 4 == 0 => match *service {
            READ_PROPERTY | READ_PROPERTY_MULTIPLE => Some(Want::Read),
            WRITE_PROPERTY => Some(Want::Write),
            _ => None,
        },
        _ => None,
    }
}

pub fn handle(station: &mut Station, apdu: &[u8]) -> Answer {
    match apdu {
        [first, ..] if first >> 4 == 1 => match apdu.get(1..).and_then(|rest| rest.split_first()) {
            Some((service, data)) => station.unconfirmed(*service, data),
            None => malformed(),
        },
        [first, sizes, invoke, rest @ ..] if first >> 4 == 0 => {
            if first & 0x08 != 0 {
                return refuse(&[0x71, *invoke, SEGMENTATION_NOT_SUPPORTED]);
            }
            let Some((service, data)) = rest.split_first() else {
                return malformed();
            };
            let limit = match sizes & 0x0f {
                0 => 50,
                1 => 128,
                2 => 206,
                3 => 480,
                4 => 1024,
                _ => MAX_APDU,
            };
            station.confirmed(*invoke, *service, data, limit)
        }
        [] => malformed(),
        [first, ..] if first >> 4 == 0 => malformed(),
        _ => Answer::default(),
    }
}

fn malformed() -> Answer {
    Answer {
        malformed: true,
        ..Answer::default()
    }
}

fn refuse(apdu: &[u8]) -> Answer {
    Answer {
        apdu: Some(apdu.to_vec()),
        refused: apdu.last().copied(),
        malformed: false,
    }
}

enum Refusal {
    Error(Failure),
    Reject(u8),
}

impl From<Failure> for Refusal {
    fn from(failure: Failure) -> Self {
        Refusal::Error(failure)
    }
}

/// 필수 인자를 꺼낸다. 끝났으면 빠진 것이고 다른 태그가 있으면 잘못된 태그다.
fn required<'a>(reader: &mut Reader<'a>, number: u8) -> Result<&'a [u8], Refusal> {
    let empty = reader.is_empty();
    reader
        .context(number)
        .ok_or(Refusal::Reject(if empty { MISSING_PARAMETER } else { INVALID_TAG }))
}

fn number(content: &[u8]) -> Result<u32, Refusal> {
    tags::unsigned(content).ok_or(Refusal::Reject(INVALID_PARAMETER_TYPE))
}

fn identifier(content: &[u8]) -> Result<u32, Refusal> {
    content
        .try_into()
        .map(u32::from_be_bytes)
        .map_err(|_| Refusal::Reject(INVALID_PARAMETER_TYPE))
}

impl Station<'_> {
    fn device_id(&self) -> u32 {
        object_id(DEVICE, self.instance)
    }

    fn unconfirmed(&self, service: u8, data: &[u8]) -> Answer {
        let mut reader = Reader(data);
        let limits = if reader.is_empty() || service == WHO_HAS && matches!(Reader(data).next(), Some(Tag::Context(2 | 3, _))) {
            Some((0, u32::MAX))
        } else {
            let mut limit = |tag| reader.context(tag).and_then(tags::unsigned);
            limit(0).zip(limit(1))
        };
        let Some((low, high)) = limits.filter(|_| matches!(service, WHO_IS | WHO_HAS)) else {
            // 다른 비확인 서비스(I-Am, 시각 동기 등)는 잘못이 아니라 우리와 상관없는 것이다
            return Answer {
                malformed: matches!(service, WHO_IS | WHO_HAS),
                ..Answer::default()
            };
        };
        if !(low..=high).contains(&self.instance) {
            return Answer::default();
        }
        let mut apdu = vec![0x10];
        if service == WHO_IS {
            if !reader.is_empty() {
                return malformed();
            }
            apdu.push(I_AM);
            tags::put_object(&mut apdu, self.device_id());
            tags::put_unsigned(&mut apdu, MAX_APDU as u32);
            tags::put_enumerated(&mut apdu, 3);
            tags::put_unsigned(&mut apdu, 0);
        } else {
            let found = match reader.next() {
                Some(Tag::Context(2, content)) => match content.try_into().map(u32::from_be_bytes) {
                    Ok(id) => self.find(id),
                    Err(_) => return malformed(),
                },
                Some(Tag::Context(3, [0, text @ ..])) => self.named(text),
                Some(Tag::Context(3, _)) => None,
                _ => return malformed(),
            };
            let Some((id, object)) = found else { return Answer::default() };
            apdu.push(I_HAVE);
            tags::put_object(&mut apdu, self.device_id());
            tags::put_object(&mut apdu, id);
            tags::put_text(&mut apdu, self.name_of(&object));
        }
        Answer {
            apdu: Some(apdu),
            ..Answer::default()
        }
    }

    fn confirmed(&mut self, invoke: u8, service: u8, data: &[u8], limit: usize) -> Answer {
        let result = match service {
            READ_PROPERTY => self.read_property(data),
            READ_PROPERTY_MULTIPLE => self.read_multiple(data, limit),
            WRITE_PROPERTY => self.write_property(data).map(|()| Vec::new()),
            _ => Err(Refusal::Reject(UNRECOGNIZED_SERVICE)),
        };
        match result {
            Ok(content) if service == WRITE_PROPERTY => Answer {
                apdu: Some([&[0x20, invoke, service], &content[..]].concat()),
                ..Answer::default()
            },
            // 135 5.4.5.3: 분할을 지원하지 않는 기기는 너무 긴 응답 대신 중단을 보낸다
            Ok(content) if content.len() + 3 > limit => refuse(&[0x71, invoke, SEGMENTATION_NOT_SUPPORTED]),
            Ok(content) => Answer {
                apdu: Some([&[0x30, invoke, service], &content[..]].concat()),
                ..Answer::default()
            },
            Err(Refusal::Error(Failure { class, code })) => refuse(&[0x50, invoke, service, 0x91, class, 0x91, code]),
            Err(Refusal::Reject(reason)) => refuse(&[0x60, invoke, reason]),
        }
    }

    fn objects(&self) -> impl Iterator<Item = (Kind, u32, &Point)> {
        let points = self.bank.map.points.iter();
        points.filter_map(|point| id_of(point).map(|(kind, id)| (kind, id, point)))
    }

    /// 찾은 객체의 실제 번호도 돌려준다. 기기 번호를 모르는 클라이언트는 4194303 으로 묻는다.
    fn find(&self, id: u32) -> Option<(u32, Object)> {
        if id == self.device_id() || id == object_id(DEVICE, MAX_INSTANCE + 1) {
            return Some((self.device_id(), Object::Device));
        }
        let (kind, _, point) = self.objects().find(|(_, found, _)| *found == id)?;
        Some((id, Object::Point(kind, Box::new(point.clone()))))
    }

    fn named(&self, text: &[u8]) -> Option<(u32, Object)> {
        if self.name.as_bytes() == text {
            return Some((self.device_id(), Object::Device));
        }
        let (kind, id, point) = self.objects().find(|(_, _, point)| point.name.as_bytes() == text)?;
        Some((id, Object::Point(kind, Box::new(point.clone()))))
    }

    fn name_of<'a>(&'a self, object: &'a Object) -> &'a str {
        match object {
            Object::Device => self.name,
            Object::Point(_, point) => &point.name,
        }
    }

    fn read_property(&self, data: &[u8]) -> Result<Vec<u8>, Refusal> {
        let mut reader = Reader(data);
        let id = identifier(required(&mut reader, 0)?)?;
        let property = number(required(&mut reader, 1)?)?;
        let index = reader.context(2).map(number).transpose()?;
        if !reader.is_empty() {
            return Err(Refusal::Reject(TOO_MANY_ARGUMENTS));
        }
        let (id, object) = self.find(id).ok_or(UNKNOWN_OBJECT)?;
        let value = self.read(id, &object, property, index)?;
        let mut out = Vec::new();
        tags::context(&mut out, 0, &id.to_be_bytes());
        tags::context_unsigned(&mut out, 1, property);
        if let Some(index) = index {
            tags::context_unsigned(&mut out, 2, index);
        }
        tags::open(&mut out, 3);
        out.extend(value);
        tags::close(&mut out, 3);
        Ok(out)
    }

    /// `limit` 를 넘으면 더 만들지 않는다. 부르는 쪽이 길이를 보고 중단으로 바꾼다.
    fn read_multiple(&self, data: &[u8], limit: usize) -> Result<Vec<u8>, Refusal> {
        let mut reader = Reader(data);
        let mut out = Vec::new();
        if reader.is_empty() {
            return Err(Refusal::Reject(MISSING_PARAMETER));
        }
        while !reader.is_empty() {
            let asked = identifier(required(&mut reader, 0)?)?;
            let found = self.find(asked);
            let id = found.as_ref().map_or(asked, |(id, _)| *id);
            reader.expect(Tag::Open(1)).ok_or(Refusal::Reject(INVALID_TAG))?;
            tags::context(&mut out, 0, &id.to_be_bytes());
            tags::open(&mut out, 1);
            while reader.expect(Tag::Close(1)).is_none() {
                let property = number(required(&mut reader, 0)?)?;
                let index = reader.context(1).map(number).transpose()?;
                let wanted: Vec<u32> = match &found {
                    Some((_, object)) if matches!(property, ALL | REQUIRED | OPTIONAL) => properties(object)
                        .into_iter()
                        .filter(|(_, required)| property == ALL || *required == (property == REQUIRED))
                        .map(|(property, _)| property)
                        .collect(),
                    _ => vec![property],
                };
                for property in wanted {
                    tags::context_unsigned(&mut out, 2, property);
                    if let Some(index) = index {
                        tags::context_unsigned(&mut out, 3, index);
                    }
                    let value = match &found {
                        Some((id, object)) => self.read(*id, object, property, index),
                        None => Err(UNKNOWN_OBJECT),
                    };
                    match value {
                        Ok(value) => {
                            tags::open(&mut out, 4);
                            out.extend(value);
                            tags::close(&mut out, 4);
                        }
                        Err(Failure { class, code }) => {
                            tags::open(&mut out, 5);
                            tags::put_enumerated(&mut out, class.into());
                            tags::put_enumerated(&mut out, code.into());
                            tags::close(&mut out, 5);
                        }
                    }
                }
                if out.len() > limit {
                    return Ok(out);
                }
            }
            tags::close(&mut out, 1);
        }
        Ok(out)
    }

    fn write_property(&mut self, data: &[u8]) -> Result<(), Refusal> {
        let mut reader = Reader(data);
        let id = identifier(required(&mut reader, 0)?)?;
        let property = number(required(&mut reader, 1)?)?;
        let index = reader.context(2).map(number).transpose()?;
        if reader.expect(Tag::Open(3)).is_none() {
            return Err(Refusal::Reject(if reader.is_empty() { MISSING_PARAMETER } else { INVALID_TAG }));
        }
        // 값은 태그 하나이거나(기본형) 여러 태그다. 여러 태그를 받는 속성은 모두 쓸 수 없는 것이다
        let mut values = Vec::new();
        let mut depth = 0;
        loop {
            match reader.next().ok_or(Refusal::Reject(INVALID_TAG))? {
                Tag::Close(3) if depth == 0 => break,
                Tag::Close(_) if depth == 0 => return Err(Refusal::Reject(INVALID_TAG)),
                Tag::Close(_) => depth -= 1,
                Tag::Open(_) => depth += 1,
                tag => values.push(tag),
            }
        }
        let priority = match reader.context(4) {
            Some(content) => number(content)?,
            None => 16,
        };
        if !reader.is_empty() {
            return Err(Refusal::Reject(TOO_MANY_ARGUMENTS));
        }
        if !(1..=16).contains(&priority) {
            return Err(Refusal::Reject(PARAMETER_OUT_OF_RANGE));
        }
        let (id, object) = self.find(id).ok_or(UNKNOWN_OBJECT)?;
        self.read(id, &object, property, index)?;
        let Object::Point(kind, point) = object else {
            return Err(WRITE_ACCESS_DENIED.into());
        };
        // 우선순위 6 은 최소 켜짐·꺼짐 시간이 쓰는 자리다(135 19.2)
        if property != PRESENT_VALUE || !accepts_commands(kind, &point) || priority == 6 {
            return Err(WRITE_ACCESS_DENIED.into());
        }
        let [value] = values[..] else {
            return Err(INVALID_DATA_TYPE.into());
        };
        let value = match (kind.shape, value) {
            (_, Tag::Application(0, [])) => None,
            (Shape::Analog, Tag::Application(4, content)) => {
                let bytes = content.try_into().map_err(|_| INVALID_DATA_TYPE)?;
                Some(widen(f32::from_be_bytes(bytes)))
                    .filter(|value| value.is_finite())
                    .ok_or(VALUE_OUT_OF_RANGE)?
                    .into()
            }
            (Shape::Binary, Tag::Application(9, content)) => match tags::unsigned(content) {
                Some(state @ 0..=1) => Some(f64::from(state)),
                _ => return Err(VALUE_OUT_OF_RANGE.into()),
            },
            (Shape::Multistate, Tag::Application(2, content)) => match tags::unsigned(content) {
                Some(state) if (1..=states(&point)).contains(&state) => Some(f64::from(state)),
                _ => return Err(VALUE_OUT_OF_RANGE.into()),
            },
            _ => return Err(INVALID_DATA_TYPE.into()),
        };
        self.command(&point, priority as usize - 1, value)?;
        Ok(())
    }

    /// 우선순위 배열의 한 자리를 바꾸고 가장 높은 명령을 현재 값으로 삼는다.
    fn command(&mut self, point: &Point, slot: usize, value: Option<f64>) -> Result<(), Failure> {
        if value.is_none() && !self.priorities.contains_key(&point.name) {
            return Ok(());
        }
        let present = self.present(point);
        let mut set = |value: f64| {
            self.bank.set(&point.name, &physical(point, value)).map_err(|fault| match fault {
                Fault::ReadOnly => WRITE_ACCESS_DENIED,
                Fault::Unmapped => UNKNOWN_OBJECT,
                Fault::Invalid => VALUE_OUT_OF_RANGE,
            })
        };
        if let Some(value) = value {
            set(value)?;
        }
        let commanded = self.priorities.entry(point.name.clone()).or_insert(Commanded {
            slots: [None; 16],
            default: present,
        });
        if let Some(entry) = commanded.slots.get_mut(slot) {
            *entry = value;
        }
        if let Some(top) = commanded.slots.iter().flatten().next() {
            return set(*top);
        }
        // 남은 명령이 없으면 처음 값으로 돌아가고 값 생성을 다시 시작한다
        set(commanded.default)?;
        self.priorities.remove(&point.name);
        let _ = self.bank.release(&point.name);
        Ok(())
    }

    fn present(&self, point: &Point) -> f64 {
        raw(self.bank, point).as_f64().unwrap_or(0.0)
    }

    fn read(&self, id: u32, object: &Object, property: u32, index: Option<u32>) -> Result<Vec<u8>, Failure> {
        let known = property == PROPERTY_LIST || properties(object).iter().any(|(known, _)| *known == property);
        if !known {
            return Err(UNKNOWN_PROPERTY);
        }
        if let Some(items) = self.array(object, property) {
            return match index {
                None => Ok(items.concat()),
                Some(0) => {
                    let mut out = Vec::new();
                    tags::put_unsigned(&mut out, items.len() as u32);
                    Ok(out)
                }
                Some(index) => items.get(index as usize - 1).cloned().ok_or(INVALID_ARRAY_INDEX),
            };
        }
        if index.is_some() {
            return Err(NOT_AN_ARRAY);
        }
        let mut out = Vec::new();
        match property {
            OBJECT_IDENTIFIER => tags::put_object(&mut out, id),
            OBJECT_NAME => tags::put_text(&mut out, self.name_of(object)),
            OBJECT_TYPE => tags::put_enumerated(&mut out, id >> 22),
            _ => match object {
                Object::Device => self.device_property(property, &mut out),
                Object::Point(kind, point) => self.point_property(*kind, point, property, &mut out),
            },
        }
        Ok(out)
    }

    fn array(&self, object: &Object, property: u32) -> Option<Vec<Vec<u8>>> {
        let one = |write: &dyn Fn(&mut Vec<u8>)| {
            let mut out = Vec::new();
            write(&mut out);
            out
        };
        match (property, object) {
            (OBJECT_LIST, _) => {
                let ids = std::iter::once(self.device_id()).chain(self.objects().map(|(_, id, _)| id));
                Some(ids.map(|id| one(&|out| tags::put_object(out, id))).collect())
            }
            (PROPERTY_LIST, _) => {
                let listed = properties(object).into_iter().map(|(property, _)| property);
                let listed = listed.filter(|property| !matches!(*property, OBJECT_IDENTIFIER | OBJECT_NAME | OBJECT_TYPE));
                Some(listed.map(|property| one(&|out| tags::put_enumerated(out, property))).collect())
            }
            (PRIORITY_ARRAY, Object::Point(kind, point)) => {
                let slots = self.priorities.get(&point.name).map_or([None; 16], |commanded| commanded.slots);
                let slots = slots.iter().map(|slot| match slot {
                    Some(value) => one(&|out| put_value(out, kind.shape, *value)),
                    None => vec![0],
                });
                Some(slots.collect())
            }
            _ => None,
        }
    }

    fn device_property(&self, property: u32, out: &mut Vec<u8>) {
        match property {
            DESCRIPTION => tags::put_text(out, "Simulated device"),
            SYSTEM_STATUS => tags::put_enumerated(out, 0),
            VENDOR_NAME | MODEL_NAME => tags::put_text(out, "FieldMock"),
            VENDOR_IDENTIFIER => tags::put_unsigned(out, 0),
            FIRMWARE_REVISION | SOFTWARE_VERSION => tags::put_text(out, env!("CARGO_PKG_VERSION")),
            PROTOCOL_VERSION => tags::put_unsigned(out, 1),
            PROTOCOL_REVISION => tags::put_unsigned(out, 14),
            // 서비스 비트: ReadProperty, ReadPropertyMultiple, WriteProperty, Who-Has, Who-Is
            SERVICES_SUPPORTED => tags::put_bits(out, 41, &[12, 14, 15, 33, 34]),
            OBJECT_TYPES_SUPPORTED => {
                let mut types: Vec<usize> = KINDS.iter().map(|kind| kind.code as usize).collect();
                types.push(DEVICE as usize);
                tags::put_bits(out, 55, &types);
            }
            MAX_APDU_LENGTH => tags::put_unsigned(out, MAX_APDU as u32),
            SEGMENTATION => tags::put_enumerated(out, 3),
            APDU_TIMEOUT => tags::put_unsigned(out, 3000),
            APDU_RETRIES => tags::put_unsigned(out, 3),
            DATABASE_REVISION => tags::put_unsigned(out, self.bank.revision as u32),
            // Device_Address_Binding 은 빈 목록이다
            _ => {}
        }
    }

    fn point_property(&self, kind: Kind, point: &Point, property: u32, out: &mut Vec<u8>) {
        match property {
            PRESENT_VALUE => put_value(out, kind.shape, self.present(point)),
            RELINQUISH_DEFAULT => {
                let default = self.priorities.get(&point.name).map(|commanded| commanded.default);
                put_value(out, kind.shape, default.unwrap_or_else(|| self.present(point)));
            }
            DESCRIPTION => tags::put_text(out, &point.description),
            STATUS_FLAGS => tags::put_bits(out, 4, &[]),
            EVENT_STATE | RELIABILITY | POLARITY => tags::put_enumerated(out, 0),
            OUT_OF_SERVICE => tags::put_boolean(out, false),
            UNITS => tags::put_enumerated(out, units(&point.unit)),
            NUMBER_OF_STATES => tags::put_unsigned(out, states(point)),
            _ => {}
        }
    }
}

fn put_value(out: &mut Vec<u8>, shape: Shape, value: f64) {
    match shape {
        Shape::Analog => tags::put_real(out, value.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32),
        Shape::Binary => tags::put_enumerated(out, u32::from(value != 0.0)),
        Shape::Multistate => tags::put_unsigned(out, value as u32),
    }
}

pub fn commandable(kind: Kind) -> bool {
    kind.role != Role::Input
}

fn accepts_commands(kind: Kind, point: &Point) -> bool {
    commandable(kind) && point.access == Access::Rw
}

/// 맵에는 상태의 개수가 없으므로 타입이 담는 가장 큰 값을 쓴다.
fn states(point: &Point) -> u32 {
    let max = point.data_type.int_range().map_or(1, |(_, max)| max);
    max.min(65535) as u32
}

/// 객체가 가진 속성과 필수 여부. Property_List 는 ALL 에 들어가지 않으므로 뺀다.
fn properties(object: &Object) -> Vec<(u32, bool)> {
    let mut list: Vec<(u32, bool)> = [OBJECT_IDENTIFIER, OBJECT_NAME, OBJECT_TYPE]
        .map(|property| (property, true))
        .into();
    let Object::Point(kind, point) = object else {
        let required = [
            SYSTEM_STATUS,
            VENDOR_NAME,
            VENDOR_IDENTIFIER,
            MODEL_NAME,
            FIRMWARE_REVISION,
            SOFTWARE_VERSION,
            PROTOCOL_VERSION,
            PROTOCOL_REVISION,
            SERVICES_SUPPORTED,
            OBJECT_TYPES_SUPPORTED,
            OBJECT_LIST,
            MAX_APDU_LENGTH,
            SEGMENTATION,
            APDU_TIMEOUT,
            APDU_RETRIES,
            DEVICE_ADDRESS_BINDING,
            DATABASE_REVISION,
        ];
        list.extend(required.map(|property| (property, true)));
        list.push((DESCRIPTION, false));
        return list;
    };
    list.extend([PRESENT_VALUE, STATUS_FLAGS, EVENT_STATE, OUT_OF_SERVICE].map(|property| (property, true)));
    match kind.shape {
        Shape::Analog => list.push((UNITS, true)),
        Shape::Binary if kind.role != Role::Value => list.push((POLARITY, true)),
        Shape::Binary => {}
        Shape::Multistate => list.push((NUMBER_OF_STATES, true)),
    }
    let output = kind.role == Role::Output;
    if output || accepts_commands(*kind, point) {
        list.extend([(PRIORITY_ARRAY, output), (RELINQUISH_DEFAULT, output)]);
    }
    list.extend([(DESCRIPTION, false), (RELIABILITY, false)]);
    list
}

/// BACnetEngineeringUnits. 모르는 단위는 no-units(95)다.
fn units(unit: &str) -> u32 {
    match unit.trim() {
        "mA" => 2,
        "A" => 3,
        "V" => 5,
        "kV" => 6,
        "VA" => 8,
        "kVA" => 9,
        "var" => 11,
        "kvar" => 12,
        "Wh" => 18,
        "kWh" => 19,
        "Hz" => 27,
        "%RH" => 29,
        "mm" => 30,
        "m" => 31,
        "lx" => 37,
        "kg" => 39,
        "W" => 47,
        "kW" => 48,
        "MW" => 49,
        "Pa" => 53,
        "kPa" => 54,
        "bar" => 55,
        "psi" => 56,
        "°C" | "℃" | "degC" => 62,
        "K" => 63,
        "°F" | "℉" | "degF" => 64,
        "h" => 71,
        "min" => 72,
        "s" => 73,
        "m/s" => 74,
        "L/s" => 87,
        "L/min" => 88,
        "ppm" => 96,
        "%" => 98,
        "rpm" => 104,
        "mV" => 124,
        "m3/h" | "m³/h" => 135,
        "MWh" => 146,
        _ => 95,
    }
}

pub fn summary(apdu: &[u8]) -> String {
    let service = match apdu {
        [first, service, ..] if first >> 4 == 1 => match *service {
            I_AM => "I-Am",
            I_HAVE => "I-Have",
            WHO_HAS => "Who-Has",
            WHO_IS => "Who-Is",
            other => return format!("unconfirmed service {other}"),
        },
        [first, _, _, service, ..] if first >> 4 == 0 => match *service {
            READ_PROPERTY => "ReadProperty",
            READ_PROPERTY_MULTIPLE => "ReadPropertyMultiple",
            WRITE_PROPERTY => "WriteProperty",
            other => return format!("confirmed service {other}"),
        },
        _ => return String::new(),
    };
    let mut text = service.to_string();
    if apdu.first().is_some_and(|first| first >> 4 == 0) {
        let mut reader = Reader(apdu.get(4..).unwrap_or_default());
        if let Some(id) = reader.context(0).and_then(tags::unsigned) {
            let kind = KINDS.iter().find(|kind| kind.code == id >> 22).map_or("device", |kind| kind.short);
            text.push_str(&format!(" {kind}:{}", id & 0x3f_ffff));
        }
        if let Some(property) = reader.context(1).and_then(tags::unsigned) {
            text.push_str(&format!(" property {property}"));
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use fieldmock_core::{MapDoc, Value};
    use serde_json::json;

    use super::*;

    fn bank(points: serde_json::Value) -> Bank {
        let MapDoc::Base(map) = MapDoc::from_json(json!({"id": "m", "name": "m", "family": "bacnet", "points": points})).unwrap() else {
            unreachable!()
        };
        Bank::new(map, true)
    }

    struct Fixture(Bank, Priorities);

    impl Fixture {
        fn new() -> Self {
            Fixture(
                bank(json!([
                    {"name": "OATemp", "at": "AI:3", "type": "float32", "unit": "°C", "source": {"kind": "fixed", "value": 72.3}},
                    {"name": "zone", "at": "analog-input:5", "type": "float32", "source": {"kind": "fixed", "value": 72.3}},
                    {"name": "space", "at": "AI:16", "type": "float32", "source": {"kind": "fixed", "value": 72.3}},
                    {"name": "setpoint", "at": "AV:1", "type": "float32", "source": {"kind": "fixed", "value": 20.5}},
                    {"name": "count", "at": "AV:2", "type": "uint16", "scale": 0.1, "source": {"kind": "fixed", "value": 5}},
                    {"name": "fan", "at": "BO:1", "type": "bool"},
                    {"name": "mode", "at": "MSV:1", "type": "uint8", "source": {"kind": "fixed", "value": 2}},
                    {"name": "serial", "at": "AV:9", "type": "float32", "access": "r"}
                ])),
                Priorities::new(),
            )
        }

        fn ask(&mut self, apdu: &[u8]) -> Answer {
            let mut station = Station {
                instance: 8,
                name: "Plant",
                bank: &mut self.0,
                priorities: &mut self.1,
            };
            handle(&mut station, apdu)
        }

        fn reply(&mut self, apdu: &[u8]) -> Vec<u8> {
            self.ask(apdu).apdu.unwrap_or_else(|| panic!("no reply to {apdu:02X?}"))
        }

        fn write(&mut self, kind: u8, instance: u8, value: &[u8], priority: Option<u8>) -> Vec<u8> {
            let id = object_id(kind.into(), instance.into()).to_be_bytes();
            let priority = priority.map(|priority| vec![0x49, priority]).unwrap_or_default();
            self.reply(&[&[0, 5, 1, 15, 0x0c][..], &id, &[0x19, 85, 0x3e], value, &[0x3f], &priority].concat())
        }
    }

    // ASHRAE 135 부속서 F.3.5(ReadProperty), F.3.7(ReadPropertyMultiple), F.3.9(WriteProperty)
    #[test]
    fn annex_f_object_access() {
        let mut fixture = Fixture::new();
        assert_eq!(
            fixture.reply(&[0x00, 0x00, 0x01, 0x0c, 0x0c, 0, 0, 0, 5, 0x19, 0x55]),
            [
                0x30, 0x01, 0x0c, 0x0c, 0, 0, 0, 5, 0x19, 0x55, 0x3e, 0x44, 0x42, 0x90, 0x99, 0x9a, 0x3f
            ]
        );
        assert_eq!(
            fixture.reply(&[0x00, 0x04, 0xf1, 0x0e, 0x0c, 0, 0, 0, 0x10, 0x1e, 0x09, 0x55, 0x09, 0x67, 0x1f]),
            [
                0x30, 0xf1, 0x0e, 0x0c, 0, 0, 0, 0x10, 0x1e, 0x29, 0x55, 0x4e, 0x44, 0x42, 0x90, 0x99, 0x9a, 0x4f, 0x29, 0x67, 0x4e, 0x91,
                0, 0x4f, 0x1f
            ]
        );
        assert_eq!(
            fixture.reply(&[
                0x00, 0x04, 0x59, 0x0f, 0x0c, 0, 0x80, 0, 1, 0x19, 0x55, 0x3e, 0x44, 0x43, 0x34, 0, 0, 0x3f
            ]),
            [0x20, 0x59, 0x0f]
        );
        assert_eq!(fixture.0.get("setpoint"), Some(Value::Float(180.0)));
    }

    // 135 부속서 F.4.8(Who-Has), F.4.9(Who-Is)
    #[test]
    fn annex_f_discovery() {
        let mut fixture = Fixture::new();
        let i_have = [&[0x10, 0x01, 0xc4, 2, 0, 0, 8, 0xc4, 0, 0, 0, 3, 0x75, 7, 0][..], b"OATemp"].concat();
        assert_eq!(fixture.reply(&[&[0x10, 0x07, 0x3d, 7, 0][..], b"OATemp"].concat()), i_have);
        assert_eq!(fixture.reply(&[0x10, 0x07, 0x2c, 0, 0, 0, 3]), i_have);
        assert_eq!(fixture.reply(&[0x10, 0x07, 0x09, 0, 0x19, 9, 0x2c, 0, 0, 0, 3]), i_have);
        assert_eq!(fixture.ask(&[0x10, 0x07, 0x2c, 0, 0, 0, 4]), Answer::default());
        let i_am = [0x10, 0x00, 0xc4, 2, 0, 0, 8, 0x22, 5, 0xc4, 0x91, 3, 0x21, 0];
        assert_eq!(fixture.reply(&[0x10, 0x08]), i_am);
        assert_eq!(fixture.reply(&[0x10, 0x08, 0x09, 8, 0x19, 8]), i_am);
        assert_eq!(fixture.ask(&[0x10, 0x08, 0x09, 3, 0x19, 3]), Answer::default());
        assert!(fixture.ask(&[0x10, 0x08, 0x09, 3]).malformed);
    }

    #[test]
    fn a_response_that_does_not_fit_is_aborted() {
        let points: Vec<_> = (0..400)
            .map(|index| json!({"name": format!("p{index}"), "at": format!("AI:{index}"), "type": "float32"}))
            .collect();
        let mut fixture = Fixture(bank(json!(points)), Priorities::new());
        // 객체 목록 401개는 2005바이트다
        assert_eq!(fixture.reply(&[0, 0x05, 7, 12, 0x0c, 2, 0, 0, 8, 0x19, 76]), [0x71, 7, 4]);
        // 상대가 분할을 받을 수 있다고 해도 이쪽이 보내지 못한다
        assert_eq!(fixture.reply(&[2, 0x75, 7, 12, 0x0c, 2, 0, 0, 8, 0x19, 76]), [0x71, 7, 4]);
        assert_eq!(
            fixture.reply(&[0, 0x05, 7, 12, 0x0c, 2, 0, 0, 8, 0x19, 76, 0x29, 0]),
            [0x30, 7, 12, 0x0c, 2, 0, 0, 8, 0x19, 76, 0x29, 0, 0x3e, 0x22, 1, 0x91, 0x3f]
        );
        let all = |sizes| [&[0, sizes, 7, 14][..], &[0x0c, 0, 0, 0, 1, 0x1e, 0x09, 8, 0x1f]].concat();
        assert_eq!(fixture.reply(&all(0)), [0x71, 7, 4]);
        assert!(fixture.reply(&all(1)).len() <= 128);
        // 분할된 요청도 받지 않는다
        assert_eq!(fixture.reply(&[0x08, 5, 7, 0, 1, 12, 0x0c]), [0x71, 7, 4]);
    }

    #[test]
    fn the_highest_priority_wins_and_null_relinquishes() {
        let mut fixture = Fixture::new();
        let ack = [0x20, 1, 15];
        assert_eq!(fixture.write(2, 1, &[0x44, 0x41, 0x20, 0, 0], Some(8)), ack);
        assert_eq!(fixture.write(2, 1, &[0x44, 0x41, 0xf0, 0, 0], None), ack);
        assert_eq!(fixture.0.get("setpoint"), Some(Value::Float(10.0)));
        let array = fixture.reply(&[0, 5, 1, 12, 0x0c, 0, 0x80, 0, 1, 0x19, 87]);
        let nulls = [0u8; 7];
        assert_eq!(
            array[10..],
            [
                &[0x3e],
                &nulls[..],
                &[0x44, 0x41, 0x20, 0, 0],
                &nulls,
                &[0x44, 0x41, 0xf0, 0, 0, 0x3f]
            ]
            .concat()
        );
        assert_eq!(fixture.write(2, 1, &[0], Some(8)), ack);
        assert_eq!(fixture.0.get("setpoint"), Some(Value::Float(30.0)));
        assert_eq!(fixture.write(2, 1, &[0], None), ack);
        assert_eq!(fixture.0.get("setpoint"), Some(Value::Float(20.5)));
        assert!(!fixture.0.views()[3].held);
        assert_eq!(
            fixture.write(2, 1, &[0x44, 0x41, 0x20, 0, 0], Some(6)),
            [0x50, 1, 15, 0x91, 2, 0x91, 40]
        );
    }

    #[test]
    fn writes_check_the_object_the_type_and_the_range() {
        let mut fixture = Fixture::new();
        let error = |class, code| vec![0x50, 1, 15, 0x91, class, 0x91, code];
        let real = [0x44, 0x41, 0x20, 0, 0];
        assert_eq!(fixture.write(0, 5, &real, None), error(2, 40));
        assert_eq!(fixture.write(2, 9, &real, None), error(2, 40));
        assert_eq!(fixture.write(2, 77, &real, None), error(1, 31));
        assert_eq!(fixture.write(2, 1, &[0x21, 5], None), error(2, 9));
        assert_eq!(fixture.write(2, 1, &[0x44, 0x7f, 0xc0, 0, 0], None), error(2, 37));
        assert_eq!(fixture.write(2, 2, &[0x44, 0xc1, 0x20, 0, 0], None), error(2, 37));
        assert_eq!(fixture.write(2, 2, &real, None), [0x20, 1, 15]);
        assert_eq!(fixture.0.get("count"), Some(Value::Float(1.0)));
        assert_eq!(fixture.write(4, 1, &[0x91, 1], None), [0x20, 1, 15]);
        assert_eq!(fixture.0.get("fan"), Some(Value::Bool(true)));
        assert_eq!(fixture.write(4, 1, &[0x91, 2], None), error(2, 37));
        // multi-state-value 는 19 라 객체 번호가 0x04C00001 이다
        let mode = |value: u8| [0, 5, 1, 15, 0x0c, 4, 0xc0, 0, 1, 0x19, 85, 0x3e, 0x21, value, 0x3f];
        assert_eq!(fixture.reply(&mode(3)), [0x20, 1, 15]);
        assert_eq!(fixture.0.get("mode"), Some(Value::Int(3)));
        assert_eq!(fixture.reply(&mode(0)), error(2, 37));
        assert_eq!(fixture.write(2, 1, &real, Some(17)), [0x60, 1, 6]);
        let name = [0, 5, 1, 15, 0x0c, 0, 0x80, 0, 1, 0x19, 77, 0x3e, 0x72, 0, 0x41, 0x3f];
        assert_eq!(fixture.reply(&name), error(2, 40));
    }

    #[test]
    fn unknown_things_have_their_own_answers() {
        let mut fixture = Fixture::new();
        assert_eq!(
            fixture.reply(&[0, 5, 1, 12, 0x0c, 0, 0, 0, 99, 0x19, 85]),
            [0x50, 1, 12, 0x91, 1, 0x91, 31]
        );
        assert_eq!(
            fixture.reply(&[0, 5, 1, 12, 0x0c, 0, 0, 0, 5, 0x19, 87]),
            [0x50, 1, 12, 0x91, 2, 0x91, 32]
        );
        assert_eq!(
            fixture.reply(&[0, 5, 1, 12, 0x0c, 0, 0, 0, 5, 0x19, 85, 0x29, 1]),
            [0x50, 1, 12, 0x91, 2, 0x91, 50]
        );
        assert_eq!(
            fixture.reply(&[0, 5, 1, 12, 0x0c, 2, 0, 0, 8, 0x19, 76, 0x29, 99]),
            [0x50, 1, 12, 0x91, 2, 0x91, 42]
        );
        assert_eq!(fixture.reply(&[0, 5, 1, 5]), [0x60, 1, 9]);
        assert_eq!(fixture.reply(&[0, 5, 1, 12]), [0x60, 1, 5]);
        assert_eq!(fixture.reply(&[0, 5, 1, 12, 0x0c, 0]), [0x60, 1, 4]);
        assert_eq!(fixture.reply(&[0, 5, 1, 12, 0x0a, 0, 0, 0x19, 85]), [0x60, 1, 3]);
        assert_eq!(
            fixture.reply(&[0, 5, 1, 12, 0x0c, 0, 0, 0, 5, 0x19, 85, 0x44, 0, 0, 0, 0]),
            [0x60, 1, 7]
        );
        assert!(fixture.ask(&[0, 5, 1]).malformed);
        assert!(fixture.ask(&[]).malformed);
        // 4194303 은 "그 기기" 를 뜻한다
        assert_eq!(
            fixture.reply(&[0, 5, 1, 12, 0x0c, 2, 0x3f, 0xff, 0xff, 0x19, 75]),
            [0x30, 1, 12, 0x0c, 2, 0, 0, 8, 0x19, 75, 0x3e, 0xc4, 2, 0, 0, 8, 0x3f]
        );
        let mixed = fixture.reply(&[0, 5, 1, 14, 0x0c, 0, 0, 0, 99, 0x1e, 0x09, 85, 0x1f]);
        assert_eq!(
            mixed,
            [0x30, 1, 14, 0x0c, 0, 0, 0, 99, 0x1e, 0x29, 85, 0x5e, 0x91, 1, 0x91, 31, 0x5f, 0x1f]
        );
    }

    #[test]
    fn addresses() {
        assert_eq!(parse("ai:1").map(|(kind, instance)| (kind.code, instance)), Ok((0, 1)));
        assert_eq!(
            parse(" Multi-State-Value : 4194302 ").map(|(kind, instance)| (kind.code, instance)),
            Ok((19, 4194302))
        );
        for bad in ["", "AI", "AI:", "XX:1", "AI:4194303", "AI:-1"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
