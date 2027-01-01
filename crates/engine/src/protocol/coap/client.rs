//! CoAP 클라이언트. 확인형 GET 과 PUT 만 보낸다. 소켓은 `crate::client` 가 맡는다.

use fieldmock_core::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::message::*;
use super::{JSON, PLAIN};
use crate::client::{Failure, io, mismatch};
use crate::protocol::mqtt::{payload, reader};

/// Block2 로 나뉘어 오는 값의 한도
const MAX_VALUE: usize = 64 * 1024;

fn request(method: u8, id: u16, path: &str) -> Message {
    let parts = path.trim().split('/').skip(1);
    Message {
        kind: Kind::Con,
        code: method,
        id,
        token: id.to_be_bytes().to_vec(),
        options: parts.map(|part| (URI_PATH, part.as_bytes().to_vec())).collect(),
        payload: Vec::new(),
    }
}

/// `body` 가 있으면 쓰고 없으면 읽는다. 읽은 값은 응답에 적힌 형식대로 푼다.
pub async fn exchange(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    id: &mut u16,
    path: &str,
    body: Option<(&[u8], bool)>,
    sent: &mut Vec<u8>,
    received: &mut Vec<u8>,
) -> Result<(Vec<u8>, bool), Failure> {
    let mut message = request(if body.is_some() { PUT } else { GET }, *id, path);
    if let Some((bytes, plain)) = body {
        message.options.push((CONTENT_FORMAT, uint(if plain { PLAIN } else { JSON })));
        message.payload = bytes.to_vec();
    }
    let mut whole = Vec::new();
    let mut wanted = 0;
    loop {
        *sent = message.encode();
        stream.write_all(sent).await.map_err(io)?;
        let reply = answer(stream, &message, received).await?;
        if reply.code >> 5 != 2 {
            return Err(match reply.code {
                status if status == code(4, 4) => Failure::Unmapped,
                status => Failure::Status(format!("{}.{:02}", status >> 5, status & 0x1f)),
            });
        }
        let block = reply.number(BLOCK2).unwrap_or(0);
        if block >> 4 != wanted {
            return Err(mismatch());
        }
        whole.extend(&reply.payload);
        if block & 8 == 0 {
            let plain = reply.number(CONTENT_FORMAT).unwrap_or(PLAIN) != JSON;
            return Ok((whole, plain));
        }
        if whole.len() > MAX_VALUE {
            return Err(Failure::Io("the reply is too large".into()));
        }
        // 다음 조각을 같은 크기로 청한다. 번호가 앞 요청과 겹치면 서버가 다시 보낸 것으로 본다
        *id = id.wrapping_add(1);
        message.id = *id;
        message.token = id.to_be_bytes().to_vec();
        wanted += 1;
        message.options.retain(|(number, _)| *number != BLOCK2);
        message.options.push((BLOCK2, uint(wanted << 4 | block & 7)));
    }
}

/// 응답은 확인(ACK)에 실려 오거나, 빈 확인 뒤에 따로 온다. 다른 요청의 것은 건너뛴다.
async fn answer(stream: &mut (impl AsyncRead + AsyncWrite + Unpin), request: &Message, raw: &mut Vec<u8>) -> Result<Message, Failure> {
    let mut buffer = vec![0u8; 65536];
    loop {
        let size = stream.read(&mut buffer).await.map_err(io)?;
        let Ok(reply) = parse(&buffer[..size]) else { continue };
        if reply.kind == Kind::Rst && reply.id == request.id {
            return Err(mismatch());
        }
        if reply.code == EMPTY || reply.token != request.token {
            continue;
        }
        if reply.kind == Kind::Con {
            let ack = Message::empty(Kind::Ack, reply.id).encode();
            stream.write_all(&ack).await.map_err(io)?;
        }
        *raw = buffer[..size].to_vec();
        return Ok(reply);
    }
}

pub fn value(body: &[u8], plain: bool) -> Result<Value, Failure> {
    payload::decode(body, plain).map_err(|_| Failure::WrongType)
}

pub fn encode(value: &Value, plain: bool) -> Vec<u8> {
    reader::encode(value, plain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn every_block_is_asked_with_a_new_number() {
        use tokio::net::UdpSocket;
        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = server.local_addr().unwrap();
        tokio::spawn(async move {
            let mut buffer = [0; 1024];
            // 받은 번호가 되풀이되면 처음 보낸 답을 다시 보내는 서버
            let mut told: std::collections::HashMap<u16, Vec<u8>> = Default::default();
            while let Ok((size, peer)) = server.recv_from(&mut buffer).await {
                let request = parse(&buffer[..size]).unwrap();
                let number = request.number(BLOCK2).unwrap_or(0) >> 4;
                let reply = Message {
                    kind: Kind::Ack,
                    code: code(2, 5),
                    id: request.id,
                    token: request.token.clone(),
                    options: vec![(BLOCK2, uint(number << 4 | u32::from(number < 7) << 3))],
                    payload: vec![b'0' + number as u8; 16],
                };
                let reply = told.entry(request.id).or_insert_with(|| reply.encode());
                server.send_to(reply, peer).await.unwrap();
            }
        });
        let mut stream = crate::protocol::transport::Datagrams::connect(address).await.unwrap();
        let (mut id, mut sent, mut received) = (9, Vec::new(), Vec::new());
        let (whole, _) = exchange(&mut stream, &mut id, "/a", None, &mut sent, &mut received).await.unwrap();
        assert_eq!(whole.len(), 128);
        assert!(whole.ends_with(b"7777"));
    }
}
