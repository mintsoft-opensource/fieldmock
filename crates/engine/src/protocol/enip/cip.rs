//! CIP 메시지 라우터: 서비스를 나누고 접속(Forward Open)을 관리한다.

use std::collections::HashMap;

use rand::Rng;

use super::tags::{self, Index, TOO_SHORT};
use super::wire::{Bytes, Path};
use crate::bank::Bank;
use crate::fault::Want;

/// 접속 없는 요청의 응답 크기
pub const UNCONNECTED_ROOM: usize = 500;
const MAX_CONNECTION_SIZE: u32 = 4002;
const MAX_OPEN: usize = 32;

const CONNECTION_FAILURE: u8 = 0x01;
const PATH_SYNTAX: u8 = 0x04;
const PATH_UNKNOWN: u8 = 0x05;
const MORE_DATA: u8 = 0x06;
const NO_SERVICE: u8 = 0x08;
const NO_ATTRIBUTE: u8 = 0x14;
const EMBEDDED_ERROR: u8 = 0x1E;
const PATH_SIZE: u8 = 0x26;

const VENDOR: u16 = 1;
const DEVICE_TYPE: u16 = 14;
const PRODUCT_CODE: u16 = 166;
const REVISION: [u8; 2] = [32, 11];
/// 원격 RUN, 오류 없음
const STATUS: [u8; 2] = [0x60, 0x30];
const SERIAL: u32 = 0x0F1E_1D00;
const PRODUCT: &str = "1756-L83E/B";
const PROGRAM: &str = "FieldMock";

/// 실패한 일반 상태, 추가 상태, 응답에 붙일 데이터
#[derive(Debug, PartialEq, Eq)]
pub struct Failure {
    status: u8,
    extended: Option<u16>,
    data: Vec<u8>,
}

pub const fn fail(status: u8) -> Failure {
    Failure {
        status,
        extended: None,
        data: Vec::new(),
    }
}

pub const fn fail_with(status: u8, extended: u16) -> Failure {
    Failure {
        status,
        extended: Some(extended),
        data: Vec::new(),
    }
}

/// 일반 상태(0, 또는 데이터가 더 있다는 6)와 응답 데이터
pub type Reply = Result<(u8, Vec<u8>), Failure>;

/// 연 쪽이 고른 번호, 벤더, 일련번호. 접속을 닫을 때 이것으로 찾는다
type Triad = [u8; 8];

pub struct Connection {
    pub to_client: u32,
    pub room: usize,
    triad: Triad,
}

#[derive(Default)]
pub struct Connections(HashMap<u32, Connection>);

impl Connections {
    pub fn get(&self, id: u32) -> Option<&Connection> {
        self.0.get(&id)
    }
}

pub struct Answer {
    pub bytes: Vec<u8>,
    pub status: u8,
    pub summary: String,
}

fn service_name(service: u8, path: &Path) -> &'static str {
    match (service, path.class) {
        (0x52, Some(6)) => "Unconnected Send",
        (0x54 | 0x5B, _) => "Forward Open",
        (0x4E, Some(6)) => "Forward Close",
        (0x4C, _) => "Read Tag",
        (0x52, _) => "Read Tag Fragmented",
        (0x4D, _) => "Write Tag",
        (0x53, _) => "Write Tag Fragmented",
        (0x4E, _) => "Read Modify Write Tag",
        (0x55, _) => "Get Instance Attribute List",
        (0x0A, _) => "Multiple Service Packet",
        (0x01, _) => "Get Attributes All",
        (0x0E, _) => "Get Attribute Single",
        _ => "Service",
    }
}

/// 요청 하나를 처리한다. `room` 은 응답 전체의 최대 크기, `open` 은 접속 없는 요청에만 있다.
/// 태그 값을 다루는 요청인지. 접속을 맺고 목록을 보는 것은 아니다
pub fn want(request: &[u8]) -> Option<Want> {
    let mut data = Bytes(request);
    let service = data.u8()?;
    let words = data.u8()?;
    let path = Path::parse(data.take(usize::from(words) * 2)?)?;
    match service {
        0x52 if path.class == Some(6) => want(embedded(data)?),
        0x4c | 0x52 => Some(Want::Read),
        0x4d | 0x4e | 0x53 => Some(Want::Write),
        // 여러 요청 묶음: 개수와 자리표 다음에 요청이 이어진다
        0x0a => {
            let list = data.0;
            let count = usize::from(u16::from_le_bytes(*list.first_chunk()?));
            let wants: Vec<Want> = (0..count.min(list.len() / 2))
                .filter_map(|row| {
                    let at = list.get(2 + row * 2..)?.first_chunk()?;
                    let inner = list.get(usize::from(u16::from_le_bytes(*at))..)?;
                    (inner.first() != Some(&0x0a)).then(|| want(inner)).flatten()
                })
                .collect();
            if wants.contains(&Want::Write) {
                Some(Want::Write)
            } else {
                wants.first().copied()
            }
        }
        _ => None,
    }
}

