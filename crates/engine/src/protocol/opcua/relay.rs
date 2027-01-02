//! 클라이언트와 라이브러리 서버 사이를 잇고, 지나가는 메시지를 프레임 로그에 남긴다.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};

use opcua::types::{ObjectId, StatusCode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};

use super::Backend;
use crate::fault::{Act, Kind, Want};
use crate::frames::MAX_LOGGED;
use crate::protocol::{Context, Record};

/// 응답을 기다리는 요청을 기억하는 개수
const MAX_WAITING: usize = 64;
/// 거절할 때만 쓰는 상태 `BadDeviceFailure`
const REFUSED: [u8; 4] = 0x808b_0000_u32.to_le_bytes();
pub(super) const MAX_MESSAGE: usize = 1 << 24;

pub async fn serve(client: TcpStream, peer: SocketAddr, backend: Arc<Backend>) -> std::io::Result<()> {
    let server = TcpStream::connect(backend.address).await?;
    server.set_nodelay(true)?;
    let log = Mutex::new(Log {
        ctx: backend.space.context().clone(),
        peer: peer.to_string(),
        waiting: VecDeque::new(),
    });
    let (from_client, to_client) = client.into_split();
    let (from_server, to_server) = server.into_split();
    let with_log = |run: &mut dyn FnMut(&mut Log)| run(&mut log.lock().unwrap_or_else(PoisonError::into_inner));
    let requests = copy(from_client, to_server, |event| {
        backend.space.refresh();
        let mut act = Act::Pass;
        with_log(&mut |log| act = log.request(&event));
        act
    });
    let responses = answer(from_server, to_client, |message| {
        let mut act = Act::Pass;
        with_log(&mut |log| act = log.response(message));
        act
    });
    tokio::select! {
        done = requests => done,
        done = responses => done,
    }
}

/// 서버의 응답을 메시지 단위로 옮긴다. 보내지 않은 응답만큼 뒤의 순번을 당겨 빈 번호가 생기지 않게 한다.
async fn answer(mut from: OwnedReadHalf, mut to: OwnedWriteHalf, on: impl Fn(&[u8]) -> Act) -> std::io::Result<()> {
    let mut dropped = 0u32;
    // 여러 조각으로 나뉜 응답은 첫 조각에서 정한 대로 한다
    let mut going: Option<Act> = None;
    loop {
        let mut message = vec![0u8; 8];
        if from.read_exact(&mut message).await.is_err() {
            return Ok(());
        }
        let size = u32_at(&message, 4).unwrap_or(0) as usize;
        if !(8..=MAX_MESSAGE).contains(&size) {
            return Ok(());
        }
        message.resize(size, 0);
        from.read_exact(&mut message[8..]).await?;
        let act = match going {
            Some(act) => match act {
                Act::Delay(_) => Act::Pass,
                other => other,
            },
            None => on(&message),
        };
        going = (message.get(3) == Some(&b'C')).then_some(act);
        if act.mutes() {
            dropped = dropped.wrapping_add(1);
        }
        if let Some(at) = sequence_at(&message)
            && let Some(number) = u32_at(&message, at)
        {
            message[at..at + 4].copy_from_slice(&number.wrapping_sub(dropped).to_le_bytes());
        }
        act.send(&mut to, &message).await?;
    }
}

/// 순번이 적힌 자리. 보안 정책이 None 이라 평문이고 서명이 없다
fn sequence_at(message: &[u8]) -> Option<usize> {
    match message.get(..3)? {
        b"MSG" | b"CLO" => Some(16),
        b"OPN" => {
            // 채널 번호 다음에 정책 URI, 인증서, 지문이 길이와 함께 온다
            let mut at = 12usize;
            for _ in 0..3 {
                let length = u32_at(message, at)? as i32;
                at = at.checked_add(4)?.checked_add(usize::try_from(length.max(0)).ok()?)?;
            }
            Some(at)
        }
        _ => None,
    }
}

async fn copy(mut from: OwnedReadHalf, mut to: OwnedWriteHalf, on: impl Fn(Event) -> Act) -> std::io::Result<()> {
    let mut buffer = vec![0u8; 16 * 1024];
    let mut messages = Messages::default();
    loop {
        let count = from.read(&mut buffer).await?;
        let Some(bytes) = buffer.get(..count).filter(|bytes| !bytes.is_empty()) else {
            return Ok(());
        };
        let cut = std::cell::Cell::new(false);
        messages.feed(bytes, &|event| cut.set(cut.get() || on(event) == Act::Close));
        if cut.get() {
            return Err(std::io::ErrorKind::ConnectionAborted.into());
        }
        to.write_all(bytes).await?;
    }
}

