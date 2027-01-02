//! FANUC FOCAS2 이더넷의 읽기 쪽. 공개 규격이 없어 공개된 패킷 분석(github.com/diohpix/pyfanuc, Unlicense)의 예에 맞췄다.
//! 프레임은 `A0 A0 A0 A0`, 버전, 종류, 길이(각 2바이트)와 데이터이고, 읽기 요청 하나에 하위 요청이 여럿 들어간다.

use std::net::SocketAddr;

use fieldmock_core::{DataType, Point, Unmapped};
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;

use crate::bank::{Bank, Slot};
use crate::fault::{Kind, Want};
use crate::protocol::{Context, Endpoint, Field, Meta, Protocol, Record, Starting, Support, transport};
use crate::workspace::DeviceConfig;

pub mod client;

const SYNC: [u8; 4] = [0xa0; 4];
const MAX_REQUEST: usize = 8192;
/// 응답 하나에 담는 데이터의 한계. 길이 필드가 16비트다.
const MAX_REPLY: usize = 50_000;
const MAX_RANGE: usize = 8192;

const OPEN: u16 = 0x0101;
const CLOSE: u16 = 0x0201;
const READ: u16 = 0x2101;

/// FOCAS 라이브러리의 오류 번호
const NO_FUNCTION: i16 = 1;
const BAD_LENGTH: i16 = 2;
const BAD_NUMBER: i16 = 3;
const BAD_ATTRIBUTE: i16 = 4;

/// PMC 영역 글자와 통신의 번호
const PMC: [(&str, u16); 10] = [
    ("G", 0),
    ("F", 1),
    ("Y", 2),
    ("X", 3),
    ("A", 4),
    ("R", 5),
    ("T", 6),
    ("K", 7),
    ("C", 8),
    ("D", 9),
];
const STATUS: [&str; 7] = ["aut", "run", "motion", "mstb", "emergency", "alarm", "edit"];
const POSITIONS: [(&str, i32); 5] = [("abs", 4), ("machine", 1), ("rel", 6), ("dist", 7), ("skip", 8)];
const SINGLE: [&str; 6] = ["feed", "spindle", "alarm", "sequence", "program:run", "program:main"];
const AXIS_NAMES: &[u8] = b"XYZABCUVW";

pub struct Focas;

impl Protocol for Focas {
    fn meta(&self) -> Meta {
        Meta::new("focas", "FANUC FOCAS2 Ethernet", "focas", Support::Partial)
            .tcp(8193, 8193)
            .field(Field::select("cnc", "CNC type", &["31", "16"]).help("Series 31i answers with 32 axis slots, series 16i with 8"))
            .field(Field::number("axes", "Controlled axes", 3.0, 1.0, 32.0))
            .address(
                "macro:<number>, param:<number>[.<axis>], diag:<number>[.<axis>], pmc<G F Y X A R T K C D>:<byte>[.<bit>], axis:<number>[.abs, .machine, .rel, .dist or .skip], status:<aut, run, motion, mstb, emergency, alarm or edit>, program:run, program:main, sequence, feed, spindle, alarm",
                &["macro:500", "param:1320.1", "pmcR:100", "axis:1", "status:run"],
            )
            .note("Read only. FANUC publishes the library interface but not the wire protocol, so this follows a published packet analysis: connect, system info, status, macro variables, parameters, diagnostics, PMC ranges, axis positions, feed, spindle and program numbers. Checked with the open-source pyfanuc client. The FANUC FOCAS library itself is not guaranteed to connect")
            .faults(&Kind::ALL)
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        let address = Address::parse(point.at.trim())?;
        if let Address::Pmc { area, byte, bit } = address {
            let slot = Slot::byte(area, byte);
            let bit = bit.or((point.data_type == DataType::Bool).then_some(0));
            return Ok(Some(bit.map_or(slot, |bit| slot.bit_of(bit))));
        }
        if point.data_type == DataType::String {
            return Err(format!("{} holds a number, not text", point.at.trim()));
        }
        let whole = matches!(address, Address::Param { .. } | Address::Diag { .. });
        if whole
            && matches!(
                point.data_type,
                DataType::Float32 | DataType::Float64 | DataType::Int64 | DataType::Uint64
            )
        {
            return Err(format!(
                "{} holds a whole number of up to 32 bits; use a scale for decimals",
                point.at.trim()
            ));
        }
        Ok(None)
    }

