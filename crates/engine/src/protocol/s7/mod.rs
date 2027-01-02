//! S7comm. TPKT(RFC 1006)·COTP(ISO 8073 클래스 0) 위에서 S7 PDU 를 주고받는다. PDU 처리는 `pdu`, 식별 정보는 `szl` 에 있다.

use std::net::SocketAddr;

use fieldmock_core::{DataType, Point};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::bank::Slot;
use crate::fault::{Kind, Want};
use crate::protocol::{Context, Endpoint, Field, Meta, Protocol, Record, Starting, Support, transport};

pub(crate) mod client;
mod pdu;
mod szl;

/// DB 는 번호가 곧 공간 번호다. 그 위의 번호는 DB 로 쓰지 않아 다른 영역에 쓴다.
const MAX_DB: u16 = 60999;
const INPUTS: u16 = 61001;
const OUTPUTS: u16 = 61002;
const FLAGS: u16 = 61003;

/// COTP 를 포함해 한 TPKT 에 받는 최대 길이. S7 PDU 는 960바이트를 넘지 않는다.
const MAX_FRAME: usize = 2048;

const SYNTAX: &str = "use DB1.DBX0.0, DB1.DBB0, DB1.DBW0, DB1.DBD0, M0.0, MB0, MW0, MD0, or the same with I and Q";

pub struct S7;

impl Protocol for S7 {
    fn meta(&self) -> Meta {
        Meta::new("s7", "Siemens S7comm", "s7", Support::Full)
            .tcp(102, 1102)
            .field(Field::number("pduSize", "Largest PDU", 480.0, 240.0, 960.0).help("The device agrees to this size or to a smaller one the client asks for"))
            .address("DB<n>.DBX<byte>.<bit> | DB<n>.DBB|DBW|DBD<byte> | M|I|Q<byte>.<bit> | MB|MW|MD|IB|IW|ID|QB|QW|QD<byte>. The point type sets the size", &["DB1.DBW0", "DB1.DBX4.0", "MW10", "M0.1", "QD4"])
            .note("ISO-on-TCP connect (any rack and slot), setup communication, read and write variables in DB, M, I and Q, CPU identification. A string point is a plain array of characters without the S7 STRING header. No timers, counters, clock, block transfer, or S7-1200/1500 optimised blocks")
            .faults(&Kind::ALL)
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        let address = Address::parse(&point.at).ok_or_else(|| format!("\"{}\" is not an S7 address; {SYNTAX}", point.at.trim()))?;
        let slot = Slot::byte(address.space, address.byte);
        if address.bit.is_none() && point.data_type == DataType::Bool {
            return Err("a bool point needs a bit address such as DB1.DBX0.0 or M0.0".into());
        }
        let slot = address.bit.map_or(slot, |bit| slot.bit_of(bit));
        if address.byte as usize + slot.cells(point) > 65536 {
            return Err("the point runs past byte 65535".into());
        }
        Ok(Some(slot))
    }

    /// 바이트 단위로 옮긴다. 비트 번호는 그대로다.
    fn shift(&self, at: &str, by: i64) -> Option<String> {
        let address = Address::parse(at)?;
        let byte = i64::from(address.byte).checked_add(by).filter(|byte| (0..=65535).contains(byte))?;
        let bit = address.bit.map(|bit| format!(".{bit}")).unwrap_or_default();
        Some(format!("{}{byte}{bit}", address.prefix))
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            let Endpoint::Tcp(address) = ctx.endpoint().clone() else {
                return Err(format!("S7comm cannot run on {}", ctx.endpoint()));
            };
            transport::listen(address, move |stream, peer| serve(stream, peer, ctx.clone())).await
        })
    }
}

struct Address {
    /// 바이트 번호 앞의 글자 (`DB1.DBW`)
    prefix: String,
    space: u16,
    byte: u32,
    bit: Option<u8>,
}

impl Address {
    fn parse(text: &str) -> Option<Address> {
        let text = text.trim().to_ascii_uppercase();
        let (space, rest, bits) = if let Some(rest) = text.strip_prefix("DB") {
            let (number, rest) = rest.split_once('.')?;
            let number = u16::try_from(digits(number)?).ok().filter(|number| (1..=MAX_DB).contains(number))?;
            (number, rest.strip_prefix("DB")?, "X")
        } else {
            let space = match text.get(..1)? {
                "I" => INPUTS,
                "Q" => OUTPUTS,
                "M" => FLAGS,
                _ => return None,
            };
            (space, text.get(1..)?, "")
        };
        let (rest, is_bit) = match rest.strip_prefix(['B', 'W', 'D']) {
            Some(rest) => (rest, false),
            None => (rest.strip_prefix(bits)?, true),
        };
        let (byte, bit) = match rest.split_once('.') {
            Some((byte, bit)) if is_bit => (byte, Some(u8::try_from(digits(bit)?).ok().filter(|bit| *bit < 8)?)),
            None if !is_bit => (rest, None),
            _ => return None,
        };
        Some(Address {
            prefix: text.get(..text.len() - rest.len())?.to_string(),
            space,
            byte: digits(byte).filter(|byte| *byte <= 65535)?,
            bit,
        })
    }
}

fn digits(text: &str) -> Option<u32> {
    text.bytes().all(|byte| byte.is_ascii_digit()).then(|| text.parse().ok())?
}

fn be16(bytes: &[u8], at: usize) -> Option<u16> {
    let pair = bytes.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes([pair[0], pair[1]]))
}

