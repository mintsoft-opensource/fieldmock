//! IEC 60870-5-104 제어국. 감시 항목은 읽기 명령(C_RD_NA_1)으로 읽고, 명령 항목은 바로 실행으로 보낸다.
//!
//! 규격은 접속해 있는 동안 시험 프레임에 답하고 받은 것을 확인하라고 하므로, 소켓은 뒤에서 도는 태스크가 가진다.
//! 클라이언트는 그 태스크와 파이프로 이어지고, 파이프에는 보낸 프레임과 자발 전송이 아닌 ASDU 만 지나간다.

use fieldmock_core::{Point, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream};
use tokio::net::TcpStream;

use super::asdu::{self, UNKNOWN_OBJECT};
use super::link::{self, START, STARTDT_ACT, STARTDT_CON, TESTFR_ACT, TESTFR_CON};
use crate::client::{Failure, io};

pub use asdu::read_request;

/// 자발 전송처럼 묻지 않아도 오는 전송 원인: 주기, 배경 조사, 자발, 초기화 끝, 원격·현장 명령의 귀환 정보
const UNASKED: [u8; 6] = [1, 2, 3, 4, 11, 12];

/// 명령 항목은 쓰기만, 나머지는 읽기만 된다
pub fn is_command(at: &str) -> bool {
    asdu::parse(at).is_ok_and(|(kind, _)| kind.command)
}

fn control(kind: u8) -> [u8; 6] {
    [START, 4, kind, 0, 0, 0]
}

async fn next(stream: &mut (impl AsyncRead + Unpin), buffer: &mut Vec<u8>) -> std::io::Result<Vec<u8>> {
    loop {
        match link::next_size(buffer) {
            Ok(Some(size)) => return Ok(buffer.drain(..size).collect()),
            Ok(None) => {}
            Err(broken) => return Err(std::io::Error::other(broken.0)),
        }
        // 다 받지 못하고 그만두어도 받은 만큼은 `buffer` 에 남는다
        if stream.read_buf(buffer).await? == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
    }
}

/// 전송을 시작하고, 접속을 지키는 태스크로 이어지는 파이프를 돌려준다. 파이프를 버리면 접속도 끊긴다.
pub async fn open(mut stream: TcpStream) -> Result<DuplexStream, Failure> {
    stream.write_all(&control(STARTDT_ACT)).await.map_err(io)?;
    let mut buffer = Vec::new();
    while next(&mut stream, &mut buffer).await.map_err(io)?[2] != STARTDT_CON {}
    let (near, far) = tokio::io::duplex(64 * 1024);
    tokio::spawn(keep(stream, far, buffer));
    Ok(near)
}

async fn keep(stream: TcpStream, pipe: DuplexStream, mut received: Vec<u8>) -> std::io::Result<()> {
    let (mut from_device, mut to_device) = stream.into_split();
    let (mut from_client, mut to_client) = tokio::io::split(pipe);
    let mut waiting = Vec::new();
    // 제어 필드에는 순번이 한 칸 왼쪽으로 밀려 들어간다
    let (mut sent, mut expected) = (0u16, 0u16);
    loop {
        tokio::select! {
            frame = next(&mut from_device, &mut received) => {
                let frame = frame?;
                match frame[2] {
                    TESTFR_ACT => to_device.write_all(&control(TESTFR_CON)).await?,
                    kind if kind & 1 == 0 => {
                        expected = u16::from_le_bytes([frame[2], frame[3]]).wrapping_add(2);
                        let [low, high] = expected.to_le_bytes();
                        to_device.write_all(&[START, 4, 1, 0, low, high]).await?;
                        if frame.get(8).is_some_and(|cause| !UNASKED.contains(&(cause & 0x3f))) {
                            to_client.write_all(&frame).await?;
                        }
                    }
                    _ => {}
                }
            }
            asdu = next(&mut from_client, &mut waiting) => {
                // 클라이언트는 순번 자리를 비워 보낸다
                let mut frame = asdu?;
                frame[2..4].copy_from_slice(&sent.to_le_bytes());
                frame[4..6].copy_from_slice(&expected.to_le_bytes());
                sent = sent.wrapping_add(2);
                to_client.write_all(&frame).await?;
                to_device.write_all(&frame).await?;
            }
        }
    }
}

/// ASDU 하나를 보내고 답을 받는다. 앞선 명령의 활성 종료처럼 다른 요청의 것은 건너뛴다.
pub async fn exchange(
    pipe: &mut (impl AsyncRead + AsyncWrite + Unpin),
    asdu: &[u8],
    sent: &mut Vec<u8>,
    received: &mut Vec<u8>,
) -> Result<Vec<u8>, Failure> {
    let blank = [&[START, asdu.len() as u8 + 4, 0, 0, 0, 0], asdu].concat();
    pipe.write_all(&blank).await.map_err(io)?;
    let mut buffer = Vec::new();
    loop {
        let frame = next(pipe, &mut buffer).await.map_err(io)?;
        // 우리가 보낸 것이 순번을 채워 먼저 돌아온다
        if sent.is_empty() {
            if frame[6..] == *asdu {
                *sent = frame;
            }
            continue;
        }
        if let Some(result) = asdu::reply(asdu, &frame[6..]) {
            *received = frame.clone();
            result.map_err(|cause| match cause {
                UNKNOWN_OBJECT => Failure::Unmapped,
                cause => Failure::Exception(cause.into()),
            })?;
            return Ok(frame[6..].to_vec());
        }
    }
}

pub fn value(asdu: &[u8], point: &Point) -> Result<Value, Failure> {
    let value = asdu::value(asdu, point).ok_or(Failure::WrongType);
    asdu::doubt(asdu).map_or(value, |doubt| Err(Failure::Status(doubt.into())))
}

pub fn write_request(common: u16, point: &Point, value: &Value) -> Result<Vec<u8>, Failure> {
    // 항목의 타입은 담지만 이 형식의 16비트에는 담지 못하는 값은 보내지 않는다
    asdu::command(common, point, value).ok_or(Failure::WrongType)
}

pub fn address(point: &Point) -> Result<u32, Failure> {
    asdu::parse(&point.at).map(|(_, address)| address).map_err(Failure::Io)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_marked_as_bad_is_not_shown() {
        let point: Point = serde_json::from_value(serde_json::json!({"name": "p", "at": "M_ME_NB_1:1", "type": "int16"})).unwrap();
        let read = |quality: u8| value(&[11, 1, 5, 0, 1, 0, 1, 0, 0, 7, 0, quality], &point);
        assert_eq!(read(0), Ok(Value::Float(7.0)));
        for (quality, name) in [(0x80, "INVALID"), (0x40, "NOT TOPICAL"), (0x01, "OVERFLOW")] {
            assert_eq!(read(quality), Err(Failure::Status(name.into())));
        }
    }
}
