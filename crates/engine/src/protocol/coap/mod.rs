//! CoAP 서버 (RFC 7252, Observe 는 RFC 7641, 긴 응답의 Block2 는 RFC 7959)

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use fieldmock_core::Point;
use tokio::net::UdpSocket;
use tokio::time::Instant;

use crate::bank::{Bank, Fault, Slot};
use crate::fault::{Act, Kind as Trouble, Mailer, Want};
use crate::protocol::http::check_path;
use crate::protocol::mqtt::payload;
use crate::protocol::{Context, Endpoint, Field, Meta, Protocol, Record, Running, Starting, Support, transport};

pub(crate) mod client;
mod message;

use message::*;

const DISCOVERY: &str = "/.well-known/core";
const PLAIN: u32 = 0;
const LINKS: u32 = 40;
const JSON: u32 = 50;
const MAX_PAYLOAD: usize = 1024;
const MAX_OBSERVERS: usize = 64;
const POLL: Duration = Duration::from_millis(100);
/// 4.8절의 ACK_TIMEOUT(임의 배율은 1.25 로 고정)과 MAX_RETRANSMIT
const ACK_WITHIN: Duration = Duration::from_millis(2500);
const MAX_RETRANSMIT: u32 = 4;
/// 기본 Max-Age 60초가 지나기 전에 값이 그대로여도 알린다
const REFRESH: Duration = Duration::from_secs(50);

pub struct Coap;

impl Protocol for Coap {
    fn meta(&self) -> Meta {
        Meta::new("coap", "CoAP", "coap", Support::Full)
            .udp(5683, 5683)
            .field(
                Field::select("payload", "Payload", &["plain", "json"])
                    .help("Used when the client asks for no format. json sends {\"name\", \"value\", \"unit\"} and takes a JSON value or {\"value\"}"),
            )
            .address("resource path that starts with /", &["/sensors/temperature"])
            .note("GET and PUT on one resource per point, /.well-known/core, confirmable and non-confirmable messages, Observe with confirmable notifications for up to 64 observers, Block2 for long answers. No Block1, no DTLS")
            .faults(&Trouble::ALL)
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        let path = point.at.trim();
        check_path(path)?;
        if path == DISCOVERY {
            return Err(format!("{DISCOVERY} is the list of resources"));
        }
        if path.split('/').any(|part| part.len() > 255) {
            return Err("a part of the path cannot be longer than 255 bytes".into());
        }
        Ok(None)
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            let Endpoint::Udp(address) = ctx.endpoint().clone() else {
                return Err(format!("CoAP cannot run on {}", ctx.endpoint()));
            };
            let socket = Arc::new(transport::bind_udp(address).await?);
            let server = Server {
                ctx,
                mailer: Mailer::new(&socket),
                socket,
                observers: Vec::new(),
                next_id: rand::random(),
            };
            Ok(Running::new(tokio::spawn(server.run())))
        })
    }
}

struct Observer {
    peer: SocketAddr,
    token: Vec<u8>,
    path: String,
    format: u32,
    seq: u32,
    shown: Vec<u8>,
    sent: Instant,
    waiting: Option<Waiting>,
    /// 알림에 한 번이라도 답했는지. 답한 적 없는 주소는 위조됐을 수 있어 조금만 보낸다
    confirmed: bool,
}

/// 확인을 기다리는 알림
struct Waiting {
    id: u16,
    bytes: Vec<u8>,
    due: Instant,
    tries: u32,
}

struct Server {
    ctx: Context,
    socket: Arc<UdpSocket>,
    mailer: Mailer,
    observers: Vec<Observer>,
    next_id: u16,
}

/// 응답의 코드·형식·본문
struct Reply {
    code: u8,
    format: u32,
    body: Vec<u8>,
}

fn fail(code: u8, text: &str) -> Reply {
    Reply {
        code,
        format: PLAIN,
        body: text.into(),
    }
}

