//! BACnet/IP 기기. 여기서는 BVLC·NPDU 를 벗기고 서비스는 `service` 가 맡는다.

use std::sync::Arc;

use fieldmock_core::{DataType, Point};

use crate::bank::Slot;
use crate::fault::{Act, Kind, Mailer};
use crate::protocol::{Context, Endpoint, Field, Meta, Protocol, Record, Running, Starting, Support, transport};

pub(crate) mod client;
mod service;
mod tags;

use service::{Answer, Priorities, Shape, Station};

const BVLL: u8 = 0x81;
const ORIGINAL_UNICAST: u8 = 0x0a;
const ORIGINAL_BROADCAST: u8 = 0x0b;

pub struct Bacnet;

impl Protocol for Bacnet {
    fn meta(&self) -> Meta {
        Meta::new("bacnet", "BACnet/IP", "bacnet", Support::Full)
            .udp(47808, 47808)
            .field(Field::number("deviceInstance", "Device instance", 1234.0, 0.0, 4194302.0))
            .address(
                "<object type>:<instance>: AI, AO, AV, BI, BO, BV, MSI, MSO, MSV, or the full type name",
                &["AI:1", "BV:3", "analog-value:7"],
            )
            .note("Who-Is and I-Am, Who-Has and I-Have, ReadProperty, ReadPropertyMultiple and WriteProperty with priorities on present-value of outputs and values. I-Am and I-Have go to the sender only. Values are sent before scale and offset. A response that does not fit in one APDU is aborted. No COV, no segmentation, no BBMD or foreign devices, no MS/TP")
            .faults(&Kind::ALL)
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        let (kind, _) = service::parse(&point.at)?;
        let (fits, expected) = match kind.shape {
            Shape::Analog => (point.data_type.is_numeric(), "a numeric point"),
            Shape::Binary => (point.data_type == DataType::Bool, "a bool point"),
            Shape::Multistate => (point.data_type.is_integer(), "an integer point"),
        };
        if fits {
            Ok(None)
        } else {
            Err(format!("{} needs {expected}", kind.short))
        }
    }

    fn shift(&self, at: &str, by: i64) -> Option<String> {
        let (kind, instance) = service::parse(at).ok()?;
        let instance = i64::from(instance).checked_add(by)?;
        (0..=i64::from(service::MAX_INSTANCE))
            .contains(&instance)
            .then(|| format!("{}:{instance}", kind.short))
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            let Endpoint::Udp(address) = ctx.endpoint().clone() else {
                return Err(format!("BACnet/IP cannot run on {}", ctx.endpoint()));
            };
            let configured = ctx.devices().first().and_then(|device| device.number("deviceInstance"));
            if configured.is_some_and(|instance| !(0.0..=f64::from(service::MAX_INSTANCE)).contains(&instance)) {
                return Err(format!("the device instance must be 0 to {}", service::MAX_INSTANCE));
            }
            let socket = Arc::new(transport::bind_udp(address).await?);
            Ok(Running::new(tokio::spawn(async move {
                let mut mailer = Mailer::new(&socket);
                let mut priorities = Priorities::new();
                let mut buffer = [0u8; 2048];
                loop {
                    let Ok((size, peer)) = socket.recv_from(&mut buffer).await else {
                        // 닫힌 상대가 보낸 ICMP 오류가 여기로 온다. 소켓은 그대로 쓸 수 있다
                        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                        continue;
                    };
                    let datagram = buffer.get(..size).unwrap_or_default();
                    if let Some((reply, act)) = receive(&ctx, &mut priorities, datagram, peer.to_string()) {
                        mailer.send(act, reply, peer).await;
                    }
                }
            })))
        })
    }
}

/// 데이터그램에서 꺼낸 것
#[derive(Debug, PartialEq, Eq)]
enum Unwrapped<'a> {
    /// 응답의 NPDU 머리와 APDU
    Apdu(Vec<u8>, &'a [u8]),
    /// 바로 돌려줄 BVLC 응답
    Reply(Vec<u8>),
    Ignore,
}

