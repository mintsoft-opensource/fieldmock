//! MMS 서비스 (ISO 9506-2). 요청 PDU 하나를 받아 응답 PDU 하나를 만든다.

use std::collections::BTreeSet;

use super::Station;
use super::ber::{find, group, int, items, only, read_int, take, tlv};
use super::model::{Model, Node};
use crate::bank::Fault;
use crate::fault::{Act, Want};
use crate::protocol::opcua::physical;

pub const MIN_PDU: usize = 1000;
pub const MAX_PDU: usize = 65000;
/// 이름 목록 응답 하나에 담는 개수
const PAGE: usize = 200;

/// `DataAccessError` (ISO 9506-2 14.3)
const ACCESS_DENIED: u8 = 3;
pub const TYPE_INCONSISTENT: u8 = 7;
const ACCESS_UNSUPPORTED: u8 = 9;
pub const NON_EXISTENT: u8 = 10;
const VALUE_INVALID: u8 = 11;

/// 응답과 로그에 남길 내용
#[derive(Debug, Default, PartialEq)]
pub struct Answer {
    pub pdu: Vec<u8>,
    pub summary: String,
    pub exception: Option<u8>,
    pub act: Act,
}

impl Answer {
    fn new(summary: impl Into<String>, pdu: Vec<u8>) -> Self {
        Answer {
            pdu,
            summary: summary.into(),
            exception: None,
            act: Act::Pass,
        }
    }
}

/// 접속할 때의 Initiate. 응답과, 앞으로 지킬 PDU 최대 크기를 돌려준다.
pub fn initiate(request: &[u8]) -> Option<(Vec<u8>, usize)> {
    let fields = items(only(request, 0xa8)?)?;
    let number = |tag| find(&fields, tag).and_then(read_int);
    let wanted = number(0x80).unwrap_or(MAX_PDU as i128);
    let size = wanted.clamp(MIN_PDU as i128, MAX_PDU as i128);
    let calls = |tag| number(tag).unwrap_or(1).clamp(1, 5);
    let detail = [
        int(0x80, 1),
        // 구조체(str2)와 이름 붙은 변수(vnam)
        tlv(0x81, &[5, 0x60, 0]),
        // status, getNameList, identify, read, write, getVariableAccessAttributes, conclude
        tlv(0x82, &[3, 0xee, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10]),
    ];
    let parts = [
        int(0x80, size),
        int(0x81, calls(0x81)),
        int(0x82, calls(0x82)),
        int(0x83, 10),
        group(0xa4, &detail),
    ];
    Some((group(0xa9, &parts), size as usize))
}

pub fn handle(station: &Station, pdu: &[u8], limit: usize) -> Answer {
    let reject = |id: Option<&[u8]>, reason: [u8; 2], summary: &str| {
        let id = id.map(|id| tlv(0x80, id)).unwrap_or_default();
        Answer::new(summary, group(0xa4, &[id, tlv(reason[0], &reason[1..])]))
    };
    let mut rest = pdu;
    let (tag, body) = match take(&mut rest) {
        Some(found) if rest.is_empty() => found,
        _ => return reject(None, [0x85, 1], "Malformed MMS message"),
    };
    match tag {
        0xa0 => {}
        0x8b => return Answer::new("Conclude", tlv(0x8c, &[])),
        _ => return reject(None, [0x85, 0], "Unknown MMS message"),
    }
    let mut rest = body;
    let (id, service, content) = match (take(&mut rest), take(&mut rest)) {
        (Some((2, id)), Some((service, content))) if read_int(id).is_some() => (id, service, content),
        _ => return reject(None, [0x85, 1], "Malformed MMS request"),
    };
    let act = station.ctx.act(
        |_| true,
        match service {
            0xa4 => Some(Want::Read),
            0xa5 => Some(Want::Write),
            _ => None,
        },
    );
    let model = station.model();
    let done = match service {
        0x80 => Some(("Status".into(), Ok(group(0xa0, &[[0x80, 1, 0], [0x81, 1, 0]])), None)),
        0xa1 => name_list(&model, content, limit).map(|(summary, result)| (summary, result, None)),
        0x82 => {
            let names = ["FieldMock", "FieldMock IED", env!("CARGO_PKG_VERSION")];
            let parts: Vec<_> = (0x80..).zip(names).map(|(tag, name)| tlv(tag, name.as_bytes())).collect();
            Some(("Identify".into(), Ok(group(0xa2, &parts)), None))
        }
        0xa4 | 0xa5 if act.rejects() => Some(("Refused".into(), Err(BROKEN), Some(BROKEN.code))),
        0xa4 => read(station, &model, content, limit),
        0xa5 => write(station, &model, content),
        0xa6 => attributes(&model, content).map(|(summary, result)| (summary, result, None)),
        _ => return reject(Some(id), [0x81, 1], "Unsupported service"),
    };
    let Some((summary, result, exception)) = done else {
        return reject(Some(id), [0x81, 4], "Malformed MMS request");
    };
    let pdu = match result {
        Ok(response) => group(0xa1, &[tlv(2, id), response]),
        Err(Refusal { class, code }) => {
            let class = tlv(0xa0, &tlv(class, &[code]));
            group(0xa2, &[tlv(0x80, id), tlv(0xa2, &class)])
        }
    };
    if pdu.len() > limit {
        // resource / other
        let error = tlv(0xa2, &tlv(0xa0, &tlv(0x83, &[0])));
        return Answer::new(
            format!("{summary}: larger than the agreed size"),
            group(0xa2, &[tlv(0x80, id), error]),
        );
    }
    Answer {
        pdu,
        summary,
        exception,
        act,
    }
}

