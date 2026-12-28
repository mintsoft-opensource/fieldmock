//! 관측값의 순번 버퍼와 MTConnect 1.3 XML

use std::collections::{HashMap, VecDeque};
use std::fmt::Write;
use std::time::{SystemTime, UNIX_EPOCH};

use fieldmock_core::{Point, Value};
use quick_xml::escape::escape;

use crate::bank::Bank;

pub const BUFFER: usize = 16_384;
const DEVICE_ID: &str = "_device";
const AVAILABILITY_ID: &str = "_avail";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Category {
    Sample,
    Event,
    Condition,
}

/// 읽어 낸 주소 `<category>/<type>/<data item id>`
#[derive(Debug, PartialEq)]
pub struct Address<'a> {
    pub category: Category,
    pub kind: &'a str,
    pub id: &'a str,
}

pub fn address(at: &str) -> Result<Address<'_>, String> {
    let mut parts = at.trim().split('/');
    let (Some(category), Some(kind), Some(id), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return Err("write the address as category/TYPE/id".into());
    };
    let category = match category {
        "sample" => Category::Sample,
        "event" => Category::Event,
        "condition" => Category::Condition,
        _ => return Err("the category must be sample, event or condition".into()),
    };
    if !kind.starts_with(|c: char| c.is_ascii_uppercase()) || !kind.bytes().all(|byte| matches!(byte, b'A'..=b'Z' | b'0'..=b'9' | b'_')) {
        return Err("the type must be an MTConnect type in capitals such as POSITION".into());
    }
    if !id.starts_with(|c: char| c.is_ascii_alphabetic()) || !is_name(id) {
        return Err("the data item id must start with a letter and use letters, digits, -, _ and . only".into());
    }
    Ok(Address { category, kind, id })
}

pub fn is_name(text: &str) -> bool {
    !text.is_empty() && text.len() <= 200 && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
}

/// `SPINDLE_SPEED` → `SpindleSpeed`. `PH` 만 예외다.
fn element(kind: &str) -> String {
    if kind == "PH" {
        return kind.into();
    }
    kind.split('_')
        .map(|word| {
            let (first, rest) = word.split_at(word.len().min(1));
            first.to_string() + &rest.to_ascii_lowercase()
        })
        .collect()
}

/// 표준 단위나 그것과 크기가 같은 흔한 표기. 모르는 단위는 내보내지 않는다.
fn units(unit: &str) -> Option<&str> {
    const STANDARD: &[&str] = &[
        "AMPERE",
        "CELSIUS",
        "COUNT",
        "DECIBEL",
        "DEGREE",
        "DEGREE/SECOND",
        "DEGREE/SECOND^2",
        "HERTZ",
        "JOULE",
        "KILOGRAM",
        "LITER",
        "LITER/SECOND",
        "MILLIMETER",
        "MILLIMETER/SECOND",
        "MILLIMETER/SECOND^2",
        "MILLIMETER_3D",
        "NEWTON",
        "NEWTON_METER",
        "OHM",
        "PASCAL",
        "PASCAL_SECOND",
        "PERCENT",
        "PH",
        "REVOLUTION/MINUTE",
        "SECOND",
        "SIEMENS/METER",
        "VOLT",
        "VOLT_AMPERE",
        "VOLT_AMPERE_REACTIVE",
        "WATT",
        "WATT_SECOND",
    ];
    Some(match unit.trim() {
        "A" => "AMPERE",
        "°C" | "℃" | "C" => "CELSIUS",
        "°" | "deg" => "DEGREE",
        "Hz" => "HERTZ",
        "J" => "JOULE",
        "kg" => "KILOGRAM",
        "L" | "l" => "LITER",
        "mm" => "MILLIMETER",
        "mm/s" => "MILLIMETER/SECOND",
        "N" => "NEWTON",
        "Pa" => "PASCAL",
        "%" => "PERCENT",
        "rpm" | "RPM" | "r/min" => "REVOLUTION/MINUTE",
        "s" => "SECOND",
        "V" => "VOLT",
        "VA" => "VOLT_AMPERE",
        "W" => "WATT",
        other => STANDARD.iter().find(|one| **one == other)?,
    })
}

