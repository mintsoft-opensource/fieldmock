//! Modbus. PDU 처리(`pdu`)는 TCP·RTU·ASCII 가 함께 쓰고, 프레임만 서로 다르다.

use std::net::SocketAddr;

use fieldmock_core::Point;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::{Context, Endpoint, Meta, Protocol, Record, Starting, Support, transport};
use crate::bank::Slot;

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

async fn serve(mut stream: TcpStream, peer: SocketAddr, ctx: Context) -> std::io::Result<()> {
    let mut header = [0u8; 7];
    let mut body = Vec::with_capacity(253);
    loop {
        stream.read_exact(&mut header).await?;
        let length = usize::from(u16::from_be_bytes([header[4], header[5]]));
        let unit = header[6];
        if header[2..4] != [0, 0] || !(2..=254).contains(&length) {
            ctx.log(Record {
                peer: peer.to_string(),
                unit,
                request: &header,
                problem: Some("malformed"),
                ..Record::default()
            });
            return Ok(());
        }
        body.resize(length - 1, 0);
        stream.read_exact(&mut body).await?;
        let request = [&header[..], &body].concat();
        let answer = ctx.unit(unit, |device, bank| {
            let (reply, exception) = pdu::handle(bank, &body);
            let size = (reply.len() as u16 + 1).to_be_bytes();
            (device.id.clone(), [&header[..4], &size, &header[6..], &reply].concat(), exception)
        });
        ctx.log(Record {
            unasked: false,
            peer: peer.to_string(),
            unit,
            device: answer.as_ref().map(|(id, _, _)| id.clone()),
            request: &request,
            response: answer.as_ref().map(|(_, reply, _)| reply.as_slice()),
            summary: pdu::summary(&body),
            exception: answer.as_ref().and_then(|(_, _, exception)| *exception),
            problem: answer.is_none().then_some("unknownUnit"),
        });
        if let Some((_, reply, _)) = answer {
            stream.write_all(&reply).await?;
        }
    }
}
