//! 사용자가 정한 프레임. 두 전송이 `custom` 맵을 함께 쓴다.
//! 프레임은 머리, 본문(항목이 바이트 오프셋에 놓인다), 체크섬, 꼬리 순서다.

use std::net::SocketAddr;
use std::time::Duration;

use fieldmock_core::{Access, DataType, Point, Value};
use serde_json::Value as Json;

use super::{Context, Field, Meta, Record};
use crate::bank::{Bank, Slot};
use crate::fault::{Act, Want};
use crate::workspace::DeviceConfig;

pub mod client;
pub mod tcp;
pub mod udp;

const FAMILY: &str = "custom";
const SPACE: u16 = 0;
/// macOS 의 UDP 한 통(9216바이트)에 머리·꼬리와 함께 들어가는 크기
const MAX_BODY: usize = 8192;
const MAX_HEX: usize = 256;
const MAX_REQUEST: usize = 4096;

fn describe(meta: Meta) -> Meta {
    meta.field(
        Field::select("mode", "Mode", &["reply", "push"]).help("reply sends the frame for every request; push sends it on a timer"),
    )
    .field(
        Field::text("header", "Header (hex)", "").help("Fixed bytes before the body, such as AA 55. Point addresses count from the byte after it"),
    )
    .field(
        Field::number("bodyLength", "Body length (bytes)", 0.0, 0.0, MAX_BODY as f64)
            .help("0 ends the body after the last point. Bytes without a point are 00"),
    )
    .field(
        Field::select(
            "checksum",
            "Checksum",
            &["none", "sum8", "xor8", "crc16-modbus", "crc16-ccitt"],
        )
        .help("Placed after the body, before the trailer. crc16-ccitt starts from FFFF"),
    )
    .field(
        Field::number("checksumSkip", "Checksum skips (bytes)", 0.0, 0.0, (MAX_BODY + MAX_HEX) as f64)
            .help("The checksum covers the header and the body. Leaves out this many bytes at the start of the frame, such as 1 for a start byte"),
    )
    .field(
        Field::select("checksumOrder", "CRC byte order", &["auto", "low first", "high first"])
            .help("auto is low byte first for crc16-modbus and high byte first for crc16-ccitt"),
    )
    .field(Field::text("trailer", "Trailer (hex)", "").help("Fixed bytes after the checksum, such as 0D 0A"))
    .field(Field::text("match", "Request prefix (hex)", "").help("reply mode: only requests that start with these bytes are answered. Empty answers all"))
    .field(
        Field::number("requestLength", "Request length (bytes)", 0.0, 0.0, MAX_REQUEST as f64)
            .help("reply mode: 0 takes whatever arrives together as one request. Set it when requests may arrive joined or split"),
    )
    .field(Field::number("intervalMs", "Push interval (ms)", 1000.0, 20.0, 3_600_000.0).help("push mode"))
    .field(Field::flag("writes", "Accept writes", false).help(
        "A received frame with the same header, length, checksum and trailer is written into the points. In reply mode this needs a header and a request prefix that differ",
    ))
    .address(
        "byte offset in the body (0 is the first byte after the header), or <offset>.<bit> with bit 0 the lowest. Order ABCD/AB is big-endian, DCBA/BA little-endian",
        &["0", "4", "8.0"],
    )
}

fn locate(point: &Point) -> Result<Option<Slot>, String> {
    let at = point.at.trim();
    let (offset, bit) = parse_address(at)?;
    let slot = Slot::byte(SPACE, offset);
    let bit = bit.or((point.data_type == DataType::Bool).then_some(0));
    let slot = bit.map_or(slot, |bit| slot.bit_of(bit));
    let end = offset as usize + slot.cells(point);
    if end > MAX_BODY {
        return Err(format!(
            "the point ends at byte {}, past the largest body of {MAX_BODY} bytes",
            end - 1
        ));
    }
    Ok(Some(slot))
}

fn parse_address(at: &str) -> Result<(u32, Option<u8>), String> {
    let number = |text: &str| {
        text.bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| text.parse::<u32>().ok())
            .flatten()
    };
    let (offset, bit) = at.split_once('.').map_or((at, None), |(offset, bit)| (offset, Some(bit)));
    let offset = number(offset).ok_or_else(|| format!("\"{at}\" is not a byte offset such as 4, or 8.0 for a bit"))?;
    let bit = match bit {
        Some(text) => Some(
            number(text)
                .filter(|bit| *bit < 8)
                .ok_or_else(|| format!("\"{at}\" has no bit \"{text}\"; a byte has bits 0 to 7"))? as u8,
        ),
        None => None,
    };
    Ok((offset, bit))
}

