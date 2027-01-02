//! Panasonic MEWTOCOL-COM. 요청은 `%01#RDD0010000101` + BCC + CR, 응답은 `%01$RD...` 또는 오류 `%01!61`.

use fieldmock_core::{DataType, Point, Value};
use tokio::io::AsyncWriteExt;

use super::modbus::rtu::framing::{Framer, Item, Step, log_junk};
use super::transport::{Stream, serve_stream};
use super::{Context, Meta, Protocol, Record, Starting, Support};
use crate::bank::{Bank, Fault, Slot};
use crate::fault::{Act, Kind, Later, Want};

pub(crate) mod client;

const DT: u16 = 1;
const LD: u16 = 2;
const FL: u16 = 3;
const X: u16 = 4;
const Y: u16 = 5;
const R: u16 = 6;
const L: u16 = 7;

/// 프레임의 최대 글자 수. `%` 는 보통, `<` 는 확장 머리다
const SHORT: usize = 118;
pub(crate) const LONG: usize = 2048;

const BCC: u8 = 40;
const FORMAT: u8 = 41;
const UNSUPPORTED: u8 = 42;
const DATA: u8 = 61;
const PROTECTED: u8 = 65;

/// RT 응답: 기종 03, 버전 10, 용량 16K, RUN, 링크 없음, 오류 없음, 자기진단 0
const STATUS: &str = "0310160100000000";

pub struct Mewtocol;

impl Protocol for Mewtocol {
    fn meta(&self) -> Meta {
        Meta::new("mewtocol", "Panasonic MEWTOCOL-COM", "mewtocol", Support::Partial)
            .serial()
            .tcp(0, 9094)
            .shared("Station", 1, 99)
            .address(
                "DT, LD or FL and a number; WR, WX, WY or WL and a contact word; R, X, Y or L and a contact (word and hex bit)",
                &["DT100", "R10A", "X0", "Y1F", "WR10"],
            )
            .order("CDAB")
            .note("RD, WD, RCS, WCS, RCC, WCC and RT with BCC, with % and < headers. RT always reports a PLC in RUN mode without errors. No timers, counters, monitoring or program transfer. Writes are not checked against an independent client")
            .faults(&Kind::ALL)
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        let place = place(&point.at)?;
        if point.data_type == DataType::Bool && place.bit.is_none() {
            return Err("a bool needs a contact such as R10A".into());
        }
        let slot = Slot::word(place.space, place.word);
        let slot = if place.space == X { slot.locked() } else { slot };
        Ok(Some(match place.bit {
            Some(bit) => slot.bit_of(bit),
            None => slot,
        }))
    }

    fn shift(&self, at: &str, by: i64) -> Option<String> {
        let old = place(at).ok()?;
        let moved = match old.bit {
            Some(bit) => {
                let contact = u32::try_from((i64::from(old.word) * 16 + i64::from(bit)).checked_add(by)?).ok()?;
                format!("{}{}{:X}", old.prefix, contact / 16, contact % 16)
            }
            None => format!("{}{}", old.prefix, u32::try_from(i64::from(old.word).checked_add(by)?).ok()?),
        };
        place(&moved).ok().map(|_| moved)
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            let server = ctx.clone();
            serve_stream(&server, move |stream, peer| serve(stream, peer, ctx.clone())).await
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Place {
    prefix: &'static str,
    space: u16,
    word: u32,
    bit: Option<u8>,
}

fn place(at: &str) -> Result<Place, String> {
    let at = at.trim().to_ascii_uppercase();
    let number = |digits: &str, max: u32| {
        let valid = !digits.is_empty() && digits.len() <= 5 && digits.bytes().all(|byte| byte.is_ascii_digit());
        valid.then(|| digits.parse().ok()).flatten().filter(|number: &u32| *number <= max)
    };
    for (prefix, space, max) in [
        ("DT", DT, 99_999),
        ("LD", LD, 99_999),
        ("FL", FL, 99_999),
        ("WX", X, 9999),
        ("WY", Y, 9999),
        ("WR", R, 9999),
        ("WL", L, 9999),
    ] {
        if let Some(word) = at.strip_prefix(prefix).and_then(|digits| number(digits, max)) {
            return Ok(Place {
                prefix,
                space,
                word,
                bit: None,
            });
        }
    }
    for (prefix, space) in [("X", X), ("Y", Y), ("R", R), ("L", L)] {
        let Some(contact) = at.strip_prefix(prefix) else { continue };
        let Some((split, last)) = contact.char_indices().last() else {
            continue;
        };
        let bit = last.to_digit(16).map(|bit| bit as u8);
        let word = if split == 0 { Some(0) } else { number(&contact[..split], 999) };
        if let (Some(word), Some(_)) = (word, bit) {
            return Ok(Place { prefix, space, word, bit });
        }
    }
    Err("write a data register (DT100, LD0, FL0), a contact word (WR10) or a contact with a hex bit (R10A, X0, Y1F)".into())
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
            Item::Junk(junk) => log_junk(&ctx, &peer, &junk),
            Item::Frame(frame) => {
                if let Some((reply, act)) = answer(&ctx, &peer, &frame) {
                    later.send(act, &mut stream, reply).await?;
                }
            }
        }
    }
}