impl Server {
    async fn run(mut self) {
        let mut buffer = vec![0; 65_536];
        let mut poll = tokio::time::interval(POLL);
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                received = self.socket.recv_from(&mut buffer) => match received {
                    Ok((size, peer)) => self.receive(buffer.get(..size).unwrap_or_default(), peer).await,
                    Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
                },
                _ = poll.tick() => self.notify().await,
            }
        }
    }

    fn take_id(&mut self) -> u16 {
        self.next_id = self.next_id.wrapping_add(1);
        self.next_id
    }

    fn log(&self, peer: SocketAddr, request: &[u8], response: Option<&[u8]>, summary: String, problem: Option<&'static str>, act: Act) {
        self.ctx.log(Record {
            act,
            unasked: summary.starts_with("notify "),
            peer: peer.to_string(),
            device: self.ctx.only(|device, _| device.id.clone()),
            request,
            response,
            summary,
            problem,
            ..Record::default()
        });
    }

    async fn receive(&mut self, bytes: &[u8], peer: SocketAddr) {
        let request = match parse(bytes) {
            Ok(request) => request,
            Err(bad) => {
                let reset = match bad {
                    Bad::Format(Kind::Con, id) => Some(Message::empty(Kind::Rst, id).encode()),
                    _ => None,
                };
                self.log(
                    peer,
                    bytes,
                    reset.as_deref(),
                    "unreadable message".into(),
                    Some("malformed"),
                    Act::Pass,
                );
                if let Some(reset) = reset {
                    let _ = self.socket.send_to(&reset, peer).await;
                }
                return;
            }
        };
        match (request.kind, request.code >> 5) {
            (Kind::Ack | Kind::Rst, _) => return self.settle(&request, peer),
            (Kind::Con | Kind::Non, 0) if request.code != EMPTY => {}
            // 빈 CON 은 CoAP 핑이고, 응답 코드가 든 CON 은 우리가 부탁한 적이 없다
            (Kind::Con, _) => {
                let reset = Message::empty(Kind::Rst, request.id).encode();
                self.log(peer, bytes, Some(&reset), "ping or unexpected response".into(), None, Act::Pass);
                let _ = self.socket.send_to(&reset, peer).await;
                return;
            }
            _ => return,
        }
        let path = request.path();
        let want = match request.code {
            GET if path != DISCOVERY => Some(Want::Read),
            PUT => Some(Want::Write),
            _ => None,
        };
        let act = self.ctx.act(|_| true, want);
        let mut reply = if act.rejects() {
            fail(code(5, 0), "the device has a fault")
        } else {
            self.answer(&request, &path)
        };
        let mut options = Vec::new();
        if request.code == GET {
            self.observers
                .retain(|observer| observer.peer != peer || observer.token != request.token);
            let watch = request.number(OBSERVE) == Some(0) && reply.code == code(2, 5) && path != DISCOVERY;
            if watch
                && self.observers.len() >= MAX_OBSERVERS
                && let Some(silent) = self.observers.iter().position(|observer| !observer.confirmed)
            {
                self.observers.remove(silent);
            }
            if watch && self.observers.len() < MAX_OBSERVERS {
                options.push((OBSERVE, uint(1)));
                self.observers.push(Observer {
                    peer,
                    token: request.token.clone(),
                    path: path.clone(),
                    format: reply.format,
                    seq: 1,
                    shown: reply.body.clone(),
                    sent: Instant::now(),
                    waiting: None,
                    confirmed: false,
                });
            }
        }
        if reply.code == code(2, 5) {
            match block(&request, &reply.body) {
                Some((range, Some(option))) => {
                    options.extend([(CONTENT_FORMAT, uint(reply.format)), (BLOCK2, uint(option))]);
                    reply.body = reply.body.get(range).unwrap_or_default().to_vec();
                }
                Some((_, None)) => options.push((CONTENT_FORMAT, uint(reply.format))),
                None => reply = fail(code(4, 0), "no such block"),
            }
        }
        let (kind, id) = match request.kind {
            Kind::Con => (Kind::Ack, request.id),
            _ => (Kind::Non, self.take_id()),
        };
        let response = Message {
            kind,
            code: reply.code,
            id,
            token: request.token.clone(),
            options,
            payload: reply.body,
        }
        .encode();
        let method = match request.code {
            GET => "GET",
            PUT => "PUT",
            _ => "method",
        };
        let summary = format!("{method} {path} → {}.{:02}", reply.code >> 5, reply.code & 0x1f);
        self.log(peer, bytes, Some(&response), summary, None, act);
        self.mailer.send(act, response, peer).await;
    }

    fn answer(&self, request: &Message, path: &str) -> Reply {
        // 5.4.1: 모르는 홀수 번호 옵션이 있으면 처리하지 않는다. 3, 7, 15 는 Uri-Host, Uri-Port, Uri-Query 다
        let known = [IF_MATCH, 3, IF_NONE_MATCH, 7, URI_PATH, 15, ACCEPT, BLOCK2, PROXY_URI, PROXY_SCHEME];
        if request.options.iter().any(|(number, _)| number % 2 == 1 && !known.contains(number)) {
            return fail(code(4, 2), "unsupported critical option");
        }
        if request.option(PROXY_URI).or(request.option(PROXY_SCHEME)).is_some() {
            return fail(code(5, 5), "this is not a proxy");
        }
        let run = |device: &crate::workspace::DeviceConfig, bank: &mut Bank| {
            let usual = if device.text("payload") == Some("json") { JSON } else { PLAIN };
            match request.code {
                GET => read(bank, path, request, usual),
                PUT => write(bank, path, request, usual),
                _ => fail(code(4, 5), "use GET or PUT"),
            }
        };
        self.ctx.only(run).unwrap_or_else(|| fail(code(5, 3), "the device is stopped"))
    }

    /// 알림에 대한 확인(ACK)이나 거절(RST)
    fn settle(&mut self, message: &Message, peer: SocketAddr) {
        let ours = |observer: &Observer| observer.peer == peer && observer.waiting.as_ref().is_some_and(|waiting| waiting.id == message.id);
        if message.kind == Kind::Rst {
            self.observers.retain(|observer| !ours(observer));
        } else if let Some(observer) = self.observers.iter_mut().find(|observer| ours(observer)) {
            observer.waiting = None;
            observer.confirmed = true;
        }
    }

    /// 알림은 늘 확인을 받는다. 답이 없는 상대는 재전송이 끝나면 지우므로 위조된 주소로 계속 보내지 않는다.
    async fn notify(&mut self) {
        if self.ctx.holds_back().mutes() {
            return;
        }
        let now = Instant::now();
        for mut observer in std::mem::take(&mut self.observers) {
            if let Some(waiting) = &mut observer.waiting {
                if now >= waiting.due {
                    if waiting.tries == if observer.confirmed { MAX_RETRANSMIT } else { 1 } {
                        continue;
                    }
                    waiting.tries += 1;
                    waiting.due = now + ACK_WITHIN * 2u32.pow(waiting.tries);
                    let _ = self.socket.send_to(&waiting.bytes, observer.peer).await;
                }
                self.observers.push(observer);
                continue;
            }
            let body = self.ctx.only(|_, bank| {
                let point = bank.map.points.iter().find(|point| point.at.trim() == observer.path)?;
                Some(payload::encode(bank, point, observer.format == PLAIN))
            });
            let body = body.flatten();
            if body.as_ref() == Some(&observer.shown) && now - observer.sent < REFRESH {
                self.observers.push(observer);
                continue;
            }
            observer.seq = (observer.seq + 1) & 0x00ff_ffff;
            let id = self.take_id();
            let gone = body.is_none();
            let (status, options) = if gone {
                (code(4, 4), Vec::new())
            } else {
                (
                    code(2, 5),
                    vec![(OBSERVE, uint(observer.seq)), (CONTENT_FORMAT, uint(observer.format))],
                )
            };
            let mut shown = body.unwrap_or_default();
            observer.shown.clone_from(&shown);
            shown.truncate(MAX_PAYLOAD);
            let bytes = Message {
                kind: Kind::Con,
                code: status,
                id,
                token: observer.token.clone(),
                options,
                payload: shown,
            }
            .encode();
            self.log(observer.peer, &bytes, None, format!("notify {}", observer.path), None, Act::Pass);
            let _ = self.socket.send_to(&bytes, observer.peer).await;
            if !gone {
                observer.sent = now;
                observer.waiting = Some(Waiting {
                    id,
                    bytes,
                    due: now + ACK_WITHIN,
                    tries: 0,
                });
                self.observers.push(observer);
            }
        }
    }
}