fn unwrap(datagram: &[u8]) -> Option<Unwrapped<'_>> {
    let (&[kind, function, high, low], npdu) = datagram.split_first_chunk::<4>()?;
    if kind != BVLL || usize::from(u16::from_be_bytes([high, low])) != datagram.len() {
        return None;
    }
    match function {
        ORIGINAL_UNICAST | ORIGINAL_BROADCAST => {}
        // BBMD 기능은 없다: 요청마다 정해진 거절 코드(135 J.2)
        0x01 | 0x02 | 0x05 | 0x06 | 0x08 | 0x09 => {
            let code = match function {
                0x01 => 0x10,
                0x02 => 0x20,
                0x05 => 0x30,
                0x06 => 0x40,
                0x08 => 0x50,
                _ => 0x60,
            };
            return Some(Unwrapped::Reply(vec![BVLL, 0, 0, 6, 0, code]));
        }
        _ => return Some(Unwrapped::Ignore),
    }
    let (&[version, control], mut rest) = npdu.split_first_chunk::<2>()?;
    if version != 1 {
        return None;
    }
    let mut address = |present: bool| -> Option<Option<&[u8]>> {
        if !present {
            return Some(None);
        }
        let length = usize::from(*rest.get(2)?);
        let (address, after) = rest.split_at_checked(3 + length)?;
        rest = after;
        Some(Some(address))
    };
    let destination = address(control & 0x20 != 0)?;
    let source = address(control & 0x08 != 0)?;
    if destination.is_some() {
        rest = rest.get(1..)?;
    }
    let elsewhere = destination.is_some_and(|address| !address.starts_with(&[0xff, 0xff]));
    if control & 0x80 != 0 || elsewhere {
        return Some(Unwrapped::Ignore);
    }
    // 라우터 너머에서 온 요청은 그 망의 주소로 돌려보낸다
    let header = match source {
        Some(source) => [&[1, 0x20], source, &[0xff]].concat(),
        None => vec![1, 0],
    };
    Some(Unwrapped::Apdu(header, rest))
}

fn receive(ctx: &Context, priorities: &mut Priorities, datagram: &[u8], peer: String) -> Option<(Vec<u8>, Act)> {
    let mut device_id = None;
    let mut summary = String::new();
    let mut act = Act::Pass;
    let (reply, answer) = match unwrap(datagram) {
        None => (
            None,
            Answer {
                malformed: true,
                ..Answer::default()
            },
        ),
        Some(Unwrapped::Ignore) => (None, Answer::default()),
        Some(Unwrapped::Reply(reply)) => (Some(reply), Answer::default()),
        Some(Unwrapped::Apdu(header, apdu)) => {
            summary = service::summary(apdu);
            let (answer, fault) = ctx.ask(
                |_| true,
                service::want(apdu),
                |device, bank| {
                    device_id = Some(device.id.clone());
                    let mut station = Station {
                        instance: device.number("deviceInstance").unwrap_or(1234.0) as u32,
                        name: &device.name,
                        bank,
                        priorities,
                    };
                    service::handle(&mut station, apdu)
                },
            )?;
            act = fault;
            let reply = answer.apdu.as_ref().map(|apdu| {
                let size = (4 + header.len() + apdu.len()) as u16;
                [&[BVLL, ORIGINAL_UNICAST], &size.to_be_bytes()[..], &header, apdu].concat()
            });
            (reply, answer)
        }
    };
    ctx.log(Record {
        peer,
        device: device_id.or_else(|| ctx.devices().into_iter().next().map(|device| device.id)),
        request: datagram,
        response: reply.as_deref(),
        summary,
        exception: answer.refused,
        problem: answer.malformed.then_some("malformed"),
        act,
        ..Record::default()
    });
    reply.map(|reply| (reply, act))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn npdu_headers_are_followed() {
        let plain = [0x81, 0x0a, 0, 8, 1, 4, 0x10, 0x08];
        assert_eq!(unwrap(&plain), Some(Unwrapped::Apdu(vec![1, 0], &[0x10, 0x08])));
        // 전역 방송, 망 5 의 MS/TP 국 9 에서 온 것
        let routed = [0x81, 0x0b, 0, 16, 1, 0x28, 0xff, 0xff, 0, 0, 5, 1, 9, 0xfe, 0x10, 0x08];
        assert_eq!(
            unwrap(&routed),
            Some(Unwrapped::Apdu(vec![1, 0x20, 0, 5, 1, 9, 0xff], &[0x10, 0x08]))
        );
        let elsewhere = [0x81, 0x0a, 0, 12, 1, 0x20, 0, 7, 0, 0xff, 0x10, 0x08];
        assert_eq!(unwrap(&elsewhere), Some(Unwrapped::Ignore));
        assert_eq!(unwrap(&[0x81, 0x0b, 0, 7, 1, 0x80, 0]), Some(Unwrapped::Ignore));
        assert_eq!(
            unwrap(&[0x81, 0x05, 0, 6, 0, 60]),
            Some(Unwrapped::Reply(vec![0x81, 0, 0, 6, 0, 0x30]))
        );
    }

    #[test]
    fn broken_datagrams_are_refused() {
        for bad in [
            &[][..],
            &[0x81, 0x0a, 0],
            &[0x82, 0x0a, 0, 8, 1, 4, 0x10, 0x08],
            &[0x81, 0x0a, 0, 9, 1, 4, 0x10, 0x08],
            &[0x81, 0x0a, 0, 0, 1, 4, 0x10, 0x08],
            &[0x81, 0x0a, 0, 4],
            &[0x81, 0x0a, 0, 6, 2, 0],
            &[0x81, 0x0a, 0, 8, 1, 0x20, 0, 5],
            &[0x81, 0x0a, 0, 9, 1, 0x08, 0, 5, 200],
            &[0x81, 0x0a, 0, 9, 1, 0x20, 0, 5, 0],
        ] {
            assert_eq!(unwrap(bad), None, "{bad:02X?}");
        }
    }
}