fn shift(at: &str, by: i64) -> Option<String> {
    let (offset, bit) = parse_address(at.trim()).ok()?;
    let offset = u32::try_from(i64::from(offset).checked_add(by)?).ok()?;
    Some(bit.map_or(offset.to_string(), |bit| format!("{offset}.{bit}")))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Sum {
    None,
    Sum8,
    Xor8,
    Modbus,
    Ccitt,
}

impl Sum {
    fn size(self) -> usize {
        match self {
            Sum::None => 0,
            Sum::Sum8 | Sum::Xor8 => 1,
            Sum::Modbus | Sum::Ccitt => 2,
        }
    }
}

fn crc_modbus(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0xffff, |crc, byte| {
        (0..8).fold(
            crc ^ u16::from(*byte),
            |crc, _| if crc & 1 == 1 { crc >> 1 ^ 0xa001 } else { crc >> 1 },
        )
    })
}

fn crc_ccitt(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0xffff, |crc, byte| {
        (0..8).fold(crc ^ u16::from(*byte) << 8, |crc, _| {
            if crc & 0x8000 != 0 { crc << 1 ^ 0x1021 } else { crc << 1 }
        })
    })
}

/// 기기 설정을 읽은 것. 저장할 때와 시작할 때 만들어 잘못된 칸을 바로 알린다.
#[derive(Clone, Debug)]
struct Layout {
    push: bool,
    interval: Duration,
    prefix: Vec<u8>,
    request: usize,
    header: Vec<u8>,
    trailer: Vec<u8>,
    body: usize,
    sum: Sum,
    skip: usize,
    low_first: bool,
    writes: bool,
}

impl Layout {
    fn new(device: &DeviceConfig) -> Result<Self, String> {
        let push = choice(device, "mode", "Mode", &["reply", "push"])? == 1;
        let sum = [Sum::None, Sum::Sum8, Sum::Xor8, Sum::Modbus, Sum::Ccitt][choice(
            device,
            "checksum",
            "Checksum",
            &["none", "sum8", "xor8", "crc16-modbus", "crc16-ccitt"],
        )?];
        let low_first = match choice(device, "checksumOrder", "CRC byte order", &["auto", "low first", "high first"])? {
            0 => sum == Sum::Modbus,
            order => order == 1,
        };
        let layout = Layout {
            push,
            interval: Duration::from_millis(whole(device, "intervalMs", "Push interval (ms)", 1000, 20, 3_600_000)? as u64),
            prefix: hex_option(device, "match", "Request prefix (hex)")?,
            request: whole(device, "requestLength", "Request length (bytes)", 0, 0, MAX_REQUEST)?,
            header: hex_option(device, "header", "Header (hex)")?,
            trailer: hex_option(device, "trailer", "Trailer (hex)")?,
            body: whole(device, "bodyLength", "Body length (bytes)", 0, 0, MAX_BODY)?,
            sum,
            skip: whole(device, "checksumSkip", "Checksum skips (bytes)", 0, 0, MAX_BODY + MAX_HEX)?,
            low_first,
            writes: device.flag("writes"),
        };
        if layout.request != 0 && layout.request < layout.prefix.len() {
            return Err(format!(
                "Request length (bytes) is {}, shorter than the request prefix of {} bytes",
                layout.request,
                layout.prefix.len()
            ));
        }
        if layout.writes && !layout.push {
            if layout.header.is_empty() || layout.prefix.is_empty() {
                return Err(
                    "Accept writes in reply mode needs both a header and a request prefix, to tell a written frame from a request".into(),
                );
            }
            if layout.header.starts_with(&layout.prefix) || layout.prefix.starts_with(&layout.header) {
                return Err(
                    "Accept writes in reply mode needs a request prefix that differs from the header; one starts with the other here"
                        .into(),
                );
            }
        }
        Ok(layout)
    }

    /// 지금 맵에서의 본문 길이
    fn body_length(&self, bank: &Bank) -> Result<usize, String> {
        self.length(bank.map.points.iter().filter_map(|point| Some((point, bank.slot(point)?))))
    }

