//! 체결 컨트롤러에 붙는 통합 시스템 쪽. 결과(MID 0061)는 체결이 있을 때만 오므로 구독해 두고 마지막 결과를 읽는다.
//! 접속을 지키고 결과를 확인하는 일은 소켓을 가진 태스크가 하고, 클라이언트는 그 태스크와 파이프로 이어진다.

use std::time::Duration;

use fieldmock_core::{Point, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream};
use tokio::net::TcpStream;
use tokio::time::{Instant, sleep, sleep_until};

use super::{HEADER, Kind, PARAMETER_SET, RESULT, length, message, parameter, parse};
use crate::client::{Failure, io, mismatch};

/// 컨트롤러는 15초 조용하면 접속을 끊는다 (5.28.1)
const KEEP_ALIVE: Duration = Duration::from_secs(8);
/// 유지 메시지의 답을 기다리는 시간
const SILENCE: Duration = Duration::from_secs(4);
/// 다음 체결을 기다리는 시간
const PATIENCE: Duration = Duration::from_secs(10);
/// `request` 가 끝까지 기다리는 시간
pub const LONGEST: Duration = Duration::from_secs(12);
pub const NOTHING_YET: &str = "no tightening result has arrived yet";

async fn next(stream: &mut (impl AsyncRead + Unpin), buffer: &mut Vec<u8>) -> std::io::Result<Vec<u8>> {
    loop {
        if let Some(head) = buffer.first_chunk() {
            let length = length(head).ok_or_else(|| std::io::Error::other("the message does not start with a length"))?;
            // 길이에는 끝의 NUL 이 들어가지 않는다
            if buffer.len() > length {
                return Ok(buffer.drain(..=length).collect());
            }
        }
        if stream.read_buf(buffer).await? == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
    }
}

fn mid(bytes: &[u8]) -> Option<u16> {
    parse(bytes.strip_suffix(&[0])?).map(|message| message.mid)
}

/// 거절(MID 0004)의 데이터는 거절한 MID 와 오류 번호 둘째 자리까지다
fn verdict(bytes: &[u8], asked: u16) -> Option<Result<(), Failure>> {
    let text = |range: std::ops::Range<usize>| std::str::from_utf8(bytes.get(range)?).ok()?.trim().parse::<u16>().ok();
    if text(HEADER..HEADER + 4) != Some(asked) {
        return None;
    }
    match mid(bytes)? {
        5 => Some(Ok(())),
        4 => Some(Err(Failure::Exception(text(HEADER + 4..HEADER + 6).unwrap_or(0)))),
        _ => None,
    }
}

/// 통신을 시작하고 결과를 구독한다. 파이프를 버리면 접속도 끊긴다
pub async fn open(mut stream: TcpStream) -> Result<DuplexStream, Failure> {
    let mut buffer = Vec::new();
    stream.write_all(&message(1, 1, "")).await.map_err(io)?;
    loop {
        let reply = next(&mut stream, &mut buffer).await.map_err(io)?;
        if mid(&reply) == Some(2) {
            break;
        }
        verdict(&reply, 1).transpose()?;
    }
    stream.write_all(&message(60, 1, "")).await.map_err(io)?;
    while verdict(&next(&mut stream, &mut buffer).await.map_err(io)?, 60)
        .transpose()?
        .is_none()
    {}
    let (near, far) = tokio::io::duplex(64 * 1024);
    tokio::spawn(keep(stream, far, buffer));
    Ok(near)
}