fn tpkt(body: &[u8]) -> Vec<u8> {
    [&[3, 0], &(body.len() as u16 + 4).to_be_bytes()[..], body].concat()
}

/// COTP 접속 요청(CR)에 대한 확인(CC)과, 합의한 TPDU 최대 길이
fn confirm(body: &[u8]) -> Option<(Vec<u8>, usize)> {
    let length = usize::from(*body.first()?) + 1;
    // 클래스 0 만 있다. 요청이 다른 클래스를 원해도 0 으로 답한다(ISO 8073 6.5.5)
    let source = body.get(4..6)?;
    let mut rest = body.get(7..length)?;
    let (mut limit, mut kept) = (usize::MAX, Vec::new());
    while let [code, size, tail @ ..] = rest {
        let value = tail.get(..usize::from(*size))?;
        match (code, value) {
            (0xc0, [size @ 7..=13]) => limit = 1 << size,
            (0xc1 | 0xc2, _) => {}
            _ => {
                rest = &tail[value.len()..];
                continue;
            }
        }
        kept.extend([*code, *size]);
        kept.extend(value);
        rest = &tail[value.len()..];
    }
    let head = [6 + kept.len() as u8, 0xd0, source[0], source[1], 0, 1, 0];
    Some((tpkt(&[&head[..], &kept].concat()), limit))
}

async fn serve(mut stream: TcpStream, peer: SocketAddr, ctx: Context) -> std::io::Result<()> {
    let mut limit = None;
    let mut session = pdu::Session::default();
    // 여러 DT 로 나뉘어 온 PDU
    let mut pending: Vec<u8> = Vec::new();
    let mut raw: Vec<u8> = Vec::new();
    loop {
        let mut head = [0u8; 4];
        stream.read_exact(&mut head).await?;
        let length = usize::from(u16::from_be_bytes([head[2], head[3]]));
        let malformed = |request: &[u8]| {
            ctx.log(Record {
                peer: peer.to_string(),
                request,
                problem: Some("malformed"),
                ..Record::default()
            })
        };
        if head[0] != 3 || !(7..=MAX_FRAME).contains(&length) {
            malformed(&head);
            return Ok(());
        }
        let mut body = vec![0; length - 4];
        stream.read_exact(&mut body).await?;
        raw.extend(head);
        raw.extend(&body);
        match (body.as_slice(), limit) {
            ([_, 0xe0, ..], None) => {
                let Some((reply, size)) = confirm(&body) else {
                    malformed(&raw);
                    return Ok(());
                };
                limit = Some(size);
                ctx.log(Record {
                    peer: peer.to_string(),
                    device: ctx.only(|device, _| device.id.clone()),
                    request: &raw,
                    response: Some(&reply),
                    unasked: true,
                    summary: "connect".into(),
                    ..Record::default()
                });
                stream.write_all(&reply).await?;
            }
            ([2, 0xf0, mark, data @ ..], Some(limit))
                if pending.len() + data.len() <= MAX_FRAME && (mark & 0x80 != 0 || !data.is_empty()) =>
            {
                pending.extend(data);
                if mark & 0x80 == 0 {
                    continue;
                }
                // 머리 10바이트 다음이 기능 번호다
                let want = match (pending.get(1), pending.get(10)) {
                    (Some(1), Some(4)) => Some(Want::Read),
                    (Some(1), Some(5)) => Some(Want::Write),
                    _ => None,
                };
                let answer = ctx.ask(
                    |_| true,
                    want,
                    |device, bank| (device.id.clone(), session.handle(device, bank, &pending)),
                );
                let Some(((device, answer), act)) = answer else { return Ok(()) };
                let Some(answer) = answer else {
                    malformed(&raw);
                    return Ok(());
                };
                let reply = split(&answer.reply, limit);
                ctx.log(Record {
                    peer: peer.to_string(),
                    device: Some(device),
                    request: &raw,
                    response: Some(&reply),
                    unasked: answer.summary.starts_with("setup communication"),
                    summary: answer.summary,
                    exception: answer.error,
                    act,
                    ..Record::default()
                });
                act.send(&mut stream, &reply).await?;
                pending.clear();
            }
            // 접속 해제 요청
            ([_, 0x80, ..], _) => return Ok(()),
            _ => {
                malformed(&raw);
                return Ok(());
            }
        }
        raw.clear();
    }
}

/// PDU 를 합의한 TPDU 길이에 맞는 DT 로 나눈다.
fn split(pdu: &[u8], limit: usize) -> Vec<u8> {
    let chunks = pdu.chunks(limit.min(MAX_FRAME) - 3);
    let last = chunks.len() - 1;
    chunks
        .enumerate()
        .flat_map(|(index, chunk)| tpkt(&[&[2, 0xf0, if index == last { 0x80 } else { 0 }], chunk].concat()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moving_an_address_keeps_its_area_size_and_bit() {
        let shift = |at, by| S7.shift(at, by);
        assert_eq!(shift("DB12.DBD8", 4).as_deref(), Some("DB12.DBD12"));
        assert_eq!(shift("DB1.DBX4.7", -4).as_deref(), Some("DB1.DBX0.7"));
        assert_eq!(shift("m10.1", 1).as_deref(), Some("M11.1"));
        assert_eq!(shift("QW2", 1).as_deref(), Some("QW3"));
        assert_eq!(shift("MW0", -1), None);
        assert_eq!(shift("MW65535", i64::MAX), None);
    }
}
