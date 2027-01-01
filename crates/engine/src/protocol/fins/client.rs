//! FINS 클라이언트가 보내는 요청과 받은 응답. 접속은 `crate::client` 가 맡는다.

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::area::Area;
use super::{HEADER, MAX_FRAME, envelope};
use crate::bank::Slot;
use crate::client::{Failure, io, mismatch};

/// 머리와 명령 코드 다음에 종료 코드가 온다
const REPLY: usize = HEADER + 2;

/// 보내는 쪽과 받는 쪽의 노드 번호
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Nodes {
    pub own: u8,
    pub plc: u8,
}

/// FINS/TCP 는 접속할 때 노드 번호를 주고받는다
pub async fn open(stream: &mut (impl AsyncRead + AsyncWrite + Unpin)) -> Result<Nodes, Failure> {
    stream.write_all(&envelope(0, 0, &[0; 4])).await.map_err(io)?;
    match packet(stream, 1, &mut Vec::new()).await?.as_slice() {
        [_, _, _, own, _, _, _, plc] => Ok(Nodes { own: *own, plc: *plc }),
        _ => Err(mismatch()),
    }
}

/// 워드 `count` 개나 비트 하나를 읽는 명령
pub fn read(slot: Slot, count: u16) -> Vec<u8> {
    command(1, slot, count)
}

pub fn write(slot: Slot, cells: &[u16]) -> Vec<u8> {
    let mut out = command(2, slot, cells.len() as u16);
    if slot.bit.is_some() {
        out.extend(cells.iter().map(|cell| u8::from(*cell != 0)));
    } else {
        out.extend(cells.iter().flat_map(|cell| cell.to_be_bytes()));
    }
    out
}

fn command(sub: u8, slot: Slot, count: u16) -> Vec<u8> {
    let area = Area { code: slot.space as u8 };
    let code = if slot.bit.is_some() { area.bit_code() } else { area.code };
    let ([high, low], [c1, c0]) = ((slot.offset as u16).to_be_bytes(), count.to_be_bytes());
    vec![1, sub, code, high, low, slot.bit.unwrap_or(0), c1, c0]
}

pub fn frame(nodes: Nodes, id: u8, command: &[u8], tcp: bool) -> Vec<u8> {
    let frame = [&[0x80, 0, 2, 0, nodes.plc, 0, 0, nodes.own, 0, id][..], command].concat();
    if tcp { envelope(2, 0, &frame) } else { frame }
}

/// 응답 하나를 받아 종료 코드 다음의 데이터를 돌려준다. 받은 바이트는 모두 `raw` 에 남는다.
pub async fn answer(
    stream: &mut (impl AsyncRead + Unpin),
    id: u8,
    command: &[u8],
    tcp: bool,
    raw: &mut Vec<u8>,
) -> Result<Vec<u8>, Failure> {
    let mut frame = if tcp {
        packet(stream, 2, raw).await?
    } else {
        // 데이터그램 하나가 응답 하나다
        let mut buffer = vec![0; MAX_FRAME];
        let size = stream.read(&mut buffer).await.map_err(io)?;
        buffer.truncate(size);
        raw.extend(&buffer);
        buffer
    };
    if frame.len() < REPLY || frame[0] & 0x40 == 0 || frame[9] != id || frame[10..HEADER] != command[..2] {
        return Err(mismatch());
    }
    // 7번과 6번 비트, 15번 비트는 PLC 의 이상과 중계 오류를 알릴 뿐 결과가 아니다
    match u16::from_be_bytes([frame[HEADER], frame[HEADER + 1]]) & 0x7f3f {
        0 => Ok(frame.split_off(REPLY)),
        // 영역에 없는 시작이나 끝 주소
        0x1103 | 0x1104 => Err(Failure::Unmapped),
        code => Err(Failure::Exception(code)),
    }
}

/// 읽은 데이터를 워드나 비트로 나눈다
pub fn cells(data: &[u8], slot: Slot, count: u16) -> Result<Vec<u16>, Failure> {
    let cells: Vec<u16> = if slot.bit.is_some() {
        data.iter().map(|bit| u16::from(bit & 1)).collect()
    } else {
        data.as_chunks().0.iter().map(|pair| u16::from_be_bytes(*pair)).collect()
    };
    if cells.len() == usize::from(count) {
        Ok(cells)
    } else {
        Err(Failure::Io("the reply has the wrong length".into()))
    }
}

async fn packet(stream: &mut (impl AsyncRead + Unpin), wanted: u32, raw: &mut Vec<u8>) -> Result<Vec<u8>, Failure> {
    let mut head = [0u8; 16];
    stream.read_exact(&mut head).await.map_err(io)?;
    raw.extend(head);
    let number = |at: usize| u32::from_be_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
    let length = number(4) as usize;
    if &head[..4] != b"FINS" || !(8..=MAX_FRAME + 8).contains(&length) {
        return Err(mismatch());
    }
    let mut body = vec![0; length - 8];
    stream.read_exact(&mut body).await.map_err(io)?;
    raw.extend(&body);
    if number(12) != 0 {
        return Err(Failure::Io("the device refused the FINS connection".into()));
    }
    if number(8) != wanted {
        return Err(mismatch());
    }
    Ok(body)
}
