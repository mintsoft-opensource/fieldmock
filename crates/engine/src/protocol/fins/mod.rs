//! Omron FINS. 프레임 머리와 FINS/TCP 접속은 여기서, 명령은 `command` 에서, 메모리 영역은 `area` 에서 다룬다.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};

use fieldmock_core::Point;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::{Context, Endpoint, Field, Meta, Protocol, Record, Running, Starting, Support, transport};
use crate::bank::Slot;
use crate::fault::{Act, Kind, Mailer, Want};
use crate::workspace::DeviceConfig;

mod area;
pub(crate) mod client;
mod command;

/// FINS 프레임의 최대 길이 (Ethernet)
const MAX_FRAME: usize = 2012;
/// FINS 머리 10바이트와 명령 코드 2바이트
const HEADER: usize = 12;

pub struct Fins;

impl Protocol for Fins {
    fn meta(&self) -> Meta {
        Meta::new("fins", "Omron FINS", "fins", Support::Full)
            .udp(9600, 9600)
            .tcp(9600, 9600)
            .field(
                Field::number("node", "FINS node", 1.0, 1.0, 254.0)
                    .help("Requests to another destination node (DA1) get no answer. Node 0 always reaches this device"),
            )
            .address(
                "<area><word>[.<bit>]: CIO, W, H, A, D, E<bank>_. The EM bank is hexadecimal (0-18), the bit is 00-15",
                &["D100", "CIO10.03", "W5", "E0_200"],
            )
            .order("CDAB")
            .note("Memory area read, write, fill and multiple read (0101, 0102, 0103, 0104), CPU unit data and status read (0501, 0601), FINS/TCP node handshake. No timers, counters or CV-mode area codes")
            .faults(&Kind::ALL)
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        area::parse(&point.at).map(|address| Some(address.slot()))
    }

    fn shift(&self, at: &str, by: i64) -> Option<String> {
        area::parse(at).ok()?.shift(by)
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            match ctx.endpoint().clone() {
                Endpoint::Tcp(address) => {
                    let nodes = Nodes::default();
                    transport::listen(address, move |stream, peer| serve(stream, peer, ctx.clone(), nodes.clone())).await
                }
                Endpoint::Udp(address) => {
                    let socket = Arc::new(transport::bind_udp(address).await?);
                    Ok(Running::new(tokio::spawn(async move {
                        let mut mailer = Mailer::new(&socket);
                        let mut buffer = vec![0u8; MAX_FRAME + 1];
                        loop {
                            let Ok((size, peer)) = socket.recv_from(&mut buffer).await else {
                                continue;
                            };
                            let request = buffer.get(..size).unwrap_or_default();
                            if let Some((reply, act)) = answer(&ctx, peer, request) {
                                mailer.send(act, reply, peer).await;
                            }
                        }
                    })))
                }
                other => Err(format!("FINS cannot run on {other}")),
            }
        })
    }
}

fn node(device: &DeviceConfig) -> u8 {
    device.number("node").unwrap_or(1.0) as u8
}

fn malformed(ctx: &Context, peer: SocketAddr, request: &[u8]) {
    ctx.log(Record {
        peer: peer.to_string(),
        request,
        problem: Some("malformed"),
        ..Record::default()
    });
}

/// FINS 프레임 하나에 답한다. 답하지 않을 프레임이면 `None`.
fn answer(ctx: &Context, peer: SocketAddr, request: &[u8]) -> Option<(Vec<u8>, Act)> {
    let Some((&[icf, _, _, dna, da1, da2, sna, sa1, sa2, sid, mrc, src], data)) = request.split_first_chunk::<HEADER>() else {
        malformed(ctx, peer, request);
        return None;
    };
    // ICF 비트 6 은 응답이라는 뜻이다
    if icf & 0x40 != 0 || request.len() > MAX_FRAME {
        malformed(ctx, peer, request);
        return None;
    }
    let want = match [mrc, src] {
        [1, 1 | 4] => Some(Want::Read),
        [1, 2 | 3] => Some(Want::Write),
        _ => None,
    };
    let (done, act) = ctx.ask(
        |_| true,
        want,
        |device, bank| {
            let outcome = (da1 == 0 || da1 == node(device)).then(|| command::handle(bank, [mrc, src], data));
            (device.id.clone(), outcome)
        },
    )?;
    let (device, Some(outcome)) = done else {
        ctx.log(Record {
            peer: peer.to_string(),
            unit: da1,
            request,
            summary: format!("Request to node {da1}"),
            problem: Some("unknownUnit"),
            ..Record::default()
        });
        return None;
    };
    let header = [icf | 0x40, 0, 2, sna, sa1, sa2, dna, da1, da2, sid, mrc, src];
    let reply = [&header[..], &outcome.end_code.to_be_bytes(), &outcome.data].concat();
    // ICF 비트 0 이 켜져 있으면 응답을 바라지 않는다
    let reply = (icf & 1 == 0).then_some(reply);
    let failed = outcome.end_code != 0;
    ctx.log(Record {
        peer: peer.to_string(),
        unit: da1,
        device: Some(device),
        request,
        response: reply.as_deref(),
        summary: if failed {
            format!("{} -> end code {:04X}", outcome.summary, outcome.end_code)
        } else {
            outcome.summary
        },
        exception: failed.then_some(outcome.end_code as u8),
        act,
        ..Record::default()
    });
    reply.map(|reply| (reply, act))
}

