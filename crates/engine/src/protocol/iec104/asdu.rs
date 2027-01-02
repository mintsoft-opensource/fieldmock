//! ASDU: 형식 번호, 전송 원인, 정보 객체. 바이트와 `Bank` 만 다룬다.

use std::collections::{BTreeMap, HashMap};
use std::time::{SystemTime, UNIX_EPOCH};

use fieldmock_core::{DataType, Point, Value};

use crate::bank::Bank;
use crate::fault::Want;

const MAX_ASDU: usize = 249;
const HEADER: usize = 6;
const BROADCAST: u16 = 0xffff;

const C_IC_NA_1: u8 = 100;
const C_RD_NA_1: u8 = 102;
const C_CS_NA_1: u8 = 103;

const SPONTANEOUS: u8 = 3;
const REQUEST: u8 = 5;
const ACTIVATION: u8 = 6;
const ACTIVATION_CON: u8 = 7;
const DEACTIVATION: u8 = 8;
const DEACTIVATION_CON: u8 = 9;
const ACTIVATION_TERM: u8 = 10;
const RETURN_REMOTE: u8 = 11;
const INTERROGATED: u8 = 20;
const UNKNOWN_TYPE: u8 = 44;
const UNKNOWN_CAUSE: u8 = 45;
const UNKNOWN_COMMON_ADDRESS: u8 = 46;
pub const UNKNOWN_OBJECT: u8 = 47;
const NEGATIVE: u8 = 0x40;

const INVALID: u8 = 0x80;
const NOT_TOPICAL: u8 = 0x40;
const OVERFLOW: u8 = 0x01;
const SELECT: u8 = 0x80;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    Single,
    Double,
    Normalized,
    Scaled,
    Float,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kind {
    id: u8,
    name: &'static str,
    shape: Shape,
    pub command: bool,
    /// 시각이 붙은 형식이면 같은 값을 시각 없이 보내는 형식
    plain: Option<u8>,
}

const fn kind(id: u8, name: &'static str, shape: Shape, plain: u8) -> Kind {
    Kind {
        id,
        name,
        shape,
        command: id >= 45,
        plain: if plain == 0 { None } else { Some(plain) },
    }
}

const KINDS: [Kind; 15] = [
    kind(1, "M_SP_NA_1", Shape::Single, 0),
    kind(3, "M_DP_NA_1", Shape::Double, 0),
    kind(9, "M_ME_NA_1", Shape::Normalized, 0),
    kind(11, "M_ME_NB_1", Shape::Scaled, 0),
    kind(13, "M_ME_NC_1", Shape::Float, 0),
    kind(30, "M_SP_TB_1", Shape::Single, 1),
    kind(31, "M_DP_TB_1", Shape::Double, 3),
    kind(34, "M_ME_TD_1", Shape::Normalized, 9),
    kind(35, "M_ME_TE_1", Shape::Scaled, 11),
    kind(36, "M_ME_TF_1", Shape::Float, 13),
    kind(45, "C_SC_NA_1", Shape::Single, 0),
    kind(46, "C_DC_NA_1", Shape::Double, 0),
    kind(48, "C_SE_NA_1", Shape::Normalized, 0),
    kind(49, "C_SE_NB_1", Shape::Scaled, 0),
    kind(50, "C_SE_NC_1", Shape::Float, 0),
];

/// `M_ME_NC_1:1001`
pub fn parse(at: &str) -> Result<(Kind, u32), String> {
    let (name, address) = at
        .trim()
        .split_once(':')
        .ok_or("write the address as <type>:<information object address>")?;
    let kind = KINDS
        .iter()
        .find(|kind| kind.name.eq_ignore_ascii_case(name.trim()))
        .ok_or_else(|| format!("{} is not a supported type", name.trim()))?;
    match address.trim().parse::<u32>() {
        Ok(address @ 1..=0xff_ffff) => Ok((*kind, address)),
        _ => Err("the information object address must be 1 to 16777215".into()),
    }
}

