//! MEWTOCOL 클라이언트가 보내는 요청과 받은 응답. 접속은 `crate::client` 가 맡는다.

use super::{DATA, DT, FL, L, LD, R, SHORT, X, Y, bcc, seal};
use crate::bank::Slot;
use crate::client::{Failure, mismatch};

pub(crate) use super::LONG;

/// 머리와 국번, `$` 와 명령 2글자, BCC 2, CR
const AROUND: usize = 9;

pub fn read(slot: Slot, count: u16) -> String {
    command('R', slot, count, "")
}

pub fn write(slot: Slot, cells: &[u16]) -> String {
    let data: String = match slot.bit {
        Some(_) => cells.iter().map(|cell| if *cell == 0 { '0' } else { '1' }).collect(),
        None => cells.iter().map(|cell| format!("{:04X}", cell.swap_bytes())).collect(),
    };
    command('W', slot, cells.len() as u16, &data)
}

/// 국번을 뺀 요청. 길면 확장 머리 `<` 를 쓴다
fn command(verb: char, slot: Slot, count: u16, data: &str) -> String {
    let area = match slot.space {
        DT => 'D',
        LD => 'L',
        FL => 'F',
        X => 'X',
        Y => 'Y',
        R => 'R',
        L => 'L',
        _ => unreachable!("not a MEWTOCOL area"),
    };
    let (start, end) = (slot.offset, slot.offset + u32::from(count).max(1) - 1);
    let place = match slot.bit {
        Some(bit) => format!("CS{area}{start:03}{bit:X}"),
        None if [DT, LD, FL].contains(&slot.space) => format!("D{area}{start:05}{end:05}"),
        None => format!("CC{area}{start:04}{end:04}"),
    };
    let reply = usize::from(count) * 4;
    let long = AROUND + (place.len() + data.len()).max(reply) > SHORT;
    format!("{}#{verb}{place}{data}", if long { '<' } else { '%' })
}

pub fn frame(station: u8, command: &str) -> Vec<u8> {
    seal(&format!("{}{station:02}{}", &command[..1], &command[1..]))
}

/// 응답에서 명령 다음의 글자를 꺼낸다
pub fn answer(raw: &[u8], station: u8, command: &str) -> Result<String, Failure> {
    let text = std::str::from_utf8(raw).ok().filter(|text| text.is_ascii()).ok_or_else(mismatch)?;
    let text = text.strip_suffix('\r').filter(|text| text.len() >= 6).ok_or_else(mismatch)?;
    let (body, check) = text.split_at(text.len() - 2);
    if check != "**" && check != format!("{:02X}", bcc(body.as_bytes())) {
        return Err(Failure::Io("the reply has a wrong checksum".into()));
    }
    let rest = body.get(1..).and_then(|body| body.strip_prefix(&format!("{station:02}")));
    let rest = rest.ok_or_else(mismatch)?;
    if let Some(code) = rest.strip_prefix('!') {
        return Err(match code.parse() {
            Ok(DATA) => Failure::Unmapped,
            Ok(code) => Failure::Exception(code.into()),
            Err(_) => mismatch(),
        });
    }
    let data = rest.strip_prefix('$').and_then(|rest| rest.strip_prefix(&command[2..4]));
    data.map(String::from).ok_or_else(mismatch)
}

pub fn cells(data: &str, slot: Slot, count: u16) -> Result<Vec<u16>, Failure> {
    let cells: Option<Vec<u16>> = match (slot.bit, data) {
        (Some(_), "0") => Some(vec![0]),
        (Some(_), "1") => Some(vec![1]),
        (Some(_), _) => None,
        _ => data
            .as_bytes()
            .chunks(4)
            .map(|word| u16::from_str_radix(std::str::from_utf8(word).ok()?, 16).ok().map(u16::swap_bytes))
            .collect(),
    };
    cells
        .filter(|cells| cells.len() == usize::from(count) && (slot.bit.is_some() || data.len() == cells.len() * 4))
        .ok_or_else(|| Failure::Io("the reply has the wrong length".into()))
}