/// `ServiceError` 의 오류 종류와 번호
struct Refusal {
    class: u8,
    code: u8,
}

/// vmd-state / vmd-operational-problem
const BROKEN: Refusal = Refusal { class: 0x80, code: 2 };
/// access / object-non-existent
const MISSING: Refusal = Refusal { class: 0x87, code: 2 };

type Reply = Result<Vec<u8>, Refusal>;
/// 요약, 응답, 처음 만난 `DataAccessError`
type Done = (String, Reply, Option<u8>);

fn text(content: &[u8]) -> Option<&str> {
    std::str::from_utf8(content).ok()
}

fn name_list(model: &Model, content: &[u8], limit: usize) -> Option<(String, Reply)> {
    let fields = items(content)?;
    let class = read_int(only(find(&fields, 0xa0)?, 0x80)?)?;
    let (scope, name) = take(&mut find(&fields, 0xa1)?)?;
    let after = find(&fields, 0x82).map(text);
    let after = match after {
        Some(after) => Some(after?),
        None => None,
    };
    let (summary, names): (String, Vec<&str>) = match (class, scope) {
        (9, 0x80) => ("Name list: domains".into(), model.domains.keys().map(String::as_str).collect()),
        (_, 0x81) => {
            let domain = text(name)?;
            let summary = format!("Name list: {domain}");
            match (model.domains.get(domain), class) {
                (Some(found), 0) => (summary, found.names.iter().map(String::as_str).collect()),
                (Some(_), _) => (summary, Vec::new()),
                (None, _) => return Some((summary, Err(MISSING))),
            }
        }
        (_, 0x80 | 0x82) => ("Name list".into(), Vec::new()),
        _ => return None,
    };
    let start = after.map_or(0, |after| names.partition_point(|name| *name <= after));
    let rest = names.get(start..).unwrap_or_default();
    let mut room = limit.saturating_sub(100);
    let page: Vec<_> = rest
        .iter()
        .take(PAGE)
        .map(|name| tlv(0x1a, name.as_bytes()))
        .take_while(|name| {
            let fits = name.len() <= room;
            room = room.saturating_sub(name.len());
            fits
        })
        .collect();
    let more = if page.len() < rest.len() { 0xff } else { 0 };
    Some((summary, Ok(group(0xa1, &[group(0xa0, &page), tlv(0x81, &[more])]))))
}

/// `ObjectName`. 도메인 안의 이름만 있으므로 나머지 꼴은 빈 도메인으로 돌려준다.
fn object_name(content: &[u8]) -> Option<(&str, &str)> {
    let mut rest = content;
    match take(&mut rest)? {
        (0xa1, names) => match items(names)?.as_slice() {
            [(0x1a, domain), (0x1a, item)] => Some((text(domain)?, text(item)?)),
            _ => None,
        },
        (0x80 | 0x82, item) => Some(("", text(item)?)),
        _ => None,
    }
}

fn attributes(model: &Model, content: &[u8]) -> Option<(String, Reply)> {
    let (domain, item) = object_name(only(content, 0xa0)?)?;
    let result = model.find(domain, item).ok_or(MISSING);
    let result = result.map(|node| group(0xa6, &[tlv(0x80, &[0]), tlv(0xa2, &node.description())]));
    Some((format!("Type of {domain}/{item}"), result))
}