pub fn check(point: &Point) -> Result<(), String> {
    let (kind, _) = parse(&point.at)?;
    let numeric = point.data_type.is_numeric();
    let fits = match kind.shape {
        Shape::Single => point.data_type == DataType::Bool,
        Shape::Double => point.data_type == DataType::Bool || point.data_type.is_integer(),
        Shape::Normalized | Shape::Scaled | Shape::Float => numeric,
    };
    let expected = match kind.shape {
        Shape::Single => "a bool point",
        Shape::Double => "a bool or integer point",
        _ => "a numeric point",
    };
    if fits {
        Ok(())
    } else {
        Err(format!("{} needs {expected}", kind.name))
    }
}

pub fn shift(at: &str, by: i64) -> Option<String> {
    let (kind, address) = parse(at).ok()?;
    let address = i64::from(address)
        .checked_add(by)
        .filter(|address| (1..=0xff_ffff).contains(address))?;
    Some(format!("{}:{address}", kind.name))
}

/// 배율을 적용하기 전의 값. 통신으로는 이 값이 나간다. BACnet 과 DNP3 도 함께 쓴다.
pub fn raw(bank: &Bank, point: &Point) -> Value {
    if !point.is_scaled() {
        return bank.value(point);
    }
    bank.value(&Point {
        scale: 1.0,
        offset: 0.0,
        ..point.clone()
    })
}

/// 통신으로 받은 값에 배율을 적용한다.
pub fn physical(point: &Point, raw: f64) -> Value {
    Value::Float(raw * point.scale + point.offset)
}

/// f32 를 그대로 넓히면 12.4 가 12.399999618… 이 되므로 가장 짧은 십진 표기를 거친다.
pub fn widen(number: f32) -> f64 {
    number.to_string().parse().unwrap_or(f64::from(number))
}

fn clamp(number: f64) -> (i16, u8) {
    let rounded = number.round();
    let fits = (f64::from(i16::MIN)..=f64::from(i16::MAX)).contains(&rounded);
    (rounded as i16, if fits { 0 } else { OVERFLOW })
}

/// 정보 요소와 품질. 정수 항목의 정규화 값은 16비트 원시 값 그대로다.
fn element(bank: &Bank, point: &Point, shape: Shape) -> Vec<u8> {
    encoded(&raw(bank, point), point, shape)
}

fn encoded(value: &Value, point: &Point, shape: Shape) -> Vec<u8> {
    let number = value.as_f64().unwrap_or(0.0);
    let measured = |(value, quality): (i16, u8)| {
        let [low, high] = value.to_le_bytes();
        vec![low, high, quality]
    };
    match shape {
        Shape::Single => vec![u8::from(value.as_bool().unwrap_or(false))],
        Shape::Double => vec![match (value, value.as_i128()) {
            (Value::Bool(on), _) => 1 + u8::from(*on),
            (_, Some(state @ 0..=3)) => state as u8,
            _ => INVALID,
        }],
        Shape::Normalized if point.data_type.is_integer() => measured(clamp(number)),
        Shape::Normalized => measured(clamp(number * 32768.0)),
        Shape::Scaled => measured(clamp(number)),
        Shape::Float => {
            let single = number as f32;
            let (single, quality) = if single.is_finite() {
                (single, 0)
            } else {
                (f32::MAX.copysign(single), OVERFLOW)
            };
            [&single.to_le_bytes()[..], &[quality]].concat()
        }
    }
}

fn monitored(bank: &Bank) -> impl Iterator<Item = (Kind, u32, &Point)> {
    let parsed = bank
        .map
        .points
        .iter()
        .filter_map(|point| parse(&point.at).ok().map(|(kind, address)| (kind, address, point)));
    parsed.filter(|(kind, _, _)| !kind.command)
}

/// CP56Time2a. UTC 이고 요일은 쓰지 않는다(0).
fn cp56(time: SystemTime) -> [u8; 7] {
    let millis = time.duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64);
    let minutes = millis / 60_000;
    let mut days = minutes / 1440;
    let leap = |year: u64| year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let mut year = 1970;
    while days >= 365 + u64::from(leap(year)) {
        days -= 365 + u64::from(leap(year));
        year += 1;
    }
    let mut month = 1;
    for length in [31, 28 + u64::from(leap(year)), 31, 30, 31, 30, 31, 31, 30, 31, 30, 31] {
        if days < length {
            break;
        }
        days -= length;
        month += 1;
    }
    let [low, high] = ((millis % 60_000) as u16).to_le_bytes();
    [
        low,
        high,
        (minutes % 60) as u8,
        (minutes / 60 % 24) as u8,
        days as u8 + 1,
        month,
        (year % 100) as u8,
    ]
}