/// 상태의 단계. 참·1 은 이상, 거짓·0 은 정상으로 읽는다.
fn level(value: &Value) -> &'static str {
    match value {
        Value::Bool(true) => "Fault",
        Value::Bool(false) => "Normal",
        Value::Text(text) => match text.trim().to_ascii_uppercase().as_str() {
            "NORMAL" => "Normal",
            "WARNING" => "Warning",
            "FAULT" => "Fault",
            _ => "Unavailable",
        },
        number => match number.as_f64().unwrap_or(0.0) {
            number if number <= 0.0 => "Normal",
            number if number < 2.0 => "Warning",
            _ => "Fault",
        },
    }
}

/// XML 1.0 이 담을 수 없는 제어 문자는 바꿔 넣는다.
fn text(value: &str) -> String {
    let clean: String = value
        .chars()
        .map(|c| {
            if c.is_control() && !matches!(c, '\t' | '\n' | '\r') || matches!(c, '\u{fffe}' | '\u{ffff}') {
                '\u{fffd}'
            } else {
                c
            }
        })
        .collect();
    escape(clean.as_str()).into_owned()
}

#[derive(Clone)]
struct Observation {
    seq: u64,
    category: Category,
    /// 순번과 시각을 뺀 나머지 속성까지 채운 요소. (여는 태그 이름, 속성, 내용)
    element: String,
    attributes: String,
    content: String,
    time: String,
}

pub struct Agent {
    pub name: String,
    pub uuid: String,
    instance: u64,
    next: u64,
    buffer: VecDeque<Observation>,
    /// 항목마다 마지막 관측값. 맵의 순서다
    latest: Vec<(String, Observation)>,
}

#[derive(Debug, PartialEq)]
pub enum Fail {
    OutOfRange(String),
    Invalid(String),
    Unsupported(String),
    NoDevice(String),
}

impl Agent {
    pub fn new(name: String, uuid: String) -> Self {
        Agent {
            name,
            uuid,
            instance: since_epoch().0.max(1),
            next: 1,
            buffer: VecDeque::new(),
            latest: Vec::new(),
        }
    }

    /// 값이 바뀐 항목만 새 순번으로 쌓는다.
    pub fn refresh(&mut self, bank: &Bank) {
        let mut old: HashMap<String, Observation> = std::mem::take(&mut self.latest).into_iter().collect();
        let mut seen: Vec<(String, Category, String, String, String)> = Vec::new();
        if own_availability(bank) {
            let attributes = format!(" dataItemId=\"{AVAILABILITY_ID}\"");
            seen.push((
                AVAILABILITY_ID.into(),
                Category::Event,
                "Availability".into(),
                attributes,
                "AVAILABLE".into(),
            ));
        }
        for point in &bank.map.points {
            let Ok(Address { category, kind, id }) = address(&point.at) else {
                continue;
            };
            let value = bank.value(point);
            let mut attributes = format!(" dataItemId=\"{id}\"{}", name(point));
            let (element, content) = if category == Category::Condition {
                let _ = write!(attributes, " type=\"{kind}\"");
                (level(&value).to_string(), String::new())
            } else {
                (element(kind), text(&value.to_string()))
            };
            seen.push((id.into(), category, element, attributes, content));
        }
        for (id, category, element, attributes, content) in seen {
            let same = |last: &Observation| last.element == element && last.content == content && last.attributes == attributes;
            let observation = match old.remove(&id).filter(same) {
                Some(last) => last,
                None => {
                    let observation = Observation {
                        seq: self.next,
                        category,
                        element,
                        attributes,
                        content,
                        time: now(),
                    };
                    self.next += 1;
                    if self.buffer.len() == BUFFER {
                        self.buffer.pop_front();
                    }
                    self.buffer.push_back(observation.clone());
                    observation
                }
            };
            self.latest.push((id, observation));
        }
    }

    fn first(&self) -> u64 {
        self.buffer.front().map_or(1, |one| one.seq)
    }

