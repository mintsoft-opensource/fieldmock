//! 플랫폼 쪽. 기기가 등록해 오기를 기다렸다가 상태와 정보를 묻고, 경보는 마지막에 받은 것을 읽는다.
//! 한 주소를 여러 기기가 함께 쓰므로 소켓은 주소마다 하나이고, 클라이언트들이 나눠 쓴다.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::Duration;

use fieldmock_core::{DataType, Point, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream};
use tokio::net::{TcpListener, TcpStream, UdpSocket, lookup_host};
use tokio::sync::{mpsc, oneshot};
use tokio::task::{AbortHandle, JoinSet};
use tokio::time::{Instant, sleep, timeout};

use super::sip::{self, Message, Parsed};
use super::{Settings, random, xml};
use crate::chunks;
use crate::client::{Failure, io, mismatch};
use crate::workspace::DeviceConfig;

/// 답이 없던 기기는 4초 안에 등록을 다시 보낸다
const REGISTRATION: Duration = Duration::from_secs(6);
const ANSWER: Duration = Duration::from_secs(3);
/// 등록을 기다리고 답을 기다리는 시간을 더한 것보다 넉넉해야 까닭을 알릴 수 있다
pub const LONGEST: Duration = Duration::from_secs(12);
const EXPIRES: u32 = 3600;
/// 기억하는 기기의 수. 누구나 아무 번호로 보낼 수 있다
const MOST: usize = 500;

/// 기기와 이어진 길
#[derive(Clone)]
enum Peer {
    Udp(Arc<UdpSocket>, SocketAddr),
    Tcp(mpsc::UnboundedSender<Vec<u8>>),
}

impl Peer {
    async fn send(&self, bytes: &[u8]) {
        match self {
            Peer::Udp(socket, address) => {
                let _ = socket.send_to(bytes, address).await;
            }
            Peer::Tcp(sender) => {
                let _ = sender.send(bytes.to_vec());
            }
        }
    }

    fn is(&self, other: &Peer) -> bool {
        match (self, other) {
            (Peer::Udp(_, one), Peer::Udp(_, other)) => one == other,
            (Peer::Tcp(one), Peer::Tcp(other)) => one.same_channel(other),
            _ => false,
        }
    }
}

struct Waiting {
    call: String,
    device: String,
    kind: String,
    sn: u32,
    /// 기기가 질의를 받았다고 했다
    accepted: bool,
    done: oneshot::Sender<Result<Vec<u8>, u16>>,
}

#[derive(Default)]
struct Book {
    peers: HashMap<String, Peer>,
    passwords: HashMap<String, String>,
    nonces: HashMap<String, String>,
    alarms: HashMap<String, Vec<u8>>,
    waiting: Vec<Waiting>,
    sn: u32,
}

struct Platform {
    tcp: bool,
    address: SocketAddr,
    book: Arc<Mutex<Book>>,
    task: AbortHandle,
}

impl Drop for Platform {
    fn drop(&mut self) {
        self.task.abort();
    }
}

type Key = (SocketAddr, bool);

static PLATFORMS: LazyLock<tokio::sync::Mutex<HashMap<Key, Weak<Platform>>>> = LazyLock::new(Default::default);
/// 클라이언트를 닫았다가 다시 열면 기기는 등록된 줄 알고 있으므로, 전에 등록한 곳으로 바로 묻는다
static KNOWN: LazyLock<Mutex<HashMap<(SocketAddr, String), SocketAddr>>> = LazyLock::new(Default::default);

