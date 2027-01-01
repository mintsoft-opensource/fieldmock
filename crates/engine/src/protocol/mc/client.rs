//! MC 프로토콜(3E) 클라이언트가 보내는 요청과 받은 응답. 접속은 `crate::client` 가 맡는다.

use tokio::io::{AsyncRead, AsyncReadExt};

use super::command::{ADDRESS, BAD_ASCII, Reader, Writer};
use super::device::by_code;
use super::{MAX_BODY, header_size};
use crate::bank::{Slot, Unit};
use crate::client::Failure;

const READ: u32 = 0x0401;
const WRITE: u32 = 0x1401;

/// 비트 디바이스는 비트 단위로, 나머지는 워드 단위로 `count` 개를 읽는다
pub fn read(slot: Slot, count: u16, ascii: bool) -> Result<Vec<u8>, Failure> {
    command(READ, slot, count, ascii).map(|out| out.bytes)
}

pub fn write(slot: Slot, cells: &[u16], ascii: bool) -> Result<Vec<u8>, Failure> {
    let mut out = command(WRITE, slot, cells.len() as u16, ascii)?;
    if slot.unit == Unit::Bit {
        out.bits(cells);
    } else {
        cells.iter().for_each(|cell| out.number(u32::from(*cell), 2));
    }
    Ok(out.bytes)
}

fn command(command: u32, slot: Slot, count: u16, ascii: bool) -> Result<Writer, Failure> {
    let device = by_code(u32::from(slot.space)).ok_or(Failure::Unmapped)?;
    let mut out = Writer::new(ascii);
    // 감시 타이머는 0.25초 단위다
    out.number(4, 2);
    out.number(command, 2);
    out.number(u32::from(slot.unit == Unit::Bit), 2);
    if ascii {
        let number = if device.wire_radix == 16 {
            format!("{:06X}", slot.offset)
        } else {
            format!("{:06}", slot.offset)
        };
        out.bytes.extend(format!("{:*<2}{number}", device.name).bytes());
    } else {
        out.number(slot.offset, 3);
        out.number(u32::from(device.code), 1);
    }
    out.number(u32::from(count), 2);
    Ok(out)
}

/// 자국(네트워크 0, PC FF, I/O 03FF, 국번 0)으로 보내는 프레임
pub fn frame(body: &[u8], ascii: bool) -> Vec<u8> {
    let mut out = Writer::new(ascii);
    out.bytes.extend(if ascii { &b"5000"[..] } else { &[0x50, 0] });
    out.number(0, 1);
    out.number(0xff, 1);
    out.number(0x03ff, 2);
    out.number(0, 1);
    out.number(body.len() as u32, 2);
    out.bytes.extend(body);
    out.bytes
}

/// 응답 하나를 받아 종료 코드 다음의 데이터를 돌려준다. 받은 바이트는 모두 `raw` 에 남는다.
pub async fn answer(stream: &mut (impl AsyncRead + Unpin), ascii: bool, raw: &mut Vec<u8>) -> Result<Vec<u8>, Failure> {
    let mut head = vec![0; header_size(ascii)];
    stream.read_exact(&mut head).await.map_err(io)?;
    raw.extend(&head);
    let mark = if ascii { &b"D000"[..] } else { &[0xd0, 0] };
    let size = if ascii { 4 } else { 2 };
    let length = Reader::new(&head[head.len() - size..], ascii).number(2).map_err(mismatch)? as usize;
    if !head.starts_with(mark) || !(size..=MAX_BODY).contains(&length) {
        return Err(mismatch(BAD_ASCII));
    }
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await.map_err(io)?;
    raw.extend(&body);
    match Reader::new(&body, ascii).number(2).map_err(mismatch)? as u16 {
        0 => Ok(body.split_off(size)),
        ADDRESS => Err(Failure::Unmapped),
        code => Err(Failure::Exception(code)),
    }
}

/// 읽은 데이터를 워드나 비트로 나눈다
pub fn cells(data: &[u8], slot: Slot, count: u16, ascii: bool) -> Result<Vec<u16>, Failure> {
    let mut reader = Reader::new(data, ascii);
    let cells = if slot.unit == Unit::Bit {
        reader.bits(usize::from(count))
    } else {
        (0..count).map(|_| reader.number(2).map(|word| word as u16)).collect()
    };
    cells
        .and_then(|cells| reader.end().map(|()| cells))
        .map_err(|_| Failure::Io("the reply has the wrong length".into()))
}

fn mismatch(_: u16) -> Failure {
    Failure::Io("the reply does not match the request".into())
}

fn io(error: std::io::Error) -> Failure {
    Failure::Io(error.to_string())
}