pub fn handle(bank: &mut Bank, index: &Index, request: &[u8], room: usize, mut open: Option<&mut Connections>) -> Answer {
    let mut data = Bytes(request);
    let service = data.u8().unwrap_or(0);
    let path = data.u8().map(|words| data.take(usize::from(words) * 2));
    let mut summary = format!("Service {service:02X}");
    let reply = match path {
        None => Err(fail(TOO_SHORT)),
        Some(None) => Err(fail(PATH_SIZE)),
        Some(Some(path)) => match Path::parse(path) {
            None => Err(fail_with(PATH_SYNTAX, 0)),
            Some(path) => {
                // 라우팅은 흉내 내지 않는다. 품고 온 요청을 그대로 처리한다
                if (service, path.class) == (0x52, Some(6)) && open.is_some() {
                    if let Some(inner) = embedded(data) {
                        return handle(bank, index, inner, room, None);
                    }
                    Err(fail(TOO_SHORT))
                } else {
                    let element = path.element.map(|element| format!("[{element}]")).unwrap_or_default();
                    let instance = match (path.class, path.instance) {
                        (Some(class), Some(instance)) => format!("{class:02X}:{instance}"),
                        _ => String::new(),
                    };
                    let name = service_name(service, &path);
                    summary = format!("{name} {}{instance}{element}", path.name).trim_end().to_string();
                    dispatch(bank, index, service, &path, data, room.saturating_sub(4), &mut open)
                }
            }
        },
    };
    let mut bytes = vec![service | 0x80, 0];
    let status = match reply {
        Ok((status, data)) => {
            bytes.extend([status, 0]);
            bytes.extend(data);
            status
        }
        Err(failure) => {
            bytes.extend([failure.status, u8::from(failure.extended.is_some())]);
            bytes.extend(failure.extended.iter().flat_map(|extended| extended.to_le_bytes()));
            bytes.extend(failure.data);
            summary += &match failure.extended {
                Some(extended) => format!(" -> status {:02X}/{extended:04X}", failure.status),
                None => format!(" -> status {:02X}", failure.status),
            };
            failure.status
        }
    };
    Answer { bytes, status, summary }
}

/// Unconnected Send 안의 요청
fn embedded(mut data: Bytes<'_>) -> Option<&[u8]> {
    let _priority_and_ticks = data.u16()?;
    let size = usize::from(data.u16()?);
    let request = data.take(size)?;
    if size % 2 == 1 {
        data.u8()?;
    }
    let words = usize::from(data.u8()?);
    data.u8()?;
    data.take(words * 2)?;
    Some(request)
}

fn dispatch(
    bank: &mut Bank,
    index: &Index,
    service: u8,
    path: &Path,
    data: Bytes,
    room: usize,
    open: &mut Option<&mut Connections>,
) -> Reply {
    match (path.class, path.instance) {
        (None, _) if path.name.is_empty() => Err(fail_with(PATH_SYNTAX, 0)),
        (None | Some(0x6B), _) => match service {
            0x4C | 0x52 => tags::read(bank, index, path, data, service == 0x52, room),
            0x4D | 0x53 => tags::write(bank, index, path, data, service == 0x53),
            0x4E => tags::modify(bank, index, path, data),
            0x55 if path.class.is_some() => tags::list(index, path, data, room),
            _ => Err(fail(NO_SERVICE)),
        },
        (Some(1), Some(1)) => match (service, path.attribute) {
            (0x01, _) => Ok((0, identity())),
            (0x0E, Some(attribute)) => identity_attribute(attribute).map(|data| (0, data)).ok_or(fail(NO_ATTRIBUTE)),
            _ => Err(fail(NO_SERVICE)),
        },
        (Some(2), Some(1)) if service == 0x0A => multiple(bank, index, data.0, room),
        (Some(6), Some(1)) => match (service, open) {
            (0x54 | 0x5B, Some(open)) => forward_open(open, data, service == 0x5B),
            (0x4E, Some(open)) => forward_close(open, data),
            _ => Err(fail(NO_SERVICE)),
        },
        // 컨트롤러 프로그램의 이름
        (Some(0x64), Some(1)) if service == 0x01 => {
            let size = (PROGRAM.len() as u16).to_le_bytes();
            Ok((0, [&size, PROGRAM.as_bytes()].concat()))
        }
        _ => Err(fail(PATH_UNKNOWN)),
    }
}

