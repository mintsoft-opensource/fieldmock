//! GB/T 28181-2016 의 기기 쪽. 플랫폼에 SIP 로 등록하고 유지·질의·경보만 주고받는다.

use std::collections::VecDeque;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use fieldmock_core::{DataType, Point};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket, lookup_host};
use tokio::time::{Instant, MissedTickBehavior, interval, sleep, timeout};

use crate::bank::Slot;
use crate::fault::Act;
use crate::fault::Kind::Silent;
use crate::protocol::openprotocol::clock;
use crate::protocol::{Context, Endpoint, Field, Meta, Protocol, Record, Running, Starting, Support, endpoint_of, transport};
use crate::workspace::DeviceConfig;

pub mod client;
mod md5;
mod sip;
mod xml;

use sip::{Message, Parsed};

/// 플랫폼의 확인을 기다리는 메시지 수
const MAX_PENDING: usize = 64;
const TICK: Duration = Duration::from_millis(100);
/// 요청에 답을 기다리는 시간. UDP 는 그동안 간격을 늘리며 다시 보낸다.
const ANSWER: Duration = Duration::from_secs(10);
/// 거절된 등록을 다시 하기까지의 시간 (9.1.1)
const REFUSED: Duration = Duration::from_secs(60);
const EXPIRES: u64 = 86_400;

/// 주소와 그 항목이 받는 값의 종류
const ADDRESSES: [(&str, Kind); 13] = [
    ("Online", Kind::Flag),
    ("Status", Kind::Flag),
    ("Encode", Kind::Flag),
    ("Record", Kind::Flag),
    ("Alarm.Priority", Kind::Number),
    ("Alarm.Method", Kind::Number),
    ("Alarm.Description", Kind::Text),
    ("Alarm.Longitude", Kind::Number),
    ("Alarm.Latitude", Kind::Number),
    ("DeviceName", Kind::Text),
    ("Manufacturer", Kind::Text),
    ("Model", Kind::Text),
    ("Firmware", Kind::Text),
];

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Flag,
    Number,
    Text,
}

pub struct Gb28181;

impl Protocol for Gb28181 {
    fn meta(&self) -> Meta {
        Meta::new("gb28181", "GB/T 28181", "gb28181", Support::Partial)
            .client("127.0.0.1:5060")
            .field(Field::select("sip", "SIP transport", &["udp", "tcp"]))
            .field(Field::text("deviceId", "Device id", "34020000001320000001").required().help("20 digits"))
            .field(Field::text("serverId", "Platform id", "34020000002000000001").required().help("20 digits. The first 10 are the SIP domain"))
            .field(Field::text("password", "Password", "").help("Stored as plain text in workspace.yaml"))
            .field(Field::number("keepaliveSec", "Keep-alive (s)", 60.0, 5.0, 3600.0))
            .address(
                "Online, Status, Encode, Record (true or false), Alarm.Priority (0 none, 1 to 4), Alarm.Method, Alarm.Description, Alarm.Longitude, Alarm.Latitude, DeviceName, Manufacturer, Model, Firmware",
                &["Alarm.Priority", "Online", "Status"],
            )
            .note("SIP signalling of the 2016 edition only: REGISTER with MD5 digest authentication, keep-alive, answers to Catalog, DeviceInfo and DeviceStatus queries, and an alarm notification whenever Alarm.Priority changes to 1-4. Read only. No media streams (INVITE is refused), no playback, no PTZ, no subscriptions. Not checked against an independent platform")
            .faults(&[Silent])
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        let at = point.at.trim();
        let (_, kind) = ADDRESSES.iter().find(|(name, _)| *name == at).ok_or_else(|| {
            let names: Vec<&str> = ADDRESSES.iter().map(|(name, _)| *name).collect();
            format!("\"{at}\" is not one of {}", names.join(", "))
        })?;
        let (fits, what) = match kind {
            Kind::Flag => (point.data_type == DataType::Bool, "a bool"),
            Kind::Number => (point.data_type.is_numeric(), "a number"),
            Kind::Text => (point.data_type == DataType::String, "a string"),
        };
        if fits { Ok(None) } else { Err(format!("{at} holds {what}")) }
    }

