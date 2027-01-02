//! Modbus. PDU 처리(`pdu`)는 TCP·RTU·ASCII 가 함께 쓰고, 프레임만 서로 다르다.

use std::net::SocketAddr;

use fieldmock_core::Point;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::{Context, Endpoint, Meta, Protocol, Record, Starting, Support, transport};
use crate::bank::Slot;
use crate::fault::{Kind, Later};

pub mod ascii;
pub mod pdu;
pub mod rtu;

pub const FAMILY: &str = "modbus";

pub fn locate(point: &Point) -> Result<Option<Slot>, String> {
    let space = point.area as u16;
    let slot = if point.area.is_bit() {
        Slot::bit(space, point.address.into())
    } else {
        Slot::word(space, point.address.into())
    };
    Ok(Some(if point.area.is_client_writable() { slot } else { slot.locked() }))
}

pub struct Tcp;

impl Protocol for Tcp {
    fn meta(&self) -> Meta {
        Meta::new("modbus-tcp", "Modbus TCP", FAMILY, Support::Full)
            .tcp(502, 5020)
            .shared("Unit id", 0, 255)
            .address(
                "area (coil, discrete, input, holding) and a 0-based address",
                &["holding 0", "coil 12"],
            )
            .note("Function codes 1-6, 15 and 16")
            .verify("wire")
            .faults(&Kind::ALL)
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        locate(point)
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            let Endpoint::Tcp(address) = ctx.endpoint().clone() else {
                return Err(format!("Modbus TCP cannot run on {}", ctx.endpoint()));
            };
            transport::listen(address, move |stream, peer| serve(stream, peer, ctx.clone())).await
        })
    }
}

/// 다음 요청. 머리가 틀리면 머리 7바이트만 돌려준다. 중간에 그만두어도 받은 바이트는 `buffer` 에 남는다.
async fn next(stream: &mut TcpStream, buffer: &mut Vec<u8>) -> std::io::Result<Vec<u8>> {
    loop {
        if let Some(header) = buffer.first_chunk::<7>() {
            let length = usize::from(u16::from_be_bytes([header[4], header[5]]));
            let good = header[2..4] == [0, 0] && (2..=254).contains(&length);
            let size = if good { length + 6 } else { 7 };
            if buffer.len() >= size {
                return Ok(buffer.drain(..size).collect());
            }
        }
        if stream.read_buf(buffer).await? == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
    }
}

async fn serve(mut stream: TcpStream, peer: SocketAddr, ctx: Context) -> std::io::Result<()> {
    let mut buffer = Vec::new();
    let mut later = Later::default();
    loop {
        let request = tokio::select! {
            request = next(&mut stream, &mut buffer) => request?,
            reply = later.due() => {
                stream.write_all(&reply).await?;
                continue;
            }
        };
        let (header, body) = request.split_at(7);
        let unit = header[6];
        if body.is_empty() {
            ctx.log(Record {
                peer: peer.to_string(),
                unit,
                request: header,
                problem: Some("malformed"),
                ..Record::default()
            });
            return Ok(());
        }
        let answer = ctx.ask(
            |device| device.unit_id == unit,
            pdu::want(body),
            |device, bank| (device.id.clone(), pdu::handle(bank, body)),
        );
        let act = answer.as_ref().map(|(_, act)| *act).unwrap_or_default();
        let answer = answer.map(|((id, answer), act)| {
            let (reply, exception) = pdu::refuse(act, body, answer);
            let size = (reply.len() as u16 + 1).to_be_bytes();
            (id, [&header[..4], &size, &header[6..], &reply].concat(), exception)
        });
        ctx.log(Record {
            unasked: false,
            peer: peer.to_string(),
            unit,
            device: answer.as_ref().map(|(id, _, _)| id.clone()),
            request: &request,
            response: answer.as_ref().map(|(_, reply, _)| reply.as_slice()),
            summary: pdu::summary(body),
            exception: answer.as_ref().and_then(|(_, _, exception)| *exception),
            problem: answer.is_none().then_some("unknownUnit"),
            act,
        });
        if let Some((_, reply, _)) = answer {
            later.send(act, &mut stream, reply).await?;
        }
    }
}
