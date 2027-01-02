//! FOCAS2 이더넷 클라이언트. 항목 하나를 하위 요청 하나로 읽는다. 쓰기는 하지 않는다.

use fieldmock_core::{DataType, Point, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::{Address, CLOSE, OPEN, READ, SYNC, frame, word};
use crate::client::{Failure, io, mismatch};

const VERSION: u16 = 1;

async fn receive(stream: &mut (impl AsyncRead + Unpin), want: u16) -> Result<Vec<u8>, Failure> {
    let mut reply = vec![0; 10];
    stream.read_exact(&mut reply).await.map_err(io)?;
    if reply[..4] != SYNC || word(&reply, 6) != Some(want) {
        return Err(mismatch());
    }
    let length = usize::from(word(&reply, 8).unwrap_or(0));
    reply.resize(10 + length, 0);
    stream.read_exact(&mut reply[10..]).await.map_err(io)?;
    Ok(reply)
}

pub async fn open(stream: &mut (impl AsyncRead + AsyncWrite + Unpin)) -> Result<(), Failure> {
    stream.write_all(&frame(VERSION, OPEN, &[0, 2])).await.map_err(io)?;
    receive(stream, OPEN + 1).await.map(drop)
}

/// 접속 수가 적은 CNC 가 있어 닫는다고 알린다
pub async fn close(stream: &mut (impl AsyncRead + AsyncWrite + Unpin)) -> Result<(), Failure> {
    stream.write_all(&frame(VERSION, CLOSE, &[])).await.map_err(io)?;
    receive(stream, CLOSE + 1).await.map(drop)
}

/// 기능 번호 셋과 인자 다섯인 하위 요청
pub fn request(point: &Point) -> Result<Vec<u8>, Failure> {
    let single = [0x24, 0x25, 0x1a, 0x1d, 0x1c, 0x1c];
    let (function, args) = match Address::parse(point.at.trim()).map_err(Failure::Io)? {
        Address::Macro(number) => ([1, 1, 0x15], [number as i32, number as i32, 0, 0]),
        Address::Param { number, axis } => ([1, 1, 0x0e], [number as i32, number as i32, axis.into(), 0]),
        Address::Diag { number, axis } => ([1, 1, 0x30], [number as i32, number as i32, axis.into(), 0]),
        // 바이트로 읽으면 주소 순서 그대로 온다
        Address::Pmc { area, byte, .. } => {
            let last = byte as usize + size(point) - 1;
            ([2, 1, 0x8001], [byte as i32, last as i32, area.into(), 0])
        }
        Address::Axis { axis, position } => ([1, 1, 0x26], [position, axis.into(), 0, 0]),
        Address::Status(_) => ([1, 1, 0x19], [0; 4]),
        Address::Single(index) => ([1u16, 1, single[index]], [0; 4]),
    };
    let mut part: Vec<u8> = function.iter().flat_map(|number| number.to_be_bytes()).collect();
    part.extend(args.iter().chain(&[0]).flat_map(|arg| arg.to_be_bytes()));
    Ok(part)
}

fn size(point: &Point) -> usize {
    match point.data_type {
        DataType::String => point.span() * 2,
        DataType::Bool => 1,
        kind => kind.bytes(),
    }
}

pub async fn exchange(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    part: &[u8],
    sent: &mut Vec<u8>,
    received: &mut Vec<u8>,
) -> Result<Vec<u8>, Failure> {
    let data = [&[0, 1][..], &(part.len() as u16 + 2).to_be_bytes(), part].concat();
    *sent = frame(VERSION, READ, &data);
    stream.write_all(sent).await.map_err(io)?;
    *received = receive(stream, READ + 1).await?;
    // 하위 응답: 길이, 기능 번호 셋, 오류, 0 넷, 데이터 길이, 데이터
    let body = &received[10..];
    if word(body, 0) != Some(1) || body.get(4..10) != part.get(..6) {
        return Err(mismatch());
    }
    match word(body, 10) {
        Some(0) => {}
        Some(code) => return Err(Failure::Exception(code)),
        None => return Err(mismatch()),
    }
    let length = usize::from(word(body, 16).ok_or_else(mismatch)?);
    body.get(18..18 + length).map(<[u8]>::to_vec).ok_or_else(mismatch)
}

/// 정수, 밑, 자릿수로 된 8바이트
fn decimal(data: &[u8]) -> Result<Value, Failure> {
    let value = i32::from_be_bytes(*data.first_chunk().ok_or_else(mismatch)?);
    let (base, places) = (word(data, 4).ok_or_else(mismatch)?, word(data, 6).ok_or_else(mismatch)?);
    // 값이 없는(vacant) 변수
    if places == 0xffff {
        return Err(Failure::Unmapped);
    }
    if ![2, 10].contains(&base) || places > 31 {
        return Err(mismatch());
    }
    Ok(Value::Float(f64::from(value) / f64::from(base).powi(places.into())))
}

/// 응답의 값과, 배율을 풀기 전의 값인지
pub fn value(data: &[u8], point: &Point) -> Result<(Value, bool), Failure> {
    let long = |at: usize| data.get(at..).and_then(<[u8]>::first_chunk).map(|bytes| i32::from_be_bytes(*bytes));
    let whole = |value: Option<i32>| value.map(|value| Value::Int(value.into())).ok_or_else(mismatch);
    let address = Address::parse(point.at.trim()).map_err(Failure::Io)?;
    Ok(match address {
        Address::Macro(_) | Address::Axis { .. } | Address::Single(0 | 1) => (decimal(data)?, false),
        Address::Single(5) => (whole(long(4))?, false),
        Address::Single(_) => (whole(long(0))?, false),
        Address::Status(index) => (Value::Uint(word(data, index * 2).ok_or_else(mismatch)?.into()), false),
        Address::Param { .. } | Address::Diag { .. } => {
            let raw = data.get(8..12).ok_or_else(mismatch)?;
            let short = matches!(address, Address::Diag { .. }).then_some(1).unwrap_or(2);
            // 1과 2의 뜻이 파라미터와 진단에서 다르고, 바이트와 비트는 마지막 바이트에 있다
            let bytes = match word(data, 6).ok_or_else(mismatch)? {
                kind if kind == short => &raw[2..],
                kind if kind == short + 1 => raw,
                _ => &raw[3..],
            };
            (integer(bytes, point), true)
        }
        Address::Pmc { bit, .. } => {
            let bytes = data.get(..size(point)).ok_or_else(mismatch)?;
            let mut high: Vec<u8> = bytes.to_vec();
            high.reverse();
            match point.data_type {
                DataType::Bool => (Value::Bool(bytes[0] >> bit.unwrap_or(0) & 1 == 1), true),
                DataType::String => {
                    let end = bytes.iter().position(|byte| *byte == 0).unwrap_or(bytes.len());
                    (Value::Text(String::from_utf8_lossy(&bytes[..end]).into()), true)
                }
                DataType::Float32 => {
                    let number = f32::from_be_bytes(*high.first_chunk().ok_or_else(mismatch)?);
                    (Value::Float(number.to_string().parse().unwrap_or(f64::from(number))), true)
                }
                DataType::Float64 => (Value::Float(f64::from_be_bytes(*high.first_chunk().ok_or_else(mismatch)?)), true),
                _ => (integer(&high, point), true),
            }
        }
    })
}

/// 높은 바이트가 앞인 정수를 항목의 타입대로 부호를 붙여 읽는다
fn integer(bytes: &[u8], point: &Point) -> Value {
    let raw = bytes.iter().fold(0u64, |value, byte| value << 8 | u64::from(*byte));
    let shift = 64 - 8 * bytes.len() as u32;
    match point.data_type {
        DataType::Bool => Value::Bool(raw != 0),
        DataType::Uint8 | DataType::Uint16 | DataType::Uint32 | DataType::Uint64 => Value::Uint(raw),
        _ => Value::Int((raw << shift) as i64 >> shift),
    }
}