/// 머리 글자에서 CR 까지
fn parse(bytes: &[u8]) -> Step {
    let max = match bytes.first() {
        Some(b'%') => SHORT,
        Some(b'<') => LONG,
        _ => return Step::Bad,
    };
    match bytes.iter().skip(1).position(|byte| matches!(byte, b'%' | b'<' | b'\r')) {
        Some(at) if at + 2 <= max && bytes.get(at + 1) == Some(&b'\r') => Step::Frame(at + 2),
        None if bytes.len() < max => Step::More,
        _ => Step::Bad,
    }
}

fn seal(text: &str) -> Vec<u8> {
    format!("{text}{:02X}\r", bcc(text.as_bytes())).into_bytes()
}

fn bcc(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |sum, byte| sum ^ byte)
}

fn answer(ctx: &Context, peer: &str, frame: &[u8]) -> Option<(Vec<u8>, Act)> {
    // 머리 1, 국번 2, `#`, 명령, BCC 2, CR
    let text = std::str::from_utf8(frame).ok().filter(|text| text.is_ascii() && text.len() >= 7);
    let parts = text.and_then(|text| {
        let body = text.strip_suffix('\r')?;
        let (body, check) = body.split_at(body.len() - 2);
        Some((body.get(..1)?, body.get(1..3)?, body.get(3..)?, body, check))
    });
    let Some((header, station, command, body, check)) = parts else {
        log_junk(ctx, peer, frame);
        return None;
    };
    if command.starts_with(['$', '!']) {
        // 같은 선에 있는 다른 PLC 의 응답
        return None;
    }
    let wanted = station
        .bytes()
        .all(|byte| byte.is_ascii_digit())
        .then(|| station.parse().ok())
        .flatten();
    let mut record = Record {
        peer: peer.into(),
        unit: wanted.unwrap_or(0),
        request: frame,
        summary: command.trim_start_matches('#').chars().take(40).collect(),
        ..Record::default()
    };
    let answered = ctx.ask(
        // EE 는 국번을 모를 때 쓰는, 직접 이어진 PLC 다
        |device| station == "EE" || wanted == Some(device.unit_id),
        match command.as_bytes() {
            [b'#', b'R', b'T', ..] => None,
            [b'#', b'R', ..] => Some(Want::Read),
            [b'#', b'W', ..] => Some(Want::Write),
            _ => None,
        },
        |device, bank| {
            let result = if check != "**" && check != format!("{:02X}", bcc(body.as_bytes())) {
                Err(BCC)
            } else {
                let limit = if header == "<" { LONG } else { SHORT };
                command
                    .strip_prefix('#')
                    .ok_or(FORMAT)
                    .and_then(|command| handle(bank, command, limit))
            };
            let start = format!("{header}{:02}", device.unit_id);
            let (reply, error) = match result {
                Ok(text) => (seal(&format!("{start}${text}")), None),
                Err(code) => (seal(&format!("{start}!{code:02}")), Some(code)),
            };
            (device.id.clone(), reply, error)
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

fn refuse(fault: Fault) -> u8 {
    match fault {
        Fault::ReadOnly => PROTECTED,
        Fault::Unmapped | Fault::Invalid => DATA,
    }
}

/// `command` 는 ASCII 다. 응답 본문이나 오류 코드를 돌려준다.
fn handle(bank: &mut Bank, command: &str, limit: usize) -> Result<String, u8> {
    let (name, rest) = command.split_at_checked(2).ok_or(FORMAT)?;
    match name {
        "RT" if rest.is_empty() => Ok(format!("RT{STATUS}")),
        "RT" => Err(FORMAT),
        "RD" | "WD" => {
            let (space, rest) = area(rest, &[('D', DT), ('L', LD), ('F', FL)])?;
            words(bank, name, space, 5, rest, limit)
        }
        "RC" | "WC" => match rest.split_at_checked(1).ok_or(FORMAT)? {
            ("C", rest) => {
                let (space, rest) = area(rest, &[('X', X), ('Y', Y), ('R', R), ('L', L)])?;
                words(bank, name, space, 4, rest, limit)
            }
            ("S", rest) => contact(bank, name, rest),
            _ => Err(UNSUPPORTED),
        },
        _ => Err(UNSUPPORTED),
    }
}

fn area<'a>(text: &'a str, areas: &[(char, u16)]) -> Result<(u16, &'a str), u8> {
    let first = text.chars().next().ok_or(FORMAT)?;
    let (_, space) = areas.iter().find(|(code, _)| *code == first).ok_or(DATA)?;
    Ok((*space, text.get(1..).unwrap_or_default()))
}

/// 시작·끝 번호(각 `digits` 자리)와, 쓰기면 워드마다 낮은 바이트가 앞인 16진수 4자리
fn words(bank: &mut Bank, name: &str, space: u16, digits: usize, rest: &str, limit: usize) -> Result<String, u8> {
    let number = |at: usize| -> Result<u32, u8> {
        let text = rest.get(at..at + digits).ok_or(FORMAT)?;
        if !text.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(FORMAT);
        }
        text.parse().map_err(|_| FORMAT)
    };
    let (start, end) = (number(0)?, number(digits)?);
    let count = end.checked_sub(start).ok_or(DATA)? as usize + 1;
    let data = rest.get(digits * 2..).unwrap_or_default();
    if name.starts_with('R') {
        if !data.is_empty() {
            return Err(FORMAT);
        }
        // 응답은 머리 1, 국번 2, `$RD` 3, BCC 2, CR 1 과 워드마다 4글자다
        if count > (limit - 9) / 4 {
            return Err(DATA);
        }
        let words = bank.read(space, start, count).map_err(refuse)?;
        let text: String = words.iter().map(|word| format!("{:04X}", word.swap_bytes())).collect();
        return Ok(format!("{name}{text}"));
    }
    if data.len() != count * 4 || !data.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(FORMAT);
    }
    let words = (0..count)
        .map(|index| {
            u16::from_str_radix(data.get(index * 4..index * 4 + 4)?, 16)
                .ok()
                .map(u16::swap_bytes)
        })
        .collect::<Option<Vec<u16>>>()
        .ok_or(FORMAT)?;
    bank.write(space, start, &words).map_err(refuse)?;
    Ok(name.into())
}

