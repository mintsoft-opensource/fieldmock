//! Logix 태그를 읽고 쓰는 요청과 받은 응답 (1756-PM020 1장). 접속은 `crate::client` 가 맡는다.

use fieldmock_core::DataType;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::{HEADER, Header, MAX_BODY, REGISTER, SEND_RR_DATA, items, packet, tags};
use crate::client::{Failure, io, mismatch};

const READ_TAG: u8 = 0x4C;
const WRITE_TAG: u8 = 0x4D;
/// 메시지를 백플레인 너머 CPU 에 넘긴다. 연결 관리자(클래스 6, 인스턴스 1)가 받는다
const UNCONNECTED_SEND: [u8; 8] = [0x52, 2, 0x20, 6, 0x24, 1, 10, 14];
/// 백플레인(포트 1)의 0번 슬롯
const ROUTE: [u8; 4] = [1, 0, 1, 0];

/// 세션 번호를 받는다
pub async fn open(stream: &mut (impl AsyncRead + AsyncWrite + Unpin)) -> Result<u32, Failure> {
    let request = envelope(REGISTER, 0, 0, &[1, 0, 0, 0]);
    stream.write_all(&request).await.map_err(io)?;
    let (header, _) = receive(stream, &mut Vec::new()).await?;
    if header.command != REGISTER || header.session == 0 {
        return Err(mismatch());
    }
    Ok(header.session)
}

pub fn read(at: &str) -> Result<Vec<u8>, Failure> {
    request(READ_TAG, at, &1u16.to_le_bytes())
}

/// `kind` 는 기기가 읽기에 답한 타입이다. 다르면 기기가 받지 않는다
pub fn write(at: &str, kind: u16, data: &[u8]) -> Result<Vec<u8>, Failure> {
    request(WRITE_TAG, at, &[&kind.to_le_bytes()[..], &1u16.to_le_bytes(), data].concat())
}

fn request(service: u8, at: &str, data: &[u8]) -> Result<Vec<u8>, Failure> {
    let (program, name, element) = tags::split(at).map_err(Failure::Io)?;
    let mut path = Vec::new();
    let mut named = |name: &str| {
        let (name, index) = name
            .split_once('[')
            .map_or((name, None), |(name, index)| (name, index.strip_suffix(']')));
        path.extend([0x91, name.len() as u8]);
        path.extend(name.bytes());
        if name.len() % 2 == 1 {
            path.push(0);
        }
        path.extend(index.and_then(|index| index.parse().ok()).map(member).unwrap_or_default());
    };
    program.into_iter().chain(name.split('.')).for_each(&mut named);
    path.extend(element.map(member).unwrap_or_default());
    Ok([&[service, (path.len() / 2) as u8][..], &path, data].concat())
}

fn member(index: u32) -> Vec<u8> {
    match u8::try_from(index) {
        Ok(index) => vec![0x28, index],
        Err(_) => [&[0x29, 0][..], &(index as u16).to_le_bytes()].concat(),
    }
}

fn envelope(command: u16, session: u32, id: u16, body: &[u8]) -> Vec<u8> {
    let [low, high] = id.to_le_bytes();
    let header = Header {
        command,
        size: body.len(),
        session,
        context: [low, high, 0, 0, 0, 0, 0, 0],
    };
    header.reply(session, 0, body)
}

pub fn frame(session: u32, id: u16, message: &[u8]) -> Vec<u8> {
    let mut data = UNCONNECTED_SEND.to_vec();
    data.extend((message.len() as u16).to_le_bytes());
    data.extend(message);
    if message.len() % 2 == 1 {
        data.push(0);
    }
    data.extend(ROUTE);
    envelope(SEND_RR_DATA, session, id, &packet((0x0000, &[]), (0x00B2, &data)))
}

/// 응답 하나를 받아 서비스 데이터를 돌려준다. 받은 바이트는 모두 `raw` 에 남는다.
pub async fn answer(stream: &mut (impl AsyncRead + Unpin), id: u16, message: &[u8], raw: &mut Vec<u8>) -> Result<Vec<u8>, Failure> {
    let (header, body) = receive(stream, raw).await?;
    if header.command != SEND_RR_DATA || header.context[..2] != id.to_le_bytes() {
        return Err(mismatch());
    }
    let Some([_, (0x00B2, reply)]) = items(&body) else {
        return Err(mismatch());
    };
    let &[service, _, status, extra, ref rest @ ..] = reply else {
        return Err(mismatch());
    };
    let (extra, data) = rest.split_at_checked(usize::from(extra) * 2).ok_or_else(mismatch)?;
    let extended = extra.first_chunk().map(|code| u16::from_le_bytes(*code));
    match (status, extended) {
        (0, _) if service == message[0] | 0x80 => Ok(data.to_vec()),
        (0, _) => Err(mismatch()),
        // 없는 태그, 없는 원소
        (4 | 5, _) | (0xFF, Some(0x2104 | 0x2105)) => Err(Failure::Unmapped),
        (0xFF, Some(0x2107)) => Err(Failure::WrongType),
        (0xFF, Some(code)) => Err(Failure::Exception(code)),
        (status, _) => Err(Failure::Exception(status.into())),
    }
}

/// 읽기 응답을 타입과 값으로 나눈다. 맵의 타입과 크기가 다르면 값을 믿을 수 없다
pub fn value(reply: &[u8], wanted: DataType) -> Result<(u16, Vec<u8>), Failure> {
    let (kind, data) = reply.split_first_chunk().ok_or_else(mismatch)?;
    let kind = u16::from_le_bytes(*kind);
    // 크기가 같아도 정수를 실수로 읽거나 쓰면 전혀 다른 값이 된다
    let (bit, real) = (kind == 0xC1, matches!(kind, 0xCA | 0xCB));
    let real_wanted = matches!(wanted, DataType::Float32 | DataType::Float64);
    if data.len() != tags::size(wanted) || bit != (wanted == DataType::Bool) || real != real_wanted {
        return Err(Failure::WrongType);
    }
    Ok((kind, data.to_vec()))
}

async fn receive(stream: &mut (impl AsyncRead + Unpin), raw: &mut Vec<u8>) -> Result<(Header, Vec<u8>), Failure> {
    let mut head = [0u8; HEADER];
    stream.read_exact(&mut head).await.map_err(io)?;
    raw.extend(head);
    let header = Header::parse(&head).filter(|header| header.size <= MAX_BODY).ok_or_else(mismatch)?;
    let mut body = vec![0; header.size];
    stream.read_exact(&mut body).await.map_err(io)?;
    raw.extend(&body);
    match u32::from_le_bytes([head[8], head[9], head[10], head[11]]) {
        0 => Ok((header, body)),
        status => Err(Failure::Io(format!("the device refused the request with status {status}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tag_of_another_kind_is_not_read() {
        let dint = [0xC4, 0, 100, 0, 0, 0];
        assert_eq!(value(&dint, DataType::Uint32), Ok((0xC4, vec![100, 0, 0, 0])));
        assert_eq!(value(&dint, DataType::Float32), Err(Failure::WrongType));
        assert_eq!(value(&[0xCA, 0, 0, 0, 0x80, 0x3f], DataType::Int32), Err(Failure::WrongType));
        assert_eq!(value(&[0xC1, 0, 1], DataType::Uint8), Err(Failure::WrongType));
    }
}