/// 보낼 범위와, 나눠 보낼 때의 Block2 값. 없는 블록이면 `None`
fn block(request: &Message, body: &[u8]) -> Option<(std::ops::Range<usize>, Option<u32>)> {
    let asked = match request.option(BLOCK2) {
        Some(_) => Some(request.number(BLOCK2).filter(|value| value & 7 != 7 && *value < 1 << 24)?),
        None => None,
    };
    let (number, exponent) = asked.map_or((0, 6), |value| (value >> 4, value & 7));
    let size = 16usize << exponent;
    if asked.is_none() && body.len() <= size {
        return Some((0..body.len(), None));
    }
    let start = (number as usize).checked_mul(size)?;
    if start >= body.len() && number > 0 {
        return None;
    }
    let end = (start + size).min(body.len());
    let more = u32::from(end < body.len());
    Some((start..end, Some(number << 4 | more << 3 | exponent)))
}

fn read(bank: &Bank, path: &str, request: &Message, usual: u32) -> Reply {
    let accept = request.option(ACCEPT).map(|_| request.number(ACCEPT).unwrap_or(u32::MAX));
    let refused = || fail(code(4, 6), "available as text/plain or application/json");
    if path == DISCOVERY {
        return match accept {
            None | Some(LINKS) => Reply {
                code: code(2, 5),
                format: LINKS,
                body: links(bank).into_bytes(),
            },
            _ => refused(),
        };
    }
    let Some(point) = bank.map.points.iter().find(|point| point.at.trim() == path) else {
        return fail(code(4, 4), payload::reason(Fault::Unmapped));
    };
    let format = accept.unwrap_or(usual);
    if format != PLAIN && format != JSON {
        return refused();
    }
    Reply {
        code: code(2, 5),
        format,
        body: payload::encode(bank, point, format == PLAIN),
    }
}