impl Platform {
    async fn shared(target: &str, tcp: bool) -> Result<Arc<Self>, Failure> {
        let address = lookup_host(target).await.ok().and_then(|mut found| found.next());
        let address = address.ok_or_else(|| Failure::Io(format!("cannot find the server {target}")))?;
        let mut platforms = PLATFORMS.lock().await;
        platforms.retain(|_, platform| platform.strong_count() > 0);
        let key = (address, tcp);
        if let Some(platform) = platforms.get(&key).and_then(Weak::upgrade) {
            return Ok(platform);
        }
        let book = Arc::new(Mutex::new(Book::default()));
        let started = Instant::now();
        let task = loop {
            // 방금 닫은 소켓이 아직 남아 있을 수 있다
            let result = if tcp {
                TcpListener::bind(address)
                    .await
                    .map(|listener| tokio::spawn(accept(listener, address, book.clone())))
            } else {
                UdpSocket::bind(address).await.map(|socket| {
                    let socket = Arc::new(socket);
                    for ((_, device), peer) in KNOWN.lock().unwrap().iter().filter(|((at, _), _)| *at == address) {
                        let peer = Peer::Udp(socket.clone(), *peer);
                        book.lock().unwrap().peers.insert(device.clone(), peer);
                    }
                    tokio::spawn(receive(socket, address, book.clone()))
                })
            };
            match result {
                Ok(task) => break task.abort_handle(),
                Err(error) if error.kind() == ErrorKind::AddrInUse && started.elapsed() < Duration::from_secs(1) => {
                    sleep(Duration::from_millis(50)).await;
                }
                Err(error) => return Err(Failure::Io(crate::protocol::transport::explain(&error, address))),
            }
        };
        let platform = Arc::new(Platform { tcp, address, book, task });
        platforms.insert(key, Arc::downgrade(&platform));
        Ok(platform)
    }

    async fn ask(&self, settings: &Settings, kind: &str) -> Result<[Vec<u8>; 2], Failure> {
        let device = &settings.device;
        let started = Instant::now();
        let peer = loop {
            if let Some(peer) = self.book.lock().unwrap().peers.get(device).cloned() {
                break peer;
            }
            if started.elapsed() > REGISTRATION {
                return Err(Failure::Io(format!("no device has connected to {} yet", self.address)));
            }
            sleep(Duration::from_millis(20)).await;
        };
        let (done, mut answered) = oneshot::channel();
        let call = random();
        let sn = {
            let mut book = self.book.lock().unwrap();
            book.sn = book.sn.wrapping_add(1).max(1);
            let sn = book.sn;
            book.waiting.retain(|one| !one.done.is_closed());
            book.waiting.push(Waiting {
                call: call.clone(),
                device: device.clone(),
                kind: kind.into(),
                sn,
                accepted: false,
                done,
            });
            sn
        };
        let body = xml::query(kind, sn, device);
        let (server, domain, address) = (&settings.server, &settings.domain, self.address);
        let request = format!(
            "MESSAGE sip:{device}@{domain} SIP/2.0\r\nVia: SIP/2.0/{} {address};rport;branch=z9hG4bK{}\r\nFrom: <sip:{server}@{domain}>;tag={}\r\nTo: <sip:{device}@{domain}>\r\nCall-ID: {call}\r\nCSeq: 1 MESSAGE\r\nMax-Forwards: 70\r\nUser-Agent: FieldMock\r\nContent-Type: Application/MANSCDP+xml\r\nContent-Length: {}\r\n\r\n{body}",
            if self.tcp { "TCP" } else { "UDP" },
            random(),
            random(),
            body.len()
        )
        .into_bytes();
        let asked = Instant::now();
        let accepted = || {
            let book = self.book.lock().unwrap();
            book.waiting.iter().any(|one| one.call == call && one.accepted)
        };
        while asked.elapsed() < ANSWER {
            if !accepted() {
                peer.send(&request).await;
            }
            // UDP 는 답이 올 때까지 다시 보낸다. 같은 요청에 기기는 한 번만 답한다
            let wait = if self.tcp { ANSWER } else { Duration::from_millis(700) };
            if let Ok(answer) = timeout(wait, &mut answered).await {
                let answer = answer.map_err(|_| mismatch())?.map_err(Failure::Exception)?;
                return Ok([request, answer]);
            }
        }
        // 살아 있지만 이 질의에는 답하지 않는 기기다
        if accepted() {
            return Err(Failure::Io(NO_ANSWER.into()));
        }
        // 기기가 꺼졌거나 다른 포트로 다시 등록할 것이다
        let mut book = self.book.lock().unwrap();
        if book.peers.get(device).is_some_and(|known| known.is(&peer)) {
            book.peers.remove(device);
            KNOWN.lock().unwrap().remove(&(self.address, device.clone()));
        }
        Err(Failure::Timeout)
    }
}