    fn shift(&self, at: &str, by: i64) -> Option<String> {
        let at = at.trim();
        if !matches!(
            Address::parse(at).ok()?,
            Address::Macro(_) | Address::Param { .. } | Address::Diag { .. } | Address::Pmc { .. }
        ) {
            return None;
        }
        let (kind, rest) = at.split_once(':')?;
        let (number, tail) = rest
            .split_once('.')
            .map_or((rest, String::new()), |(number, tail)| (number, format!(".{tail}")));
        let moved = format!("{kind}:{}{tail}", number.parse::<i64>().ok()?.checked_add(by)?);
        Address::parse(&moved).is_ok().then_some(moved)
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            let Endpoint::Tcp(address) = ctx.endpoint().clone() else {
                return Err(format!("FOCAS cannot run on {}", ctx.endpoint()));
            };
            transport::listen(address, move |stream, peer| serve(stream, peer, ctx.clone())).await
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Address {
    Macro(u32),
    /// 축이 0 이면 축마다 나뉘지 않은 값이다
    Param {
        number: u32,
        axis: u8,
    },
    Diag {
        number: u32,
        axis: u8,
    },
    Pmc {
        area: u16,
        byte: u32,
        bit: Option<u8>,
    },
    Axis {
        axis: u8,
        position: i32,
    },
    Status(usize),
    Single(usize),
}

impl Address {
    fn parse(at: &str) -> Result<Address, String> {
        if let Some(index) = SINGLE.iter().position(|name| *name == at) {
            return Ok(Address::Single(index));
        }
        let unknown = || format!("\"{at}\" is not an address such as macro:500, param:1320, pmcR:100, axis:1 or status:run");
        let (kind, rest) = at.split_once(':').ok_or_else(unknown)?;
        if kind == "status" {
            let index = STATUS.iter().position(|name| *name == rest);
            return index
                .map(Address::Status)
                .ok_or_else(|| format!("\"{rest}\" is not one of {}", STATUS.join(", ")));
        }
        let (number, tail) = rest.split_once('.').map_or((rest, None), |(number, tail)| (number, Some(tail)));
        let digits = |text: &str| {
            text.bytes()
                .all(|byte| byte.is_ascii_digit())
                .then(|| text.parse::<u32>().ok())
                .flatten()
        };
        let number = digits(number)
            .filter(|number| *number < 1_000_000)
            .ok_or_else(|| format!("\"{number}\" is not a number from 0 to 999999"))?;
        let axis = |tail: Option<&str>| match tail {
            None => Ok(0),
            Some(text) => digits(text)
                .filter(|axis| (1..=32).contains(axis))
                .map(|axis| axis as u8)
                .ok_or_else(|| format!("\"{text}\" is not an axis from 1 to 32")),
        };
        match kind {
            "macro" if tail.is_none() => Ok(Address::Macro(number)),
            "param" => Ok(Address::Param { number, axis: axis(tail)? }),
            "diag" => Ok(Address::Diag { number, axis: axis(tail)? }),
            "axis" => {
                let name = tail.unwrap_or("abs");
                let position = POSITIONS.iter().find(|(known, _)| *known == name);
                let (_, position) = position.ok_or_else(|| format!("\"{name}\" is not one of abs, machine, rel, dist, skip"))?;
                let axis = u8::try_from(number).ok().filter(|axis| (1..=32).contains(axis));
                Ok(Address::Axis {
                    axis: axis.ok_or("an axis is a number from 1 to 32")?,
                    position: *position,
                })
            }
            _ => {
                let area = kind.strip_prefix("pmc").and_then(|area| PMC.iter().find(|(name, _)| *name == area));
                let (_, area) = area.ok_or_else(unknown)?;
                let bit = match tail {
                    None => None,
                    Some(text) => Some(
                        digits(text)
                            .filter(|bit| *bit < 8)
                            .ok_or_else(|| format!("there is no bit \"{text}\"; a byte has bits 0 to 7"))? as u8,
                    ),
                };
                Ok(Address::Pmc {
                    area: *area,
                    byte: number,
                    bit,
                })
            }
        }
    }
}

/// 맵의 항목을 주소로 찾는 창. 하위 요청마다 새로 만들지 않게 요청 하나에 한 번 만든다.
struct Memory<'a> {
    bank: &'a Bank,
    points: Vec<(Address, &'a Point)>,
    /// 응답이 싣는 축 자리 수
    slots: usize,
    axes: usize,
    cnc: &'static str,
}

impl<'a> Memory<'a> {
    fn new(device: &DeviceConfig, bank: &'a Bank) -> Self {
        let points = bank.map.points.iter();
        let old = device.text("cnc") == Some("16");
        let slots = if old { 8 } else { 32 };
        Memory {
            points: points
                .filter_map(|point| Some((Address::parse(point.at.trim()).ok()?, point)))
                .collect(),
            bank,
            slots,
            axes: (device.number("axes").unwrap_or(3.0) as usize).clamp(1, slots),
            cnc: if old { "16" } else { "31" },
        }
    }

    fn point(&self, address: Address) -> Option<&'a Point> {
        self.points.iter().find(|(known, _)| *known == address).map(|(_, point)| *point)
    }

    fn number(&self, address: Address) -> Option<f64> {
        self.bank.value(self.point(address)?).as_f64()
    }

    fn whole(&self, address: Address) -> i32 {
        self.number(address).unwrap_or(0.0) as i32
    }

    /// 배율을 풀기 전의 정수
    fn raw(&self, point: &Point) -> i32 {
        let value = self.bank.value(point).as_f64().unwrap_or(0.0);
        // uint32 의 위쪽 절반은 같은 비트의 음수로 보낸다
        ((value - point.offset) / point.scale).round() as i64 as i32
    }

    /// 하위 요청 하나의 데이터나 오류 번호
    fn read(&self, function: (u16, u16, u16), args: [i32; 5]) -> Result<Vec<u8>, i16> {
        let [first, second, third, fourth, _] = args;
        match function {
            (1, 1, 0x0e) => self.table(first, second, third, false),
            (1, 1, 0x30) => self.table(first, second, third, true),
            (1, 1, 0x15) => self.macros(first, second),
            (1, 1, 0x18) => Ok(self.system()),
            (1, 1, 0x19) => Ok((0..STATUS.len())
                .flat_map(|index| (self.whole(Address::Status(index)) as u16).to_be_bytes())
                .collect()),
            (1, 1, 0x1a) => Ok(self.whole(Address::Single(2)).to_be_bytes().to_vec()),
            (1, 1, 0x1c) => Ok([4, 5]
                .iter()
                .flat_map(|index| self.whole(Address::Single(*index)).to_be_bytes())
                .collect()),
            (1, 1, 0x1d) => Ok(self.whole(Address::Single(3)).to_be_bytes().to_vec()),
            (1, 1, 0x24) => Ok(decimal(self.number(Address::Single(0)).unwrap_or(0.0), 0).to_vec()),
            (1, 1, 0x25) => Ok(decimal(self.number(Address::Single(1)).unwrap_or(0.0), 0).to_vec()),
            (1, 1, 0x26) => self.positions(first, second),
            (1, 1, 0x89) => Ok((0..self.axes)
                .flat_map(|axis| [AXIS_NAMES[axis % AXIS_NAMES.len()], 0, 0, 0])
                .collect()),
            (1, 1, 0xa4) => Ok((self.axes as u16).to_be_bytes().to_vec()),
            (2, 1, 0x8001) => self.pmc(first, second, third, fourth),
            _ => Err(NO_FUNCTION),
        }
    }

    fn system(&self) -> Vec<u8> {
        let mut data = vec![0, 0];
        data.extend((self.slots as u16).to_be_bytes());
        data.extend(self.cnc.bytes());
        data.extend(b" MG001A1.0");
        data.extend(format!("{:02}", self.axes).bytes());
        data
    }

    fn macros(&self, first: i32, last: i32) -> Result<Vec<u8>, i16> {
        let mut found = false;
        let mut data = Vec::new();
        for number in range(first, last, 8)? {
            data.extend(match self.number(Address::Macro(number)) {
                Some(value) => {
                    found = true;
                    decimal(value, 0)
                }
                None if self.bank.map.unmapped == Unmapped::Zero => decimal(0.0, 0),
                // 값이 없는(vacant) 변수
                None => [0, 0, 0, 0, 0, 10, 0xff, 0xff],
            });
        }
        if found || self.bank.map.unmapped == Unmapped::Zero {
            Ok(data)
        } else {
            Err(BAD_NUMBER)
        }
    }

    /// 파라미터와 진단. 번호, 축, 타입 뒤에 축 자리마다 4바이트가 온다. 두 가지는 타입 번호가 다르다.
    fn table(&self, first: i32, last: i32, axis: i32, diag: bool) -> Result<Vec<u8>, i16> {
        let axis = i16::try_from(axis)
            .ok()
            .filter(|axis| (-1..=self.slots as i16).contains(axis))
            .ok_or(BAD_ATTRIBUTE)?;
        let mut data = Vec::new();
        for number in range(first, last, 8 + self.slots * 4)? {
            let at = |axis: u8| {
                self.point(if diag {
                    Address::Diag { number, axis }
                } else {
                    Address::Param { number, axis }
                })
            };
            let common = at(0);
            let (shown, values): (i16, Vec<Option<&Point>>) = match axis {
                _ if common.is_some() => (0, vec![common]),
                -1 => (-1, (1..=self.slots as u8).map(at).collect()),
                axis => (axis, vec![at(axis as u8)]),
            };
            let Some(sample) = values.iter().flatten().next() else {
                if self.bank.map.unmapped == Unmapped::Zero {
                    data.extend(entry(number, 0, if diag { 2 } else { 3 }, &[], self.slots));
                }
                continue;
            };
            let kind = match (sample.data_type.bytes(), diag) {
                _ if sample.data_type == DataType::Bool => 0,
                (1, _) => 0,
                (2, false) => 2,
                (2, true) => 1,
                (_, false) => 3,
                (_, true) => 2,
            };
            let values: Vec<i32> = values.iter().map(|point| point.map_or(0, |point| self.raw(point))).collect();
            data.extend(entry(number, shown, kind, &values, self.slots));
        }
        if data.is_empty() { Err(BAD_NUMBER) } else { Ok(data) }
    }

    fn positions(&self, position: i32, axis: i32) -> Result<Vec<u8>, i16> {
        if !POSITIONS.iter().any(|(_, known)| *known == position) {
            return Err(BAD_ATTRIBUTE);
        }
        let one = |axis: usize| {
            decimal(
                self.number(Address::Axis {
                    axis: axis as u8,
                    position,
                })
                .unwrap_or(0.0),
                3,
            )
        };
        match usize::try_from(axis) {
            Err(_) if axis == -1 => Ok((1..=self.slots).flat_map(one).collect()),
            Ok(axis) if (1..=self.axes).contains(&axis) => Ok(one(axis).to_vec()),
            _ => Err(BAD_ATTRIBUTE),
        }
    }

    /// PMC 메모리는 낮은 바이트가 앞이고, 통신은 요청한 타입 단위로 높은 바이트가 앞이다.
    fn pmc(&self, first: i32, last: i32, area: i32, kind: i32) -> Result<Vec<u8>, i16> {
        let width = match kind {
            0 => 1,
            1 => 2,
            2 => 4,
            _ => return Err(BAD_ATTRIBUTE),
        };
        let addresses = range(first, last, 1)?;
        let start = addresses.start;
        let mut memory: Vec<Option<u8>> = addresses.map(|_| None).collect();
        if !memory.len().is_multiple_of(width) {
            return Err(BAD_LENGTH);
        }
        for (address, point) in &self.points {
            let Address::Pmc { area: known, byte, .. } = *address else {
                continue;
            };
            let Some(slot) = self.bank.slot(point).filter(|_| i32::from(known) == area) else {
                continue;
            };
            let mut cells = self.bank.peek(known, byte, slot.cells(point)).unwrap_or_default();
            if point.data_type != DataType::String {
                cells.reverse();
            }
            for (at, cell) in (byte..).zip(cells) {
                if let Some(place) = at.checked_sub(start).and_then(|index| memory.get_mut(index as usize)) {
                    *place = Some(cell as u8);
                }
            }
        }
        if self.bank.map.unmapped == Unmapped::Error && memory.iter().any(Option::is_none) {
            return Err(BAD_NUMBER);
        }
        Ok(memory
            .chunks(width)
            .flat_map(|unit| unit.iter().rev().map(|byte| byte.unwrap_or(0)))
            .collect())
    }
}

/// 번호 범위. 항목 하나가 `size` 바이트일 때 응답이 너무 커지지 않는지 본다.
fn range(first: i32, last: i32, size: usize) -> Result<std::ops::Range<u32>, i16> {
    let first = u32::try_from(first).map_err(|_| BAD_NUMBER)?;
    let last = u32::try_from(last).ok().filter(|last| *last >= first).ok_or(BAD_NUMBER)?;
    if (last - first) as usize >= MAX_RANGE / size {
        return Err(BAD_LENGTH);
    }
    Ok(first..last + 1)
}

fn entry(number: u32, axis: i16, kind: u16, values: &[i32], slots: usize) -> Vec<u8> {
    let mut data = number.to_be_bytes().to_vec();
    data.extend(axis.to_be_bytes());
    data.extend(kind.to_be_bytes());
    data.extend((0..slots).flat_map(|slot| values.get(slot).copied().unwrap_or(0).to_be_bytes()));
    data
}

/// 정수 4바이트, 밑(10), 소수 자릿수. 값을 그대로 담는 가장 적은 자릿수를 `least` 부터 찾는다.
fn decimal(value: f64, least: u16) -> [u8; 8] {
    let fits = |places: u16| {
        let scaled = value * 10f64.powi(i32::from(places));
        (scaled.round().abs() <= f64::from(i32::MAX)).then_some(scaled)
    };
    let mut best = (value.clamp(f64::from(i32::MIN), f64::from(i32::MAX)), 0);
    for places in 0..=9 {
        let Some(scaled) = fits(places) else { break };
        best = (scaled, places);
        if places >= least && (scaled - scaled.round()).abs() < 1e-9 * scaled.abs().max(1.0) {
            break;
        }
    }
    let mut data = [0, 0, 0, 0, 0, 10, 0, 0];
    data[..4].copy_from_slice(&(best.0.round() as i32).to_be_bytes());
    data[6..].copy_from_slice(&u16::to_be_bytes(best.1));
    data
}

fn frame(version: u16, kind: u16, data: &[u8]) -> Vec<u8> {
    let mut bytes = SYNC.to_vec();
    for number in [version, kind, data.len() as u16] {
        bytes.extend(number.to_be_bytes());
    }
    bytes.extend(data);
    bytes
}

fn word(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(*bytes.get(at..)?.first_chunk()?))
}