    fn endpoint(&self, device: &DeviceConfig) -> Result<Endpoint, String> {
        Settings::new(device)?;
        endpoint_of(&self.meta(), device)
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            let Endpoint::Client(target) = ctx.endpoint().clone() else {
                return Err(format!("GB/T 28181 cannot run on {}", ctx.endpoint()));
            };
            let settings = ctx
                .only(|device, _| Settings::new(device))
                .unwrap_or_else(|| Err("the device is not running".into()))?;
            Ok(Running::new(tokio::spawn(async move {
                let mut alarm = 0;
                let mut last = String::new();
                loop {
                    let (reason, wait) = match Session::open(&ctx, &settings, &target).await {
                        Ok(mut session) => session.run(&mut alarm).await,
                        Err(reason) => (reason, Duration::from_secs(1)),
                    };
                    // 플랫폼이 꺼져 있는 동안 같은 줄이 로그를 채우지 않게 한다
                    if reason != last {
                        note(&ctx, &target, &reason);
                        last = reason;
                    }
                    sleep(wait).await;
                }
            })))
        })
    }
}

fn note(ctx: &Context, peer: &str, summary: &str) {
    ctx.log(Record {
        peer: peer.into(),
        device: ctx.only(|device, _| device.id.clone()),
        summary: summary.into(),
        ..Record::default()
    });
}

struct Settings {
    device: String,
    server: String,
    domain: String,
    password: String,
    tcp: bool,
    keepalive: Duration,
}

impl Settings {
    fn new(device: &DeviceConfig) -> Result<Self, String> {
        let id = |key: &str, label: &str, default: &str| {
            if device.options.get(key).is_some_and(|value| value.is_number()) {
                return Err(format!("{label} was read as a number; put it in quotes"));
            }
            let id = device.text(key).unwrap_or(default);
            if id.len() == 20 && id.bytes().all(|byte| byte.is_ascii_digit()) {
                Ok(id.to_string())
            } else {
                Err(format!("{label} must be 20 digits; \"{id}\" has {} characters", id.chars().count()))
            }
        };
        let seconds = match device.options.get("keepaliveSec") {
            None => 60.0,
            Some(_) => device
                .number("keepaliveSec")
                .filter(|seconds| (5.0..=3600.0).contains(seconds))
                .ok_or("Keep-alive (s) must be a number from 5 to 3600")?,
        };
        let server = id("serverId", "Platform id", "34020000002000000001")?;
        Ok(Settings {
            device: id("deviceId", "Device id", "34020000001320000001")?,
            domain: server.get(..10).unwrap_or_default().into(),
            server,
            // 앞뒤 빈칸도 비밀번호의 일부다
            password: match device.options.get("password") {
                Some(value) if value.is_number() => return Err("Password was read as a number; put it in quotes".into()),
                value => value.and_then(|value| value.as_str()).unwrap_or_default().into(),
            },
            tcp: match device.text("sip") {
                None | Some("udp") => false,
                Some("tcp") => true,
                Some(other) => return Err(format!("SIP transport: \"{other}\" is not one of udp, tcp")),
            },
            keepalive: Duration::from_secs_f64(seconds),
        })
    }
}

enum Link {
    Udp(UdpSocket),
    Tcp { stream: TcpStream, buffer: Vec<u8> },
}

impl Link {
    async fn send(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        match self {
            Link::Udp(socket) => socket.send(bytes).await.map(|_| ()),
            Link::Tcp { stream, .. } => stream.write_all(bytes).await,
        }
    }

