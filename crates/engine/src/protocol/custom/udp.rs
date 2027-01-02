use std::net::SocketAddr;
use std::sync::Arc;

use fieldmock_core::Point;
use tokio::time::{MissedTickBehavior, interval};

use super::{Cut, FAMILY, Kind, Layout, answer, body_now, describe, pushed, ready, wrong_length};
use crate::bank::Slot;
use crate::fault::{Act, Kind as Trouble, Mailer};
use crate::protocol::{Context, Endpoint, Field, Meta, Protocol, Running, Starting, Support, endpoint_of, transport};
use crate::workspace::DeviceConfig;

pub struct CustomUdp;

impl Protocol for CustomUdp {
    fn meta(&self) -> Meta {
        describe(Meta::new("custom-udp", "Custom UDP frame", FAMILY, Support::Full).udp(0, 9100))
            .field(Field::text("pushTo", "Push to", "").help("push mode: address and port that receive the frame, such as 127.0.0.1:9200"))
            .note("One fixed frame in each datagram: header, the points at their byte offsets, checksum, trailer. Sent as a reply to a request, or on a timer to one address. The format is your own, so it was checked with a plain socket script, not with a standard client")
            .faults(&[Trouble::Delay, Trouble::Silent, Trouble::Close])
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        super::locate(point)
    }

    fn shift(&self, at: &str, by: i64) -> Option<String> {
        super::shift(at, by)
    }

    fn endpoint(&self, device: &DeviceConfig) -> Result<Endpoint, String> {
        let layout = Layout::new(device)?;
        push_target(device, &layout)?;
        endpoint_of(&self.meta(), device)
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            let Endpoint::Udp(address) = ctx.endpoint().clone() else {
                return Err(format!("Custom UDP frame cannot run on {}", ctx.endpoint()));
            };
            let layout = ready(&ctx)?;
            let target = ctx
                .only(|device, _| push_target(device, &layout))
                .unwrap_or_else(|| Err("the device is not running".into()))?;
            let socket = Arc::new(transport::bind_udp(address).await?);
            Ok(Running::new(tokio::spawn(async move {
                let mut mailer = Mailer::new(&socket);
                let mut timer = interval(layout.interval);
                timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
                let mut buffer = vec![0u8; 65536];
                loop {
                    tokio::select! {
                        received = socket.recv_from(&mut buffer) => {
                            // Windows 는 앞서 보낸 것이 거절되면 여기서 오류를 낸다
                            let Ok((count, peer)) = received else {
                                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                                continue;
                            };
                            if let Some((reply, act)) = receive(&ctx, &layout, peer, &buffer[..count]) {
                                mailer.send(act, reply, peer).await;
                            }
                        }
                        _ = timer.tick(), if target.is_some() => {
                            if let Some(target) = target
                                && let Some((frame, act)) = pushed(&ctx, &layout, target)
                            {
                                mailer.send(act, frame, target).await;
                            }
                        }
                    }
                }
            })))
        })
    }
}

/// 주기 전송을 받을 곳. 이 컴퓨터에만 연 기기는 이 컴퓨터로만 보낸다.
pub(super) fn push_target(device: &DeviceConfig, layout: &Layout) -> Result<Option<SocketAddr>, String> {
    if !layout.push {
        return Ok(None);
    }
    let text = device
        .text("pushTo")
        .ok_or("push mode needs Push to: the address and port that receive the frame, such as 127.0.0.1:9200")?;
    let target: SocketAddr = text
        .parse()
        .ok()
        .filter(|target: &SocketAddr| target.port() != 0)
        .ok_or_else(|| format!("Push to: \"{text}\" is not an IP address and a port such as 127.0.0.1:9200"))?;
    if device.host.is_loopback() && !target.ip().is_loopback() {
        return Err(format!(
            "Push to: a device that listens on {} sends to this computer only; open the device to the network first",
            device.host
        ));
    }
    if device.host.is_ipv4() != target.is_ipv4() {
        return Err(format!("Push to: {} and {} are not the same IP version", device.host, target.ip()));
    }
    Ok(Some(target))
}

/// 데이터그램 하나가 프레임 하나다.
fn receive(ctx: &Context, layout: &Layout, peer: SocketAddr, bytes: &[u8]) -> Option<(Vec<u8>, Act)> {
    match layout.split(bytes, body_now(ctx, layout)) {
        Cut::Wait(length) => {
            wrong_length(ctx, peer, bytes, length);
            None
        }
        Cut::Take(_, Kind::Write) => answer(ctx, layout, peer, bytes, Kind::Write),
        Cut::Take(length, Kind::Request) if length != bytes.len() => {
            wrong_length(ctx, peer, bytes, length);
            None
        }
        Cut::Take(_, kind) => answer(ctx, layout, peer, bytes, kind),
    }
}