/// 하위 요청 하나: 기능 번호 셋과 인자 다섯
fn split(part: &[u8]) -> Option<((u16, u16, u16), [i32; 5])> {
    let function = (word(part, 0)?, word(part, 2)?, word(part, 4)?);
    let mut args = [0; 5];
    for (index, arg) in args.iter_mut().enumerate() {
        *arg = i32::from_be_bytes(*part.get(6 + index * 4..)?.first_chunk()?);
    }
    Some((function, args))
}

/// 요청 하나에 담을 수 있는 하위 요청 수
const MAX_PARTS: usize = 64;

/// 읽기 요청의 하위 요청을 가른다. 길이는 자기 자신 2바이트를 포함한다.
fn parts(data: &[u8]) -> Option<Vec<&[u8]>> {
    let count = usize::from(word(data, 0)?);
    if count > MAX_PARTS {
        return None;
    }
    let mut rest = data.get(2..)?;
    let mut parts = Vec::new();
    for _ in 0..count {
        let length = usize::from(word(rest, 0)?);
        parts.push(rest.get(2..length).filter(|part| part.len() >= 6)?);
        rest = rest.get(length..)?;
    }
    (rest.is_empty() && !parts.is_empty()).then_some(parts)
}

struct Answer {
    data: Vec<u8>,
    summary: String,
    error: Option<i16>,
}

