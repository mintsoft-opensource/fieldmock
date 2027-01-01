//! IEC 61850 의 MMS 클라이언트. 속성 하나씩 읽고 쓴다. 소켓은 `crate::client` 가 맡는다.

use fieldmock_core::{Point, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::MAX_PDU;
use super::ber::{find, group, int, items, only, read_int, take, tlv};
use super::mms::{NON_EXISTENT, TYPE_INCONSISTENT};
use super::model::{self, Kind};
use super::osi::{ACSE, BER, MMS, put, tpkt, unit, user_data, wrap};
use crate::client::{Failure, io, mismatch};

/// 문맥 번호. 1 은 ACSE, 3 은 MMS
const ASSOCIATION: i128 = 1;
const MESSAGES: i128 = 3;

/// COTP 접속, 세션·표현·ACSE 연결과 MMS Initiate
pub async fn open(stream: &mut (impl AsyncRead + AsyncWrite + Unpin)) -> Result<(), Failure> {
    // CR: 내 번호 1, 클래스 0, 조각 8192, TSAP 0001 → 0001
    let request = tpkt(&[17, 0xe0, 0, 0, 0, 1, 0, 0xc0, 1, 0x0d, 0xc1, 2, 0, 1, 0xc2, 2, 0, 1]);
    stream.write_all(&request).await.map_err(io)?;
    let confirm = packet(stream, &mut Vec::new()).await?;
    if confirm.get(1).is_none_or(|code| code & 0xf0 != 0xd0) {
        return Err(refused());
    }
    stream.write_all(&data(&associate())).await.map_err(io)?;
    let accept = message(stream, &mut Vec::new()).await?;
    accepted(&accept).ok_or_else(refused)
}

fn refused() -> Failure {
    Failure::Io("the server refused the MMS association".into())
}

fn associate() -> Vec<u8> {
    let detail = [
        int(0x80, 1),
        tlv(0x81, &[5, 0xf1, 0]),
        // 클라이언트가 쓰는 서비스: read, write 와 연결을 마치는 conclude
        tlv(0x82, &[3, 0x0c, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10]),
    ];
    let initiate = [int(0x80, 65000), int(0x81, 1), int(0x82, 1), int(0x83, 10), group(0xa4, &detail)];
    let information = group(0x28, &[int(2, MESSAGES), tlv(0xa0, &group(0xa8, &initiate))]);
    let aarq = group(0x60, &[tlv(0xa1, &tlv(6, MMS[1])), tlv(0xbe, &information)]);
    let context = |id, name: &[u8]| group(0x30, &[int(2, id), tlv(6, name), tlv(0x30, &tlv(6, BER))]);
    let contexts = [context(ASSOCIATION, ACSE), context(MESSAGES, MMS[0])];
    let normal = [
        tlv(0x81, &[0, 0, 0, 1]),
        tlv(0x82, &[0, 0, 0, 1]),
        group(0xa4, &contexts),
        wrap(ASSOCIATION, &aarq),
    ];
    let present = group(0x31, &[tlv(0xa0, &[0x80, 1, 1]), group(0xa2, &normal)]);
    // 버전 2, 양방향, 세션 선택자 0001 → 0001
    let head = [5, 6, 0x13, 1, 0, 0x16, 1, 2, 0x14, 2, 0, 2, 0x33, 2, 0, 1, 0x34, 2, 0, 1];
    put(0x0d, &[&head[..], &put(0xc1, &present)].concat())
}

/// 세션 ACCEPT 안의 표현 응답이 연결을 받아들였는가
fn accepted(message: &[u8]) -> Option<()> {
    let (_, mut rest) = unit(&mut &*message).filter(|(kind, _)| *kind == 0x0e)?;
    loop {
        let (code, content) = unit(&mut rest)?;
        if code == 0xc1 {
            let fields = items(only(content, 0x31)?)?;
            let normal = items(find(&fields, 0xa2)?)?;
            let (_, aare) = user_data(find(&normal, 0x61)?)?;
            let aare = items(only(aare, 0x61)?)?;
            return (only(find(&aare, 0xa2)?, 2)? == [0]).then_some(());
        }
    }
}

fn data(message: &[u8]) -> Vec<u8> {
    tpkt(&[&[2, 0xf0, 0x80], message].concat())
}

async fn packet(stream: &mut (impl AsyncRead + Unpin), raw: &mut Vec<u8>) -> Result<Vec<u8>, Failure> {
    let mut head = [0u8; 4];
    stream.read_exact(&mut head).await.map_err(io)?;
    let size = usize::from(u16::from_be_bytes([head[2], head[3]]));
    if head[0] != 3 || size < 7 {
        return Err(mismatch());
    }
    let mut packet = vec![0; size - 4];
    stream.read_exact(&mut packet).await.map_err(io)?;
    raw.extend(head);
    raw.extend(&packet);
    Ok(packet)
}

/// COTP 조각을 모아 세션 메시지 하나로
async fn message(stream: &mut (impl AsyncRead + Unpin), raw: &mut Vec<u8>) -> Result<Vec<u8>, Failure> {
    let mut message = Vec::new();
    loop {
        let packet = packet(stream, raw).await?;
        let [2, 0xf0, number, part @ ..] = &packet[..] else {
            return Err(Failure::Io("the connection was closed".into()));
        };
        message.extend(part);
        if number & 0x80 != 0 {
            return Ok(message);
        }
        if message.len() > MAX_PDU + 1024 {
            return Err(mismatch());
        }
    }
}

struct Place {
    domain: String,
    item: String,
    kind: Kind,
}

fn place(point: &Point, ied: &str) -> Result<Place, String> {
    let address = model::parse(&point.at)?;
    Ok(Place {
        domain: format!("{ied}{}", address.device),
        item: address.path.join("$"),
        kind: model::kind(&address.path, point),
    })
}

/// 이 항목의 자리에 담기지 않아 다른 값으로 바뀔 값이면 이유를 돌려준다
pub fn fits(point: &Point, value: &Value) -> Result<(), String> {
    let kind = model::kind(&model::parse(&point.at)?.path, point);
    let whole = value.as_i128().unwrap_or(0);
    let (place, most) = match kind {
        Kind::Text(_) if value.to_string().chars().any(|letter| !(' '..='~').contains(&letter)) => {
            return Err(format!("{}: only ASCII letters, digits and symbols can be written", point.name));
        }
        Kind::Position => ("position", 3),
        Kind::Quality => ("quality", 0x1fff),
        _ => return Ok(()),
    };
    if (0..=most).contains(&whole) {
        Ok(())
    } else {
        Err(format!("{}: \"{value}\" does not fit in {place}", point.name))
    }
}

/// 서비스와 그 내용. 요청 번호는 `exchange` 가 붙인다
pub fn request(point: &Point, ied: &str, value: Option<&Value>) -> Result<Vec<u8>, String> {
    let Place { domain, item, kind } = place(point, ied)?;
    let name = group(0xa1, &[tlv(0x1a, domain.as_bytes()), tlv(0x1a, item.as_bytes())]);
    let list = tlv(0xa0, &tlv(0x30, &tlv(0xa0, &name)));
    Ok(match value {
        None => tlv(0xa4, &tlv(0xa1, &list)),
        Some(value) => group(0xa5, &[list, tlv(0xa0, &kind.encode(value))]),
    })
}

/// 응답의 결과 하나: 읽기면 `Data`, 쓰기면 빈 성공 표시
pub async fn exchange(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    id: u16,
    service: &[u8],
    sent: &mut Vec<u8>,
    received: &mut Vec<u8>,
) -> Result<Vec<u8>, Failure> {
    let pdu = group(0xa0, &[int(2, id.into()), service.to_vec()]);
    *sent = data(&[&[1, 0, 1, 0][..], &wrap(MESSAGES, &pdu)].concat());
    stream.write_all(sent).await.map_err(io)?;
    loop {
        received.clear();
        let message = message(stream, received).await?;
        if let Some(result) = answer(&message, id, service[0]).ok_or_else(mismatch)? {
            return result;
        }
    }
}

type Found = Option<Result<Vec<u8>, Failure>>;

/// 이 요청의 응답이 아니면(보고 등) 안쪽이 `None` 이다
fn answer(message: &[u8], id: u16, service: u8) -> Option<Found> {
    let (_, pdu) = user_data(only(message.strip_prefix(&[1, 0, 1, 0])?, 0x61)?)?;
    let (tag, body) = take(&mut &*pdu)?;
    let fields = items(body)?;
    let mine = |tag| find(&fields, tag).and_then(read_int) == Some(id.into());
    Some(match tag {
        0xa1 if mine(2) => {
            let done = items(find(&fields, service.into())?)?;
            // 읽기의 결과는 목록 안에, 쓰기의 결과는 바로 있다
            let results = if service == 0xa4 { items(find(&done, 0xa1)?)? } else { done };
            let (tag, content) = *results.first()?;
            Some(match (tag, content) {
                (0x80, [code]) => Err(match *code {
                    NON_EXISTENT => Failure::Unmapped,
                    TYPE_INCONSISTENT => Failure::WrongType,
                    code => Failure::Exception(code.into()),
                }),
                (tag, content) => Ok(tlv(u8::try_from(tag).ok()?, content)),
            })
        }
        0xa2 if mine(0x80) => {
            let class = items(find(&fields, 0xa2)?)?;
            let (class, code) = *items(find(&class, 0xa0)?)?.first()?;
            Some(Err(match (class, code) {
                // access: 없는 도메인이나 이름
                (0x87, [2]) => Failure::Unmapped,
                (_, code) => Failure::Exception(code.last().copied().unwrap_or(0).into()),
            }))
        }
        0xa4 if mine(0x80) => Some(Err(Failure::Io("the server rejected the MMS request".into()))),
        _ => None,
    })
}

pub fn value(data: &[u8], point: &Point) -> Result<Value, Failure> {
    let (tag, content) = take(&mut &*data).ok_or_else(mismatch)?;
    let path = model::parse(&point.at).map_err(Failure::Io)?.path;
    let kind = model::kind(&path, point);
    // 열거형과 계수기는 서버마다 부호 있는 정수나 없는 정수로 준다
    let whole = matches!(kind, Kind::Int(_) | Kind::Uint(_)) && matches!(tag, 0x85 | 0x86);
    let value = match (kind, tag) {
        _ if whole => read_int(content).map(Value::from_i128),
        // MMSString 은 UTF-8 이다
        (Kind::Text(_), 0x90) => String::from_utf8(content.to_vec()).ok().map(Value::Text),
        _ => kind.decode(tag, content),
    };
    value.ok_or(Failure::WrongType)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_that_would_change_on_the_way_is_refused() {
        let point = |at: &str, kind: &str| -> Point {
            serde_json::from_value(serde_json::json!({"name": "p", "at": at, "type": kind, "length": 20})).unwrap()
        };
        let label = point("LD0/LLN0.NamPlt.vendor[DC]", "string");
        assert!(fits(&label, &Value::Text("Pump 1".into())).is_ok());
        assert!(fits(&label, &Value::Text("펌프1".into())).is_err());
        let switch = point("LD0/XCBR1.Pos.stVal[ST]", "uint8");
        assert!(fits(&switch, &Value::Int(2)).is_ok() && fits(&switch, &Value::Int(5)).is_err());
    }
}
