//! BACnet/IP 클라이언트가 보내는 요청과 받은 응답. 소켓은 `crate::client` 가 맡는다.

use fieldmock_core::{Point, Value};
use tokio::io::{AsyncRead, AsyncReadExt};

use super::service::{self, INVALID_DATA_TYPE, MAX_APDU, Shape, UNKNOWN_OBJECT, UNKNOWN_PROPERTY, commandable, object_id, parse};
use super::tags::{self, Reader, Tag};
use super::{BVLL, ORIGINAL_UNICAST, Unwrapped, unwrap};
use crate::client::{Failure, io, mismatch};
use crate::protocol::iec104::widen;

const READ_PROPERTY: u8 = 12;
const WRITE_PROPERTY: u8 = 15;
const PRESENT_VALUE: u32 = 85;

/// 입력 객체에는 쓸 수 없다
pub fn writable(at: &str) -> bool {
    parse(at).is_ok_and(|(kind, _)| commandable(kind))
}

/// 서비스 번호 다음에 그 서비스의 인자가 온다
fn request(service: u8, at: &str) -> Result<(Vec<u8>, Shape), Failure> {
    let (kind, instance) = parse(at).map_err(Failure::Io)?;
    let mut out = vec![service];
    tags::context(&mut out, 0, &object_id(kind.code, instance).to_be_bytes());
    tags::context_unsigned(&mut out, 1, PRESENT_VALUE);
    Ok((out, kind.shape))
}

pub fn read(at: &str) -> Result<Vec<u8>, Failure> {
    Ok(request(READ_PROPERTY, at)?.0)
}

/// 우선순위를 적지 않으므로 기기는 가장 낮은 16 으로 받는다
pub fn write(at: &str, value: &Value) -> Result<Vec<u8>, Failure> {
    let (mut out, shape) = request(WRITE_PROPERTY, at)?;
    let value = value.as_f64().unwrap_or(0.0);
    tags::open(&mut out, 3);
    match shape {
        Shape::Analog => tags::put_real(&mut out, value as f32),
        Shape::Binary => tags::put_enumerated(&mut out, u32::from(value != 0.0)),
        Shape::Multistate => tags::put_unsigned(&mut out, value as u32),
    }
    tags::close(&mut out, 3);
    Ok(out)
}

pub fn frame(id: u8, request: &[u8]) -> Vec<u8> {
    let size = (request.len() + 9) as u16;
    // 응답을 기다린다는 표시, 나누지 않은 요청, 받을 수 있는 가장 큰 APDU
    [&[BVLL, ORIGINAL_UNICAST][..], &size.to_be_bytes(), &[1, 4, 0, 5, id], request].concat()
}

/// 우리 요청의 응답이 올 때까지 데이터그램을 받는다. 늦게 온 응답과 방송은 건너뛴다.
pub async fn answer(stream: &mut (impl AsyncRead + Unpin), id: u8, request: &[u8], raw: &mut Vec<u8>) -> Result<Vec<u8>, Failure> {
    let mut buffer = [0u8; MAX_APDU + 64];
    loop {
        let size = stream.read(&mut buffer).await.map_err(io)?;
        let datagram = &buffer[..size];
        let Some(Unwrapped::Apdu(_, apdu)) = unwrap(datagram) else {
            continue;
        };
        let ours = matches!(apdu, [first, invoke, ..] if (2..=7).contains(&(first >> 4)) && *invoke == id);
        if ours {
            *raw = datagram.to_vec();
            return check(apdu, request[0]);
        }
    }
}

fn check(apdu: &[u8], service: u8) -> Result<Vec<u8>, Failure> {
    match apdu {
        [0x20, _, found] if *found == service => Ok(Vec::new()),
        [0x30, _, found, data @ ..] if *found == service => Ok(data.to_vec()),
        [0x50, _, found, rest @ ..] if *found == service => {
            let mut reader = Reader(rest);
            let mut next = || match reader.next() {
                Some(Tag::Application(9, content)) => tags::unsigned(content).ok_or_else(mismatch),
                _ => Err(mismatch()),
            };
            let (class, code) = (next()?, next()?);
            let refusal = service::Failure {
                class: class as u8,
                code: code as u8,
            };
            Err(match refusal {
                UNKNOWN_OBJECT | UNKNOWN_PROPERTY => Failure::Unmapped,
                INVALID_DATA_TYPE => Failure::WrongType,
                _ => Failure::Exception(code as u16),
            })
        }
        [first, _, reason, ..] if matches!(first >> 4, 6 | 7) => Err(Failure::Exception(u16::from(*reason))),
        _ => Err(mismatch()),
    }
}

/// ReadProperty 응답에서 값 하나를 꺼낸다
pub fn value(reply: &[u8], point: &Point) -> Result<Value, Failure> {
    let (kind, instance) = parse(&point.at).map_err(Failure::Io)?;
    let mut reader = Reader(reply);
    let id = reader.context(0).and_then(tags::unsigned);
    let property = reader.context(1).and_then(tags::unsigned);
    if id != Some(object_id(kind.code, instance)) || property != Some(PRESENT_VALUE) || reader.expect(Tag::Open(3)).is_none() {
        return Err(mismatch());
    }
    match (kind.shape, reader.next().ok_or_else(mismatch)?) {
        (Shape::Analog, Tag::Application(4, content)) => {
            let bytes = content.try_into().map_err(|_| mismatch())?;
            Ok(Value::Float(widen(f32::from_be_bytes(bytes))))
        }
        (Shape::Binary, Tag::Application(9, content)) => Ok(Value::Bool(tags::unsigned(content) == Some(1))),
        (Shape::Multistate, Tag::Application(2, content)) => {
            tags::unsigned(content).map(|state| Value::Int(state.into())).ok_or_else(mismatch)
        }
        _ => Err(Failure::WrongType),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 바이트는 ASHRAE 135 부속서 F 의 예와 같은 배치다
    #[test]
    fn requests_follow_the_standard() {
        let read = frame(1, &read("AI:5").unwrap());
        assert_eq!(read, [0x81, 0x0a, 0, 17, 1, 4, 0, 5, 1, 12, 0x0c, 0, 0, 0, 5, 0x19, 85]);
        let write = write("AV:1", &Value::Float(180.0)).unwrap();
        assert_eq!(write, [15, 0x0c, 0, 0x80, 0, 1, 0x19, 85, 0x3e, 0x44, 0x43, 0x34, 0, 0, 0x3f]);
    }

    #[test]
    fn refusals_say_why() {
        for (apdu, wanted) in [
            (&[0x50, 1, 12, 0x91, 1, 0x91, 31][..], Failure::Unmapped),
            (&[0x50, 1, 12, 0x91, 2, 0x91, 9], Failure::WrongType),
            (&[0x50, 1, 12, 0x91, 2, 0x91, 40], Failure::Exception(40)),
            (&[0x60, 1, 9], Failure::Exception(9)),
            (&[0x71, 1, 4], Failure::Exception(4)),
            (&[0x50, 1, 12, 0x91], mismatch()),
            (&[0x20, 1, 15], mismatch()),
        ] {
            assert_eq!(check(apdu, READ_PROPERTY), Err(wanted), "{apdu:02X?}");
        }
    }
}