    /// 메시지 하나와 그 바이트. UDP 의 깨진 데이터그램은 메시지 없이 돌려준다. 도중에 버려져도 받은 것을 잃지 않는다.
    async fn receive(&mut self) -> std::io::Result<(Option<Message>, Vec<u8>)> {
        match self {
            Link::Udp(socket) => {
                let mut buffer = vec![0u8; 65536];
                let count = socket.recv(&mut buffer).await?;
                buffer.truncate(count);
                Ok(match Message::parse(&buffer) {
                    Parsed::Whole(message, _) => (Some(message), buffer),
                    _ => (None, buffer),
                })
            }
            Link::Tcp { stream, buffer } => loop {
                // 메시지 사이의 빈 줄은 연결 유지용이다
                let blank = buffer.iter().take_while(|byte| matches!(byte, b'\r' | b'\n')).count();
                buffer.drain(..blank);
                match Message::parse(buffer) {
                    Parsed::Whole(message, used) => return Ok((Some(message), buffer.drain(..used).collect())),
                    Parsed::Partial if buffer.len() < sip::MAX_MESSAGE + 4 => {}
                    _ => {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "the platform sent something that is not SIP",
                        ));
                    }
                }
                if stream.read_buf(buffer).await? == 0 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "the platform closed the connection",
                    ));
                }
            },
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum What {
    Register { authorized: bool },
    Keepalive,
    Other,
}

/// 답을 기다리는 요청
struct Pending {
    branch: String,
    bytes: Vec<u8>,
    what: What,
    summary: String,
    sent: Instant,
    again: Instant,
    wait: Duration,
}

/// 접속을 끝내는 이유와 다시 하기까지의 시간
type End = (String, Duration);

fn lost(error: std::io::Error) -> End {
    (format!("the connection to the platform was lost: {error}"), Duration::from_secs(1))
}

struct Session<'a> {
    ctx: &'a Context,
    settings: &'a Settings,
    link: Link,
    local: SocketAddr,
    peer: String,
    tag: String,
    call: String,
    sequence: u32,
    sn: u32,
    pending: Vec<Pending>,
    /// 최근에 받은 요청. UDP 로 다시 온 것에 두 번 답하지 않는다.
    seen: VecDeque<String>,
    missed: u32,
    keepalive: Option<Instant>,
    refresh: Option<Instant>,
}

fn random() -> String {
    format!("{:016x}", rand::random::<u64>())
}

impl<'a> Session<'a> {
    async fn open(ctx: &'a Context, settings: &'a Settings, target: &str) -> Result<Self, String> {
        let failed = |error: std::io::Error| format!("cannot reach the platform at {target}: {error}");
        let peer = lookup_host(target)
            .await
            .map_err(failed)?
            .next()
            .ok_or_else(|| format!("{target} has no address"))?;
        let (link, local) = if settings.tcp {
            let stream = timeout(ANSWER, TcpStream::connect(peer))
                .await
                .map_err(|_| format!("the platform at {target} does not answer"))?
                .map_err(failed)?;
            let local = stream.local_addr().map_err(failed)?;
            (
                Link::Tcp {
                    stream,
                    buffer: Vec::new(),
                },
                local,
            )
        } else {
            let own = match (peer, peer.ip().is_loopback()) {
                (SocketAddr::V4(_), true) => Ipv4Addr::LOCALHOST.into(),
                (SocketAddr::V4(_), false) => Ipv4Addr::UNSPECIFIED.into(),
                (SocketAddr::V6(_), true) => Ipv6Addr::LOCALHOST.into(),
                (SocketAddr::V6(_), false) => Ipv6Addr::UNSPECIFIED.into(),
            };
            let socket = transport::bind_udp(SocketAddr::new(own, 0)).await?;
            // 이 뒤로는 플랫폼이 보낸 것만 들어온다
            socket.connect(peer).await.map_err(failed)?;
            let local = socket.local_addr().map_err(failed)?;
            (Link::Udp(socket), local)
        };
        Ok(Session {
            ctx,
            settings,
            link,
            local,
            peer: peer.to_string(),
            tag: random(),
            call: random(),
            sequence: 0,
            sn: 0,
            pending: Vec::new(),
            seen: VecDeque::new(),
            missed: 0,
            keepalive: None,
            refresh: None,
        })
    }

