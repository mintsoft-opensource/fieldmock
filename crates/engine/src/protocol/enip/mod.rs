//! EtherNet/IP. 캡슐화는 여기서, CIP 메시지는 `cip` 에서, Logix 태그는 `tags` 에서 다룬다.

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use fieldmock_core::Point;
use rand::Rng;
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;

use super::{Context, Endpoint, Meta, Protocol, Record, Running, Starting, Support, transport};
use crate::bank::{Bank, Slot};
use crate::fault::{Act, Kind};

mod cip;
pub(crate) mod client;
mod tags;
mod wire;

use cip::{Answer, Connections};
use tags::Index;
use wire::Bytes;

const HEADER: usize = 24;
/// 큰 접속의 최대 4002바이트에 주소 항목을 더한 것보다 넉넉하다
const MAX_BODY: usize = 8192;

const LIST_SERVICES: u16 = 0x0004;
const LIST_IDENTITY: u16 = 0x0063;
const LIST_INTERFACES: u16 = 0x0064;
const REGISTER: u16 = 0x0065;
const UNREGISTER: u16 = 0x0066;
const SEND_RR_DATA: u16 = 0x006F;
const SEND_UNIT_DATA: u16 = 0x0070;

const UNSUPPORTED: u32 = 0x0001;
const INCORRECT_DATA: u32 = 0x0003;
const BAD_SESSION: u32 = 0x0064;
const BAD_LENGTH: u32 = 0x0065;
const BAD_VERSION: u32 = 0x0069;

pub struct Enip;

impl Protocol for Enip {
    fn meta(&self) -> Meta {
        Meta::new("enip", "EtherNet/IP CIP (Logix tags)", "cip", Support::Full)
            .tcp(44818, 44818)
            .address(
                "controller tag name, with one array index if needed. Structure members can be named, not the whole structure",
                &["Line1_Speed", "Program:Main.Counter", "Recipe[3]"],
            )
            .note("Session, ListIdentity, unconnected and connected messaging (Forward Open), Read Tag, Write Tag (also fragmented), Read Modify Write, Multiple Service Packet and tag list upload for atomic types. Any slot or route reaches this device. No PCCC (SLC, MicroLogix), no I/O connections, no structures, strings or BOOL arrays")
            .faults(&Kind::ALL)
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        tags::check(point).map(|()| None)
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            let Endpoint::Tcp(address) = ctx.endpoint().clone() else {
                return Err(format!("EtherNet/IP cannot run on {}", ctx.endpoint()));
            };
            let server = Server {
                ctx,
                index: Arc::default(),
            };
            let watcher = server.clone();
            // TCP 서버가 멈추면 이 클로저와 함께 탐색도 멈춘다
            let discovery = Arc::new(OnceLock::new());
            let held = discovery.clone();
            let running = transport::listen(address, move |stream, peer| {
                let _ = &held;
                serve(stream, peer, server.clone())
            })
            .await?;
            let _ = discovery.set(Running::new(tokio::spawn(discover(address, watcher))));
            Ok(running)
        })
    }
}

/// 맵의 판과 그 판으로 만든 태그 목록
type Cached = Option<(u64, Arc<Index>)>;

#[derive(Clone)]
struct Server {
    ctx: Context,
    index: Arc<Mutex<Cached>>,
}

impl Server {
    fn index(&self, bank: &Bank) -> Arc<Index> {
        let mut cached = self.index.lock().unwrap_or_else(PoisonError::into_inner);
        match &*cached {
            Some((revision, index)) if *revision == bank.revision => index.clone(),
            _ => {
                let index = Arc::new(Index::build(bank));
                *cached = Some((bank.revision, index.clone()));
                index
            }
        }
    }

    fn malformed(&self, peer: SocketAddr, request: &[u8]) {
        self.ctx.log(Record {
            peer: peer.to_string(),
            request,
            problem: Some("malformed"),
            ..Record::default()
        });
    }

