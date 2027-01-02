//! DL/T 645-2007 전력량계. 프레임은 `68 A0..A5 68 C L DATA CS 16` 이고 DATA 는 바이트마다 0x33 을 더해 보낸다.

use fieldmock_core::{DataType, Point, Value};
use tokio::io::AsyncWriteExt;

use super::modbus::rtu::framing::{Framer, Item, Step, log_junk};
use super::transport::{Stream, serve_stream};
use super::{Context, Endpoint, Field, Meta, Protocol, Record, Starting, Support, endpoint_of};
use crate::bank::{Bank, Fault, Slot};
use crate::fault::{Act, Kind, Later, Want};
use crate::workspace::DeviceConfig;

pub mod bcd;
pub(crate) mod client;

/// 읽기 응답의 데이터 영역 최대 길이(6.2.5)
const MAX_DATA: usize = 200;
/// 한 프레임에 담는 값의 길이. 데이터 표지 4바이트와 순번 1바이트를 뺀다
const MAX_VALUES: usize = MAX_DATA - 5;
/// 분 시 일 월 년. 순서를 거꾸로 읽는 수집기도 있어 뒤집어도 같은 시각을 쓴다
const DEMAND_TIME: [u8; 5] = [1; 5];
const DATE: u32 = 0x0400_0101;
const TIME: u32 = 0x0400_0102;

/// 오류 정보 ERR 의 비트
const OTHER: u8 = 0x01;
const NO_DATA: u8 = 0x02;
const NOT_ALLOWED: u8 = 0x04;

pub struct Dlt645;

impl Protocol for Dlt645 {
    fn meta(&self) -> Meta {
        Meta::new("dlt645", "DL/T 645-2007", "dlt645", Support::Full)
            .serial()
            .tcp(0, 5645)
            .multidrop()
            .field(Field::text("address", "Meter address", "000000000001").help("Up to 12 decimal digits"))
            .field(Field::number("preamble", "Leading FE bytes", 4.0, 0.0, 4.0).help("Wake-up bytes sent before every reply"))
            .field(
                Field::text("password", "Password", "02000000")
                    .help("8 hex digits: level, then password. The client in this app sends it when it writes; the server accepts any. Stored as plain text in workspace.yaml"),
            )
            .address(
                "data identifier, 8 hex digits DI3 DI2 DI1 DI0; add :N to send the value as N bytes (1-8)",
                &["00010000", "02010100", "04001234:3"],
            )
            .note("Read data (11) with FF blocks, read follow-up (12), write data (14, any password), read address (13), broadcast time (08, sets 04000101 and 04000102). Values are integers sent as BCD before scaling, so give a voltage point scale 0.1. Maximum demand always reports the time 2001-01-01 01:01. No DL/T 645-1997, freezing, clearing or security authentication")
            .faults(&Kind::ALL)
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        identifier(&point.at)?;
        match point.data_type {
            DataType::Float32 | DataType::Float64 => Err("values are sent as decimal digits; use an integer type with a scale".into()),
            DataType::String if usize::from(point.length.unwrap_or(2)) > MAX_VALUES => {
                Err(format!("a text holds up to {MAX_VALUES} bytes"))
            }
            _ => Ok(None),
        }
    }

    fn endpoint(&self, device: &DeviceConfig) -> Result<Endpoint, String> {
        bcd::address(device, 6)?;
        client::password(device)?;
        endpoint_of(&self.meta(), device)
    }

    fn station(&self, device: &DeviceConfig) -> String {
        bcd::station(device, 6)
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            let server = ctx.clone();
            serve_stream(&server, move |stream, peer| serve(stream, peer, ctx.clone())).await
        })
    }
}