#[derive(Debug, PartialEq)]
enum Event {
    /// 메시지 하나. 로그에 남길 앞부분만 있다
    Message(Vec<u8>),
    Malformed(Vec<u8>),
}

/// 바이트 흐름을 OPC UA TCP 메시지(OPC 10000-6 7.1.2.2)로 나눈다. 앞부분만 모으므로 큰 메시지도 메모리를 쓰지 않는다.
#[derive(Default)]
struct Messages {
    head: Vec<u8>,
    /// 지금 메시지에서 남은 바이트
    left: usize,
    broken: bool,
}

impl Messages {
    fn feed(&mut self, mut bytes: &[u8], on: &impl Fn(Event)) {
        while !bytes.is_empty() && !self.broken {
            if self.head.len() < 8 {
                let (now, rest) = bytes.split_at(bytes.len().min(8 - self.head.len()));
                self.head.extend_from_slice(now);
                bytes = rest;
                let Some(size) = self.head.get(4..8).and_then(|size| size.try_into().ok()) else {
                    return;
                };
                let size = u32::from_le_bytes(size) as usize;
                let kind = self.head.get(..3).unwrap_or_default();
                let known = [b"HEL", b"ACK", b"ERR", b"RHE", b"OPN", b"MSG", b"CLO"]
                    .iter()
                    .any(|name| name.as_slice() == kind);
                if !known || !(8..=MAX_MESSAGE).contains(&size) {
                    self.broken = true;
                    return on(Event::Malformed(std::mem::take(&mut self.head)));
                }
                self.left = size - 8;
            }
            let (now, rest) = bytes.split_at(bytes.len().min(self.left));
            let room = (MAX_LOGGED + 1).saturating_sub(self.head.len());
            self.head.extend_from_slice(&now[..now.len().min(room)]);
            self.left -= now.len();
            bytes = rest;
            if self.left == 0 {
                on(Event::Message(std::mem::take(&mut self.head)));
            }
        }
    }
}

struct Log {
    ctx: Context,
    peer: String,
    waiting: VecDeque<(u64, Vec<u8>, Act)>,
}

impl Log {
    /// 접속을 끊어야 하면 `Close` 를 돌려준다. 늦추거나 답하지 않을 것은 응답이 올 때 한다
    fn request(&mut self, event: &Event) -> Act {
        let message = match event {
            Event::Malformed(bytes) => {
                self.push(bytes, None, "Not an OPC UA message".into(), Some("malformed"), Act::Pass);
                return Act::Pass;
            }
            Event::Message(message) => message,
        };
        if message.starts_with(b"CLO") {
            self.push(message, None, "CloseSecureChannel".into(), None, Act::Pass);
            return Act::Pass;
        }
        let key = key(message);
        // 나뉜 메시지는 첫 조각만 남긴다
        if self.waiting.iter().any(|(waiting, ..)| *waiting == key) {
            return Act::Pass;
        }
        let want = match service(message).as_str() {
            "Read" => Some(Want::Read),
            "Write" => Some(Want::Write),
            _ => None,
        };
        // 거절은 값을 다루는 쪽(`nodes.rs`)이 한다
        let act = match self.ctx.act(|_| true, want) {
            Act::Refuse(_) => Act::Pass,
            act => act,
        };
        if act == Act::Close {
            self.push(message, None, service(message), None, act);
            return act;
        }
        if self.waiting.len() == MAX_WAITING {
            self.waiting.pop_front();
        }
        self.waiting.push_back((key, message.clone(), act));
        act
    }

    fn response(&mut self, message: &[u8]) -> Act {
        if message.starts_with(b"ERR") {
            let request = self.waiting.pop_back().map(|(_, request, _)| request).unwrap_or_default();
            let status = u32_at(message, 8).map(StatusCode::from).unwrap_or_default();
            self.push(
                &request,
                Some(message),
                format!("Connection refused: {status}"),
                Some("malformed"),
                Act::Pass,
            );
            return Act::Pass;
        }
        let key = key(message);
        let Some(place) = self.waiting.iter().position(|(waiting, ..)| *waiting == key) else {
            return Act::Pass;
        };
        let Some((_, request, act)) = self.waiting.remove(place) else {
            return Act::Pass;
        };
        let fault = service_result(message).filter(|status| status.is_bad());
        let summary = match fault {
            Some(status) => format!("{}: {status}", service(&request)),
            None => service(&request),
        };
        // 값 변경 알림은 답을 미루지 않고 막기만 한다
        let act = if service(&request) == "Publish" && self.ctx.holds_back() == Act::Silent {
            Act::Silent
        } else {
            act
        };
        let refused = matches!(service(&request).as_str(), "Read" | "Write")
            && self
                .ctx
                .only(|_, bank| bank.fault.as_ref().is_some_and(|fault| fault.kind == Kind::Refuse))
                == Some(true)
            && message.windows(4).any(|bytes| bytes == REFUSED);
        let shown = if refused { Act::Refuse(0) } else { act };
        self.push(&request, Some(message), summary, None, shown);
        act
    }