fn write(bank: &mut Bank, path: &str, request: &Message, usual: u32) -> Reply {
    let Some(point) = bank.map.points.iter().find(|point| point.at.trim() == path) else {
        return fail(code(4, 4), payload::reason(Fault::Unmapped));
    };
    let name = point.name.clone();
    // 자원은 늘 있고 ETag 는 쓰지 않는다. 빈 If-Match 만 맞는다
    if request.option(IF_NONE_MATCH).is_some() || request.option(IF_MATCH).is_some_and(|tag| !tag.is_empty()) {
        return fail(code(4, 12), "the condition is not met");
    }
    if request.payload.len() > MAX_PAYLOAD {
        return fail(code(4, 13), "the payload is larger than 1024 bytes");
    }
    let format = match request.option(CONTENT_FORMAT) {
        Some(_) => request.number(CONTENT_FORMAT).unwrap_or(u32::MAX),
        None => usual,
    };
    if format != PLAIN && format != JSON {
        return fail(code(4, 15), "send text/plain or application/json");
    }
    match payload::decode(&request.payload, format == PLAIN).and_then(|value| bank.set(&name, &value)) {
        Ok(()) => fail(code(2, 4), ""),
        Err(fault) => {
            let status = match fault {
                Fault::Unmapped => code(4, 4),
                Fault::ReadOnly => code(4, 5),
                Fault::Invalid => code(4, 0),
            };
            fail(status, payload::reason(fault))
        }
    }
}

/// 자원 목록 (RFC 6690)
fn links(bank: &Bank) -> String {
    let links = bank.map.points.iter().map(|point| {
        let href: String = point
            .at
            .trim()
            .bytes()
            .map(|byte| match byte {
                b'/' | b'-' | b'.' | b'_' | b'~' | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' => char::from(byte).to_string(),
                _ => format!("%{byte:02X}"),
            })
            .collect();
        let title: String = point.name.chars().filter(|c| !c.is_control()).collect();
        let title = title.replace('\\', "\\\\").replace('"', "\\\"");
        format!("<{href}>;ct=\"0 50\";obs;title=\"{title}\"")
    });
    links.collect::<Vec<_>>().join(",")
}
