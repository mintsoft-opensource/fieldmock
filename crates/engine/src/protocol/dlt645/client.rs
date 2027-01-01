//! DL/T 645 와 CJ/T 188 의 주국. 프레임 하나를 보내고 그 계량기의 응답을 기다린다. 접속은 `crate::client` 가 맡는다.

use fieldmock_core::{Point, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::{NO_DATA, Shape, Step, identifier};
use crate::client::{Failure, io, mismatch};
use crate::workspace::DeviceConfig;

const READ: u8 = 0x11;
const WRITE: u8 = 0x14;
/// 조작자 코드. 계량기는 기록에 남길 뿐이다
const OPERATOR: [u8; 4] = [0; 4];

/// 권한 등급 다음에 비밀번호 세 바이트가 낮은 자리부터 온다
pub fn password(device: &DeviceConfig) -> Result<[u8; 4], String> {
    // 따옴표 없이 적은 숫자는 앞의 0 이 빠져 있다
    let text = match (device.text("password"), device.number("password")) {
        (Some(text), _) => text.trim().to_string(),
        (None, Some(number)) => format!("{number:08}"),
        (None, None) => "02000000".into(),
    };
    let number = u32::from_str_radix(&text, 16)
        .ok()
        .filter(|_| text.len() == 8 && !text.starts_with('+'));
    let [level, high, middle, low] = number.ok_or("the write password is 8 hex digits, such as 02000000")?.to_be_bytes();
    Ok([level, low, middle, high])
}

/// 제어 코드와 데이터를 이은 요청
pub fn read(point: &Point) -> Result<Vec<u8>, String> {
    let (id, _) = identifier(&point.at)?;
    Ok([&[READ][..], &id.to_le_bytes()].concat())
}

pub fn write(point: &Point, value: &Value, password: [u8; 4]) -> Result<Vec<u8>, String> {
    let data = data(point, value)?;
    let (id, _) = identifier(&point.at)?;
    Ok([&[WRITE][..], &id.to_le_bytes(), &password, &OPERATOR, &data].concat())
}

pub fn writable(point: &Point) -> bool {
    identifier(&point.at).is_ok_and(|(id, size)| Shape::of(id, size, point) != Shape::Demand)
}

/// 자리를 넘는 값은 조용히 잘리므로 보내지 않는다
pub fn data(point: &Point, value: &Value) -> Result<Vec<u8>, String> {
    let (id, size) = identifier(&point.at)?;
    let shape = Shape::of(id, size, point);
    let (data, whole) = match shape {
        Shape::Text(size) => (Shape::encode_text(size, &value.to_string()), true),
        _ => {
            let raw = value.as_i128().ok_or("the value is not a number")?;
            let data = shape.encode_raw(raw);
            let back = shape.decode(&data, point).and_then(|back| back.as_i128());
            (data, back == Some(raw))
        }
    };
    if whole {
        Ok(data)
    } else {
        Err(format!("{}: the value is too large for {}", point.name, point.at.trim()))
    }
}

pub fn seal(address: &[u8], request: &[u8]) -> Vec<u8> {
    super::seal(address, request[0], &request[1..])
}

pub fn parse(bytes: &[u8]) -> Step {
    super::parse(bytes)
}

/// 응답 프레임의 데이터. 이 요청의 응답이 아니면 `None`
pub fn open(frame: &[u8], address: &[u8], request: &[u8]) -> Option<Result<Vec<u8>, Failure>> {
    let data: Vec<u8> = frame[10..frame.len() - 2].iter().map(|byte| byte.wrapping_sub(0x33)).collect();
    if frame[1..7] != *address || frame[8] & 0x9f != request[0] | 0x80 {
        return None;
    }
    if frame[8] & 0x40 != 0 {
        return Some(Err(match data.first() {
            Some(error) if error & NO_DATA != 0 => Failure::Unmapped,
            Some(error) => Failure::Exception((*error).into()),
            None => mismatch(),
        }));
    }
    if request[0] == WRITE {
        return Some(Ok(data));
    }
    // 앞 요청의 늦은 응답은 표지가 다르다
    data.strip_prefix(&request[1..5]).map(|value| Ok(value.to_vec()))
}

pub fn value(data: &[u8], point: &Point) -> Result<Value, Failure> {
    let (id, size) = identifier(&point.at).map_err(Failure::Io)?;
    Shape::of(id, size, point).decode(data, point).ok_or(Failure::WrongType)
}

/// 깨움 바이트와 잡음, 되돌아온 요청을 건너뛰고 `open` 이 받아들이는 프레임을 기다린다.
pub async fn exchange(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    request: &[u8],
    received: &mut Vec<u8>,
    parse: impl Fn(&[u8]) -> Step,
    open: impl Fn(&[u8]) -> Option<Result<Vec<u8>, Failure>>,
) -> Result<Vec<u8>, Failure> {
    // 깨움 바이트는 계량기마다 네 개까지 필요하다
    stream.write_all(request).await.map_err(io)?;
    let mut buffer = Vec::new();
    loop {
        match parse(&buffer) {
            _ if buffer.is_empty() => {}
            Step::Frame(size) => {
                let frame: Vec<u8> = buffer.drain(..size).collect();
                if let Some(result) = open(&frame) {
                    *received = frame;
                    return result;
                }
                continue;
            }
            Step::Bad => {
                buffer.remove(0);
                continue;
            }
            Step::More => {}
        }
        let mut part = [0u8; 256];
        let count = stream.read(&mut part).await.map_err(io)?;
        if count == 0 {
            return Err(Failure::Io("the connection was closed".into()));
        }
        buffer.extend(&part[..count]);
    }
}
