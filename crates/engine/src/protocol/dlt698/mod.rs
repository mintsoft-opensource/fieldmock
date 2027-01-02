//! DL/T 698.45-2017 전력량계·집중기

use std::collections::HashMap;
use std::io::{Error, ErrorKind, Result as Io};
use std::time::Duration;

use fieldmock_core::Point;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::time::{Instant, sleep};

use super::transport::{self, Stream};
use super::{Context, Endpoint, Field, Meta, Protocol, Record, Running, Starting, Support, endpoint_of};
use crate::bank::Slot;
use crate::fault::{Act, Kind, Later, Want};
use crate::workspace::DeviceConfig;

mod apdu;
pub mod client;
pub mod clock;
mod data;
mod frame;
pub mod stream;

use frame::Frame;
use stream::{Piece, Splitter};

const DEFAULT_ADDRESS: &str = "000000000001";
/// 답이 없는 로그인·심박을 다시 보내는 간격과, 접속을 버리기까지 참는 횟수
const RETRY: Duration = Duration::from_secs(10);
const MISSES: u8 = 3;

pub struct Dlt698;

impl Protocol for Dlt698 {
    fn meta(&self) -> Meta {
        Meta::new("dlt698", "DL/T 698.45", "dlt698", Support::Partial)
            .tcp(0, 5698)
            .serial()
            .client("127.0.0.1:5698")
            .multidrop()
            .field(
                Field::select("transport", "Mode", &["tcp", "serial", "client"])
                    .help("tcp and serial wait for the master; client connects to it, logs in and sends heartbeats"),
            )
            .field(Field::text("address", "Server address", DEFAULT_ADDRESS).help("2-32 decimal digits, an even count"))
            .field(Field::number("heartbeatSec", "Heartbeat (s)", 60.0, 5.0, 3600.0).help("Used after a login"))
            .field(Field::flag("login", "Log in when a master connects", false).help("Client mode always logs in"))
            .field(clock::field())
            .address("OAD, 8 hex digits: OI, attribute, index", &["00100200", "20000201", "40000200"])
            .note("CONNECT and RELEASE, GET Normal and NormalList, SET Normal and NormalList; LINK login and heartbeat. A point's raw number is sent in the type of the point. No security (ESAM), records, actions, reports or fragmentation")
            .faults(&Kind::ALL)
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        apdu::oad(&point.at).map(|_| None)
    }

    fn endpoint(&self, device: &DeviceConfig) -> Result<Endpoint, String> {
        frame::address(address_text(device))?;
        endpoint_of(&self.meta(), device)
    }

    fn station(&self, device: &DeviceConfig) -> String {
        address_text(device).to_string()
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            if let Endpoint::Client(target) = ctx.endpoint().clone() {
                return Ok(Running::new(tokio::spawn(dial(ctx, target))));
            }
            let serving = ctx.clone();
            transport::serve_stream(&ctx, move |mut stream, peer| {
                let ctx = serving.clone();
                async move {
                    let login = ctx.devices().iter().any(|device| device.flag("login"));
                    serve(&mut *stream, &peer, &ctx, login.then(HashMap::new)).await
                }
            })
            .await
        })
    }
}

fn address_text(device: &DeviceConfig) -> &str {
    device.text("address").unwrap_or(DEFAULT_ADDRESS)
}

fn own(device: &DeviceConfig) -> Vec<u8> {
    frame::address(address_text(device)).unwrap_or_default()
}

async fn dial(ctx: Context, target: String) {
    loop {
        if let Ok(mut stream) = TcpStream::connect(&target).await {
            let _ = stream.set_nodelay(true);
            let _ = serve(&mut stream, &target, &ctx, Some(HashMap::new())).await;
        }
        sleep(Duration::from_secs(1)).await;
    }
}

/// 주국에 로그인한 기기 하나의 상태
struct Link {
    logged_in: bool,
    due: Instant,
    missed: u8,
    piid: u8,
}

type Links = HashMap<String, Link>;

async fn serve(stream: &mut dyn Stream, peer: &str, ctx: &Context, mut links: Option<Links>) -> Io<()> {
    let mut splitter = Splitter::new(frame::look);
    let mut limit = frame::MAX_APDU;
    let mut later = Later::default();
    loop {
        if let Some(links) = &mut links {
            keep_alive(stream, peer, ctx, links).await?;
        }
        let piece = tokio::select! {
            piece = splitter.next(stream) => piece?,
            reply = later.due() => {
                stream.write_all(&reply).await?;
                continue;
            }
            () = sleep(Duration::from_millis(500)), if links.is_some() => continue,
        };
        let reply = match piece {
            Piece::Frame(bytes) => answer(&bytes, peer, ctx, links.as_mut(), &mut limit),
            Piece::Junk(bytes) => {
                // FE 는 직렬 회선을 깨우는 앞머리라 잘못이 아니다
                if bytes.iter().any(|byte| *byte != 0xfe) {
                    ctx.log(malformed(peer, &bytes));
                }
                None
            }
        };
        if let Some((reply, act)) = reply {
            later.send(act, stream, reply).await?;
        }
    }
}

