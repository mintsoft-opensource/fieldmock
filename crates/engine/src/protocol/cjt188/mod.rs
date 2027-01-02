//! CJ/T 188-2004 수도·열·가스 계량기. 프레임은 `68 T A0..A6 C L DATA CS 16` 이고 DATA 는 `DI0 DI1 SER ...` 이다.

use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::AsyncWriteExt;

use fieldmock_core::{DataType, Point};

use super::dlt645::bcd;
use super::modbus::rtu::framing::{Framer, Item, Step, log_junk};
use super::transport::{Stream, serve_stream};
use super::{Context, Endpoint, Field, Meta, Protocol, Record, Starting, Support, endpoint_of};
use crate::bank::{Bank, Slot};
use crate::fault::{Act, Kind, Later, Want};
use crate::workspace::DeviceConfig;

pub(crate) mod client;

/// 데이터 영역의 최대 길이(읽기 응답 0x64)
const MAX_DATA: usize = 100;
const METERING: [u8; 2] = [0x1f, 0x90];
const ADDRESS: [u8; 2] = [0x0a, 0x81];
const CLOCK: [u8; 2] = [0x15, 0xa0];
const PRESET: [u8; 2] = [0x16, 0xa0];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    /// BCD 4바이트와 단위 코드 1바이트. 항목에 단위가 없으면 이 코드를 보낸다
    Amount(u8),
    Bcd(usize),
    Time,
    /// 상태 ST 2바이트. BCD 가 아니다
    Status,
}

const M3: u8 = 0x2c;
const KWH: u8 = 0x05;
const KW: u8 = 0x17;
const M3_PER_HOUR: u8 = 0x35;

/// 수도·가스: 누적 유량, 결산일 누적 유량, 시각, 상태
const FLOW_METER: &[Shape] = &[Shape::Amount(M3), Shape::Amount(M3), Shape::Time, Shape::Status];
/// 열량계: 결산일 열량, 열량, 열출력, 유량, 누적 유량, 공급·환수 온도, 가동 시간, 시각, 상태
const HEAT_METER: &[Shape] = &[
    Shape::Amount(KWH),
    Shape::Amount(KWH),
    Shape::Amount(KW),
    Shape::Amount(M3_PER_HOUR),
    Shape::Amount(M3),
    Shape::Bcd(3),
    Shape::Bcd(3),
    Shape::Bcd(3),
    Shape::Time,
    Shape::Status,
];

pub struct Cjt188;

impl Protocol for Cjt188 {
    fn meta(&self) -> Meta {
        Meta::new("cjt188", "CJ/T 188-2004", "cjt188", Support::Partial)
            .serial()
            .tcp(0, 5188)
            .multidrop()
            .field(Field::text("address", "Meter address", "00000000000001").help("Up to 14 decimal digits"))
            .field(
                Field::select("meterType", "Meter type", &["10", "11", "12", "13", "20", "21", "30", "40"])
                    .help("10-13 water, 20 heat, 21 cooling, 30 gas, 40 other"),
            )
            .address(
                "901F.<field>. Water, gas and other: 0 total flow, 1 settlement-day flow, 2 time, 3 status. Heat: 0 settlement-day heat, 1 heat, 2 power, 3 flow rate, 4 total flow, 5 supply and 6 return temperature, 7 hours, 8 time, 9 status",
                &["901F.0", "901F.1", "901F.3"],
            )
            .note("Read data (01) of 901F, read address (03) and write data (04) of the clock A015 and the total flow A016. Values are integers sent as BCD before scaling: scale 0.01 for flow, heat, power and temperature, 0.0001 for flow rate; time is YYYYMMDDhhmmss. Fields missing from the map read as 0 and a missing time as the UTC clock. No valve control and no 2018 edition. Not checked against an independent client; the layout of error replies is not confirmed either")
            .faults(&Kind::ALL)
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        field(&point.at).ok_or("write 901F. and a field number from 0 to 9, such as 901F.0")?;
        if matches!(
            point.data_type,
            DataType::Float32 | DataType::Float64 | DataType::String | DataType::Bool
        ) {
            return Err("values are sent as decimal digits; use an integer type with a scale".into());
        }
        Ok(None)
    }

    fn endpoint(&self, device: &DeviceConfig) -> Result<Endpoint, String> {
        bcd::address(device, 7)?;
        endpoint_of(&self.meta(), device)
    }

    fn station(&self, device: &DeviceConfig) -> String {
        bcd::station(device, 7)
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            let server = ctx.clone();
            serve_stream(&server, move |stream, peer| serve(stream, peer, ctx.clone())).await
        })
    }
}

fn field(at: &str) -> Option<usize> {
    let (id, field) = at.trim().split_once('.')?;
    let known = id.eq_ignore_ascii_case("901F") && field.len() == 1;
    known.then(|| field.parse().ok()).flatten()
}