struct Variable<'a> {
    domain: &'a str,
    item: &'a str,
    /// 배열·구조체의 일부만 고르는 요청
    partial: bool,
}

fn variables(list: &[u8]) -> Option<Vec<Variable<'_>>> {
    items(list)?
        .into_iter()
        .map(|(tag, one)| {
            let fields = items(one).filter(|_| tag == 0x30)?;
            let (domain, item) = object_name(find(&fields, 0xa0)?)?;
            Some(Variable {
                domain,
                item,
                partial: fields.len() > 1,
            })
        })
        .collect()
}

fn summary(what: &str, list: &[Variable]) -> String {
    match list {
        [] => format!("{what} nothing"),
        [one] => format!("{what} {}/{}", one.domain, one.item),
        [one, rest @ ..] => format!("{what} {}/{} and {} more", one.domain, one.item, rest.len()),
    }
}

fn read(station: &Station, model: &Model, content: &[u8], limit: usize) -> Option<Done> {
    let fields = items(content)?;
    let specification = find(&fields, 0xa1)?;
    let (tag, list) = take(&mut &*specification)?;
    if tag == 0xa1 {
        return Some(("Read a data set".into(), Err(MISSING), None));
    }
    let list = variables(list).filter(|_| tag == 0xa0)?;
    let mut size = 0;
    let results = station.ctx.only(|_, bank| {
        let mut results = Vec::new();
        for one in &list {
            results.push(match model.find(one.domain, one.item) {
                _ if one.partial => Err(ACCESS_UNSUPPORTED),
                None => Err(NON_EXISTENT),
                // 이미 넘친 응답은 더 만들지 않는다
                Some(_) if size > limit => Err(ACCESS_UNSUPPORTED),
                Some(node) => Ok(node.data(bank)),
            });
            size += results.last().and_then(|one| one.as_ref().ok()).map_or(3, Vec::len);
        }
        results
    })?;
    let failed = results.iter().find_map(|result| result.as_ref().err().copied());
    let results: Vec<_> = results
        .into_iter()
        .map(|one| one.unwrap_or_else(|code| tlv(0x80, &[code])))
        .collect();
    let echo = match find(&fields, 0x80) {
        Some([flag]) if *flag != 0 => tlv(0xa0, specification),
        _ => Vec::new(),
    };
    Some((summary("Read", &list), Ok(group(0xa4, &[echo, group(0xa1, &results)])), failed))
}

fn write(station: &Station, model: &Model, content: &[u8]) -> Option<Done> {
    let mut rest = content;
    let (tag, list) = take(&mut rest)?;
    if tag == 0xa1 {
        return Some(("Write a data set".into(), Err(MISSING), None));
    }
    let list = variables(list).filter(|_| tag == 0xa0)?;
    let data = items(only(rest, 0xa0)?)?;
    if data.len() != list.len() {
        return None;
    }
    let results = station.ctx.only(|_, bank| {
        let mut one = |variable: &Variable, tag: u32, content: &[u8]| {
            let (name, kind) = match model.find(variable.domain, variable.item) {
                None => return Err(NON_EXISTENT),
                Some(Node::Leaf { name, kind }) if !variable.partial => (name, kind),
                Some(_) => return Err(ACCESS_UNSUPPORTED),
            };
            let point = bank.map.point(name).ok_or(NON_EXISTENT)?;
            let value = physical(point, kind.decode(tag, content).ok_or(TYPE_INCONSISTENT)?);
            bank.set(name, &value).map_err(|fault| match fault {
                Fault::ReadOnly => ACCESS_DENIED,
                Fault::Unmapped => NON_EXISTENT,
                Fault::Invalid => VALUE_INVALID,
            })
        };
        let pairs = list.iter().zip(&data);
        pairs
            .map(|(variable, (tag, content))| one(variable, *tag, content))
            .collect::<Vec<_>>()
    })?;
    let failed = results.iter().find_map(|result| result.err());
    let results: Vec<_> = results
        .into_iter()
        .map(|one| one.map_or_else(|code| tlv(0x80, &[code]), |()| tlv(0x81, &[])))
        .collect();
    Some((summary("Write", &list), Ok(group(0xa5, &results)), failed))
}

/// 겹친 이름을 사람이 읽을 글로
pub fn overlaps(model: &Model) -> Option<String> {
    let names: BTreeSet<&str> = model.misplaced.iter().map(String::as_str).collect();
    let names: Vec<&str> = names.into_iter().collect();
    (!names.is_empty()).then(|| format!("{}: the address is part of another point's address", names.join(", ")))
}