    pub fn probe(&self, bank: &Bank) -> String {
        let mut items = String::new();
        if own_availability(bank) {
            let _ = write!(
                items,
                "<DataItem category=\"EVENT\" id=\"{AVAILABILITY_ID}\" type=\"AVAILABILITY\"/>"
            );
        }
        for point in &bank.map.points {
            let Ok(Address { category, kind, id }) = address(&point.at) else {
                continue;
            };
            let category = match category {
                Category::Sample => "SAMPLE",
                Category::Event => "EVENT",
                Category::Condition => "CONDITION",
            };
            let units = units(&point.unit).map(|units| format!(" units=\"{units}\"")).unwrap_or_default();
            let _ = write!(
                items,
                "<DataItem category=\"{category}\" id=\"{id}\"{} type=\"{kind}\"{units}/>",
                name(point)
            );
        }
        let (name, uuid) = (&self.name, text(&self.uuid));
        let header = self.header(" assetBufferSize=\"1\" assetCount=\"0\"");
        document(
            "Devices",
            &format!(
                "{header}<Devices><Device id=\"{DEVICE_ID}\" name=\"{name}\" uuid=\"{uuid}\"><DataItems>{items}</DataItems></Device></Devices>"
            ),
        )
    }

    pub fn current(&self) -> String {
        self.streams(self.latest.iter().map(|(_, one)| one).collect(), self.next)
    }

    pub fn sample(&self, from: Option<u64>, count: usize) -> Result<String, Fail> {
        let first = self.first();
        let from = from.unwrap_or(first);
        if !(first..=self.next).contains(&from) {
            return Err(Fail::OutOfRange(format!("from must be between {first} and {}", self.next)));
        }
        if !(1..=BUFFER).contains(&count) {
            return Err(Fail::OutOfRange(format!("count must be between 1 and {BUFFER}")));
        }
        let skip = usize::try_from(from - first).unwrap_or(usize::MAX);
        let picked: Vec<_> = self.buffer.iter().skip(skip).take(count).collect();
        let next = picked.last().map_or(from, |one| one.seq + 1);
        Ok(self.streams(picked, next))
    }

    fn header(&self, more: &str) -> String {
        format!(
            "<Header creationTime=\"{}\" sender=\"fieldmock\" instanceId=\"{}\" version=\"1.3.0.0\" bufferSize=\"{BUFFER}\"{more}/>",
            now(),
            self.instance
        )
    }

    fn streams(&self, picked: Vec<&Observation>, next: u64) -> String {
        let mut groups = String::new();
        for (category, tag) in [
            (Category::Sample, "Samples"),
            (Category::Event, "Events"),
            (Category::Condition, "Condition"),
        ] {
            let mut group = String::new();
            for one in picked.iter().filter(|one| one.category == category) {
                let Observation {
                    seq,
                    element,
                    attributes,
                    content,
                    time,
                    ..
                } = one;
                let _ = write!(
                    group,
                    "<{element}{attributes} sequence=\"{seq}\" timestamp=\"{time}\">{content}</{element}>"
                );
            }
            if !group.is_empty() {
                let _ = write!(groups, "<{tag}>{group}</{tag}>");
            }
        }
        if !groups.is_empty() {
            groups = format!(
                "<ComponentStream component=\"Device\" componentId=\"{DEVICE_ID}\" name=\"{}\">{groups}</ComponentStream>",
                self.name
            );
        }
        let last = self.next.saturating_sub(1).max(1);
        let header = self.header(&format!(
            " nextSequence=\"{next}\" firstSequence=\"{}\" lastSequence=\"{last}\"",
            self.first()
        ));
        let (name, uuid) = (&self.name, text(&self.uuid));
        document(
            "Streams",
            &format!("{header}<Streams><DeviceStream name=\"{name}\" uuid=\"{uuid}\">{groups}</DeviceStream></Streams>"),
        )
    }

    pub fn error(&self, fail: &Fail) -> String {
        let (code, message) = match fail {
            Fail::OutOfRange(message) => ("OUT_OF_RANGE", message),
            Fail::Invalid(message) => ("INVALID_REQUEST", message),
            Fail::Unsupported(message) => ("UNSUPPORTED", message),
            Fail::NoDevice(message) => ("NO_DEVICE", message),
        };
        let header = self.header("");
        document(
            "Error",
            &format!("{header}<Errors><Error errorCode=\"{code}\">{}</Error></Errors>", text(message)),
        )
    }
}

/// 맵에 AVAILABILITY 가 없으면 규격이 요구하는 것을 우리가 채운다.
fn own_availability(bank: &Bank) -> bool {
    let given = |point: &Point| address(&point.at).is_ok_and(|address| address.kind == "AVAILABILITY");
    !bank.map.points.iter().any(given)
}

/// 항목 이름이 XML 이름으로 쓸 수 있을 때만 붙인다.
fn name(point: &Point) -> String {
    if is_name(&point.name) {
        format!(" name=\"{}\"", point.name)
    } else {
        String::new()
    }
}

