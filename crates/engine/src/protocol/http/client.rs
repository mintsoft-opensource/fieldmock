//! HTTP JSON 클라이언트. 항목마다 GET 으로 읽고 PUT 으로 쓴다. 소켓은 `crate::client` 가 맡는다.

use std::net::SocketAddr;

use fieldmock_core::Value;
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::client::{Failure, io, mismatch};
use crate::protocol::mqtt::payload;

/// 받는 응답 하나의 최대 크기. MTConnect 는 기기의 모든 값이 한 문서로 온다
const MAX_REPLY: usize = 16 << 20;
const MAX_HEAD: usize = 1 << 16;

/// `body` 가 있으면 쓰고 없으면 읽는 요청
pub fn request(address: SocketAddr, path: &str, body: Option<&Value>) -> Vec<u8> {
    let path: String = path
        .trim()
        .bytes()
        .map(|byte| match byte {
            b'/' | b'-' | b'.' | b'_' | b'~' | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' => char::from(byte).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect();
    let head = format!("{path} HTTP/1.1\r\nHost: {address}\r\nAccept: application/json\r\nUser-Agent: FieldMock\r\n");
    let Some(value) = body else {
        return format!("GET {head}\r\n").into_bytes();
    };
    let body = serde_json::json!({"value": payload::number(value)}).to_string();
    format!(
        "PUT {head}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

async fn more(stream: &mut (impl AsyncRead + Unpin), raw: &mut Vec<u8>) -> Result<bool, Failure> {
    if raw.len() > MAX_REPLY {
        return Err(too_large());
    }
    Ok(stream.read_buf(raw).await.map_err(io)? > 0)
}

fn too_large() -> Failure {
    Failure::Io("the reply is too large".into())
}

fn closed() -> Failure {
    Failure::Io("the connection was closed".into())
}

/// 응답 하나를 받아 본문을 돌려준다. 받은 바이트는 모두 `raw` 에 남는다.
pub async fn answer(stream: &mut (impl AsyncRead + Unpin), raw: &mut Vec<u8>) -> Result<Vec<u8>, Failure> {
    let start = loop {
        if let Some(at) = raw.windows(4).position(|four| four == b"\r\n\r\n") {
            break at + 4;
        }
        if raw.len() > MAX_HEAD {
            return Err(mismatch());
        }
        if !more(stream, raw).await? {
            return Err(closed());
        }
    };
    let head = String::from_utf8_lossy(&raw[..start]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let version = first.next().unwrap_or_default();
    let status = first.next().and_then(|code| code.parse::<u16>().ok());
    let status = status.filter(|_| version.starts_with("HTTP/1.")).ok_or_else(mismatch)?;
    let header = |name: &str| {
        let found = lines
            .clone()
            .filter_map(|line| line.split_once(':'))
            .find(|(key, _)| key.eq_ignore_ascii_case(name));
        found.map(|(_, value)| value.trim().to_ascii_lowercase())
    };
    let body = if header("transfer-encoding").is_some_and(|coding| coding.ends_with("chunked")) {
        chunks(stream, raw, start).await?
    } else if let Some(size) = header("content-length") {
        let size: usize = size.parse().map_err(|_| mismatch())?;
        if size > MAX_REPLY {
            return Err(too_large());
        }
        while raw.len() < start + size {
            if !more(stream, raw).await? {
                return Err(closed());
            }
        }
        raw[start..start + size].to_vec()
    } else if status == 204 {
        Vec::new()
    } else {
        while more(stream, raw).await? {}
        raw[start..].to_vec()
    };
    match status {
        200..=299 => Ok(body),
        404 | 410 => Err(Failure::Unmapped),
        status => Err(Failure::Status(status.to_string())),
    }
}

async fn chunks(stream: &mut (impl AsyncRead + Unpin), raw: &mut Vec<u8>, mut at: usize) -> Result<Vec<u8>, Failure> {
    let mut body = Vec::new();
    loop {
        let line = loop {
            if let Some(end) = raw[at..].windows(2).position(|two| two == b"\r\n") {
                break at + end;
            }
            if !more(stream, raw).await? {
                return Err(closed());
            }
        };
        let size = std::str::from_utf8(&raw[at..line]).ok().and_then(|line| line.split(';').next());
        let size = size.and_then(|size| usize::from_str_radix(size.trim(), 16).ok());
        let size = size.ok_or_else(mismatch)?;
        if size > MAX_REPLY {
            return Err(too_large());
        }
        let end = line + 2 + size;
        while raw.len() < end + 2 {
            if !more(stream, raw).await? {
                return Err(closed());
            }
        }
        body.extend_from_slice(&raw[line + 2..end]);
        at = end + 2;
        if size == 0 {
            return Ok(body);
        }
    }
}

pub fn value(body: &[u8]) -> Result<Value, Failure> {
    payload::parse_json(body).map_err(|_| Failure::WrongType)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn read(reply: &[u8]) -> Result<Vec<u8>, Failure> {
        answer(&mut &reply[..], &mut Vec::new()).await
    }

    #[tokio::test]
    async fn bodies_come_in_every_length_coding() {
        for reply in [
            &b"HTTP/1.1 200 OK\r\ncontent-length: 4\r\n\r\n21.5"[..],
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n21\r\n2;x=y\r\n.5\r\n0\r\n\r\n",
            b"HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n21.5",
        ] {
            assert_eq!(read(reply).await, Ok(b"21.5".to_vec()));
        }
        assert_eq!(
            read(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n").await,
            Err(Failure::Unmapped)
        );
        let refused = b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 2\r\n\r\n{}";
        assert_eq!(read(refused).await, Err(Failure::Status("405".into())));
        for broken in [
            &b""[..],
            b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n1",
            b"SSH-2.0-x\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n",
        ] {
            assert!(matches!(read(broken).await, Err(Failure::Io(_))));
        }
    }
}