async fn receive(socket: Arc<UdpSocket>, target: SocketAddr, book: Arc<Mutex<Book>>) {
    let mut buffer = vec![0; 65536];
    loop {
        // 닫힌 포트로 보낸 뒤의 오류는 소켓의 끝이 아니다
        let Ok((count, address)) = socket.recv_from(&mut buffer).await else {
            sleep(Duration::from_millis(20)).await;
            continue;
        };
        if let Parsed::Whole(message, _) = Message::parse(&buffer[..count]) {
            let peer = Peer::Udp(socket.clone(), address);
            if let Some(reply) = handle(target, &book, &message, &buffer[..count], &peer) {
                peer.send(&reply).await;
            }
        }
    }
}

async fn accept(listener: TcpListener, target: SocketAddr, book: Arc<Mutex<Book>>) {
    // 플랫폼을 닫으면 접속들도 함께 끊긴다
    let mut links = JoinSet::new();
    loop {
        let accepted = listener.accept().await;
        while links.try_join_next().is_some() {}
        match accepted {
            Ok((stream, _)) if links.len() < MOST => {
                links.spawn(serve(stream, target, book.clone()));
            }
            Ok(_) => {}
            // 열 수 있는 파일이 바닥나면 오류가 곧바로 되풀이된다
            Err(_) => sleep(Duration::from_millis(50)).await,
        }
    }
}

async fn serve(stream: TcpStream, target: SocketAddr, book: Arc<Mutex<Book>>) {
    let (sender, mut outgoing) = mpsc::unbounded_channel::<Vec<u8>>();
    let peer = Peer::Tcp(sender);
    let (mut from, mut to) = stream.into_split();
    let mut buffer = Vec::new();
    'link: loop {
        tokio::select! {
            count = from.read_buf(&mut buffer) => {
                if !matches!(count, Ok(1..)) || buffer.len() > sip::MAX_MESSAGE + 4 {
                    break;
                }
                loop {
                    let blank = buffer.iter().take_while(|byte| matches!(byte, b'\r' | b'\n')).count();
                    buffer.drain(..blank);
                    let (message, used) = match Message::parse(&buffer) {
                        Parsed::Whole(message, used) => (message, used),
                        Parsed::Partial => break,
                        Parsed::Bad => break 'link,
                    };
                    let bytes: Vec<u8> = buffer.drain(..used).collect();
                    if let Some(reply) = handle(target, &book, &message, &bytes, &peer) {
                        peer.send(&reply).await;
                    }
                }
            }
            bytes = outgoing.recv() => {
                if to.write_all(&bytes.unwrap_or_default()).await.is_err() {
                    break;
                }
            }
        }
    }
    book.lock().unwrap().peers.retain(|_, known| !known.is(&peer));
}