    fn push(&self, request: &[u8], response: Option<&[u8]>, summary: String, problem: Option<&'static str>, act: Act) {
        self.ctx.log(Record {
            act,
            peer: self.peer.clone(),
            device: self.ctx.only(|device, _| device.id.clone()),
            request,
            response,
            unasked: is_session(&summary),
            summary,
            problem,
            ..Record::default()
        });
    }
}

/// 채널과 세션을 열고 닫는 요청인가. 거절당하면 이름 뒤에 까닭이 붙는다
fn is_session(summary: &str) -> bool {
    let service = summary.split(':').next().unwrap_or_default();
    [
        "Hello",
        "OpenSecureChannel",
        "CloseSecureChannel",
        "CreateSession",
        "ActivateSession",
        "CloseSession",
    ]
    .contains(&service)
}

pub(super) fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

/// 요청과 응답을 잇는 값. MSG 는 요청 번호, HEL·ACK 와 OPN 은 한 번에 하나뿐이라 고정 값이다.
fn key(message: &[u8]) -> u64 {
    match message.get(..3) {
        Some(b"MSG") => u32_at(message, 20).unwrap_or(0).into(),
        Some(b"OPN") => u64::MAX,
        _ => u64::MAX - 1,
    }
}

/// MSG 본문의 서비스 번호. 번호는 네 바이트 꼴 NodeId (`01 00 <u16>`) 로 온다.
fn service_id(message: &[u8]) -> Option<u32> {
    match message.get(24..28)? {
        [1, 0, low, high] => Some(u16::from_le_bytes([*low, *high]).into()),
        _ => None,
    }
}

fn service(request: &[u8]) -> String {
    match request.get(..3) {
        Some(b"HEL") => "Hello".into(),
        Some(b"OPN") => "OpenSecureChannel".into(),
        _ => match service_id(request).map(ObjectId::try_from) {
            Some(Ok(id)) => {
                let name = format!("{id:?}");
                name.split("Request").next().unwrap_or_default().to_string()
            }
            _ => "Unknown service".into(),
        },
    }
}

fn service_result(response: &[u8]) -> Option<StatusCode> {
    if !response.starts_with(b"MSG") {
        return None;
    }
    service_id(response)?;
    // 서비스 번호 4, 시각 8, 요청 핸들 4 다음이 결과다
    u32_at(response, 24 + 16).map(StatusCode::from)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    fn split(chunks: &[&[u8]]) -> Vec<Event> {
        let events = RefCell::new(Vec::new());
        let mut messages = Messages::default();
        for chunk in chunks {
            messages.feed(chunk, &|event| events.borrow_mut().push(event));
        }
        events.into_inner()
    }

    #[test]
    fn messages_are_cut_at_their_length_field() {
        let one = b"CLOF\x09\0\0\0a";
        let two = b"MSGF\x0a\0\0\0bc";
        let joined = [one.as_slice(), two].concat();
        let expected = vec![Event::Message(one.to_vec()), Event::Message(two.to_vec())];
        assert_eq!(split(&[&joined]), expected);
        let single: Vec<&[u8]> = joined.chunks(1).collect();
        assert_eq!(split(&single), expected);
    }

    #[test]
    fn bad_headers_stop_the_log_and_large_messages_are_cut() {
        assert_eq!(split(&[b"GET / HTTP/1.1\r\n"]), vec![Event::Malformed(b"GET / HT".to_vec())]);
        assert_eq!(split(&[b"MSGF\x07\0\0\0"]), vec![Event::Malformed(b"MSGF\x07\0\0\0".to_vec())]);
        assert_eq!(split(&[b"MSGF\xff\xff\xff\xff"]).len(), 1);
        let mut large = b"MSGF\0\0\x01\0".to_vec();
        large.resize(0x10000, 7);
        let events = split(&[&large]);
        assert!(matches!(events.as_slice(), [Event::Message(head)] if head.len() == MAX_LOGGED + 1));
    }

    #[test]
    fn services_are_named_from_their_encoding_id() {
        let mut message = b"MSGF\0\0\0\0".to_vec();
        message.extend([0; 12]);
        message.extend(7u32.to_le_bytes());
        message.extend([1, 0, 0x77, 0x02]);
        assert_eq!((key(&message), service(&message).as_str()), (7, "Read"));
        assert_eq!(service(b"MSGF"), "Unknown service");
    }
}