/// 계량기 종류 코드. 16진수로 읽는다.
pub(crate) fn kind(device: &DeviceConfig) -> u8 {
    let code = device.number("meterType").unwrap_or(10.0) as u8;
    ((code / 10) << 4) | (code % 10)
}

impl Shape {
    fn size(self) -> usize {
        match self {
            Shape::Amount(_) => 5,
            Shape::Bcd(size) => size,
            Shape::Time => 7,
            Shape::Status => 2,
        }
    }
}

fn layout(kind: u8) -> &'static [Shape] {
    if kind >> 4 == 2 { HEAT_METER } else { FLOW_METER }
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
    if bytes.first() != Some(&0x68) {
        return Step::Bad;
    }
    let Some(length) = bytes.get(10).map(|length| usize::from(*length)) else {
        return Step::More;
    };
    if length > MAX_DATA {
        return Step::Bad;
    }
    match bytes.get(..length + 13) {
        None => Step::More,
        Some([body @ .., check, 0x16]) if sum(body) == *check => Step::Frame(length + 13),
        Some(_) => Step::Bad,
    }
}

fn sum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |sum, byte| sum.wrapping_add(*byte))
}

fn seal(kind: u8, address: &[u8], control: u8, data: &[u8]) -> Vec<u8> {
    let mut frame = [&[0x68, kind], address, &[control, data.len() as u8], data].concat();
    frame.extend([sum(&frame), 0x16]);
    frame
}

fn answer(ctx: &Context, peer: &str, frame: &[u8]) -> Option<(Vec<u8>, Act)> {
    let wanted = frame.get(1..9)?;
    let control = *frame.get(9)?;
    let data = frame.get(11..frame.len().saturating_sub(2))?;
    if control & 0x80 != 0 {
        // 같은 선에 있는 다른 계량기의 응답
        return None;
    }
    let mut record = Record {
        peer: peer.into(),
        request: frame,
        summary: summary(control, data),
        ..Record::default()
    };
    let answered = ctx.ask(
        |device| matches(device, wanted),
        match control {
            0x01 => Some(Want::Read),
            0x04 => Some(Want::Write),
            _ => None,
        },
        |device, bank| {
            let (kind, own) = (kind(device), bcd::address(device, 7).unwrap_or_default());
            let (reply, refused) = match handle(bank, kind, control, data) {
                Some(data) => (seal(kind, &own, control | 0x80, &data), None),
                None => {
                    // 오류 응답은 순번과 상태를 싣는다
                    let serial = data.get(2).copied().unwrap_or(0);
                    let status = status(bank, kind);
                    (
                        seal(kind, &own, control | 0xc0, &[&[serial], &status[..]].concat()),
                        Some(control | 0xc0),
                    )
                }
            };
            (device.id.clone(), reply, refused)
        },
    );
    let Some(((device, reply, refused), act)) = answered else {
        record.problem = Some("unknownUnit");
        ctx.log(record);
        return None;
    };
    ctx.log(Record {
        act,
        device: Some(device),
        response: Some(&reply),
        exception: refused,
        ..record
    });
    Some((reply, act))
}

/// 종류와 주소. `AA` 는 어떤 값과도 맞는 자리다.
fn matches(device: &DeviceConfig, wanted: &[u8]) -> bool {
    let Ok(address) = bcd::address(device, 7) else { return false };
    [kind(device)]
        .iter()
        .chain(&address)
        .zip(wanted)
        .all(|(own, wanted)| *wanted == 0xaa || own == wanted)
}

fn summary(control: u8, data: &[u8]) -> String {
    let id = match data {
        [low, high, ..] => format!(" {high:02X}{low:02X}"),
        _ => String::new(),
    };
    match control {
        0x01 => format!("read{id}"),
        0x03 => "read address".into(),
        0x04 => format!("write{id}"),
        _ => format!("function {control:02X}"),
    }
}

/// 응답의 데이터. 받아들일 수 없으면 `None`.
fn handle(bank: &mut Bank, kind: u8, control: u8, data: &[u8]) -> Option<Vec<u8>> {
    let (head, value) = data.split_at_checked(3)?;
    let id = head.get(..2)?;
    match control {
        0x01 if id == METERING && value.is_empty() => {
            // 이 종류의 항목이 하나도 없으면 읽을 자료가 없다
            (0..layout(kind).len()).find_map(|index| point(bank, index))?;
            let fields = layout(kind).iter().enumerate();
            Some(
                [head.to_vec()]
                    .into_iter()
                    .chain(fields.map(|(index, shape)| read(bank, index, *shape)))
                    .flatten()
                    .collect(),
            )
        }
        0x03 if id == ADDRESS && value.is_empty() => Some(head.to_vec()),
        0x04 if id == CLOCK && value.len() == 7 => {
            write(bank, layout(kind).iter().position(|shape| *shape == Shape::Time)?, value)?;
            Some(head.to_vec())
        }
        0x04 if id == PRESET && value.len() == 5 => {
            // 열량계의 누적 유량은 네 번째 칸이다. 단위는 바꾸지 않으므로 다르면 거부한다
            let index = if kind >> 4 == 2 { 4 } else { 0 };
            let (digits, unit) = value.split_at_checked(4)?;
            if unit != [unit_of(point(bank, index)?, M3)] {
                return None;
            }
            write(bank, index, digits)?;
            Some([head, &status(bank, kind)].concat())
        }
        _ => None,
    }
}