/// 기기가 보낸 것 하나에 대한 답
fn handle(target: SocketAddr, book: &Mutex<Book>, message: &Message, bytes: &[u8], peer: &Peer) -> Option<Vec<u8>> {
    let mut book = book.lock().unwrap();
    if let Some(status) = message.status() {
        let call = message.header("call-id")?;
        let index = book.waiting.iter().position(|one| one.call == call)?;
        if status < 300 {
            book.waiting[index].accepted |= status >= 200;
            return None;
        }
        let _ = book.waiting.swap_remove(index).done.send(Err(status));
        return None;
    }
    let join = |book: &mut Book, device: &str| {
        if device.len() > 64 || !book.peers.contains_key(device) && book.peers.len() >= MOST {
            return false;
        }
        book.peers.insert(device.into(), peer.clone());
        if let Peer::Udp(_, address) = peer {
            let mut known = KNOWN.lock().unwrap();
            let key = (target, device.to_string());
            if known.contains_key(&key) || known.len() < MOST {
                known.insert(key, *address);
            }
        }
        true
    };
    let reply = |status: &str, extra: &str| {
        let mut reply = message.reply(status, "fieldmock");
        reply.truncate(reply.len() - 2);
        reply.extend(extra.as_bytes());
        reply.extend(b"\r\n");
        Some(reply)
    };
    match message.method() {
        "REGISTER" => {
            let device = message.header("from")?.split_once("sip:")?.1.split('@').next()?.to_string();
            if let Some(password) = book.passwords.get(&device) {
                let nonce = book.nonces.get(&device);
                let passed = message.header("authorization").map(|given| {
                    let told = given.get(7..).and_then(|rest| sip::parameter(rest, "nonce"));
                    let known = nonce.is_some() && told.as_ref() == nonce;
                    (known, sip::verify(given, &device, password, "REGISTER"))
                });
                match passed {
                    Some((true, true)) => {}
                    Some((true, false)) => return reply("403 Forbidden", ""),
                    passed => {
                        // 다시 보낸 요청에 새 값을 주면 먼저 준 값으로 만든 답이 거절된다
                        let nonce = nonce.cloned().unwrap_or_else(random);
                        let stale = if passed.is_some_and(|(_, right)| right) {
                            ", stale=true"
                        } else {
                            ""
                        };
                        let realm = device.get(..10).unwrap_or(&device);
                        let challenge = format!("WWW-Authenticate: Digest realm=\"{realm}\", nonce=\"{nonce}\", algorithm=MD5{stale}\r\n");
                        book.nonces.insert(device.clone(), nonce);
                        return reply("401 Unauthorized", &challenge);
                    }
                }
            }
            let expires = message.header("expires").and_then(|text| text.parse().ok()).unwrap_or(EXPIRES);
            if expires == 0 {
                book.peers.remove(&device);
            } else if !join(&mut book, &device) {
                return reply("403 Forbidden", "");
            }
            reply("200 OK", &format!("Expires: {}\r\n", expires.min(EXPIRES)))
        }
        "MESSAGE" => {
            let Some(command) = xml::command(&message.body) else {
                return reply("400 Bad Request", "");
            };
            // 비밀번호가 있는 기기는 등록한 곳에서 온 것만 믿는다
            let registered = book.peers.get(&command.device).is_some_and(|known| known.is(peer));
            if !registered && book.passwords.contains_key(&command.device) {
                return reply("403 Forbidden", "");
            }
            match (command.root.as_str(), command.kind.as_str()) {
                ("Notify", kind @ ("Keepalive" | "Alarm")) => {
                    if !join(&mut book, &command.device) {
                        return reply("403 Forbidden", "");
                    }
                    if kind == "Alarm" && (book.alarms.contains_key(&command.device) || book.alarms.len() < MOST) {
                        book.alarms.insert(command.device, bytes.to_vec());
                    }
                }
                ("Response", kind) => {
                    let asked = |one: &Waiting| one.device == command.device && one.kind == kind && one.sn == command.sn;
                    if let Some(index) = book.waiting.iter().position(asked) {
                        let _ = book.waiting.swap_remove(index).done.send(Ok(bytes.to_vec()));
                    }
                }
                _ => {}
            }
            reply("200 OK", "")
        }
        "ACK" => None,
        _ => reply("405 Method Not Allowed", ""),
    }
}