/// `00010000` 이나 `04001234:3`
fn identifier(at: &str) -> Result<(u32, Option<usize>), String> {
    let at = at.trim();
    let (digits, size) = match at.split_once(':') {
        Some((digits, size)) => (digits, Some(size)),
        None => (at, None),
    };
    if digits.len() != 8 || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("write the data identifier as 8 hex digits, such as 02010100".into());
    }
    let id = u32::from_str_radix(digits, 16).map_err(|error| error.to_string())?;
    if id.to_be_bytes().contains(&0xff) {
        return Err("FF reads a block; give each point its own identifier".into());
    }
    let size = match size.map(str::parse::<usize>) {
        None => None,
        Some(Ok(size @ 1..=8)) => Some(size),
        Some(_) => return Err("the length after : is 1 to 8 bytes".into()),
    };
    Ok((id, size))
}

async fn serve(mut stream: Box<dyn Stream>, peer: String, ctx: Context) -> std::io::Result<()> {
    let mut framer = Framer::new(&ctx, parse);
    let mut later = Later::default();
    loop {
        let item = tokio::select! {
            item = framer.next(&mut stream) => item?,
            reply = later.due() => {
                stream.write_all(&reply).await?;
                continue;
            }
        };
        let Some(item) = item else { return Ok(()) };
        match item {
            // FE 는 프레임 앞에 붙는 깨움 바이트다
            Item::Junk(junk) if junk.iter().all(|byte| *byte == 0xfe) => {}
            Item::Junk(junk) => log_junk(&ctx, &peer, &junk),
            Item::Frame(frame) => {
                if let Some((reply, act)) = answer(&ctx, &peer, &frame) {
                    later.send(act, &mut stream, reply).await?;
                }
            }
        }
    }
}

fn parse(bytes: &[u8]) -> Step {
    if bytes.first() != Some(&0x68) || bytes.get(7).is_some_and(|byte| *byte != 0x68) {
        return Step::Bad;
    }
    let Some(length) = bytes.get(9).map(|length| usize::from(*length)) else {
        return Step::More;
    };
    if length > MAX_DATA {
        return Step::Bad;
    }
    match bytes.get(..length + 12) {
        None => Step::More,
        Some([body @ .., check, 0x16]) if sum(body) == *check => Step::Frame(length + 12),
        Some(_) => Step::Bad,
    }
}

fn sum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |sum, byte| sum.wrapping_add(*byte))
}

fn seal(address: &[u8], control: u8, data: &[u8]) -> Vec<u8> {
    let mut frame = [&[0x68][..], address, &[0x68, control, data.len() as u8]].concat();
    frame.extend(data.iter().map(|byte| byte.wrapping_add(0x33)));
    frame.extend([sum(&frame), 0x16]);
    frame
}

fn answer(ctx: &Context, peer: &str, frame: &[u8]) -> Option<(Vec<u8>, Act)> {
    let wanted = frame.get(1..7)?;
    let control = *frame.get(8)?;
    if control & 0x80 != 0 {
        // 같은 선에 있는 다른 계량기의 응답
        return None;
    }
    let data: Vec<u8> = frame
        .get(10..frame.len().saturating_sub(2))?
        .iter()
        .map(|byte| byte.wrapping_sub(0x33))
        .collect();
    let mut record = Record {
        peer: peer.into(),
        request: frame,
        summary: summary(control, &data),
        ..Record::default()
    };
    let broadcast = wanted == [0x99; 6];
    if broadcast || control == 0x08 {
        for device in ctx.devices() {
            if control == 0x08 && (broadcast || matches(&device, wanted)) {
                ctx.with(|other| other.id == device.id, |_, bank| set_clock(bank, &data));
            }
        }
        ctx.log(record);
        return None;
    }
    let answered = ctx.ask(
        |device| matches(device, wanted),
        match control {
            0x11 | 0x12 => Some(Want::Read),
            0x14 => Some(Want::Write),
            _ => None,
        },
        |device, bank| {
            let own = bcd::address(device, 6).unwrap_or_default();
            let (reply, error) = match handle(bank, &own, control, &data) {
                Ok((control, data)) => (seal(&own, control, &data), None),
                Err(error) => (seal(&own, control | 0xc0, &[error]), Some(error)),
            };
            let preamble = device.number("preamble").unwrap_or(4.0).clamp(0.0, 4.0) as usize;
            (device.id.clone(), [vec![0xfe; preamble], reply].concat(), error)
        },
    );
    let Some(((device, reply, error), act)) = answered else {
        record.problem = Some("unknownUnit");
        ctx.log(record);
        return None;
    };
    ctx.log(Record {
        act,
        device: Some(device),
        response: Some(&reply),
        exception: error,
        ..record
    });
    Some((reply, act))
}