/// 접점 하나: 영역 1글자, 워드 3자리와 16진 비트 1자리, 쓰기면 `0` 이나 `1`
fn contact(bank: &mut Bank, name: &str, rest: &str) -> Result<String, u8> {
    let (space, rest) = area(rest, &[('X', X), ('Y', Y), ('R', R), ('L', L)])?;
    let (address, data) = rest.split_at_checked(4).ok_or(FORMAT)?;
    let (word, bit) = address.split_at(3);
    if !word.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(FORMAT);
    }
    let word: u32 = word.parse().map_err(|_| FORMAT)?;
    let bit = u8::from_str_radix(bit, 16).map_err(|_| FORMAT)?;
    if name == "RC" {
        if !data.is_empty() {
            return Err(FORMAT);
        }
        let cell = bank.read(space, word, 1).map_err(refuse)?.first().copied().unwrap_or(0);
        return Ok(format!("RC{}", cell >> bit & 1));
    }
    let on = match data {
        "0" => false,
        "1" => true,
        _ => return Err(FORMAT),
    };
    // 접점 항목이 있으면 그것만 쓴다. 같은 워드의 읽기 전용 접점이 막지 않는다
    let named = bank.map.points.iter().find(|point| {
        bank.slot(point)
            .is_some_and(|slot| (slot.space, slot.offset, slot.bit) == (space, word, Some(bit)))
    });
    if let Some(name) = named.map(|point| point.name.clone()) {
        bank.set(&name, &Value::Bool(on)).map_err(refuse)?;
    } else {
        let cell = bank.read(space, word, 1).map_err(refuse)?.first().copied().unwrap_or(0);
        let cell = if on { cell | 1 << bit } else { cell & !(1 << bit) };
        bank.write(space, word, &[cell]).map_err(refuse)?;
    }
    Ok("WC".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_name_registers_words_and_contacts() {
        let at = |text: &str| place(text).map(|place| (place.space, place.word, place.bit));
        assert_eq!(at("DT100"), Ok((DT, 100, None)));
        assert_eq!(at("ld5"), Ok((LD, 5, None)));
        assert_eq!(at("WR10"), Ok((R, 10, None)));
        assert_eq!(at("R10A"), Ok((R, 10, Some(10))));
        assert_eq!(at("X0"), Ok((X, 0, Some(0))));
        assert_eq!(at("Y1F"), Ok((Y, 1, Some(15))));
        assert_eq!(at("LD"), Ok((L, 0, Some(13))));
        for bad in ["", "DT", "DT-1", "DT100000", "R", "R10G", "R1000F", "RA0", "Z1", "R한"] {
            assert!(place(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn shifting_moves_registers_by_word_and_contacts_by_bit() {
        assert_eq!(Mewtocol.shift("DT100", 5).as_deref(), Some("DT105"));
        assert_eq!(Mewtocol.shift("R10F", 1).as_deref(), Some("R110"));
        assert_eq!(Mewtocol.shift("X0", -1), None);
        assert_eq!(Mewtocol.shift("DT99999", 1), None);
        assert_eq!(Mewtocol.shift("DT1", i64::MAX), None);
    }

    #[test]
    fn frames_end_at_cr_and_restart_at_a_header() {
        assert_eq!(parse(b"%01#RT**\r%"), Step::Frame(9));
        assert_eq!(parse(b"%01#RT"), Step::More);
        assert_eq!(parse(b"%01#%01#RT**\r"), Step::Bad);
        assert_eq!(parse(&[b"%".as_slice(), &[b'0'; 200]].concat()), Step::Bad);
        assert_eq!(parse(&[b"<".as_slice(), &[b'0'; 200]].concat()), Step::More);
        assert_eq!(parse(&[b"<".as_slice(), &[b'0'; 2048]].concat()), Step::Bad);
    }
}