/// 파이프를 버리면 플랫폼도 놓는다
pub async fn open(device: &DeviceConfig, target: &str) -> Result<DuplexStream, Failure> {
    let settings = Settings::new(device).map_err(Failure::Io)?;
    let platform = Platform::shared(target, settings.tcp).await?;
    {
        let mut book = platform.book.lock().unwrap();
        if settings.password.is_empty() {
            book.passwords.remove(&settings.device);
        } else {
            book.passwords.insert(settings.device.clone(), settings.password.clone());
        }
    }
    let (near, mut far) = tokio::io::duplex(256 * 1024);
    tokio::spawn(async move {
        loop {
            let kind = String::from_utf8_lossy(&chunks::read(&mut far).await?).into_owned();
            let answer = if kind == ALARM {
                let alarm = platform.book.lock().unwrap().alarms.get(&settings.device).cloned();
                alarm.map(|alarm| [Vec::new(), alarm]).ok_or_else(|| Failure::Io(NO_ALARM.into()))
            } else {
                platform.ask(&settings, &kind).await
            };
            let (mark, chunks) = match answer {
                Ok(chunks) => (vec![0], chunks),
                Err(Failure::Exception(code)) => ([&[1], &code.to_be_bytes()[..]].concat(), Default::default()),
                Err(Failure::Io(text)) => ([&[2], text.as_bytes()].concat(), Default::default()),
                Err(_) => (vec![3], Default::default()),
            };
            for chunk in [mark].iter().chain(&chunks) {
                chunks::write(&mut far, chunk).await?;
            }
        }
        #[allow(unreachable_code)]
        Ok::<_, std::io::Error>(())
    });
    Ok(near)
}

const ALARM: &str = "Alarm";
pub const NO_ALARM: &str = "no alarm has arrived yet";
pub const NO_ANSWER: &str = "the device accepted the query but sent no answer";

/// 항목이 실리는 문서와 그 안의 이름
fn element(at: &str) -> (&'static str, &str) {
    match at {
        "Online" | "Status" | "Encode" | "Record" => ("DeviceStatus", at),
        "Alarm.Priority" => (ALARM, "AlarmPriority"),
        "Alarm.Method" => (ALARM, "AlarmMethod"),
        "Alarm.Description" => (ALARM, "AlarmDescription"),
        "Alarm.Longitude" => (ALARM, "Longitude"),
        "Alarm.Latitude" => (ALARM, "Latitude"),
        _ => ("DeviceInfo", at),
    }
}

pub fn request(point: &Point) -> &'static [u8] {
    element(point.at.trim()).0.as_bytes()
}

pub async fn exchange(
    pipe: &mut (impl AsyncRead + AsyncWrite + Unpin),
    kind: &[u8],
    sent: &mut Vec<u8>,
    received: &mut Vec<u8>,
) -> Result<Vec<u8>, Failure> {
    chunks::write(pipe, kind).await.map_err(io)?;
    let mark = chunks::read(pipe).await.map_err(io)?;
    *sent = chunks::read(pipe).await.map_err(io)?;
    *received = chunks::read(pipe).await.map_err(io)?;
    match mark[..] {
        [0] => {}
        [1, high, low] => return Err(Failure::Exception(u16::from_be_bytes([high, low]))),
        // 접속은 그대로이므로 빈 답으로 알린다
        [2, ref text @ ..] if text == NO_ALARM.as_bytes() || text == NO_ANSWER.as_bytes() => return Ok(Vec::new()),
        [2, ref text @ ..] => return Err(Failure::Io(String::from_utf8_lossy(text).into())),
        _ => return Err(Failure::Timeout),
    }
    match Message::parse(received) {
        Parsed::Whole(message, _) => Ok(message.body),
        _ => Err(mismatch()),
    }
}

pub fn value(body: &[u8], point: &Point) -> Result<Value, Failure> {
    let (kind, name) = element(point.at.trim());
    if body.is_empty() {
        return Err(Failure::Io(if kind == ALARM { NO_ALARM } else { NO_ANSWER }.into()));
    }
    let text = xml::child(body, name).ok_or(Failure::Unmapped)?;
    Ok(match point.data_type {
        DataType::Bool => match text.to_ascii_uppercase().as_str() {
            "ONLINE" | "OK" | "ON" => Value::Bool(true),
            "OFFLINE" | "ERROR" | "OFF" => Value::Bool(false),
            _ => return Err(Failure::WrongType),
        },
        _ => Value::Text(text),
    })
}
