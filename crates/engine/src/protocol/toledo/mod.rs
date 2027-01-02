//! Mettler Toledo 표준 연속 출력. `STX SWA SWB SWC 중량6 용기6 CR [CHK]` 를 주기마다 내보낸다.

use std::time::Duration;

use fieldmock_core::{DataType, Point};
use tokio::io::AsyncReadExt;
use tokio::time::{MissedTickBehavior, interval};

use super::transport::{Stream, serve_stream};
use super::{Context, Field, Meta, Protocol, Record, Starting, Support};
use crate::bank::{Bank, Slot};
use crate::fault::Kind;
use crate::workspace::DeviceConfig;

pub mod client;

const NAMES: [&str; 5] = ["gross", "tare", "motion", "overload", "decimals"];
const LIMIT: f64 = 999_999.0;

pub struct Toledo;

impl Protocol for Toledo {
    fn meta(&self) -> Meta {
        Meta::new("toledo", "Mettler Toledo continuous output", "toledo", Support::Partial)
            .serial()
            .tcp(0, 1701)
            .field(Field::number("intervalMs", "Send interval (ms)", 200.0, 20.0, 60000.0))
            .field(Field::flag("checksum", "Append checksum", true))
            .field(Field::select("unit", "Weight unit", &["kg", "lb", "g", "t"]))
            .field(Field::select("increment", "Display increment", &["1", "2", "5"]))
            .address(
                "gross or tare (weights), motion or overload (bool), decimals (digits after the point, 0-5; without it the scale of gross decides)",
                &["gross", "tare", "motion"],
            )
            .note("The 17 or 18 byte continuous output frame, sent to every connection or out of the serial port. The weight sent is gross minus tare, marked as net while tare is not zero. No command mode. Not checked against an independent client")
            .faults(&[Kind::Silent, Kind::Close])
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        let at = point.at.trim();
        if !NAMES.contains(&at) {
            return Err(format!("use one of {}", NAMES.join(", ")));
        }
        if point.data_type == DataType::String || (point.data_type == DataType::Bool) != matches!(at, "motion" | "overload") {
            return Err(format!(
                "{at} needs a {}",
                if matches!(at, "motion" | "overload") { "bool" } else { "number" }
            ));
        }
        Ok(None)
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            let server = ctx.clone();
            serve_stream(&server, move |stream, peer| serve(stream, peer, ctx.clone())).await
        })
    }
}

fn interval_of(device: &DeviceConfig) -> Duration {
    Duration::from_millis(device.number("intervalMs").unwrap_or(200.0).clamp(20.0, 60_000.0) as u64)
}

fn sends_checksum(device: &DeviceConfig) -> bool {
    !device.options.contains_key("checksum") || device.flag("checksum")
}

async fn serve(mut stream: Box<dyn Stream>, peer: String, ctx: Context) -> std::io::Result<()> {
    let every = ctx.only(|device, _| interval_of(device)).unwrap_or(Duration::from_millis(200));
    let mut clock = interval(every);
    clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut ignored = [0u8; 256];
    loop {
        tokio::select! {
            // 명령 모드가 없으므로 받은 것은 버리고, 끊긴 것만 알아챈다
            size = stream.read(&mut ignored) => {
                if size? == 0 {
                    return Ok(());
                }
            }
            _ = clock.tick() => {
                let Some((device, (frame, summary))) = ctx.only(|device, bank| (device.id.clone(), frame(device, bank))) else {
                    continue;
                };
                let act = ctx.holds_back();
                ctx.log(Record { act, peer: peer.clone(), device: Some(device), request: &frame, summary, unasked: true, ..Record::default() });
                act.send(&mut stream, &frame).await?;
            }
        }
    }
}

fn point<'a>(bank: &'a Bank, at: &str) -> Option<&'a Point> {
    bank.map.points.iter().find(|point| point.at.trim() == at)
}

fn frame(device: &DeviceConfig, bank: &Bank) -> (Vec<u8>, String) {
    let number = |at: &str| {
        let value = point(bank, at).and_then(|point| bank.value(point).as_f64());
        value.filter(|value| value.is_finite()).unwrap_or(0.0)
    };
    let decimals = match point(bank, "decimals") {
        Some(_) => number("decimals"),
        None => point(bank, "gross").map_or(0.0, |point| places(point.scale)),
    }
    .clamp(0.0, 5.0) as i32;
    let tare = number("tare");
    let shown = |weight: f64| (weight * 10f64.powi(decimals)).round();
    let (weight, tare) = (shown(number("gross") - tare), shown(tare));
    let over = weight.abs() > LIMIT || tare.abs() > LIMIT;
    let unit = device.text("unit").unwrap_or("kg");

    let increment = match device.number("increment").unwrap_or(1.0) as u8 {
        2 => 0b10,
        5 => 0b11,
        _ => 0b01,
    };
    let flag = |on: bool, bit: u8| u8::from(on) << bit;
    let a = 0x20 | increment << 3 | (decimals as u8 + 2);
    let b = 0x20
        | flag(tare != 0.0, 0)
        | flag(weight < 0.0, 1)
        | flag(over || number("overload") != 0.0, 2)
        | flag(number("motion") != 0.0, 3)
        | flag(unit != "lb", 4);
    let c = 0x20
        | match unit {
            "g" => 1,
            "t" => 2,
            _ => 0,
        };
    let digits = |weight: f64| format!("{:6}", weight.abs().min(LIMIT) as u32);
    let mut frame = vec![0x02, a, b, c];
    frame.extend(digits(weight).bytes());
    frame.extend(digits(tare).bytes());
    frame.push(b'\r');
    if sends_checksum(device) {
        // 앞 글자 합의 아래 7비트에 대한 2의 보수
        let sum = frame.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte));
        frame.push(sum.wrapping_neg() & 0x7f);
    }
    let text = weight / 10f64.powi(decimals);
    (frame, format!("{text:.*} {unit}", decimals as usize))
}

/// 배율 0.01 이면 소수 2자리
fn places(scale: f64) -> f64 {
    (0..=5)
        .map(f64::from)
        .find(|places| {
            let shifted = scale * 10f64.powf(*places);
            shifted.abs() >= 0.5 && (shifted - shifted.round()).abs() < 1e-6
        })
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scale_of_a_point_gives_its_decimals() {
        for (scale, want) in [
            (1.0, 0.0),
            (0.1, 1.0),
            (0.01, 2.0),
            (0.05, 2.0),
            (0.00001, 5.0),
            (10.0, 0.0),
            (0.333, 3.0),
        ] {
            assert_eq!(places(scale), want, "{scale}");
        }
    }
}