fn document(kind: &str, body: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<MTConnect{kind} xmlns=\"urn:mtconnect.org:MTConnect{kind}:1.3\">{body}</MTConnect{kind}>\n"
    )
}

fn since_epoch() -> (u64, u32) {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or((0, 0), |since| (since.as_secs(), since.subsec_millis()))
}

fn now() -> String {
    let (seconds, millis) = since_epoch();
    timestamp(seconds, millis)
}

/// UTC 의 ISO 8601. 400년(146097일) 주기로 날짜를 센다. 해는 3월에 시작하는 것으로 두어 윤일이 끝에 온다.
fn timestamp(seconds: u64, millis: u32) -> String {
    let (days, clock) = (seconds / 86_400 + 719_468, seconds % 86_400);
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let date = day - (153 * month + 2) / 5 + 1;
    let (month, turn) = if month < 10 { (month + 3, 0) } else { (month - 9, 1) };
    format!(
        "{:04}-{month:02}-{date:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        era * 400 + year + turn,
        clock / 3600,
        clock / 60 % 60,
        clock % 60
    )
}

#[cfg(test)]
mod tests {
    use fieldmock_core::MapDoc;
    use serde_json::json;

    use super::*;

    #[test]
    fn timestamps_are_utc() {
        for (seconds, expected) in [
            (0, "1970-01-01T00:00:00.007Z"),
            (951_782_399, "2000-02-28T23:59:59.007Z"),
            (951_782_400, "2000-02-29T00:00:00.007Z"),
            (1_709_251_200, "2024-03-01T00:00:00.007Z"),
            (1_798_675_199, "2026-12-30T23:59:59.007Z"),
            (4_102_444_800, "2100-01-01T00:00:00.007Z"),
        ] {
            assert_eq!(timestamp(seconds, 7), expected);
        }
    }

    #[test]
    fn addresses_and_element_names() {
        assert_eq!(
            address("sample/SPINDLE_SPEED/s1"),
            Ok(Address {
                category: Category::Sample,
                kind: "SPINDLE_SPEED",
                id: "s1"
            })
        );
        for bad in [
            "",
            "sample/POSITION",
            "sample/POSITION/x/y",
            "asset/POSITION/x",
            "sample/position/x",
            "sample/A B/x",
            "sample/POSITION/1",
            "event/BLOCK/_x",
            "event/BLOCK/<",
        ] {
            assert!(address(bad).is_err(), "{bad}");
        }
        assert_eq!((element("SPINDLE_SPEED"), element("PH")), ("SpindleSpeed".into(), "PH".into()));
        assert_eq!(
            (units("mm"), units("PASCAL"), units("furlong")),
            (Some("MILLIMETER"), Some("PASCAL"), None)
        );
    }

    #[test]
    fn the_buffer_keeps_only_changes_and_forgets_the_oldest() {
        let points = json!([{"name": "x", "at": "sample/POSITION/x1", "type": "uint32"}]);
        let map = MapDoc::from_json(json!({"id": "m", "name": "m", "family": "mtconnect", "points": points}));
        let Ok(MapDoc::Base(map)) = map else { unreachable!() };
        let mut bank = Bank::new(map, false);
        let mut agent = Agent::new("d".into(), "u".into());
        agent.refresh(&bank);
        agent.refresh(&bank);
        assert_eq!((agent.next, agent.buffer.len()), (3, 2));
        for value in 1..=BUFFER as i64 {
            bank.hold("x", &Value::Int(value)).unwrap();
            agent.refresh(&bank);
        }
        assert_eq!((agent.first(), agent.next, agent.buffer.len()), (3, BUFFER as u64 + 3, BUFFER));
        assert!(matches!(agent.sample(Some(2), 1), Err(Fail::OutOfRange(_))));
        assert!(agent.sample(Some(3), 1).unwrap().contains(">1</Position>"));
        assert!(
            agent
                .sample(Some(agent.next), 1)
                .unwrap()
                .contains(&format!("nextSequence=\"{}\"", agent.next))
        );
        assert!(agent.sample(Some(agent.next + 1), 1).is_err());
        assert!(
            agent.current().contains(">AVAILABLE</Availability>"),
            "it left the buffer but is still current"
        );
    }
}