fn point(bank: &Bank, index: usize) -> Option<&Point> {
    bank.map.points.iter().find(|point| field(&point.at) == Some(index))
}

fn write(bank: &mut Bank, index: usize, digits: &[u8]) -> Option<()> {
    let point = point(bank, index)?.clone();
    bcd::set_raw(bank, &point, bcd::decode_unsigned(digits)?).ok()
}

fn read(bank: &Bank, index: usize, shape: Shape) -> Vec<u8> {
    let point = point(bank, index);
    let raw = point.and_then(|point| bcd::raw(bank, point));
    match shape {
        Shape::Amount(unit) => {
            let mut bytes = bcd::encode(raw.unwrap_or(0), 4);
            bytes.push(point.map_or(unit, |point| unit_of(point, unit)));
            bytes
        }
        Shape::Bcd(size) => bcd::encode(raw.unwrap_or(0), size),
        Shape::Time => bcd::encode(raw.unwrap_or_else(now), 7),
        Shape::Status => (raw.unwrap_or(0) as u16).to_le_bytes().to_vec(),
    }
}

fn status(bank: &Bank, kind: u8) -> Vec<u8> {
    read(bank, layout(kind).len() - 1, Shape::Status)
}

/// 항목에 적은 단위의 코드. 모르는 단위면 `default`.
fn unit_of(point: &Point, default: u8) -> u8 {
    code_of(&point.unit).unwrap_or(default)
}

const UNITS: [&str; 14] = ["Wh", "kWh", "MWh", "J", "kJ", "MJ", "GJ", "W", "kW", "MW", "L", "m3", "L/h", "m3/h"];

fn code_of(unit: &str) -> Option<u8> {
    Some(match unit.trim() {
        "Wh" => 0x02,
        "kWh" => KWH,
        "MWh" => 0x08,
        "J" => 0x01,
        "kJ" => 0x0b,
        "MJ" => 0x0e,
        "GJ" => 0x11,
        "W" => 0x14,
        "kW" => KW,
        "MW" => 0x1a,
        "L" => 0x29,
        "m3" | "m³" => M3,
        "L/h" => 0x32,
        "m3/h" | "m³/h" => M3_PER_HOUR,
        _ => return None,
    })
}

/// 지금 시각(UTC)을 `YYYYMMDDhhmmss` 로
fn now() -> i128 {
    let seconds = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_secs());
    stamp(seconds)
}

fn stamp(seconds: u64) -> i128 {
    let (mut days, rest) = (seconds / 86_400, seconds % 86_400);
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
    let date = (year * 100 + month) * 100 + days + 1;
    i128::from(((date * 100 + rest / 3600) * 100 + rest / 60 % 60) * 100 + rest % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_published_read_request_is_one_frame() {
        // 널리 인용되는 예: 냉수 계량기 78330011223344 의 901F 읽기
        let read = [
            0x68, 0x10, 0x44, 0x33, 0x22, 0x11, 0x00, 0x33, 0x78, 0x01, 0x03, 0x1f, 0x90, 0x00, 0x80, 0x16,
        ];
        assert_eq!(parse(&read), Step::Frame(16));
        assert_eq!(seal(0x10, &read[2..9], 0x01, &read[11..14]), read);
        for size in 1..16 {
            assert_eq!(parse(&read[..size]), Step::More, "{size}");
        }
        for (at, byte) in [(0, 0x69), (10, 101), (14, 0x81), (15, 0x17)] {
            let mut bad = read;
            bad[at] = byte;
            assert_eq!(parse(&bad), Step::Bad, "{at}");
        }
    }

    #[test]
    fn metering_data_has_the_standard_length() {
        let size = |layout: &[Shape]| layout.iter().map(|shape| shape.size()).sum::<usize>();
        // 표: 수도·가스 L=16H, 열량계 L=2EH (DI 2 와 SER 1 을 포함)
        assert_eq!((size(FLOW_METER) + 3, size(HEAT_METER) + 3), (0x16, 0x2e));
    }

    #[test]
    fn timestamps_match_the_calendar() {
        assert_eq!(stamp(0), 19_700_101_000_000);
        assert_eq!(stamp(951_827_696), 20_000_229_123_456);
        assert_eq!(stamp(1_735_689_599), 20_241_231_235_959);
    }
}