async fn keep(stream: TcpStream, pipe: DuplexStream, mut received: Vec<u8>) -> std::io::Result<()> {
    let (mut from_tool, mut to_tool) = stream.into_split();
    let (mut from_client, mut to_client) = tokio::io::split(pipe);
    let mut waiting = Vec::new();
    let mut last = message(61, 1, "");
    let mut spoke = Instant::now();
    let mut heard = Instant::now();
    loop {
        tokio::select! {
            frame = next(&mut from_tool, &mut received) => {
                let frame = frame?;
                heard = Instant::now();
                match mid(&frame) {
                    Some(61) => {
                        to_tool.write_all(&message(62, 1, "")).await?;
                        spoke = Instant::now();
                        last = frame;
                    }
                    Some(4 | 5) => to_client.write_all(&frame).await?,
                    _ => {}
                }
            }
            frame = next(&mut from_client, &mut waiting) => {
                let frame = frame?;
                if mid(&frame) == Some(61) {
                    to_client.write_all(&last).await?;
                } else {
                    to_tool.write_all(&frame).await?;
                    spoke = Instant::now();
                }
            }
            () = sleep_until(spoke + KEEP_ALIVE) => {
                // 케이블이 빠지면 접속은 한참 열려 있다. 지난번 유지 메시지에 답이 없으면 옛 결과를 보이지 않고 끊는다
                if heard.elapsed() > KEEP_ALIVE + SILENCE {
                    return Err(std::io::ErrorKind::TimedOut.into());
                }
                to_tool.write_all(&message(9999, 1, "")).await?;
                spoke = Instant::now();
            }
        }
    }
}

/// `request` 가 비어 있으면 마지막 결과를 받는다. 결과가 아직 없으면 빈 것을 돌려준다
pub async fn exchange(
    pipe: &mut (impl AsyncRead + AsyncWrite + Unpin),
    request: &[u8],
    sent: &mut Vec<u8>,
    received: &mut Vec<u8>,
) -> Result<Vec<u8>, Failure> {
    let mut buffer = Vec::new();
    if !request.is_empty() {
        pipe.write_all(request).await.map_err(io)?;
        *sent = request.to_vec();
        let asked = mid(request).ok_or_else(mismatch)?;
        loop {
            let reply = next(pipe, &mut buffer).await.map_err(io)?;
            if let Some(verdict) = verdict(&reply, asked) {
                *received = reply;
                return verdict.map(|()| Vec::new());
            }
        }
    }
    let start = Instant::now();
    loop {
        pipe.write_all(&message(61, 1, "")).await.map_err(io)?;
        let last = loop {
            let reply = next(pipe, &mut buffer).await.map_err(io)?;
            if mid(&reply) == Some(61) {
                break reply;
            }
        };
        if last.len() > HEADER + 1 {
            received.clone_from(&last);
            return Ok(last);
        }
        if start.elapsed() > PATIENCE {
            return Ok(Vec::new());
        }
        sleep(Duration::from_millis(50)).await;
    }
}

/// 컨트롤러가 받는 쓰기는 파라미터 세트를 고르는 것뿐이다
pub fn writable(at: &str) -> bool {
    at.trim() == PARAMETER_SET
}

pub fn select(value: &Value) -> Result<Vec<u8>, Failure> {
    let set = value.as_f64().filter(|set| (0.0..=999.0).contains(set) && set.fract() == 0.0);
    let set = set.ok_or_else(|| Failure::Io("a parameter set is a number from 0 to 999".into()))?;
    Ok(message(18, 1, &format!("{:03}", set as u16)))
}

pub fn value(result: &[u8], point: &Point) -> Result<Value, Failure> {
    if result.is_empty() {
        return Err(Failure::Io(NOTHING_YET.into()));
    }
    let wanted = parameter(point.at.trim()).ok_or(Failure::Unmapped)?;
    let start = HEADER + RESULT[..wanted - 1].iter().map(|(width, _, _)| width + 2).sum::<usize>();
    let (width, kind, _) = RESULT[wanted - 1];
    let field = result.get(start..start + 2 + width).ok_or_else(mismatch)?;
    let (id, data) = field.split_at(2);
    let text = |bytes| std::str::from_utf8(bytes).map_err(|_| mismatch());
    let (id, data) = (text(id)?, text(data)?);
    if id.parse() != Ok(wanted) {
        return Err(mismatch());
    }
    let data = data.trim();
    if kind == Kind::Text {
        return Ok(Value::Text(data.into()));
    }
    let number: u64 = data.parse().map_err(|_| Failure::WrongType)?;
    Ok(if kind == Kind::Hundredths {
        Value::Float(number as f64 / 100.0)
    } else {
        Value::Uint(number)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_that_starts_inside_a_character_is_refused() {
        let point = Point::tag("p", "0061.01", fieldmock_core::DataType::Uint16);
        let mut result = message(61, 1, &"0".repeat(300));
        result[HEADER..HEADER + 3].copy_from_slice("ࠀ".as_bytes());
        assert_eq!(value(&result, &point), Err(mismatch()));
    }
}