/// `AA` 는 어떤 값과도 맞는 자리다.
fn matches(device: &DeviceConfig, wanted: &[u8]) -> bool {
    bcd::address(device, 6).is_ok_and(|own| own.iter().zip(wanted).all(|(own, wanted)| *wanted == 0xaa || own == wanted))
}

fn summary(control: u8, data: &[u8]) -> String {
    let id = || word(data).map(|id| format!(" {id:08X}")).unwrap_or_default();
    match control {
        0x08 => "set time".into(),
        0x11 => format!("read{}", id()),
        0x12 => format!("read more{}", id()),
        0x13 => "read address".into(),
        0x14 => format!("write{}", id()),
        _ => format!("function {control:02X}"),
    }
}

fn word(data: &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(..4)?.try_into().ok()?))
}

/// 응답의 제어 코드와 데이터, 또는 ERR
fn handle(bank: &mut Bank, own: &[u8], control: u8, data: &[u8]) -> Result<(u8, Vec<u8>), u8> {
    let id = || word(data).ok_or(OTHER);
    let head = data.get(..4).unwrap_or_default();
    match control {
        0x11 => {
            let frames = pages(read(bank, id()?)?);
            let more = if frames.len() > 1 { 0x20 } else { 0 };
            Ok((0x91 | more, [head, frames.first().ok_or(NO_DATA)?].concat()))
        }
        0x12 => {
            let id = id()?;
            let page = *data.get(4).ok_or(OTHER)?;
            let frames = pages(read(bank, id)?);
            let values = frames.get(usize::from(page)).filter(|_| page > 0).ok_or(NO_DATA)?;
            let more = if frames.len() > usize::from(page) + 1 { 0x20 } else { 0 };
            Ok((0x92 | more, [head, values, &[page]].concat()))
        }
        0x13 => Ok((0x93, own.to_vec())),
        0x14 => {
            // 데이터 표지 4, 비밀번호 4, 조작자 코드 4 다음이 값이다
            write(bank, id()?, data.get(12..).ok_or(OTHER)?)?;
            Ok((0x94, Vec::new()))
        }
        _ => Err(OTHER),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    Bcd(usize),
    /// 최대 수요: 값 3바이트와 발생 시각 5바이트
    Demand,
    /// 상태 워드. BCD 가 아니다
    Binary(usize),
    Text(usize),
}

impl Shape {
    /// 부록 A 의 데이터 형식. 표에 없는 표지는 항목의 타입을 따른다.
    fn of(id: u32, size: Option<usize>, point: &Point) -> Shape {
        if point.data_type == DataType::String {
            return Shape::Text(usize::from(point.length.unwrap_or(2)));
        }
        if let Some(size) = size {
            return Shape::Bcd(size);
        }
        let [group, kind, high, low] = id.to_be_bytes();
        match (group, kind, high, low) {
            (0x00, ..) => Shape::Bcd(4),
            (0x01, ..) => Shape::Demand,
            (0x02, 0x01 | 0x06..=0x0b, ..) => Shape::Bcd(2),
            (0x02, 0x02..=0x05, ..) => Shape::Bcd(3),
            (0x02, 0x80, 0x00, 0x01 | 0x03..=0x06) => Shape::Bcd(3),
            (0x02, 0x80, 0x00, 0x02 | 0x07..=0x09) => Shape::Bcd(2),
            (0x02, 0x80, 0x00, 0x0a) => Shape::Bcd(4),
            (0x04, 0x00, 0x01, 0x01) => Shape::Bcd(4),
            (0x04, 0x00, 0x01, 0x02) => Shape::Bcd(3),
            (0x04, 0x00, 0x04, 0x01 | 0x02) => Shape::Bcd(6),
            (0x04, 0x00, 0x05, _) => Shape::Binary(2),
            _ => Shape::Bcd(match point.data_type.bytes() {
                8 => 6,
                size => size.max(1),
            }),
        }
    }

    /// 배율 전의 정수를 데이터로
    fn encode_raw(self, raw: i128) -> Vec<u8> {
        match self {
            Shape::Bcd(size) => bcd::encode(raw, size),
            Shape::Demand => [bcd::encode(raw, 3), DEMAND_TIME.to_vec()].concat(),
            Shape::Binary(size) | Shape::Text(size) => raw.to_le_bytes().into_iter().take(size).collect(),
        }
    }

    fn encode_text(size: usize, text: &str) -> Vec<u8> {
        let mut bytes = text.as_bytes().to_vec();
        bytes.resize(size, 0);
        bytes.reverse();
        bytes
    }

    /// 데이터를 배율 전의 값으로. 길이나 숫자가 형식과 다르면 `None`
    fn decode(self, data: &[u8], point: &Point) -> Option<Value> {
        let digits = |data: &[u8]| {
            let signed = matches!(
                point.data_type,
                DataType::Int8 | DataType::Int16 | DataType::Int32 | DataType::Int64
            );
            let raw = if signed {
                bcd::decode_signed(data)
            } else {
                bcd::decode_unsigned(data)
            };
            raw.map(Value::from_i128)
        };
        match self {
            Shape::Text(size) if data.len() == size => {
                let text: Vec<u8> = data.iter().rev().copied().take_while(|byte| *byte != 0).collect();
                String::from_utf8(text).ok().map(Value::Text)
            }
            Shape::Bcd(size) if data.len() == size => digits(data),
            Shape::Demand if data.len() == 3 + DEMAND_TIME.len() => digits(&data[..3]),
            Shape::Binary(size) if data.len() == size => Some(Value::from_i128(
                data.iter().rev().fold(0, |sum, byte| sum << 8 | i128::from(*byte)),
            )),
            _ => None,
        }
    }

    fn encode(self, bank: &Bank, point: &Point) -> Option<Vec<u8>> {
        Some(match self {
            Shape::Text(size) => Self::encode_text(size, &bank.value(point).to_string()),
            _ => self.encode_raw(bcd::raw(bank, point)?),
        })
    }
}

/// 표지가 같은 항목 하나, 또는 `FF` 자리를 비운 채 맞는 항목 전부의 값
fn read(bank: &Bank, wanted: u32) -> Result<Vec<Vec<u8>>, u8> {
    let covers = |id: u32| {
        id.to_be_bytes()
            .iter()
            .zip(wanted.to_be_bytes())
            .all(|(own, wanted)| wanted == 0xff || *own == wanted)
    };
    let mut found: Vec<(u32, Vec<u8>)> = bank
        .map
        .points
        .iter()
        .filter_map(|point| {
            let (id, size) = identifier(&point.at).ok()?;
            covers(id).then_some(())?;
            Some((id, Shape::of(id, size, point).encode(bank, point)?))
        })
        .collect();
    found.sort_by_key(|(id, _)| *id);
    if found.is_empty() {
        return Err(NO_DATA);
    }
    Ok(found.into_iter().map(|(_, bytes)| bytes).collect())
}

/// 값을 쪼개지 않고 프레임 크기로 나눈다.
fn pages(values: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
    let mut pages: Vec<Vec<u8>> = Vec::new();
    for value in values {
        match pages.last_mut() {
            Some(page) if page.len() + value.len() <= MAX_VALUES => page.extend(value),
            _ => pages.push(value),
        }
    }
    pages
}

fn write(bank: &mut Bank, wanted: u32, data: &[u8]) -> Result<(), u8> {
    let (point, shape) = bank
        .map
        .points
        .iter()
        .find_map(|point| {
            let (id, size) = identifier(&point.at).ok()?;
            (id == wanted).then(|| (point.clone(), Shape::of(id, size, point)))
        })
        .ok_or(NO_DATA)?;
    if shape == Shape::Demand {
        return Err(NOT_ALLOWED);
    }
    let written = match shape.decode(data, &point).ok_or(OTHER)? {
        Value::Text(text) => bank.set(&point.name, &Value::Text(text)),
        raw => bcd::set_raw(bank, &point, raw.as_i128().ok_or(OTHER)?),
    };
    written.map_err(|fault| match fault {
        Fault::Unmapped => NO_DATA,
        Fault::ReadOnly => NOT_ALLOWED,
        Fault::Invalid => OTHER,
    })
}

/// 방송 시각 `ss mm hh DD MM YY`. 날짜(YYMMDDWW)와 시각(hhmmss) 항목이 있고 쓸 수 있으면 맞춘다.
fn set_clock(bank: &mut Bank, data: &[u8]) {
    let Some(parts) = data
        .iter()
        .map(|byte| bcd::decode_unsigned(&[*byte]))
        .collect::<Option<Vec<i128>>>()
    else {
        return;
    };
    let [second @ 0..=59, minute @ 0..=59, hour @ 0..=23, day @ 1..=31, month @ 1..=12, year] = parts[..] else {
        return;
    };
    let date = ((year * 100 + month) * 100 + day) * 100 + weekday(2000 + year, month, day);
    let time = (hour * 100 + minute) * 100 + second;
    for (id, value) in [(DATE, date), (TIME, time)] {
        let _ = write(bank, id, &bcd::encode(value, if id == DATE { 4 } else { 3 }));
    }
}

/// 0 은 일요일
fn weekday(year: i128, month: i128, day: i128) -> i128 {
    // 3월에 시작하는 해로 세면 윤일이 해의 끝에 온다(첼러의 공식)
    let (year, month) = if month < 3 { (year - 1, month + 12) } else { (year, month) };
    (day + 13 * (month + 1) / 5 + year + year / 4 - year / 100 + year / 400 + 6) % 7
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_cut_by_length_and_checksum() {
        // 읽기 02010100: 주소 000000000001
        let read = [0x68, 1, 0, 0, 0, 0, 0, 0x68, 0x11, 4, 0x33, 0x34, 0x34, 0x35, 0xb6, 0x16];
        assert_eq!(parse(&read), Step::Frame(16));
        assert_eq!(seal(&[1, 0, 0, 0, 0, 0], 0x11, &[0x00, 0x01, 0x01, 0x02]), read);
        for size in 1..16 {
            assert_eq!(parse(&read[..size]), Step::More, "{size}");
        }
        for (at, byte) in [(0, 0x69), (7, 0x67), (9, 201), (14, 0xb7), (15, 0x17)] {
            let mut bad = read;
            bad[at] = byte;
            assert_eq!(parse(&bad), Step::Bad, "{at}");
        }
    }

    #[test]
    fn identifiers_are_eight_hex_digits() {
        assert_eq!(
            identifier("0201ff00"),
            Err("FF reads a block; give each point its own identifier".into())
        );
        assert_eq!(identifier(" 0280000a "), Ok((0x0280_000a, None)));
        assert_eq!(identifier("04001234:3"), Ok((0x0400_1234, Some(3))));
        for bad in ["", "2010100", "0201010g", "02010100:0", "02010100:9", "+2010100"] {
            assert!(identifier(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn weekdays_match_the_calendar() {
        assert_eq!(weekday(2024, 2, 29), 4);
        assert_eq!(weekday(2026, 12, 29), 2);
        assert_eq!(weekday(2000, 1, 1), 6);
    }

    #[test]
    fn long_blocks_split_between_values() {
        let pages = pages(vec![vec![7; 4]; 100]);
        assert_eq!(pages.iter().map(Vec::len).collect::<Vec<_>>(), [192, 192, 16]);
    }
}
