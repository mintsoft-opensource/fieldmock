//! Mitsubishi MC 프로토콜. 프레임(3E, 바이너리·ASCII)은 여기서, 명령은 `command` 에서, 디바이스 번호는 `device` 에서 다룬다.

use std::net::SocketAddr;
use std::sync::Arc;

use fieldmock_core::Point;
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;

use super::{Context, Endpoint, Field, Meta, Protocol, Record, Running, Starting, Support, transport};
use crate::bank::Slot;
use crate::fault::{Act, Kind, Mailer};

pub(crate) mod client;
mod command;
mod device;

/// 가장 긴 요청은 ASCII 로 960워드를 쓰는 것(3.9 KB)이다.
const MAX_BODY: usize = 8192;

pub struct Mc;

impl Protocol for Mc {
    fn meta(&self) -> Meta {
        Meta::new("mc", "Mitsubishi MC protocol (SLMP 3E)", "mc", Support::Full)
            .tcp(0, 5007)
            .udp(0, 5007)
            .field(Field::select("frame", "Frame", &["3e-binary", "3e-ascii"]))
            .address(
                "<device><number>[.<bit>]: D, W, R, ZR, M, X, Y, B, L, SM, SD. X, Y, B and W take hexadecimal numbers, the bit of a word device is 0-F",
                &["D100", "M10", "X1F", "W1A0", "D50.A"],
            )
            .order("CDAB")
            .note("Batch read and write in word and bit units (0401, 1401), random read and write (0403, 1402), CPU model (0101). No 1E or 4E frames. Strings need the BA order to match the PLC")
            .faults(&Kind::ALL)
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        device::parse(&point.at).map(|address| Some(address.slot()))
    }

    fn shift(&self, at: &str, by: i64) -> Option<String> {
        device::parse(at).ok()?.shift(by)
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            match ctx.endpoint().clone() {
                Endpoint::Tcp(address) => transport::listen(address, move |stream, peer| serve(stream, peer, ctx.clone())).await,
                Endpoint::Udp(address) => {
                    let socket = Arc::new(transport::bind_udp(address).await?);
                    Ok(Running::new(tokio::spawn(async move {
                        let mut mailer = Mailer::new(&socket);
                        let mut buffer = vec![0u8; MAX_BODY + 64];
                        loop {
                            let Ok((size, peer)) = socket.recv_from(&mut buffer).await else {
                                continue;
                            };
                            if let Some((reply, act)) = answer(&ctx, peer, buffer.get(..size).unwrap_or_default()) {
                                mailer.send(act, reply, peer).await;
                            }
                        }
                    })))
                }
                other => Err(format!("MC protocol cannot run on {other}")),
            }
        })
    }
}

fn is_ascii(ctx: &Context) -> bool {
    ctx.only(|device, _| device.text("frame") == Some("3e-ascii")).unwrap_or(false)
}

/// 서브헤더부터 데이터 길이까지의 크기
fn header_size(ascii: bool) -> usize {
    if ascii { 18 } else { 9 }
}

/// 머리의 데이터 길이. 3E 요청이 아니면 `None`.
fn body_size(header: &[u8], ascii: bool) -> Option<usize> {
    let (length, smallest) = if ascii {
        header.strip_prefix(b"5000")?;
        (command::hex(header.get(14..18)?)? as usize, 12)
    } else {
        header.strip_prefix(&[0x50, 0x00])?;
        (usize::from(u16::from_le_bytes([*header.get(7)?, *header.get(8)?])), 6)
    };
    (smallest..=MAX_BODY).contains(&length).then_some(length)
}

async fn serve(mut stream: TcpStream, peer: SocketAddr, ctx: Context) -> std::io::Result<()> {
    loop {
        let ascii = is_ascii(&ctx);
        let mut frame = vec![0u8; header_size(ascii)];
        stream.read_exact(&mut frame).await?;
        let Some(size) = body_size(&frame, ascii) else {
            malformed(&ctx, peer, &frame);
            return Ok(());
        };
        let start = frame.len();
        frame.resize(start + size, 0);
        stream.read_exact(&mut frame[start..]).await?;
        match answer(&ctx, peer, &frame) {
            Some((reply, act)) => act.send(&mut stream, &reply).await?,
            None => return Ok(()),
        }
    }
}

fn malformed(ctx: &Context, peer: SocketAddr, request: &[u8]) {
    ctx.log(Record {
        peer: peer.to_string(),
        request,
        problem: Some("malformed"),
        ..Record::default()
    });
}

fn answer(ctx: &Context, peer: SocketAddr, request: &[u8]) -> Option<(Vec<u8>, Act)> {
    let want = command::want(request.get(header_size(is_ascii(ctx))..).unwrap_or_default(), is_ascii(ctx));
    let done = ctx.ask(
        |_| true,
        want,
        |device, bank| {
            let ascii = device.text("frame") == Some("3e-ascii");
            let (header, body) = request.split_at_checked(header_size(ascii))?;
            if body_size(header, ascii)? != body.len() {
                return None;
            }
            let outcome = command::handle(bank, body, ascii);
            // 접근 경로(네트워크, PC, I/O, 국번)는 받은 그대로 돌려준다
            let route = header.get(if ascii { 4..14 } else { 2..7 })?;
            let mut payload = command::Writer::new(ascii);
            payload.number(u32::from(outcome.end_code), 2);
            if outcome.end_code == 0 {
                payload.bytes.extend(&outcome.data);
            } else {
                payload.bytes.extend(route);
                payload.bytes.extend(body.get(if ascii { 4..12 } else { 2..6 })?);
            }
            let mut reply = command::Writer::new(ascii);
            reply.bytes.extend(if ascii { &b"D000"[..] } else { &[0xD0, 0x00] });
            reply.bytes.extend(route);
            reply.number(payload.bytes.len() as u32, 2);
            reply.bytes.extend(payload.bytes);
            Some((device.id.clone(), reply.bytes, outcome))
        },
    );
    let (done, act) = done?;
    let Some((device, reply, outcome)) = done else {
        malformed(ctx, peer, request);
        return None;
    };
    let failed = outcome.end_code != 0;
    ctx.log(Record {
        peer: peer.to_string(),
        device: Some(device),
        request,
        response: Some(&reply),
        summary: if failed {
            format!("{} -> end code {:04X}", outcome.summary, outcome.end_code)
        } else {
            outcome.summary
        },
        exception: failed.then_some(outcome.end_code as u8),
        act,
        ..Record::default()
    });
    Some((reply, act))
}