    fn length<'a>(&self, points: impl Iterator<Item = (&'a Point, Slot)>) -> Result<usize, String> {
        let mut length = self.body;
        for (point, slot) in points {
            // 읽을 수 없는 주소는 태그 자리에 있다
            if slot.space != SPACE {
                continue;
            }
            let (start, end) = (slot.offset as usize, slot.offset as usize + slot.cells(point));
            if self.body != 0 && end > self.body {
                return Err(format!(
                    "{} uses body bytes {start} to {}, past the end of the frame: the body length is {}. Raise it to {end} or move the point",
                    point.name,
                    end - 1,
                    self.body
                ));
            }
            length = length.max(end);
        }
        let covered = self.header.len() + length;
        if self.sum != Sum::None && self.skip >= covered {
            return Err(format!(
                "the checksum at frame byte {covered} covers nothing: it skips {} bytes and the header and body have {covered}",
                self.skip
            ));
        }
        if covered + self.trailer.len() == 0 {
            return Err("the frame is empty; add a point, a header or a body length".into());
        }
        Ok(length)
    }

    fn checksum(&self, covered: &[u8]) -> Vec<u8> {
        let covered = covered.get(self.skip..).unwrap_or_default();
        let crc = |crc: u16| if self.low_first { crc.to_le_bytes() } else { crc.to_be_bytes() }.to_vec();
        match self.sum {
            Sum::None => Vec::new(),
            Sum::Sum8 => vec![covered.iter().fold(0, |sum: u8, byte| sum.wrapping_add(*byte))],
            Sum::Xor8 => vec![covered.iter().fold(0, |sum, byte| sum ^ byte)],
            Sum::Modbus => crc(crc_modbus(covered)),
            Sum::Ccitt => crc(crc_ccitt(covered)),
        }
    }

    fn frame(&self, bank: &Bank) -> Result<Vec<u8>, String> {
        let length = self.body_length(bank)?;
        let body: Vec<u8> = (0..length as u32)
            .map(|offset| bank.peek(SPACE, offset, 1).map_or(0, |cell| cell[0] as u8))
            .collect();
        Ok(self.seal(&body))
    }

    fn seal(&self, body: &[u8]) -> Vec<u8> {
        let mut frame = [&self.header, body].concat();
        let sum = self.checksum(&frame);
        frame.extend(sum);
        frame.extend(&self.trailer);
        frame
    }

    /// 받은 프레임을 확인하고 본문을 돌려준다.
    fn open<'a>(&self, frame: &'a [u8], body: usize) -> Result<&'a [u8], String> {
        let size = self.size(body);
        if frame.len() != size {
            return Err(format!("the frame has {} bytes, expected {size}", frame.len()));
        }
        if !frame.starts_with(&self.header) {
            return Err(format!("the frame does not start with the header {}", spaced(&self.header)));
        }
        let covered = self.header.len() + body;
        let (covered, tail) = frame.split_at_checked(covered).ok_or("the frame is too short")?;
        let (sum, trailer) = tail.split_at_checked(self.sum.size()).ok_or("the frame is too short")?;
        if trailer != self.trailer {
            return Err(format!(
                "the trailer at byte {} is {}, expected {}",
                covered.len() + sum.len(),
                spaced(trailer),
                spaced(&self.trailer)
            ));
        }
        let expected = self.checksum(covered);
        if sum != expected {
            return Err(format!(
                "the checksum at byte {} is {}, expected {}",
                covered.len(),
                spaced(sum),
                spaced(&expected)
            ));
        }
        Ok(&covered[self.header.len()..])
    }

    fn size(&self, body: usize) -> usize {
        self.header.len() + body + self.sum.size() + self.trailer.len()
    }

    /// 받은 바이트의 앞에서 프레임 하나를 가른다. `body` 는 지금 맵의 본문 길이다.
    fn split(&self, bytes: &[u8], body: usize) -> Cut {
        let mut starts: Vec<(&[u8], usize, Kind)> = Vec::new();
        if !self.push {
            let length = if self.request == 0 { bytes.len() } else { self.request };
            starts.push((self.prefix.as_slice(), length, Kind::Request));
        }
        if self.writes {
            starts.push((self.header.as_slice(), self.size(body), Kind::Write));
        }
        if starts.is_empty() {
            return Cut::Take(bytes.len(), Kind::Ignored);
        }
        for (start, length, kind) in &starts {
            if bytes.starts_with(start) {
                return if bytes.len() < *length {
                    Cut::Wait(*length)
                } else {
                    Cut::Take(*length, *kind)
                };
            }
        }
        match starts.iter().find(|(start, _, _)| start.starts_with(bytes)) {
            Some((start, _, _)) => Cut::Wait(start.len()),
            None => Cut::Take(bytes.len(), Kind::Unknown),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Request,
    Write,
    Ignored,
    Unknown,
}

#[derive(Debug, PartialEq)]
enum Cut {
    /// 프레임이 되려면 모두 이만큼 있어야 한다
    Wait(usize),
    Take(usize, Kind),
}

fn choice(device: &DeviceConfig, key: &str, label: &str, choices: &[&str]) -> Result<usize, String> {
    let Some(value) = device.options.get(key) else { return Ok(0) };
    match value.as_str().map(str::trim) {
        Some("") => Ok(0),
        text => text
            .and_then(|text| choices.iter().position(|choice| *choice == text))
            .ok_or_else(|| format!("{label}: {value} is not one of {}", choices.join(", "))),
    }
}

fn whole(device: &DeviceConfig, key: &str, label: &str, default: usize, min: usize, max: usize) -> Result<usize, String> {
    match device.options.get(key) {
        None | Some(Json::Null) => return Ok(default),
        Some(Json::String(text)) if text.trim().is_empty() => return Ok(default),
        _ => {}
    }
    device
        .number(key)
        .filter(|number| number.fract() == 0.0 && (min as f64..=max as f64).contains(number))
        .map(|number| number as usize)
        .ok_or_else(|| format!("{label} must be a whole number from {min} to {max}"))
}

fn hex_option(device: &DeviceConfig, key: &str, label: &str) -> Result<Vec<u8>, String> {
    match device.options.get(key) {
        None | Some(Json::Null) => Ok(Vec::new()),
        Some(Json::String(text)) => parse_hex(text).map_err(|error| format!("{label}: {error}")),
        // YAML 에 따옴표 없이 적은 55 는 숫자로 읽혀 조용히 사라질 수 있다
        Some(value) => Err(format!(
            "{label}: {value} was read as a number; put the bytes in quotes, such as \"AA 55\""
        )),
    }
}

fn parse_hex(text: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    for word in text.split(|c: char| c.is_whitespace() || matches!(c, ',' | ':' | '-')) {
        let digits = word.strip_prefix("0x").or(word.strip_prefix("0X")).unwrap_or(word);
        if let Some(bad) = digits.chars().find(|c| !c.is_ascii_hexdigit()) {
            return Err(format!("\"{word}\" is not hex: '{bad}' is not one of 0-9 and A-F"));
        }
        if digits.len() % 2 == 1 {
            return Err(format!(
                "\"{word}\" has an odd number of digits; write two digits for each byte, such as 05"
            ));
        }
        bytes.extend(
            (0..digits.len())
                .step_by(2)
                .filter_map(|at| u8::from_str_radix(digits.get(at..at + 2)?, 16).ok()),
        );
    }
    if bytes.len() > MAX_HEX {
        return Err(format!("{} bytes is too long; the limit is {MAX_HEX}", bytes.len()));
    }
    Ok(bytes)
}

fn spaced(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect::<Vec<_>>().join(" ")
}

/// 받은 본문을 항목에 쓴다. 읽기 전용 항목과 항목이 없는 바이트는 건너뛴다.
fn store(bank: &mut Bank, body: &[u8]) -> (usize, usize) {
    let (mut written, mut kept) = (0, 0);
    for point in bank.map.points.clone() {
        let Some(slot) = bank.slot(&point).filter(|slot| slot.space == SPACE) else {
            continue;
        };
        let start = slot.offset as usize;
        let Some(cells) = body.get(start..start + slot.cells(&point)) else {
            continue;
        };
        let done = point.access != Access::R
            && match slot.bit {
                Some(bit) => bank.set(&point.name, &Value::Bool(cells[0] >> bit & 1 == 1)),
                None => bank.write(SPACE, slot.offset, &cells.iter().map(|byte| u16::from(*byte)).collect::<Vec<_>>()),
            }
            .is_ok();
        if done {
            written += 1;
        } else {
            kept += 1;
        }
    }
    (written, kept)
}

/// 시작할 때 설정과 맵이 맞는지 본다.
fn ready(ctx: &Context) -> Result<Layout, String> {
    ctx.only(|device, bank| {
        let layout = Layout::new(device)?;
        layout.body_length(bank)?;
        Ok(layout)
    })
    .unwrap_or_else(|| Err("the device is not running".into()))
}

/// 지금 맵의 본문 길이. 실행 중에 맵이 설정과 어긋나게 바뀌면 0 으로 보고 답할 때 이유를 남긴다.
fn body_now(ctx: &Context, layout: &Layout) -> usize {
    ctx.only(|_, bank| layout.body_length(bank).unwrap_or(0)).unwrap_or(0)
}

/// 받은 프레임 하나를 처리하고 보낼 프레임을 돌려준다.
fn answer(ctx: &Context, layout: &Layout, peer: SocketAddr, bytes: &[u8], kind: Kind) -> Option<(Vec<u8>, Act)> {
    let want = match kind {
        Kind::Request => Some(Want::Read),
        Kind::Write => Some(Want::Write),
        _ => None,
    };
    let act = ctx.act(|_| true, want);
    let done = ctx.only(|device, bank| {
        let result = match kind {
            _ if act.rejects() => Ok((None, "closed".into())),
            Kind::Request => layout.frame(bank).map(|frame| (Some(frame), "request".to_string())),
            Kind::Write => layout.body_length(bank).and_then(|length| {
                let (written, kept) = store(bank, layout.open(bytes, length)?);
                let reply = if layout.push { None } else { Some(layout.frame(bank)?) };
                let kept = if kept > 0 {
                    format!(", {kept} read-only left as they were")
                } else {
                    String::new()
                };
                Ok((reply, format!("write: {written} points{kept}")))
            }),
            Kind::Ignored => Ok((None, "ignored: this device only sends, and Accept writes is off".into())),
            Kind::Unknown => Err(unknown(layout)),
        };
        (device.id.clone(), result)
    });
    let (device, result) = done?;
    let (reply, summary, problem) = match result {
        Ok((reply, summary)) => (reply, summary, None),
        Err(error) => (None, error, Some("malformed")),
    };
    ctx.log(Record {
        peer: peer.to_string(),
        device: Some(device),
        request: bytes,
        response: reply.as_deref(),
        summary,
        problem,
        act,
        ..Record::default()
    });
    match act {
        Act::Close => Some((Vec::new(), act)),
        _ => reply.map(|reply| (reply, act)),
    }
}

fn unknown(layout: &Layout) -> String {
    let mut wanted = Vec::new();
    if !layout.push {
        wanted.push(format!("the request prefix {}", spaced(&layout.prefix)));
    }
    if layout.writes {
        wanted.push(format!("the header {}", spaced(&layout.header)));
    }
    format!("the frame does not start with {}", wanted.join(" or "))
}

fn wrong_length(ctx: &Context, peer: SocketAddr, bytes: &[u8], wanted: usize) {
    ctx.log(Record {
        peer: peer.to_string(),
        device: ctx.only(|device, _| device.id.clone()),
        request: bytes,
        summary: format!("the frame has {} bytes, expected {wanted}", bytes.len()),
        problem: Some("malformed"),
        ..Record::default()
    });
}

/// 주기 전송 한 번의 프레임
fn pushed(ctx: &Context, layout: &Layout, peer: SocketAddr) -> Option<(Vec<u8>, Act)> {
    let act = ctx.holds_back();
    let (device, result) = ctx.only(|device, bank| (device.id.clone(), layout.frame(bank)))?;
    let (frame, summary) = match result {
        Ok(frame) => (Some(frame), "push".to_string()),
        Err(error) => (None, error),
    };
    ctx.log(Record {
        peer: peer.to_string(),
        device: Some(device),
        unasked: true,
        request: frame.as_deref().unwrap_or_default(),
        summary,
        problem: frame.is_none().then_some("malformed"),
        act,
        ..Record::default()
    });
    frame.map(|frame| (frame, act))
}

#[cfg(test)]
mod tests {
    use fieldmock_core::{Map, MapDoc};
    use serde_json::json;

    use super::*;

    fn device(options: Json) -> DeviceConfig {
        serde_json::from_value(json!({"id": "d", "name": "d", "map": "m", "protocol": "custom-tcp", "options": options})).unwrap()
    }

    fn layout(options: Json) -> Result<Layout, String> {
        Layout::new(&device(options))
    }

    fn bank(points: Json) -> Bank {
        let MapDoc::Base(map) = MapDoc::from_json(json!({"id": "m", "name": "m", "family": "custom", "points": points})).unwrap() else {
            unreachable!()
        };
        Bank::new(map, true)
    }

    fn sample() -> Bank {
        let mut bank = bank(json!([
            {"name": "speed", "at": "0", "type": "uint16"},
            {"name": "temp", "at": "2", "type": "int16", "order": "BA"},
            {"name": "run", "at": "5.3", "type": "bool"},
            {"name": "serial", "at": "6", "type": "uint8", "access": "r"}
        ]));
        for (name, value) in [
            ("speed", Value::Int(0x1234)),
            ("temp", Value::Int(-2)),
            ("run", Value::Bool(true)),
            ("serial", Value::Int(7)),
        ] {
            bank.hold(name, &value).unwrap();
        }
        bank
    }

    #[test]
    fn checksums_match_their_published_check_values() {
        // CRC 카탈로그의 "123456789" 확인값: MODBUS 4B37, IBM-3740(CCITT, 초기값 FFFF) 29B1
        assert_eq!(crc_modbus(b"123456789"), 0x4b37);
        assert_eq!(crc_ccitt(b"123456789"), 0x29b1);
    }

    #[test]
    fn the_frame_is_header_body_checksum_trailer() {
        let bank = sample();
        // 본문 12 34 | FE FF | 00 | 08 | 07
        let frame = |options| layout(options).unwrap().frame(&bank).unwrap();
        assert_eq!(frame(json!({})), [0x12, 0x34, 0xfe, 0xff, 0, 8, 7]);
        assert_eq!(
            frame(json!({"header": "AA 55", "trailer": "0d0a", "checksum": "sum8"})),
            [0xaa, 0x55, 0x12, 0x34, 0xfe, 0xff, 0, 8, 7, 0x51, 0x0d, 0x0a]
        );
        assert_eq!(
            frame(json!({"header": "AA 55", "checksum": "xor8", "checksumSkip": 1, "bodyLength": 8})),
            [0xaa, 0x55, 0x12, 0x34, 0xfe, 0xff, 0, 8, 7, 0, 0x7d]
        );
    }

    #[test]
    fn crc_bytes_follow_the_chosen_order() {
        let bank =
            bank(json!([{"name": "text", "at": "0", "type": "string", "length": 9, "source": {"kind": "fixed", "value": "123456789"}}]));
        let tail = |options| layout(options).unwrap().frame(&bank).unwrap()[9..].to_vec();
        assert_eq!(tail(json!({"checksum": "crc16-modbus"})), [0x37, 0x4b]);
        assert_eq!(
            tail(json!({"checksum": "crc16-modbus", "checksumOrder": "high first"})),
            [0x4b, 0x37]
        );
        assert_eq!(tail(json!({"checksum": "crc16-ccitt"})), [0x29, 0xb1]);
        assert_eq!(tail(json!({"checksum": "crc16-ccitt", "checksumOrder": "low first"})), [0xb1, 0x29]);
    }

    #[test]
    fn a_wrong_option_names_the_field_and_the_reason() {
        let cases = [
            (json!({"header": "AA G1"}), "Header (hex): \"G1\" is not hex: 'G'"),
            (json!({"trailer": "0D 5"}), "Trailer (hex): \"5\" has an odd number of digits"),
            (json!({"header": 55}), "Header (hex): 55 was read as a number"),
            (json!({"match": "가"}), "Request prefix (hex): \"가\" is not hex"),
            (json!({"checksum": "crc32"}), "Checksum: \"crc32\" is not one of none, sum8"),
            (json!({"intervalMs": 1}), "Push interval (ms) must be a whole number from 20"),
            (json!({"bodyLength": "ten"}), "Body length (bytes) must be a whole number"),
            (
                json!({"match": "01 02 03", "requestLength": 2}),
                "shorter than the request prefix of 3",
            ),
            (json!({"writes": true}), "needs both a header and a request prefix"),
            (json!({"writes": true, "header": "AA 55", "match": "AA"}), "differs from the header"),
        ];
        for (options, expected) in cases {
            let error = layout(options).unwrap_err();
            assert!(error.contains(expected), "{error}");
        }
        assert_eq!(layout(json!({"header": "0xAA,55:01-02"})).unwrap().header, [0xaa, 0x55, 1, 2]);
    }

    #[test]
    fn a_layout_that_does_not_fit_the_map_says_where() {
        let bank = sample();
        let error = layout(json!({"bodyLength": 3})).unwrap().frame(&bank).unwrap_err();
        assert!(
            error.starts_with("temp uses body bytes 2 to 3, past the end of the frame: the body length is 3"),
            "{error}"
        );
        let error = layout(json!({"checksum": "sum8", "checksumSkip": 7}))
            .unwrap()
            .frame(&bank)
            .unwrap_err();
        assert!(error.starts_with("the checksum at frame byte 7 covers nothing"), "{error}");
        let empty = Bank::new(
            Map {
                points: vec![],
                ..bank.map.clone()
            },
            true,
        );
        assert!(layout(json!({})).unwrap().frame(&empty).unwrap_err().contains("empty"));
    }

    #[test]
    fn a_received_frame_says_what_is_wrong_and_where() {
        let layout = layout(json!({"mode": "push", "writes": true, "header": "AA", "trailer": "0D", "checksum": "sum8"})).unwrap();
        assert_eq!(layout.open(&[0xaa, 1, 2, 0xad, 0x0d], 2), Ok(&[1, 2][..]));
        for (frame, expected) in [
            (&[0xaa, 1, 2, 0xae, 0x0d][..], "the checksum at byte 3 is AE, expected AD"),
            (&[0xaa, 1, 2, 0xad, 0x0a], "the trailer at byte 4 is 0A, expected 0D"),
            (&[0xab, 1, 2, 0xad, 0x0d], "the frame does not start with the header AA"),
            (&[0xaa, 1], "the frame has 2 bytes, expected 5"),
        ] {
            assert_eq!(layout.open(frame, 2), Err(expected.into()));
        }
    }

    #[test]
    fn a_written_body_skips_read_only_points_and_keeps_bits_apart() {
        let mut bank = sample();
        assert_eq!(store(&mut bank, &[0, 5, 0x10, 0, 0xff, 0xf7, 9]), (3, 1));
        assert_eq!(bank.get("speed"), Some(Value::Int(5)));
        assert_eq!(bank.get("temp"), Some(Value::Int(16)));
        assert_eq!(bank.get("run"), Some(Value::Bool(false)));
        assert_eq!(bank.get("serial"), Some(Value::Int(7)));
    }

    #[test]
    fn requests_and_written_frames_are_told_apart_in_a_stream() {
        let layout = layout(json!({"writes": true, "header": "AA 55", "match": "01 03", "requestLength": 4})).unwrap();
        assert_eq!(layout.split(&[1, 3, 0, 0, 1], 3), Cut::Take(4, Kind::Request));
        assert_eq!(layout.split(&[1, 3, 0], 3), Cut::Wait(4));
        assert_eq!(layout.split(&[1], 3), Cut::Wait(2));
        assert_eq!(layout.split(&[0xaa, 0x55, 1, 2], 3), Cut::Wait(5));
        assert_eq!(layout.split(&[0xaa, 0x55, 1, 2, 3, 1], 3), Cut::Take(5, Kind::Write));
        assert_eq!(layout.split(&[9, 9], 3), Cut::Take(2, Kind::Unknown));
    }

    #[test]
    fn addresses_are_byte_offsets_with_an_optional_bit() {
        let at = |at: &str, kind| locate(&Point::tag("p", at, kind));
        assert_eq!(at("4", DataType::Uint16), Ok(Some(Slot::byte(0, 4))));
        assert_eq!(at("8.7", DataType::Bool), Ok(Some(Slot::byte(0, 8).bit_of(7))));
        assert_eq!(at("8", DataType::Bool), Ok(Some(Slot::byte(0, 8).bit_of(0))));
        assert!(at("8.8", DataType::Bool).unwrap_err().contains("bits 0 to 7"));
        assert!(at("D100", DataType::Uint16).unwrap_err().contains("not a byte offset"));
        for bad in ["", "-1", "+1", ".", "1.", "4294967296"] {
            assert!(at(bad, DataType::Bool).is_err(), "{bad}");
        }
        assert!(at("8191", DataType::Uint8).is_ok());
        assert!(at("8191", DataType::Uint16).unwrap_err().contains("past the largest body"));
        assert_eq!(shift("8.3", 2).as_deref(), Some("10.3"));
        assert_eq!(shift("1", -2), None);
    }
}