/// 여러 요청을 차례로 처리한다. 하나라도 실패하면 전체 상태는 1E 다.
fn multiple(bank: &mut Bank, index: &Index, data: &[u8], room: usize) -> Reply {
    let mut head = Bytes(data);
    let count = usize::from(head.u16().ok_or(fail(TOO_SHORT))?);
    let offsets: Vec<usize> = (0..count).map_while(|_| head.u16().map(usize::from)).collect();
    if count == 0 || offsets.len() != count {
        return Err(fail(TOO_SHORT));
    }
    let table = 2 + count * 2;
    // 남은 요청이 모두 오류로라도 답할 자리를 남긴다
    let mut left = room.checked_sub(table + count * 6).ok_or(fail(MORE_DATA))?;
    let mut out = (count as u16).to_le_bytes().to_vec();
    let mut replies = Vec::new();
    let mut status = 0;
    for (row, start) in offsets.iter().enumerate() {
        let end = offsets.get(row + 1).copied().unwrap_or(data.len());
        let request = data.get(*start..end).filter(|_| *start >= table).ok_or(fail(TOO_SHORT))?;
        // 묶음 안의 묶음은 받지 않는다
        let answer = if request.first() == Some(&0x0A) {
            vec![0x8A, 0, NO_SERVICE, 0]
        } else {
            handle(bank, index, request, left + 6, None).bytes
        };
        if answer.get(2) != Some(&0) {
            status = EMBEDDED_ERROR;
        }
        left = (left + 6).saturating_sub(answer.len());
        let offset = u16::try_from(table + replies.len()).map_err(|_| fail(MORE_DATA))?;
        out.extend(offset.to_le_bytes());
        replies.extend(answer);
    }
    out.extend(replies);
    Ok((status, out))
}

fn forward_open(open: &mut Connections, mut data: Bytes, large: bool) -> Reply {
    let mut parse = || {
        let _priority_and_ticks = data.u16()?;
        let _to_device = data.u32()?;
        let to_client = data.u32()?;
        let triad = Triad::try_from(data.take(8)?).ok()?;
        let _multiplier = data.u32()?;
        let mut half = || {
            let interval = data.u32()?;
            let size = if large {
                data.u32()? & 0xFFFF
            } else {
                u32::from(data.u16()? & 0x1FF)
            };
            Some((interval, size))
        };
        let (to_device, to_client_half) = (half()?, half()?);
        let trigger = data.u8()?;
        let words = usize::from(data.u8()?);
        Some((to_client, triad, to_device, to_client_half, trigger, data.take(words * 2)?))
    };
    let (to_client, triad, (request_interval, request_size), (reply_interval, reply_size), trigger, path) =
        parse().ok_or(fail(TOO_SHORT))?;
    let refuse = |extended| {
        Err(Failure {
            data: [&triad[..], &[0, 0]].concat(),
            ..fail_with(CONNECTION_FAILURE, extended)
        })
    };
    // 명시적 메시지(전송 등급 3)만 받는다. 등급 0, 1 은 I/O 접속이다
    if trigger & 0x0F != 3 {
        return refuse(0x0103);
    }
    if !path.ends_with(&[0x20, 0x02, 0x24, 0x01]) {
        return refuse(0x0315);
    }
    let sizes = 16..=MAX_CONNECTION_SIZE;
    if !sizes.contains(&request_size) || !sizes.contains(&reply_size) {
        return refuse(0x0109);
    }
    if open.0.values().any(|connection| connection.triad == triad) {
        return refuse(0x0100);
    }
    if open.0.len() >= MAX_OPEN {
        return refuse(0x0113);
    }
    let mut id = rand::rng().random_range(1..u32::MAX);
    while open.0.contains_key(&id) {
        id = id.wrapping_add(1);
    }
    let connection = Connection {
        to_client,
        // 응답 앞에 순번 2바이트가 붙는다
        room: reply_size as usize - 2,
        triad,
    };
    open.0.insert(id, connection);
    let mut out = [id.to_le_bytes(), to_client.to_le_bytes()].concat();
    out.extend(triad);
    out.extend(request_interval.to_le_bytes());
    out.extend(reply_interval.to_le_bytes());
    out.extend([0, 0]);
    Ok((0, out))
}

fn forward_close(open: &mut Connections, mut data: Bytes) -> Reply {
    let mut parse = || {
        data.u16()?;
        Triad::try_from(data.take(8)?).ok()
    };
    let triad = parse().ok_or(fail(TOO_SHORT))?;
    let before = open.0.len();
    open.0.retain(|_, connection| connection.triad != triad);
    let out = [&triad[..], &[0, 0]].concat();
    if open.0.len() == before {
        return Err(Failure {
            data: out,
            ..fail_with(CONNECTION_FAILURE, 0x0107)
        });
    }
    Ok((0, out))
}

fn identity_attribute(attribute: u32) -> Option<Vec<u8>> {
    Some(match attribute {
        1 => VENDOR.to_le_bytes().to_vec(),
        2 => DEVICE_TYPE.to_le_bytes().to_vec(),
        3 => PRODUCT_CODE.to_le_bytes().to_vec(),
        4 => REVISION.to_vec(),
        5 => STATUS.to_vec(),
        6 => SERIAL.to_le_bytes().to_vec(),
        7 => [&[PRODUCT.len() as u8], PRODUCT.as_bytes()].concat(),
        _ => return None,
    })
}

/// 식별 객체의 속성 1-7. ListIdentity 도 같은 것을 싣는다.
pub fn identity() -> Vec<u8> {
    (1..=7).filter_map(identity_attribute).flatten().collect()
}