fn answer(memory: &Memory, parts: &[&[u8]]) -> Answer {
    let mut data = (parts.len() as u16).to_be_bytes().to_vec();
    let mut names = Vec::new();
    let mut error = None;
    let mut full = false;
    for part in parts {
        let result = match split(part) {
            // 응답이 이미 넘쳤으면 엔진을 잠근 채 더 계산하지 않는다
            _ if full => Err(BAD_LENGTH),
            Some((function, args)) => {
                if names.len() < 8 {
                    names.push(describe(function, args));
                }
                memory.read(function, args)
            }
            None => Err(BAD_LENGTH),
        };
        let result = result.and_then(|payload| {
            if data.len() + payload.len() > MAX_REPLY {
                full = true;
                Err(BAD_LENGTH)
            } else {
                Ok(payload)
            }
        });
        let (code, payload) = match result {
            Ok(payload) => (0, payload),
            Err(code) => {
                error.get_or_insert(code);
                (code, Vec::new())
            }
        };
        data.extend((payload.len() as u16 + 16).to_be_bytes());
        data.extend(part.iter().take(6));
        data.extend(code.to_be_bytes());
        data.extend([0; 4]);
        data.extend((payload.len() as u16).to_be_bytes());
        data.extend(payload);
    }
    Answer {
        data,
        summary: names.join(", "),
        error,
    }
}

