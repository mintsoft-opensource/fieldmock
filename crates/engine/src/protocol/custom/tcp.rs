use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use fieldmock_core::Point;
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::time::{Instant, MissedTickBehavior, interval, sleep_until};

use super::{Cut, FAMILY, Layout, answer, body_now, describe, pushed, ready, wrong_length};
use crate::bank::Slot;
use crate::fault::Kind as Trouble;
use crate::protocol::{Context, Endpoint, Meta, Protocol, Starting, Support, endpoint_of, transport};
use crate::workspace::DeviceConfig;

/// 이 시간 안에 나머지가 오지 않은 프레임은 버린다
const PARTIAL: Duration = Duration::from_millis(500);

pub struct CustomTcp;

impl Protocol for CustomTcp {
    fn meta(&self) -> Meta {
        describe(Meta::new("custom-tcp", "Custom TCP frame", FAMILY, Support::Full).tcp(0, 9100))
            .note("One fixed frame: header, the points at their byte offsets, checksum, trailer. Sent as a reply to a request, or on a timer to every connected client. The format is your own, so it was checked with a plain socket script, not with a standard client")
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
        Layout::new(device)?;
        endpoint_of(&self.meta(), device)
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            let Endpoint::Tcp(address) = ctx.endpoint().clone() else {
                return Err(format!("Custom TCP frame cannot run on {}", ctx.endpoint()));
            };
            let layout = Arc::new(ready(&ctx)?);
            transport::listen(address, move |stream, peer| serve(stream, peer, ctx.clone(), layout.clone())).await
        })
    }
}

async fn serve(mut stream: TcpStream, peer: SocketAddr, ctx: Context, layout: Arc<Layout>) -> std::io::Result<()> {
    let mut timer = interval(layout.interval);
    timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut chunk = [0u8; 4096];
    // `split` 이 기다리는 길이까지만 쌓이므로 프레임 하나와 `chunk` 를 넘지 않는다
    let mut buffer: Vec<u8> = Vec::new();
    let mut wanted = 0;
    let mut last = Instant::now();
    loop {
        tokio::select! {
            count = stream.read(&mut chunk) => {
                let count = count?;
                if count == 0 {
                    if !buffer.is_empty() {
                        wrong_length(&ctx, peer, &buffer, wanted);
                    }
                    return Ok(());
                }
                last = Instant::now();
                buffer.extend_from_slice(&chunk[..count]);
            }
            _ = timer.tick(), if layout.push => {
                if let Some((frame, act)) = pushed(&ctx, &layout, peer) {
                    act.send(&mut stream, &frame).await?;
                }
                continue;
            }
            _ = sleep_until(last + PARTIAL), if !buffer.is_empty() => {
                wrong_length(&ctx, peer, &buffer, wanted);
                buffer.clear();
                continue;
            }
        }
        while !buffer.is_empty() {
            match layout.split(&buffer, body_now(&ctx, &layout)) {
                Cut::Wait(length) => {
                    wanted = length;
                    break;
                }
                Cut::Take(length, kind) => {
                    let frame: Vec<u8> = buffer.drain(..length.clamp(1, buffer.len())).collect();
                    if let Some((reply, act)) = answer(&ctx, &layout, peer, &frame, kind) {
                        act.send(&mut stream, &reply).await?;
                    }
                }
            }
        }
    }
}
