//! Beckhoff ADS. AMS/TCP 머리와 AMS 머리를 벗기고 ADS 명령을 `Session` 에 넘긴다. 심벌과 값의 바이트 배치는 `symbols` 에 있다.

use std::net::SocketAddr;

use fieldmock_core::Point;
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;

use crate::bank::Slot;
use crate::fault::Kind;
use crate::protocol::{Context, Endpoint, Field, Meta, Protocol, Record, Starting, Support, transport};
use crate::workspace::DeviceConfig;

pub(crate) mod client;
mod session;
mod symbols;

use session::Session;
use symbols::Address;

/// AMS 머리를 포함해 받는 최대 길이
const MAX_REQUEST: usize = 64 * 1024;

const TARGET_PORT_NOT_FOUND: u32 = 6;
const TARGET_MACHINE_NOT_FOUND: u32 = 7;

pub struct Ads;

impl Protocol for Ads {
    fn meta(&self) -> Meta {
        Meta::new("ads", "Beckhoff ADS", "ads", Support::Full)
            .tcp(48898, 48898)
            .field(Field::text("netId", "AMS Net ID", "127.0.0.1.1.1").help("Requests to another Net ID are refused. Any client Net ID is accepted, so no route is needed"))
            .field(Field::number("amsPort", "AMS port", 851.0, 1.0, 65535.0))
            .address(
                "symbol name, or <index group>:<index offset> in hex. Index group 0x4040 holds the named symbols",
                &["MAIN.temperature", "GVL.counter", "0x4020:0x10"],
            )
            .note("Read device info and state, read, write, symbol handles, symbol information and list, sum commands. A string point of length n is a STRING(n). No notifications, no write control, no data type upload")
            .faults(&Kind::ALL)
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        Address::parse(&point.at).map(|_| None)
    }

    fn shift(&self, at: &str, by: i64) -> Option<String> {
        let Ok(Address::Index(group, offset)) = Address::parse(at) else {
            return None;
        };
        let offset = u32::try_from(i64::from(offset).checked_add(by)?).ok()?;
        Some(format!("0x{group:X}:0x{offset:X}"))
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            let Endpoint::Tcp(address) = ctx.endpoint().clone() else {
                return Err(format!("ADS cannot run on {}", ctx.endpoint()));
            };
            if let Some(device) = ctx.devices().first() {
                net_id(device)?;
            }
            transport::listen(address, move |stream, peer| serve(stream, peer, ctx.clone())).await
        })
    }
}

pub(crate) fn net_id(device: &DeviceConfig) -> Result<[u8; 6], String> {
    let text = device.text("netId").unwrap_or("127.0.0.1.1.1");
    let parts: Option<Vec<u8>> = text.split('.').map(|part| part.parse().ok()).collect();
    parts
        .and_then(|parts| parts.try_into().ok())
        .ok_or_else(|| format!("\"{text}\" is not an AMS Net ID such as 192.168.0.10.1.1"))
}

fn le16(bytes: &[u8], at: usize) -> Option<u16> {
    let pair = bytes.get(at..at.checked_add(2)?)?;
    Some(u16::from_le_bytes([pair[0], pair[1]]))
}

fn le32(bytes: &[u8], at: usize) -> Option<u32> {
    let four = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes([four[0], four[1], four[2], four[3]]))
}

/// 요청의 AMS 머리(32바이트)로 응답을 만든다. 보낸 쪽과 받는 쪽이 바뀐다.
fn respond(head: &[u8], error: u32, data: &[u8]) -> Vec<u8> {
    let sizes = [data.len() as u32 + 32, data.len() as u32].map(u32::to_le_bytes);
    [
        &[0, 0],
        &sizes[0][..],
        &head[8..16],
        &head[..8],
        &head[16..18],
        &[5, 0],
        &sizes[1],
        &error.to_le_bytes(),
        &head[28..32],
        data,
    ]
    .concat()
}

async fn serve(mut stream: TcpStream, peer: SocketAddr, ctx: Context) -> std::io::Result<()> {
    let mut session = Session::default();
    loop {
        let mut head = [0u8; 6];
        stream.read_exact(&mut head).await?;
        let length = u32::from_le_bytes([head[2], head[3], head[4], head[5]]) as usize;
        let malformed = |request: &[u8]| {
            ctx.log(Record {
                peer: peer.to_string(),
                request,
                problem: Some("malformed"),
                ..Record::default()
            })
        };
        if head[..2] != [0, 0] || !(32..=MAX_REQUEST).contains(&length) {
            malformed(&head);
            return Ok(());
        }
        let mut body = vec![0; length];
        stream.read_exact(&mut body).await?;
        let request = [&head[..], &body].concat();
        let (ams, data) = body.split_at(32);
        let (command, flags) = (le16(ams, 16).unwrap_or(0), le16(ams, 18).unwrap_or(0));
        // 응답 비트가 선 것은 요청이 아니다
        if flags & 1 != 0 || le32(ams, 20) != Some(data.len() as u32) {
            malformed(&request);
            return Ok(());
        }
        let answer = ctx.ask(
            |_| true,
            session::want(command, data),
            |device, bank| {
                let port = device.number("amsPort").unwrap_or(851.0) as u16;
                let refused = if net_id(device).is_ok_and(|id| ams[..6] != id) {
                    Some(("unknown target Net ID", TARGET_MACHINE_NOT_FOUND))
                } else if le16(ams, 6) != Some(port) {
                    Some(("unknown target port", TARGET_PORT_NOT_FOUND))
                } else {
                    None
                };
                let answer = match refused {
                    Some((reason, error)) => session::refuse(command, reason, error),
                    None => session.handle(bank, command, data),
                };
                (device.id.clone(), answer)
            },
        );
        let Some(((device, answer), act)) = answer else { return Ok(()) };
        let reply = respond(ams, answer.header_error, &answer.data);
        ctx.log(Record {
            peer: peer.to_string(),
            device: Some(device),
            request: &request,
            response: Some(&reply),
            summary: match answer.error {
                0 => answer.summary,
                error => format!("{}, error 0x{error:X}", answer.summary),
            },
            // 오류 코드는 16비트라 여기에는 아래 바이트만 들어간다. 전체는 summary 에 있다
            exception: (answer.error != 0).then_some(answer.error as u8),
            act,
            ..Record::default()
        });
        act.send(&mut stream, &reply).await?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_index_addresses_can_be_moved() {
        assert_eq!(Ads.shift("0x4020:0x10", 4).as_deref(), Some("0x4020:0x14"));
        assert_eq!(Ads.shift("4020:0", -1), None);
        assert_eq!(Ads.shift("0x4020:0xFFFFFFFF", 1), None);
        assert_eq!(Ads.shift("MAIN.speed", 1), None);
    }
}