    async fn run(&mut self, alarm: &mut i64) -> End {
        if let Err(end) = self.register(None).await {
            return end;
        }
        let mut timer = interval(TICK);
        timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            let done = tokio::select! {
                received = self.link.receive() => match received {
                    Ok((Some(message), bytes)) if message.status().is_some() => self.answered(message, &bytes).await,
                    Ok((Some(message), bytes)) => self.asked(message, &bytes).await,
                    Ok((None, bytes)) => {
                        self.log(&bytes, None, "not a SIP message".into(), Some("malformed"));
                        Ok(())
                    }
                    Err(error) => Err(lost(error)),
                },
                _ = timer.tick() => self.tick(alarm).await,
            };
            if let Err(end) = done {
                return end;
            }
        }
    }

    fn log(&self, request: &[u8], response: Option<&[u8]>, summary: String, problem: Option<&'static str>) {
        self.ctx.log(Record {
            peer: self.peer.clone(),
            device: self.ctx.only(|device, _| device.id.clone()),
            request,
            response,
            summary,
            problem,
            ..Record::default()
        });
    }

    async fn register(&mut self, authorization: Option<String>) -> Result<(), End> {
        let Settings {
            device, server, domain, ..
        } = self.settings;
        let extra = format!(
            "Contact: <sip:{device}@{}>\r\nExpires: {EXPIRES}\r\n{}",
            self.local,
            authorization
                .as_ref()
                .map(|value| format!("Authorization: {value}\r\n"))
                .unwrap_or_default()
        );
        let (uri, to, call) = (
            format!("sip:{server}@{domain}"),
            format!("sip:{device}@{domain}"),
            self.call.clone(),
        );
        let what = What::Register {
            authorized: authorization.is_some(),
        };
        self.request("REGISTER", &uri, &to, &call, &extra, "", what, "REGISTER".into())
            .await
    }

    async fn message(&mut self, body: &str, what: What, summary: String) -> Result<(), End> {
        let uri = format!("sip:{}@{}", self.settings.server, self.settings.domain);
        let call = random();
        self.request(
            "MESSAGE",
            &uri,
            &uri,
            &call,
            "Content-Type: Application/MANSCDP+xml\r\n",
            body,
            what,
            summary,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn request(
        &mut self,
        method: &str,
        uri: &str,
        to: &str,
        call: &str,
        extra: &str,
        body: &str,
        what: What,
        summary: String,
    ) -> Result<(), End> {
        self.sequence = self.sequence.wrapping_add(1) & 0x7fff_ffff;
        let branch = format!("z9hG4bK{}", random());
        let Settings { device, domain, tcp, .. } = self.settings;
        let bytes = format!(
            "{method} {uri} SIP/2.0\r\nVia: SIP/2.0/{} {};rport;branch={branch}\r\nFrom: <sip:{device}@{domain}>;tag={}\r\nTo: <{to}>\r\nCall-ID: {call}@{}\r\nCSeq: {} {method}\r\nMax-Forwards: 70\r\nUser-Agent: FieldMock\r\n{extra}Content-Length: {}\r\n\r\n{body}",
            if *tcp { "TCP" } else { "UDP" },
            self.local,
            self.tag,
            self.local.ip(),
            self.sequence,
            body.len(),
        )
        .into_bytes();
        let act = if method == "MESSAGE" { self.ctx.holds_back() } else { Act::Pass };
        if act.mutes() {
            self.ctx.log(Record {
                peer: self.peer.clone(),
                device: self.ctx.only(|device, _| device.id.clone()),
                request: &bytes,
                summary,
                unasked: true,
                act,
                ..Record::default()
            });
            return Ok(());
        }
        self.link.send(&bytes).await.map_err(lost)?;
        let now = Instant::now();
        let wait = Duration::from_millis(500);
        self.pending.push(Pending {
            branch,
            bytes,
            what,
            summary,
            sent: now,
            again: now + wait,
            wait,
        });
        Ok(())
    }

    async fn tick(&mut self, alarm: &mut i64) -> Result<(), End> {
        let now = Instant::now();
        let (late, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(|one| now.duration_since(one.sent) >= ANSWER);
        self.pending = waiting;
        for one in late {
            self.log(&one.bytes, None, format!("{}: no answer", one.summary), None);
            if matches!(one.what, What::Register { .. }) {
                return Err(("the platform does not answer REGISTER".into(), Duration::from_secs(1)));
            }
            self.missed += u32::from(one.what == What::Keepalive);
        }
        if self.missed >= 3 {
            return Err((
                "the platform missed three keep-alives; registering again".into(),
                Duration::from_secs(1),
            ));
        }
        if !self.settings.tcp {
            for one in self.pending.iter_mut().filter(|one| now >= one.again) {
                one.wait = (one.wait * 2).min(Duration::from_secs(4));
                one.again = now + one.wait;
                self.link.send(&one.bytes).await.map_err(lost)?;
            }
        }
        if self.refresh.is_some_and(|at| now >= at) {
            self.refresh = None;
            self.register(None).await?;
        }
        // 등록된 뒤에만 보낸다
        let Some(due) = self.keepalive else { return Ok(()) };
        if now >= due {
            self.keepalive = Some(now + self.settings.keepalive);
            self.sn = self.sn.wrapping_add(1).max(1);
            if let Some(body) = self.ctx.only(|_, bank| xml::keepalive(bank, &self.settings.device, self.sn)) {
                self.message(&body, What::Keepalive, "Keepalive".into()).await?;
            }
        }
        let Some(level) = self.ctx.only(|_, bank| xml::priority(bank)) else {
            return Ok(());
        };
        if level != std::mem::replace(alarm, level) && level > 0 {
            self.sn = self.sn.wrapping_add(1).max(1);
            let time = clock::system();
            if let Some(body) = self.ctx.only(|_, bank| xml::alarm(bank, &self.settings.device, self.sn, time)) {
                self.message(&body, What::Other, format!("Alarm priority {level}")).await?;
            }
        }
        Ok(())
    }

    /// 우리 요청의 응답
    async fn answered(&mut self, message: Message, bytes: &[u8]) -> Result<(), End> {
        let status = message.status().unwrap_or(0);
        let index = self.pending.iter().position(|one| Some(one.branch.as_str()) == message.branch());
        let Some(index) = index.filter(|_| status >= 200) else {
            return Ok(());
        };
        let one = self.pending.swap_remove(index);
        self.log(&one.bytes, Some(bytes), format!("{}: {status}", one.summary), None);
        match one.what {
            What::Register { .. } if status < 300 => {
                let granted = message.header("expires").and_then(|text| text.parse().ok()).unwrap_or(EXPIRES);
                let now = Instant::now();
                self.refresh = Some(now + Duration::from_secs((granted / 2).clamp(5, EXPIRES)));
                self.keepalive.get_or_insert(now);
                Ok(())
            }
            What::Register { authorized } => {
                let challenge = message.header("www-authenticate").filter(|_| status == 401);
                let stale = challenge.is_some_and(|text| text.to_ascii_lowercase().replace(['"', ' '], "").contains("stale=true"));
                let Some(challenge) = challenge.filter(|_| !authorized || stale) else {
                    let hint = if status == 401 || status == 403 {
                        "; check the device id and the password"
                    } else {
                        ""
                    };
                    return Err((format!("the platform refused REGISTER with {status}{hint}"), REFUSED));
                };
                let Settings {
                    device,
                    server,
                    domain,
                    password,
                    ..
                } = self.settings;
                let uri = format!("sip:{server}@{domain}");
                let value = sip::authorize(challenge, device, password, "REGISTER", &uri, &random()).map_err(|error| (error, REFUSED))?;
                self.register(Some(value)).await
            }
            What::Keepalive if status >= 300 => {
                self.missed += 1;
                Ok(())
            }
            What::Keepalive => {
                self.missed = 0;
                Ok(())
            }
            What::Other => Ok(()),
        }
    }

    /// 플랫폼이 보낸 요청
    async fn asked(&mut self, message: Message, bytes: &[u8]) -> Result<(), End> {
        let method = message.method().to_string();
        let key = format!(
            "{method} {} {}",
            message.branch().unwrap_or_default(),
            message.header("call-id").unwrap_or_default()
        );
        let repeated = self.seen.contains(&key);
        if !repeated {
            self.seen.push_back(key);
            if self.seen.len() > 64 {
                self.seen.pop_front();
            }
        }
        let mut body = None;
        let (status, summary) = match method.as_str() {
            "ACK" => {
                self.log(bytes, None, method, None);
                return Ok(());
            }
            "MESSAGE" => match xml::command(&message.body) {
                None => ("400 Bad Request", "MESSAGE without a readable command".to_string()),
                Some(command) if command.root == "Response" => ("200 OK", format!("{} response", command.kind)),
                Some(command) if command.root == "Query" && command.device != self.settings.device => (
                    "404 Not Found",
                    format!("{} query for another device {}", command.kind, command.device),
                ),
                Some(command) if command.root == "Query" => {
                    let now = clock::system();
                    let answer = |device: &DeviceConfig, bank: &mut crate::bank::Bank| {
                        xml::answer(&command, device, bank, &self.settings.device, now)
                    };
                    body = self
                        .ctx
                        .only(answer)
                        .flatten()
                        .map(|body| (body, format!("{} answer", command.kind)));
                    let summary = format!("{} query", command.kind);
                    if body.is_some() {
                        ("200 OK", summary)
                    } else {
                        ("400 Unsupported Command", summary)
                    }
                }
                Some(command) => ("400 Unsupported Command", format!("{} {}", command.kind, command.root)),
            },
            "OPTIONS" => ("200 OK", method),
            "INVITE" => ("488 Not Acceptable Here", "INVITE refused: no media streams".into()),
            "BYE" | "CANCEL" => ("481 Call/Transaction Does Not Exist", method),
            "SUBSCRIBE" => ("489 Bad Event", method),
            _ => ("405 Method Not Allowed", method),
        };
        let reply = message.reply(status, &self.tag);
        self.link.send(&reply).await.map_err(lost)?;
        self.log(bytes, Some(&reply), summary, None);
        match body {
            Some((body, summary)) if !repeated && self.pending.len() < MAX_PENDING => self.message(&body, What::Other, summary).await,
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value as Json, json};

    use super::*;

    #[test]
    fn a_wrong_setting_is_named() {
        let check = |options: Json| {
            let device =
                serde_json::from_value(json!({"id": "d", "name": "d", "map": "m", "protocol": "gb28181", "options": options})).unwrap();
            Settings::new(&device).map(|_| ())
        };
        assert_eq!(check(json!({})), Ok(()));
        for (options, expected) in [
            (json!({"deviceId": "3402"}), "Device id must be 20 digits; \"3402\" has 4"),
            (json!({"serverId": "3402000000200000000x"}), "Platform id must be 20 digits"),
            (json!({"deviceId": 34_020_000_001_320_000_001.0}), "Device id was read as a number"),
            (json!({"password": 12345678}), "Password was read as a number"),
            (json!({"keepaliveSec": 1}), "Keep-alive (s) must be"),
            (json!({"sip": "tls"}), "SIP transport"),
        ] {
            let error = check(options).unwrap_err();
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn addresses_are_fixed_names_with_a_type() {
        let at = |at: &str, kind| Gb28181.locate(&Point::tag("p", at, kind));
        assert_eq!(at("Online", DataType::Bool), Ok(None));
        assert_eq!(at("Alarm.Priority", DataType::Uint8), Ok(None));
        assert_eq!(at("Online", DataType::Uint8), Err("Online holds a bool".into()));
        assert!(at("online", DataType::Bool).unwrap_err().contains("not one of Online, Status"));
    }
}
