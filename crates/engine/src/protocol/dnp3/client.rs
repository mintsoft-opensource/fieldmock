//! DNP3 주국. 항목마다 정적 객체를 읽고, 출력은 DIRECT OPERATE 로 쓴다. 접속은 `crate::client` 가 맡는다.

use fieldmock_core::{Point, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::app::{self, CON, CONFIRM, DIRECT_OPERATE, FIN, FIR, NO_FUNCTION, READ, RESPONSE};
use super::link::{self, Reassembler, Taken};
use crate::client::{Failure, io, mismatch};
use crate::workspace::DeviceConfig;

pub use app::{read_request, write_request};

/// 확인하지 않는 사용자 데이터를 보내는 주국의 링크 제어 바이트
const USER_DATA: u8 = 0xc4;
const UNSOLICITED: u8 = 130;

/// 종국과 겹치지 않는 주국 주소
fn master(outstation: u16) -> u16 {
    if outstation == 1 { 2 } else { 1 }
}

pub fn station(device: &DeviceConfig) -> u16 {
    device.number("address").unwrap_or(10.0) as u16
}

pub fn writable(at: &str) -> bool {
    app::parse(at).is_ok_and(|(kind, _)| kind.is_output())
}

/// `request` 는 기능 코드와 객체들이다. 응답의 객체들을 돌려준다. 보낸 바이트와 받은 바이트는 모두 남긴다.
pub async fn exchange(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    outstation: u16,
    id: u16,
    request: &[u8],
    sent: &mut Vec<u8>,
    received: &mut Vec<u8>,
) -> Result<Vec<u8>, Failure> {
    let own = master(outstation);
    let mut transport = 0;
    let mut frame = |fragment: &[u8]| -> Vec<u8> {
        let segments = link::segments(fragment, &mut transport);
        segments
            .iter()
            .flat_map(|segment| link::build(USER_DATA, outstation, own, segment))
            .collect()
    };
    let sequence = id as u8 & 0x0f;
    *sent = frame(&[&[FIR | FIN | sequence], request].concat());
    stream.write_all(sent).await.map_err(io)?;
    let mut reassembler = Reassembler::default();
    let mut buffer = Vec::new();
    let mut objects = Vec::new();
    loop {
        let reply = match link::take(&mut buffer) {
            Taken::More => {
                let mut part = [0u8; 1024];
                let count = stream.read(&mut part).await.map_err(io)?;
                if count == 0 {
                    return Err(Failure::Io("the connection was closed".into()));
                }
                buffer.extend(&part[..count]);
                continue;
            }
            Taken::Broken(_) => continue,
            Taken::Frame(reply) => reply,
        };
        // 종국이 보낸 1차 프레임만 본다
        if reply.source != outstation || reply.destination != own || reply.control & 0xc0 != 0x40 {
            continue;
        }
        let raw = reply.raw;
        let Some(fragment) = reassembler.push(&reply.data) else {
            received.extend(raw);
            continue;
        };
        let Some((&[control, function, _, refused], rest)) = fragment.split_first_chunk::<4>() else {
            return Err(mismatch());
        };
        if control & CON != 0 {
            let unsolicited = control & 0x10;
            stream
                .write_all(&frame(&[FIR | FIN | unsolicited | control & 0x0f, CONFIRM]))
                .await
                .map_err(io)?;
        }
        if function == UNSOLICITED || (objects.is_empty() && control & 0x0f != sequence) {
            received.clear();
            continue;
        }
        received.extend(raw);
        if function != RESPONSE {
            return Err(mismatch());
        }
        if refused & NO_FUNCTION != 0 {
            return Err(Failure::Exception(refused.into()));
        }
        objects.extend(rest);
        if control & FIN != 0 {
            return check(request, &objects, refused);
        }
    }
}

fn check(request: &[u8], objects: &[u8], refused: u8) -> Result<Vec<u8>, Failure> {
    // IIN2 의 앞 세 비트가 거절한 까닭이다
    if refused & 0x07 != 0 || objects.is_empty() {
        return Err(Failure::Unmapped);
    }
    match (request[0], objects.last()) {
        (READ, _) | (DIRECT_OPERATE, Some(0)) => Ok(objects.to_vec()),
        (_, status) => Err(Failure::Exception(status.copied().unwrap_or_default().into())),
    }
}

pub fn decode(objects: &[u8], point: &Point) -> Result<Value, Failure> {
    let value = app::value(objects, point).ok_or(Failure::Unmapped)?;
    value.map_err(|doubt| Failure::Status(doubt.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_marked_as_bad_is_not_shown() {
        let point: Point = serde_json::from_value(serde_json::json!({"name": "p", "at": "AI:0", "type": "int32"})).unwrap();
        let read = |flags: u8| decode(&[30, 1, 0, 0, 0, flags, 7, 0, 0, 0], &point);
        assert_eq!(read(0x01), Ok(Value::Int(7)));
        for (flags, name) in [(0x00, "OFFLINE"), (0x05, "COMM_LOST"), (0x21, "OVER_RANGE")] {
            assert_eq!(read(flags), Err(Failure::Status(name.into())));
        }
    }
}