fn malformed<'a>(peer: &str, request: &'a [u8]) -> Record<'a> {
    Record {
        peer: peer.into(),
        request,
        problem: Some("malformed"),
        ..Record::default()
    }
}

fn answer(bytes: &[u8], peer: &str, ctx: &Context, links: Option<&mut Links>, limit: &mut usize) -> Option<(Vec<u8>, Act)> {
    let frame = Frame::parse(bytes)?;
    // 같은 회선의 다른 기기가 낸 응답
    if !frame.is_from_client() {
        return None;
    }
    let mine = |device: &DeviceConfig| frame.is_for(&own(device));
    let mut summary = apdu::summary(&frame.apdu);
    if frame.function() == frame::LINK {
        let id = ctx.with(mine, |device, _| device.id.clone());
        let result = apdu::link_result(&frame.apdu);
        if let (Some(link), Some(0)) = (id.as_ref().and_then(|id| links?.get_mut(id)), result) {
            link.logged_in = true;
            link.missed = 0;
        }
        ctx.log(Record {
            peer: peer.into(),
            problem: id.is_none().then_some("unknownUnit").or(result.is_none().then_some("malformed")),
            device: id,
            request: bytes,
            unasked: true,
            summary: "LINK response".into(),
            exception: result.filter(|result| *result != 0),
            ..Record::default()
        });
        return None;
    }
    if frame.is_fragment() || frame.function() != frame::DATA || frame.control & frame::BY_CLIENT == 0 {
        summary.push_str(" (fragments and other link functions are not supported)");
        ctx.log(Record {
            summary,
            ..malformed(peer, bytes)
        });
        return None;
    }
    let want = match frame.apdu.first() {
        Some(5) => Some(Want::Read),
        Some(6) => Some(Want::Write),
        _ => None,
    };
    let done = ctx.ask(mine, want, |device, bank| {
        let (reply, error) = apdu::handle(bank, &frame.apdu, limit);
        (device.id.clone(), frame.reply(&own(device), reply).build(), error)
    });
    let act = done.as_ref().map(|(_, act)| *act).unwrap_or_default();
    let done = done.map(|(done, _)| done);
    ctx.log(Record {
        act,
        unasked: false,
        peer: peer.into(),
        unit: 0,
        device: done.as_ref().map(|(id, _, _)| id.clone()),
        request: bytes,
        response: done.as_ref().map(|(_, reply, _)| reply.as_slice()),
        summary,
        exception: done.as_ref().and_then(|(_, _, error)| *error),
        problem: done.is_none().then_some("unknownUnit"),
    });
    done.map(|(_, reply, _)| (reply, act))
}

/// 로그인하지 않은 기기는 로그인을, 나머지는 주기마다 심박을 보낸다.
async fn keep_alive(stream: &mut dyn Stream, peer: &str, ctx: &Context, links: &mut Links) -> Io<()> {
    let mut devices = ctx.devices();
    if !matches!(ctx.endpoint(), Endpoint::Client(_)) {
        devices.retain(|device| device.flag("login"));
    }
    links.retain(|id, _| devices.iter().any(|device| device.id == *id));
    let now = Instant::now();
    for device in devices {
        let link = links.entry(device.id.clone()).or_insert(Link {
            logged_in: false,
            due: now,
            missed: 0,
            piid: 0,
        });
        if link.due > now {
            continue;
        }
        if link.missed >= MISSES {
            return Err(Error::from(ErrorKind::TimedOut));
        }
        let period = device.number("heartbeatSec").unwrap_or(60.0).clamp(5.0, 3600.0) as u16;
        let kind = if link.logged_in { apdu::HEARTBEAT } else { apdu::LOGIN };
        let request = apdu::link_request(link.piid, kind, period, clock::now(&device));
        link.piid = link.piid.wrapping_add(1);
        link.missed += 1;
        link.due = now
            + if link.logged_in {
                Duration::from_secs(period.into())
            } else {
                RETRY
            };
        let bytes = Frame::link(&own(&device), request).build();
        stream.write_all(&bytes).await?;
        ctx.log(Record {
            peer: peer.into(),
            device: Some(device.id),
            request: &bytes,
            unasked: true,
            summary: if kind == apdu::LOGIN { "LINK login" } else { "LINK heartbeat" }.into(),
            ..Record::default()
        });
    }
    Ok(())
}