/// 접속 중인 클라이언트 노드 번호
type Nodes = Arc<Mutex<BTreeSet<u8>>>;

/// 접속이 끝나면 노드 번호를 돌려준다.
struct Lease {
    nodes: Nodes,
    node: u8,
}

impl Lease {
    /// `wanted` 가 0 이면 PLC 처럼 239-254 에서 골라 준다. 실패하면 FINS/TCP 오류 코드를 돌려준다.
    fn take(nodes: &Nodes, wanted: u32, server: u8) -> Result<Lease, u32> {
        let mut used = nodes.lock().unwrap_or_else(PoisonError::into_inner);
        let node = match u8::try_from(wanted) {
            Ok(0) => (239..=254).find(|node| *node != server && !used.contains(node)).ok_or(0x25u32)?,
            Ok(255) | Err(_) => return Err(0x23),
            Ok(node) if node == server => return Err(0x24),
            Ok(node) if used.contains(&node) => return Err(0x21),
            Ok(node) => node,
        };
        used.insert(node);
        Ok(Lease {
            nodes: nodes.clone(),
            node,
        })
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.nodes.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.node);
    }
}

fn envelope(command: u32, error: u32, body: &[u8]) -> Vec<u8> {
    let length = body.len() as u32 + 8;
    [
        &b"FINS"[..],
        &length.to_be_bytes(),
        &command.to_be_bytes(),
        &error.to_be_bytes(),
        body,
    ]
    .concat()
}

/// 까닭을 알리고 끊는다. 읽지 않은 바이트를 둔 채 닫으면 윈도우에서는 상대가 받은 답까지 사라진다
async fn part(mut stream: TcpStream, reply: Vec<u8>) -> std::io::Result<()> {
    stream.write_all(&reply).await?;
    stream.shutdown().await?;
    let mut rest = [0u8; 1024];
    let drain = async { while matches!(stream.read(&mut rest).await, Ok(1..)) {} };
    let _ = tokio::time::timeout(std::time::Duration::from_millis(500), drain).await;
    Ok(())
}

async fn serve(mut stream: TcpStream, peer: SocketAddr, ctx: Context, nodes: Nodes) -> std::io::Result<()> {
    let mut lease: Option<Lease> = None;
    loop {
        let mut header = [0u8; 8];
        stream.read_exact(&mut header).await?;
        let [f, i, n, s, length @ ..] = header;
        let length = u32::from_be_bytes(length) as usize;
        let refused = match [f, i, n, s] == *b"FINS" {
            false => Some(1),
            true if !(8..=MAX_FRAME + 8).contains(&length) => Some(2),
            true => None,
        };
        if let Some(error) = refused {
            malformed(&ctx, peer, &header);
            return part(stream, envelope(3, error, &[])).await;
        }
        let mut rest = vec![0u8; length];
        stream.read_exact(&mut rest).await?;
        let Some((&[c0, c1, c2, c3, ..], body)) = rest.split_first_chunk::<8>() else {
            return Ok(());
        };
        match (u32::from_be_bytes([c0, c1, c2, c3]), &lease) {
            (0, None) => {
                let Ok(wanted) = <[u8; 4]>::try_from(body) else {
                    malformed(&ctx, peer, &[&header[..], &rest].concat());
                    return part(stream, envelope(3, 2, &[])).await;
                };
                let server = ctx.only(|device, _| node(device)).unwrap_or(1);
                match Lease::take(&nodes, u32::from_be_bytes(wanted), server) {
                    Ok(taken) => {
                        let pair = [0, 0, 0, taken.node, 0, 0, 0, server];
                        stream.write_all(&envelope(1, 0, &pair)).await?;
                        lease = Some(taken);
                    }
                    Err(error) => {
                        let pair = [&wanted[..], &[0, 0, 0, server]].concat();
                        return part(stream, envelope(1, error, &pair)).await;
                    }
                }
            }
            (2, Some(_)) => {
                if let Some((reply, act)) = answer(&ctx, peer, body) {
                    act.send(&mut stream, &envelope(2, 0, &reply)).await?;
                }
            }
            // 접속 확인에는 답하지 않는다
            (6, _) => {}
            _ => {
                malformed(&ctx, peer, &[&header[..], &rest].concat());
                return part(stream, envelope(3, 3, &[])).await;
            }
        }
    }
}