    fn log(&self, peer: SocketAddr, request: &[u8], response: &[u8], summary: String, status: u8, act: Act) {
        self.ctx.log(Record {
            act,
            peer: peer.to_string(),
            device: self.ctx.only(|device, _| device.id.clone()),
            request,
            response: Some(response),
            unasked: summary.contains("RegisterSession"),
            summary,
            exception: (status != 0 && status != 6).then_some(status),
            ..Record::default()
        });
    }
}

struct Header {
    command: u16,
    size: usize,
    session: u32,
    context: [u8; 8],
}

impl Header {
    fn parse(data: &[u8]) -> Option<Header> {
        let mut data = Bytes(data);
        let command = data.u16()?;
        let size = usize::from(data.u16()?);
        let session = data.u32()?;
        let _status = data.u32()?;
        let context = data.take(8)?.try_into().ok()?;
        Some(Header {
            command,
            size,
            session,
            context,
        })
    }

    fn reply(&self, session: u32, status: u32, body: &[u8]) -> Vec<u8> {
        [
            &self.command.to_le_bytes()[..],
            &(body.len() as u16).to_le_bytes(),
            &session.to_le_bytes(),
            &status.to_le_bytes(),
            &self.context,
            &[0; 4],
            body,
        ]
        .concat()
    }
}

/// 세션 없이도 답하는 명령
fn list(command: u16, address: SocketAddr) -> Option<(Vec<u8>, &'static str)> {
    let item = |kind: u16, data: &[u8]| {
        let size = (data.len() as u16).to_le_bytes();
        [&1u16.to_le_bytes()[..], &kind.to_le_bytes(), &size, data].concat()
    };
    match command {
        LIST_SERVICES => {
            // 버전 1, TCP 로 CIP 를 나른다는 능력 표시
            let service = [&[1, 0, 0x20, 0][..], b"Communications\0\0"].concat();
            Some((item(0x0100, &service), "ListServices"))
        }
        LIST_IDENTITY => {
            let ip = match address.ip() {
                IpAddr::V4(ip) => ip.octets(),
                IpAddr::V6(_) => [0; 4],
            };
            // 소켓 주소만 빅엔디언이다
            let mut data = vec![1, 0, 0, 2];
            data.extend(address.port().to_be_bytes());
            data.extend(ip);
            data.extend([0; 8]);
            data.extend(cip::identity());
            data.push(3); // 동작 중
            Some((item(0x000C, &data), "ListIdentity"))
        }
        LIST_INTERFACES => Some((vec![0, 0], "ListInterfaces")),
        _ => None,
    }
}

