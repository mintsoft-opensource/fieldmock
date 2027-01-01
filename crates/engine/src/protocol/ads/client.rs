//! ADS 클라이언트가 보내는 요청과 받은 응답. 접속은 `crate::client` 가 맡는다.

use tokio::io::{AsyncRead, AsyncReadExt};

use super::symbols::{Address, INVALID_GROUP, INVALID_OFFSET, INVALID_SIZE, SYMBOL_NOT_FOUND};
use super::{MAX_REQUEST, le16, le32};
use crate::client::{Failure, io, mismatch};

pub(crate) use super::net_id;

const READ: u16 = 2;
const WRITE: u16 = 3;
const READ_WRITE: u16 = 9;

const HANDLE_BY_NAME: u32 = 0xf003;
const VALUE_BY_HANDLE: u32 = 0xf005;

/// 부르는 쪽 AMS 포트. 라우터가 나눠 주는 범위(32768 부터)에서 고른 값이다
const SOURCE_PORT: u16 = 32905;

pub enum Target {
    /// 이름은 먼저 핸들로 바꿔야 한다
    Name(String),
    Index(u32, u32),
}

pub fn target(at: &str) -> Result<Target, Failure> {
    match Address::parse(at).map_err(Failure::Io)? {
        Address::Name(name) => Ok(Target::Name(name)),
        Address::Index(group, offset) => Ok(Target::Index(group, offset)),
    }
}

pub fn by_handle(handle: u32) -> (u32, u32) {
    (VALUE_BY_HANDLE, handle)
}

/// 명령 번호 2바이트 다음에 그 명령의 데이터가 온다
fn command(id: u16, numbers: &[u32], data: &[u8]) -> Vec<u8> {
    let mut out = id.to_le_bytes().to_vec();
    out.extend(numbers.iter().flat_map(|number| number.to_le_bytes()));
    out.extend(data);
    out
}

pub fn handle(name: &str) -> Vec<u8> {
    let name = [name.as_bytes(), &[0]].concat();
    command(READ_WRITE, &[HANDLE_BY_NAME, 0, 4, name.len() as u32], &name)
}

pub fn read((group, offset): (u32, u32), size: usize) -> Vec<u8> {
    command(READ, &[group, offset, size as u32], &[])
}

pub fn write((group, offset): (u32, u32), data: &[u8]) -> Vec<u8> {
    command(WRITE, &[group, offset, data.len() as u32], data)
}

pub fn frame(net_id: [u8; 6], port: u16, own: [u8; 4], id: u32, command: &[u8]) -> Vec<u8> {
    let data = &command[2..];
    [
        &[0, 0][..],
        &(data.len() as u32 + 32).to_le_bytes(),
        &net_id,
        &port.to_le_bytes(),
        &own,
        &[1, 1],
        &SOURCE_PORT.to_le_bytes(),
        &command[..2],
        &[4, 0],
        &(data.len() as u32).to_le_bytes(),
        &[0; 4],
        &id.to_le_bytes(),
        data,
    ]
    .concat()
}

/// 응답 하나를 받아 읽은 데이터를 돌려준다. 쓰기면 비어 있다. 받은 바이트는 모두 `raw` 에 남는다.
pub async fn answer(stream: &mut (impl AsyncRead + Unpin), id: u32, command: &[u8], raw: &mut Vec<u8>) -> Result<Vec<u8>, Failure> {
    let mut head = [0u8; 6];
    stream.read_exact(&mut head).await.map_err(io)?;
    raw.extend(head);
    let length = le32(&head, 2).unwrap_or(0) as usize;
    if !(32..=MAX_REQUEST).contains(&length) {
        return Err(mismatch());
    }
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await.map_err(io)?;
    raw.extend(&body);
    let (ams, data) = body.split_at(32);
    if ams[16..18] != command[..2] || ams[18] & 1 == 0 || le32(ams, 28) != Some(id) {
        return Err(mismatch());
    }
    check(le32(ams, 24).unwrap_or(0))?;
    check(le32(data, 0).ok_or_else(mismatch)?)?;
    if le16(command, 0) == Some(WRITE) {
        return Ok(Vec::new());
    }
    let size = le32(data, 4).ok_or_else(mismatch)? as usize;
    data.get(8..8 + size).map(<[u8]>::to_vec).ok_or_else(mismatch)
}

fn check(error: u32) -> Result<(), Failure> {
    match error {
        0 => Ok(()),
        INVALID_GROUP | INVALID_OFFSET | SYMBOL_NOT_FOUND => Err(Failure::Unmapped),
        INVALID_SIZE => Err(Failure::WrongType),
        code => Err(Failure::Exception(code as u16)),
    }
}