fn describe(function: (u16, u16, u16), [first, last, third, _, _]: [i32; 5]) -> String {
    match function {
        (1, 1, 0x0e) => format!("param {first}-{last}"),
        (1, 1, 0x30) => format!("diag {first}-{last}"),
        (1, 1, 0x15) => format!("macro {first}-{last}"),
        (1, 1, 0x18) => "system info".into(),
        (1, 1, 0x19) => "status".into(),
        (1, 1, 0x1a) => "alarm".into(),
        (1, 1, 0x1c) => "program numbers".into(),
        (1, 1, 0x1d) => "sequence number".into(),
        (1, 1, 0x24) => "feed".into(),
        (1, 1, 0x25) => "spindle speed".into(),
        (1, 1, 0x26) => "axis positions".into(),
        (1, 1, 0x89) => "axis names".into(),
        (1, 1, 0xa4) => "axis count".into(),
        (2, 1, 0x8001) => {
            let area = PMC
                .iter()
                .find(|(_, number)| i32::from(*number) == third)
                .map_or("?", |(name, _)| name);
            format!("pmc {area}{first}-{last}")
        }
        (a, b, c) => format!("function {a:x}/{b:x}/{c:x}"),
    }
}

async fn serve(mut stream: TcpStream, peer: SocketAddr, ctx: Context) -> std::io::Result<()> {
    let mut head = [0u8; 10];
    let mut opened = false;
    loop {
        stream.read_exact(&mut head).await?;
        let kind = u16::from_be_bytes([head[6], head[7]]);
        let length = usize::from(u16::from_be_bytes([head[8], head[9]]));
        let malformed = |request: &[u8], summary: &str| {
            ctx.log(Record {
                peer: peer.to_string(),
                device: ctx.only(|device, _| device.id.clone()),
                request,
                summary: summary.into(),
                problem: Some("malformed"),
                ..Record::default()
            });
        };
        if head[..4] != SYNC || length > MAX_REQUEST {
            malformed(&head, "not a FOCAS frame");
            return Ok(());
        }
        let mut body = vec![0u8; length];
        stream.read_exact(&mut body).await?;
        let request = [&head[..], &body].concat();
        let parts = if kind == READ && opened { parts(&body) } else { None };
        let want = (kind == READ).then_some(Want::Read);
        let reply = ctx.ask(
            |_| true,
            want,
            |device, bank| {
                let memory = Memory::new(device, bank);
                // 분석된 예에서 16i 는 버전 2, 31i 는 4 로 답한다
                let version = if memory.cnc == "16" { 2 } else { 4 };
                let (reply, summary, error) = match (kind, &parts) {
                    (OPEN, _) => (frame(version, 0x0102, &[]), "open".to_string(), None),
                    (CLOSE, _) => (frame(version, 0x0202, &[]), "close".to_string(), None),
                    (_, Some(parts)) => {
                        let answer = answer(&memory, parts);
                        (frame(version, 0x2102, &answer.data), answer.summary, answer.error)
                    }
                    _ => return None,
                };
                Some((device.id.clone(), reply, summary, error))
            },
        );
        let act = reply.as_ref().map(|(_, act)| *act).unwrap_or_default();
        let Some((device, reply, summary, error)) = reply.and_then(|(reply, _)| reply) else {
            let reason = match kind {
                READ if opened => "the sub-requests do not fill the frame",
                READ => "a read before the connection was opened",
                _ => "only open, close and read frames are answered",
            };
            malformed(&request, reason);
            return Ok(());
        };
        ctx.log(Record {
            peer: peer.to_string(),
            device: Some(device),
            request: &request,
            response: Some(&reply),
            summary,
            exception: error.and_then(|code| u8::try_from(code).ok()),
            act,
            ..Record::default()
        });
        act.send(&mut stream, &reply).await?;
        match kind {
            OPEN => opened = true,
            CLOSE => return Ok(()),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use fieldmock_core::MapDoc;
    use serde_json::{Value as Json, json};

    use super::*;

    fn bank(points: Json) -> Bank {
        let MapDoc::Base(map) = MapDoc::from_json(json!({"id": "m", "name": "m", "family": "focas", "points": points})).unwrap() else {
            unreachable!()
        };
        Bank::new(map, true)
    }

    fn point(at: &str, kind: &str, value: Json) -> Json {
        json!({"name": at, "at": at, "type": kind, "source": {"kind": "fixed", "value": value}})
    }

    fn old() -> DeviceConfig {
        serde_json::from_value(json!({"id": "d", "name": "d", "map": "m", "protocol": "focas", "options": {"cnc": "16", "axes": 8}}))
            .unwrap()
    }

    fn bytes(hex: &str) -> Vec<u8> {
        let digits: Vec<u8> = hex.bytes().filter(u8::is_ascii_hexdigit).collect();
        digits
            .chunks(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect()
    }

    fn reply(points: Json, request: &str) -> Vec<u8> {
        let bank = bank(points);
        let request = bytes(request);
        let answer = answer(&Memory::new(&old(), &bank), &parts(&request[10..]).unwrap());
        frame(2, 0x2102, &answer.data)
    }

    // 아래 벡터는 공개된 분석(pyfanuc 의 README.md, sample_with_error.md, compare_read_diag.md)에 실린 실제 기계의 패킷이다

    #[test]
    fn a_pmc_word_matches_the_recorded_packet() {
        let request = "a0a0a0a0 0001 2101 001e 0001 001c 0002 00018001 0000089c 0000089d 00000009 00000001 00000000";
        assert_eq!(
            reply(json!([point("pmcD:2204", "uint16", json!(600))]), request),
            bytes("a0a0a0a0 0002 2102 0014 0001 0012 0002 00018001 000000000000 0002 0258")
        );
    }

    #[test]
    fn a_diagnostic_value_matches_the_recorded_packet() {
        let request = "a0a0a0a0 0001 2101 001e 0001 001c 0001 00010030 000003d4 000003d5 00000001 00000000 00000000";
        let points = json!([
            point("diag:980.1", "int32", json!(-598_358)),
            point("diag:981.1", "int32", json!(-1_940_884))
        ]);
        let empty = "00".repeat(28);
        assert_eq!(
            reply(points, request),
            bytes(&format!(
                "a0a0a0a0 0002 2102 0062 0001 0060 0001 00010030 000000000000 0050 000003d4 0001 0002 fff6deaa {empty} 000003d5 0001 0002 ffe2626c {empty}"
            ))
        );
    }

    #[test]
    fn several_sub_requests_and_an_error_match_the_recorded_packet() {
        let request = "a0a0a0a0 0001 2101 005c 0003
            001c 0001 0001 001a 0000000000000000000000000000000000000000
            001c 0001 0001 001c 0000000000000000000000000000000000000000
            001c 0001 0001 0026 00000004 ffffffff 000000000000000000000000";
        // 표본의 축 값 둘과 프로그램 O3000
        let points = json!([
            point("program:run", "int32", json!(3000)),
            point("program:main", "int32", json!(3000)),
            point("axis:1", "float64", json!(311.1657)),
            point("axis:2", "float64", json!(17.9202))
        ]);
        let zero = "00000000 000a 0003";
        assert_eq!(
            reply(points, request),
            bytes(&format!(
                "a0a0a0a0 0002 2102 007e 0003
                 0014 0001 0001 001a 000000000000 0004 00000000
                 0018 0001 0001 001c 000000000000 0008 00000bb8 00000bb8
                 0050 0001 0001 0026 000000000000 0040
                 002f7ae9 000a 0004 0002bc02 000a 0004 {zero} {zero} {zero} {zero} {zero} {zero}"
            ))
        );
        // 오류 응답은 번호 뒤 넷이 0 이고 데이터 길이가 0 이다
        let unknown = "a0a0a0a0 0001 2101 001e 0001 001c 0001 0001 0077 0000000000000000000000000000000000000000";
        assert_eq!(
            reply(json!([]), unknown),
            bytes("a0a0a0a0 0002 2102 0012 0001 0010 0001 0001 0077 0001 00000000 0000")
        );
    }

    #[test]
    fn decimals_use_the_fewest_places_that_keep_the_value() {
        assert_eq!(decimal(12.5, 0), [0, 0, 0, 125, 0, 10, 0, 1]);
        assert_eq!(decimal(-3.0, 0), [0xff, 0xff, 0xff, 0xfd, 0, 10, 0, 0]);
        assert_eq!(decimal(1.0, 3), [0, 0, 3, 0xe8, 0, 10, 0, 3]);
        assert_eq!(decimal(1e20, 0)[..4], [0x7f, 0xff, 0xff, 0xff]);
        assert_eq!(decimal(f64::NAN, 0)[..4], [0; 4]);
    }

    #[test]
    fn pmc_memory_is_little_endian_however_it_is_read() {
        let bank = bank(json!([
            point("pmcR:100", "uint16", json!(0x0258)),
            point("pmcR:102.3", "bool", json!(true)),
            point("pmcR:103", "uint8", json!(9))
        ]));
        let memory = Memory::new(&old(), &bank);
        assert_eq!(memory.pmc(100, 103, 5, 0), Ok(vec![0x58, 2, 8, 9]));
        assert_eq!(memory.pmc(100, 103, 5, 1), Ok(vec![2, 0x58, 9, 8]));
        assert_eq!(memory.pmc(100, 102, 5, 1), Err(BAD_LENGTH));
        assert_eq!(memory.pmc(100, 104, 5, 0), Err(BAD_NUMBER));
        assert_eq!(memory.pmc(100, 101, 9, 0), Err(BAD_NUMBER));
        assert_eq!(memory.pmc(100, 101, 5, 7), Err(BAD_ATTRIBUTE));
    }

    #[test]
    fn ranges_from_the_network_are_bounded() {
        let bank = bank(json!([point("macro:500", "float32", json!(1))]));
        let memory = Memory::new(&old(), &bank);
        for (first, last) in [(0, i32::MAX), (i32::MIN, i32::MAX), (500, 499), (-1, 5), (i32::MAX, i32::MAX)] {
            assert!(memory.macros(first, last).is_err(), "{first} {last}");
            assert!(memory.table(first, last, -1, false).is_err());
            assert!(memory.pmc(first, last, 5, 0).is_err());
        }
        assert_eq!(memory.macros(499, 500).unwrap()[..8], [0, 0, 0, 0, 0, 10, 0xff, 0xff]);
        assert!(memory.positions(4, 9).is_err() && memory.positions(4, i32::MIN).is_err() && memory.table(1, 1, 9999, false).is_err());
    }

    #[test]
    fn sub_requests_must_fill_the_frame() {
        for bad in [
            "",
            "0001",
            "0000",
            "0001 0002",
            "0001 001c 0001",
            "0002 0008 0001 0001 0018",
            "0001 0008 0001 0001 0018 00",
            "ffff 0008 000100010018",
        ] {
            assert_eq!(parts(&bytes(bad)), None, "{bad}");
        }
        assert_eq!(parts(&bytes("0001 0008 0001 0001 0018")).map(|parts| parts.len()), Some(1));
    }

    #[test]
    fn addresses_are_read_and_moved() {
        assert_eq!(Address::parse("param:1320.2"), Ok(Address::Param { number: 1320, axis: 2 }));
        assert_eq!(Address::parse("axis:2.rel"), Ok(Address::Axis { axis: 2, position: 6 }));
        assert!(Address::parse("status:stop").unwrap_err().contains("aut, run"));
        for bad in [
            "",
            "macro",
            "macro:",
            "macro:-1",
            "macro:1.1",
            "pmcQ:1",
            "pmcR:1.8",
            "axis:0",
            "axis:33",
            "axis:1.up",
            "param:1.0",
            "param:1.33",
        ] {
            assert!(Address::parse(bad).is_err(), "{bad}");
        }
        assert_eq!(Focas.shift("pmcR:100.3", 2).as_deref(), Some("pmcR:102.3"));
        assert_eq!(Focas.shift("macro:1", -2), None);
        assert_eq!(Focas.shift("status:run", 1), None);
        assert!(Focas.locate(&Point::tag("p", "param:1", DataType::Float32)).is_err());
        assert!(Focas.locate(&Point::tag("p", "macro:1", DataType::String)).is_err());
    }
}