/// UDP 로 오는 ListIdentity 에 답한다. 다른 프로그램이 포트를 쓰고 있으면 빌 때까지 기다린다.
async fn discover(address: SocketAddr, server: Server) {
    loop {
        if let Ok(socket) = transport::bind_udp(address).await {
            let mut buffer = [0u8; 512];
            while let Ok((size, peer)) = socket.recv_from(&mut buffer).await {
                let request = buffer.get(..size).unwrap_or_default();
                let answer = Header::parse(request)
                    .filter(|header| header.size + HEADER == size)
                    .and_then(|header| Some((list(header.command, address)?, header)));
                match answer {
                    Some(((body, summary), header)) => {
                        let reply = header.reply(header.session, 0, &body);
                        server.log(peer, request, &reply, summary.into(), 0, Act::Pass);
                        let _ = socket.send_to(&reply, peer).await;
                    }
                    None => server.malformed(peer, request),
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn serve(mut stream: TcpStream, peer: SocketAddr, server: Server) -> std::io::Result<()> {
    let address = stream.local_addr()?;
    let mut session = 0u32;
    let mut open = Connections::default();
    loop {
        let mut frame = vec![0u8; HEADER];
        stream.read_exact(&mut frame).await?;
        let Some(header) = Header::parse(&frame).filter(|header| header.size <= MAX_BODY) else {
            server.malformed(peer, &frame);
            return Ok(());
        };
        frame.resize(HEADER + header.size, 0);
        let (_, body) = frame.split_at_mut(HEADER);
        stream.read_exact(body).await?;
        let body = &*body;
        let refuse = |status| {
            Some((
                header.reply(header.session, status, &[]),
                format!("Command {:04X}", header.command),
                0,
                Act::Pass,
            ))
        };
        let answer = match header.command {
            0 => continue,
            UNREGISTER => return Ok(()),
            REGISTER => {
                let (reply, summary) = match *body {
                    [1, 0, _, _] if session == 0 => {
                        session = rand::rng().random_range(1..u32::MAX);
                        (header.reply(session, 0, &[1, 0, 0, 0]), "RegisterSession")
                    }
                    [1, 0, _, _] => (header.reply(session, UNSUPPORTED, &[1, 0, 0, 0]), "RegisterSession again"),
                    [_, _, _, _] => (header.reply(0, BAD_VERSION, &[1, 0, 0, 0]), "RegisterSession"),
                    _ => (header.reply(0, BAD_LENGTH, &[]), "RegisterSession"),
                };
                Some((reply, summary.to_string(), 0, Act::Pass))
            }
            SEND_RR_DATA | SEND_UNIT_DATA if session == 0 || header.session != session => refuse(BAD_SESSION),
            SEND_RR_DATA => match unconnected(&server, body, &mut open) {
                Some((answer, act)) => Some((header.reply(session, 0, &answer.bytes), answer.summary, answer.status, act)),
                None => refuse(INCORRECT_DATA),
            },
            // 접속된 데이터에는 캡슐화 오류를 돌려주지 않는다
            SEND_UNIT_DATA => connected(&server, body, &open)
                .map(|(answer, act)| (header.reply(session, 0, &answer.bytes), answer.summary, answer.status, act)),
            command => match list(command, address) {
                Some((body, summary)) => Some((header.reply(header.session, 0, &body), summary.into(), 0, Act::Pass)),
                None => refuse(UNSUPPORTED),
            },
        };
        match answer {
            Some((reply, summary, status, act)) => {
                server.log(peer, &frame, &reply, summary, status, act);
                act.send(&mut stream, &reply).await?;
            }
            None => server.malformed(peer, &frame),
        }
    }
}

/// 인터페이스 0, 시간 제한, 항목 둘(주소와 데이터)
fn items(body: &[u8]) -> Option<[(u16, &[u8]); 2]> {
    let mut data = Bytes(body);
    let interface = data.u32()?;
    let _timeout = data.u16()?;
    if interface != 0 || data.u16()? != 2 {
        return None;
    }
    let mut item = || {
        let kind = data.u16()?;
        let size = usize::from(data.u16()?);
        Some((kind, data.take(size)?))
    };
    Some([item()?, item()?])
}

fn packet(address: (u16, &[u8]), data: (u16, &[u8])) -> Vec<u8> {
    let mut out = vec![0, 0, 0, 0, 0, 0, 2, 0];
    for (kind, data) in [address, data] {
        out.extend(kind.to_le_bytes());
        out.extend((data.len() as u16).to_le_bytes());
        out.extend(data);
    }
    out
}

fn unconnected(server: &Server, body: &[u8], open: &mut Connections) -> Option<(Answer, Act)> {
    let [(0x0000, []), (0x00B2, request)] = items(body)? else {
        return None;
    };
    let (mut answer, act) = server.ctx.ask(
        |_| true,
        cip::want(request),
        |_, bank| {
            let index = server.index(bank);
            cip::handle(bank, &index, request, cip::UNCONNECTED_ROOM, Some(open))
        },
    )?;
    answer.bytes = packet((0x0000, &[]), (0x00B2, &answer.bytes));
    Some((answer, act))
}

fn connected(server: &Server, body: &[u8], open: &Connections) -> Option<(Answer, Act)> {
    let [(0x00A1, id), (0x00B1, data)] = items(body)? else {
        return None;
    };
    let connection = open.get(u32::from_le_bytes(id.try_into().ok()?))?;
    let (sequence, request) = data.split_first_chunk::<2>()?;
    let (mut answer, act) = server.ctx.ask(
        |_| true,
        cip::want(request),
        |_, bank| {
            let index = server.index(bank);
            cip::handle(bank, &index, request, connection.room, None)
        },
    )?;
    let data = [&sequence[..], &answer.bytes].concat();
    answer.bytes = packet((0x00A1, &connection.to_client.to_le_bytes()), (0x00B1, &data));
    Some((answer, act))
}