/// 같은 형식의 객체를 ASDU 최대 길이까지 묶는다.
fn pack(kind: u8, cause: u8, originator: u8, common: u16, objects: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let size = objects.first().map_or(1, Vec::len).max(1);
    let [low, high] = common.to_le_bytes();
    objects
        .chunks((MAX_ASDU - HEADER) / size)
        .map(|chunk| {
            let header = [kind, chunk.len() as u8, cause, originator, low, high];
            [&header[..], &chunk.concat()].concat()
        })
        .collect()
}

fn object(address: u32, element: &[u8], time: Option<SystemTime>) -> Vec<u8> {
    let mut bytes = address.to_le_bytes()[..3].to_vec();
    bytes.extend_from_slice(element);
    bytes.extend(time.into_iter().flat_map(cp56));
    bytes
}

/// 접속이 마지막으로 본 값. 다음 비교에서 달라진 항목만 자발 전송한다.
#[derive(Default)]
pub struct Watch(HashMap<(u8, u32), Vec<u8>>);

impl Watch {
    pub fn reset(&mut self, bank: &Bank) {
        self.0 = monitored(bank)
            .map(|(kind, address, point)| ((kind.id, address), element(bank, point, kind.shape)))
            .collect();
    }

    pub fn changes(&mut self, bank: &Bank, common: u16) -> Vec<Vec<u8>> {
        let now = SystemTime::now();
        let mut changed: BTreeMap<u8, Vec<Vec<u8>>> = BTreeMap::new();
        for (kind, address, point) in monitored(bank) {
            let element = element(bank, point, kind.shape);
            if self.0.get(&(kind.id, address)) == Some(&element) {
                continue;
            }
            let object = object(address, &element, kind.plain.map(|_| now));
            changed.entry(kind.id).or_default().push(object);
            self.0.insert((kind.id, address), element);
        }
        changed
            .iter()
            .flat_map(|(kind, objects)| pack(*kind, SPONTANEOUS, 0, common, objects))
            .collect()
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Answer {
    pub asdus: Vec<Vec<u8>>,
    /// 거부한 전송 원인
    pub refused: Option<u8>,
    pub malformed: bool,
}

/// 주국이 보낸 ASDU 하나를 처리한다.
/// 값을 다루는 ASDU 인지. 시각 맞추기는 아니다
pub fn want(asdu: &[u8]) -> Option<Want> {
    match *asdu.first()? {
        C_RD_NA_1 | C_IC_NA_1 => Some(Want::Read),
        id => KINDS.iter().any(|kind| kind.command && kind.id == id).then_some(Want::Write),
    }
}

/// 요청을 그대로 되돌리는 부정 응답
pub fn deny(asdu: &[u8]) -> Answer {
    let mut reply = asdu.to_vec();
    if let Some(cause) = reply.get_mut(2) {
        *cause = UNKNOWN_OBJECT | NEGATIVE | (*cause & 0x80);
    }
    Answer {
        asdus: vec![reply],
        refused: Some(UNKNOWN_OBJECT),
        malformed: false,
    }
}

pub fn handle(bank: &mut Bank, watch: &mut Watch, common: u16, asdu: &[u8]) -> Answer {
    let malformed = || Answer {
        malformed: true,
        ..Answer::default()
    };
    let Some((&[id, count, cause, originator, low, high], body)) = asdu.split_first_chunk::<HEADER>() else {
        return malformed();
    };
    // 부정 응답은 요청을 그대로 되돌리고 전송 원인만 바꾼다. 시험 비트는 유지한다
    let mirror = |new: u8| {
        let mut reply = asdu.to_vec();
        if let Some(byte) = reply.get_mut(2) {
            *byte = new | (cause & 0x80);
        }
        reply
    };
    let refuse = |new: u8| Answer {
        asdus: vec![mirror(new | NEGATIVE)],
        refused: Some(new),
        malformed: false,
    };
    let command = KINDS.iter().find(|kind| kind.command && kind.id == id);
    let size = match (id, command.map(|kind| kind.shape)) {
        (C_RD_NA_1, _) => 0,
        (C_IC_NA_1, _) | (_, Some(Shape::Single | Shape::Double)) => 1,
        (_, Some(Shape::Normalized | Shape::Scaled)) => 3,
        (_, Some(Shape::Float)) => 5,
        (C_CS_NA_1, _) => 7,
        _ => return refuse(UNKNOWN_TYPE),
    };
    let Some((&[a, b, c], element)) = body
        .split_first_chunk::<3>()
        .filter(|(_, element)| count == 1 && element.len() == size)
    else {
        return malformed();
    };
    let target = u32::from_le_bytes([a, b, c, 0]);
    let requested = u16::from_le_bytes([low, high]);
    let system = matches!(id, C_IC_NA_1 | C_CS_NA_1);
    if requested != common && !(system && requested == BROADCAST) {
        return refuse(UNKNOWN_COMMON_ADDRESS);
    }
    let own = |mut reply: Vec<u8>| {
        if let Some(address) = reply.get_mut(4..6) {
            address.copy_from_slice(&common.to_le_bytes());
        }
        reply
    };
    let cause = cause & 0x3f;
    if id == C_RD_NA_1 {
        if cause != REQUEST {
            return refuse(UNKNOWN_CAUSE);
        }
        let Some((kind, _, point)) = monitored(bank).find(|(_, address, _)| *address == target) else {
            return refuse(UNKNOWN_OBJECT);
        };
        let value = self::element(bank, point, kind.shape);
        let object = object(target, &value, kind.plain.map(|_| SystemTime::now()));
        return Answer {
            asdus: pack(kind.id, REQUEST, originator, common, &[object]),
            ..Answer::default()
        };
    }
    match cause {
        ACTIVATION => {}
        // 명령은 받는 즉시 끝나므로 취소할 것이 없다
        DEACTIVATION if id != C_CS_NA_1 => return refuse(DEACTIVATION_CON),
        _ => return refuse(UNKNOWN_CAUSE),
    }
    if system && target != 0 {
        return refuse(UNKNOWN_OBJECT);
    }
    let mut asdus = vec![own(mirror(ACTIVATION_CON))];
    match command {
        Some(kind) => {
            let point = bank.map.points.iter().find(|point| parse(&point.at) == Ok((*kind, target)));
            let Some(point) = point.cloned() else {
                return refuse(UNKNOWN_OBJECT);
            };
            let Some(value) = commanded(kind.shape, &point, element) else {
                return refuse(ACTIVATION_CON);
            };
            if bank.set(&point.name, &value).is_err() {
                return refuse(ACTIVATION_CON);
            }
            asdus.extend(follow(bank, watch, common, originator, kind.shape, target, &point));
        }
        None if id == C_IC_NA_1 => {
            // 그룹 총호출(21–36)은 나눈 그룹이 없어 거부한다
            if element != [20] {
                return refuse(ACTIVATION_CON);
            }
            let mut groups: BTreeMap<u8, Vec<Vec<u8>>> = BTreeMap::new();
            for (kind, address, point) in monitored(bank) {
                let element = self::element(bank, point, kind.shape);
                let objects = groups.entry(kind.plain.unwrap_or(kind.id)).or_default();
                objects.push(object(address, &element, None));
            }
            for (kind, objects) in &groups {
                asdus.extend(pack(*kind, INTERROGATED, originator, common, objects));
            }
        }
        // 시각 동기에는 활성 종료가 없다. 컴퓨터의 시계는 바꾸지 않는다
        None => {
            return Answer {
                asdus,
                ..Answer::default()
            };
        }
    }
    asdus.push(own(mirror(ACTIVATION_TERM)));
    Answer {
        asdus,
        ..Answer::default()
    }
}

/// 명령의 정보 요소를 항목의 값으로 바꾼다. 선택(S/E = 1)과 정하지 않은 값은 `None`.
fn commanded(shape: Shape, point: &Point, element: &[u8]) -> Option<Value> {
    if element.last()? & SELECT != 0 {
        return None;
    }
    let value = plain(shape, point, element)?;
    match value {
        Value::Float(number) => number.is_finite().then(|| physical(point, number)),
        value => Some(value),
    }
}

/// 정보 요소가 나타내는 값. 배율은 적용하지 않는다.
fn plain(shape: Shape, point: &Point, element: &[u8]) -> Option<Value> {
    let qualifier = *element.last()?;
    let number = match (shape, element) {
        (Shape::Single, _) => return Some(Value::Bool(qualifier & 1 != 0)),
        (Shape::Double, _) => {
            let state = qualifier & 3;
            if !(1..=2).contains(&state) {
                return None;
            }
            if point.data_type == DataType::Bool {
                return Some(Value::Bool(state == 2));
            }
            f64::from(state)
        }
        (Shape::Normalized, &[low, high, _]) if !point.data_type.is_integer() => f64::from(i16::from_le_bytes([low, high])) / 32768.0,
        (Shape::Normalized | Shape::Scaled, &[low, high, _]) => f64::from(i16::from_le_bytes([low, high])),
        (Shape::Float, &[a, b, c, d, _]) => widen(f32::from_le_bytes([a, b, c, d])),
        _ => return None,
    };
    Some(Value::Float(number))
}

/// 제어국이 보내는 읽기 명령
pub fn read_request(common: u16, address: u32) -> Vec<u8> {
    let [low, high] = common.to_le_bytes();
    [&[C_RD_NA_1, 1, REQUEST, 0, low, high], &address.to_le_bytes()[..3]].concat()
}

/// 제어국이 보내는 명령. 값이 형식에 담기지 않으면 `None`.
pub fn command(common: u16, point: &Point, value: &Value) -> Option<Vec<u8>> {
    let (kind, address) = parse(&point.at).ok().filter(|(kind, _)| kind.command)?;
    let element = encoded(value, point, kind.shape);
    let fits = match kind.shape {
        Shape::Single => true,
        Shape::Double => matches!(element[..], [1 | 2]),
        _ => element.last() == Some(&0),
    };
    let object = object(address, &element, None);
    fits.then(|| pack(kind.id, ACTIVATION, 0, common, &[object]).concat())
}

/// 요청의 답이면 받아들였는지, 거절했으면 전송 원인. 다른 요청의 것이면 `None`.
pub fn reply(request: &[u8], asdu: &[u8]) -> Option<Result<(), u8>> {
    let same = request.get(6..9)? == asdu.get(6..9)? && request[4..6] == asdu[4..6];
    let cause = asdu[2] & 0x3f;
    if !same {
        return None;
    }
    match cause {
        UNKNOWN_TYPE..=UNKNOWN_OBJECT if asdu[0] == request[0] => Some(Err(cause)),
        REQUEST if request[0] == C_RD_NA_1 && asdu[0] != C_RD_NA_1 => Some(Ok(())),
        ACTIVATION_CON if asdu[0] == request[0] => Some(if asdu[2] & NEGATIVE == 0 { Ok(()) } else { Err(cause) }),
        _ => None,
    }
}

/// 읽기 명령의 답에서 값을 꺼낸다. 시각은 있어도 없어도 된다.
/// 기기가 이 값을 믿을 수 없다고 표시했으면 그 이유
pub fn doubt(asdu: &[u8]) -> Option<&'static str> {
    let found = KINDS.iter().find(|kind| kind.id == asdu[0])?;
    let (at, measured) = match found.shape {
        Shape::Single | Shape::Double => (0, false),
        Shape::Normalized | Shape::Scaled => (2, true),
        Shape::Float => (4, true),
    };
    match *asdu.get(HEADER + 3 + at)? {
        quality if quality & INVALID != 0 => Some("INVALID"),
        quality if quality & NOT_TOPICAL != 0 => Some("NOT TOPICAL"),
        quality if measured && quality & OVERFLOW != 0 => Some("OVERFLOW"),
        _ => None,
    }
}

pub fn value(asdu: &[u8], point: &Point) -> Option<Value> {
    let (wanted, _) = parse(&point.at).ok()?;
    let found = KINDS.iter().find(|kind| kind.id == asdu[0])?;
    let size = match found.shape {
        Shape::Single | Shape::Double => 1,
        Shape::Normalized | Shape::Scaled => 3,
        Shape::Float => 5,
    };
    let element = asdu.get(HEADER + 3..HEADER + 3 + size)?;
    (found.shape == wanted.shape).then(|| plain(found.shape, point, element))?
}

/// 명령과 주소가 같은 감시 항목이 있으면 같은 값으로 바꾸고 귀환 정보로 보낸다.
fn follow(bank: &mut Bank, watch: &mut Watch, common: u16, originator: u8, shape: Shape, target: u32, point: &Point) -> Vec<Vec<u8>> {
    let found = monitored(bank).find(|(kind, address, _)| *address == target && kind.shape == shape);
    let Some((kind, _, feedback)) = found.map(|(kind, address, point)| (kind, address, point.clone())) else {
        return Vec::new();
    };
    let Some(value) = bank.get(&point.name) else { return Vec::new() };
    if bank.hold(&feedback.name, &value).is_err() {
        return Vec::new();
    }
    let element = element(bank, &feedback, kind.shape);
    let object = object(target, &element, kind.plain.map(|_| SystemTime::now()));
    watch.0.insert((kind.id, target), element);
    pack(kind.id, RETURN_REMOTE, originator, common, &[object])
}

pub fn summary(asdu: &[u8]) -> String {
    let Some(&[id, count, cause, _, low, high]) = asdu.first_chunk::<HEADER>() else {
        return String::new();
    };
    let name = match id {
        C_IC_NA_1 => "C_IC_NA_1".into(),
        C_RD_NA_1 => "C_RD_NA_1".into(),
        C_CS_NA_1 => "C_CS_NA_1".into(),
        _ => KINDS
            .iter()
            .find(|kind| kind.id == id)
            .map_or_else(|| format!("type {id}"), |kind| kind.name.to_string()),
    };
    let address = match asdu.get(HEADER..HEADER + 3) {
        Some(&[a, b, c]) => format!(" IOA {}", u32::from_le_bytes([a, b, c, 0])),
        _ => String::new(),
    };
    let negative = if cause & NEGATIVE != 0 { " negative" } else { "" };
    let common = u16::from_le_bytes([low, high]);
    format!("{name} COT {}{negative} CA {common}{address} ×{}", cause & 0x3f, count & 0x7f)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use fieldmock_core::MapDoc;
    use serde_json::json;

    use super::*;

    fn bank() -> Bank {
        let points = json!([
            {"name": "run", "at": "M_SP_NA_1:100", "type": "bool", "source": {"kind": "fixed", "value": true}},
            {"name": "breaker", "at": "M_DP_NA_1:200", "type": "bool", "source": {"kind": "fixed", "value": true}},
            {"name": "load", "at": "M_ME_NA_1:300", "type": "float32", "source": {"kind": "fixed", "value": -0.5}},
            {"name": "level", "at": "M_ME_TE_1:301", "type": "int16", "scale": 0.1, "source": {"kind": "fixed", "value": 25.8}},
            {"name": "flow", "at": "M_ME_NC_1:302", "type": "float32", "source": {"kind": "fixed", "value": 12.5}},
            {"name": "start", "at": "C_SC_NA_1:100", "type": "bool"},
            {"name": "trip", "at": "C_DC_NA_1:5001", "type": "uint8"},
            {"name": "setpoint", "at": "C_SE_NC_1:6000", "type": "float32"},
            {"name": "limit", "at": "C_SE_NB_1:6001", "type": "int16", "scale": 0.1},
            {"name": "fixed", "at": "C_SE_NA_1:6002", "type": "float32", "access": "r"}
        ]);
        let MapDoc::Base(map) = MapDoc::from_json(json!({"id": "m", "name": "m", "family": "iec104", "points": points})).unwrap() else {
            unreachable!()
        };
        Bank::new(map, true)
    }

    fn ask(bank: &mut Bank, asdu: &[u8]) -> Answer {
        handle(bank, &mut Watch::default(), 1, asdu)
    }

    // IEC 60870-5-101 7.2·7.3 의 필드 배치를 따라 손으로 만든 바이트
    #[test]
    fn station_interrogation_returns_every_monitored_point_without_time() {
        let answer = ask(&mut bank(), &[100, 1, 6, 9, 1, 0, 0, 0, 0, 20]);
        assert_eq!(
            answer.asdus,
            [
                vec![100, 1, 7, 9, 1, 0, 0, 0, 0, 20],
                vec![1, 1, 20, 9, 1, 0, 100, 0, 0, 1],
                vec![3, 1, 20, 9, 1, 0, 200, 0, 0, 2],
                vec![9, 1, 20, 9, 1, 0, 0x2c, 1, 0, 0x00, 0xc0, 0],
                vec![11, 1, 20, 9, 1, 0, 0x2d, 1, 0, 0x02, 0x01, 0],
                vec![13, 1, 20, 9, 1, 0, 0x2e, 1, 0, 0, 0, 0x48, 0x41, 0],
                vec![100, 1, 10, 9, 1, 0, 0, 0, 0, 20],
            ]
        );
        let broadcast = ask(&mut bank(), &[100, 1, 6, 0, 0xff, 0xff, 0, 0, 0, 20]);
        assert_eq!(broadcast.asdus[0], [100, 1, 7, 0, 1, 0, 0, 0, 0, 20]);
    }

    #[test]
    fn commands_change_the_point_and_its_feedback() {
        let mut bank = bank();
        let answer = ask(&mut bank, &[45, 1, 6, 0, 1, 0, 100, 0, 0, 0]);
        assert_eq!(
            answer.asdus,
            [
                [45, 1, 7, 0, 1, 0, 100, 0, 0, 0],
                [1, 1, 11, 0, 1, 0, 100, 0, 0, 0],
                [45, 1, 10, 0, 1, 0, 100, 0, 0, 0]
            ]
        );
        assert_eq!(bank.get("run"), Some(Value::Bool(false)));
        assert_eq!(ask(&mut bank, &[46, 1, 6, 0, 1, 0, 0x89, 0x13, 0, 2]).refused, None);
        assert_eq!(bank.get("trip"), Some(Value::Int(2)));
        assert_eq!(
            ask(&mut bank, &[50, 1, 6, 0, 1, 0, 0x70, 0x17, 0, 0x66, 0x66, 0x46, 0x41, 0]).refused,
            None
        );
        assert_eq!(bank.get("setpoint"), Some(Value::Float(12.4)));
        assert_eq!(ask(&mut bank, &[49, 1, 6, 0, 1, 0, 0x71, 0x17, 0, 0xfe, 0xff, 0]).refused, None);
        assert_eq!(bank.get("limit"), Some(Value::Float(-0.2)));
    }

    #[test]
    fn refusals_name_the_reason() {
        let mut bank = bank();
        let cases: [(&[u8], u8); 11] = [
            (&[58, 1, 6, 0, 1, 0, 100, 0, 0, 0], UNKNOWN_TYPE),
            (&[45, 1, 3, 0, 1, 0, 100, 0, 0, 0], UNKNOWN_CAUSE),
            (&[45, 1, 6, 0, 2, 0, 100, 0, 0, 0], UNKNOWN_COMMON_ADDRESS),
            (&[45, 1, 6, 0, 1, 0, 101, 0, 0, 0], UNKNOWN_OBJECT),
            (&[102, 1, 5, 0, 1, 0, 101, 0, 0], UNKNOWN_OBJECT),
            (&[45, 1, 6, 0, 1, 0, 100, 0, 0, 0x81], ACTIVATION_CON),
            (&[46, 1, 6, 0, 1, 0, 0x89, 0x13, 0, 3], ACTIVATION_CON),
            (&[48, 1, 6, 0, 1, 0, 0x72, 0x17, 0, 0, 0x40, 0], ACTIVATION_CON),
            (&[50, 1, 6, 0, 1, 0, 0x70, 0x17, 0, 0, 0, 0xc0, 0x7f, 0], ACTIVATION_CON),
            (&[100, 1, 6, 0, 1, 0, 0, 0, 0, 21], ACTIVATION_CON),
            (&[100, 1, 8, 0, 1, 0, 0, 0, 0, 20], DEACTIVATION_CON),
        ];
        for (request, cause) in cases {
            let answer = ask(&mut bank, request);
            let mut expected = request.to_vec();
            expected[2] = cause | 0x40;
            assert_eq!((answer.asdus, answer.refused), (vec![expected], Some(cause)), "{request:?}");
        }
        assert_eq!(bank.get("run"), Some(Value::Bool(true)));
    }

    #[test]
    fn broken_asdus_are_dropped() {
        for asdu in [
            &[][..],
            &[100, 1, 6, 0, 1],
            &[100, 1, 6, 0, 1, 0, 0, 0],
            &[45, 2, 6, 0, 1, 0, 100, 0, 0, 1],
            &[45, 0, 6, 0, 1, 0, 100, 0, 0, 1],
            &[45, 0x81, 6, 0, 1, 0, 100, 0, 0, 1],
            &[50, 1, 6, 0, 1, 0, 0x70, 0x17, 0, 1],
            &[45, 1, 6, 0, 1, 0, 100, 0, 0, 1, 1],
        ] {
            assert!(ask(&mut bank(), asdu).malformed, "{asdu:?}");
        }
    }

    #[test]
    fn only_changed_points_are_sent_and_time_tagged_types_carry_the_time() {
        let mut bank = bank();
        let mut watch = Watch::default();
        watch.reset(&bank);
        assert!(watch.changes(&bank, 1).is_empty());
        bank.hold("level", &Value::Float(1.0)).unwrap();
        bank.hold("flow", &Value::Float(1.0)).unwrap();
        let sent = watch.changes(&bank, 1);
        assert_eq!(sent[0], [13, 1, 3, 0, 1, 0, 0x2e, 1, 0, 0, 0, 0x80, 0x3f, 0]);
        assert_eq!(sent[1][..12], [35, 1, 3, 0, 1, 0, 0x2d, 1, 0, 10, 0, 0]);
        assert_eq!(sent[1].len(), 19);
        assert!(watch.changes(&bank, 1).is_empty());
    }

    #[test]
    fn times_are_utc() {
        // 2024-02-29 23:59:58.123 UTC
        let time = UNIX_EPOCH + Duration::from_millis(1_709_251_198_123);
        assert_eq!(cp56(time), [0x0b, 0xe3, 59, 23, 29, 2, 24]);
        assert_eq!(cp56(UNIX_EPOCH + Duration::from_secs(1_798_761_600)), [0, 0, 0, 0, 1, 1, 27]);
    }

    #[test]
    fn values_out_of_range_are_clamped_and_marked() {
        assert_eq!(clamp(32768.0), (32767, OVERFLOW));
        assert_eq!(clamp(-32768.0), (-32768, 0));
        assert_eq!(clamp(-40000.0), (-32768, OVERFLOW));
    }

    #[test]
    fn many_objects_are_split_at_the_apdu_limit() {
        let objects: Vec<Vec<u8>> = (1..=100).map(|address| object(address, &[0; 5], None)).collect();
        let asdus = pack(13, 20, 0, 1, &objects);
        assert_eq!(
            asdus.iter().map(|asdu| (asdu[1], asdu.len())).collect::<Vec<_>>(),
            [(30, 246), (30, 246), (30, 246), (10, 86)]
        );
    }

    #[test]
    fn addresses() {
        assert_eq!(parse(" m_me_nc_1 : 1001 ").unwrap().1, 1001);
        assert_eq!(shift("M_ME_NC_1:1001", -1), Some("M_ME_NC_1:1000".into()));
        assert_eq!(shift("M_ME_NC_1:1", -1), None);
        assert_eq!(shift("M_ME_NC_1:1", i64::MAX), None);
        for bad in [
            "",
            "100",
            "M_ME_NC_1",
            "M_ME_NC_1:0",
            "M_ME_NC_1:16777216",
            "M_IT_NA_1:1",
            "M_SP_NA_1:-1",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(check(&Point::tag("p", "M_SP_NA_1:1", DataType::Float32)).is_err());
        assert!(check(&Point::tag("p", "M_ME_NC_1:1", DataType::String)).is_err());
        assert!(check(&Point::tag("p", "M_DP_NA_1:1", DataType::Uint8)).is_ok());
    }
}
