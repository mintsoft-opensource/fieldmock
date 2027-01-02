//! DDS 발행. 항목마다 토픽 하나를 고정 타입 `FieldMock::Point` 로 내보낸다. RTPS 와 탐색은 `rustdds` 가 맡는다.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use fieldmock_core::{Point, Value};
use rustdds::no_key::{DataWriter, SerializerAdapter};
use rustdds::policy::{Durability, History, Reliability};
use rustdds::{CDRSerializerAdapter, DomainParticipant, DomainParticipantBuilder, Publisher, QosPolicies, QosPolicyBuilder, TopicKind};
use serde::{Deserialize, Serialize};

use super::{Context, Endpoint, Field, Meta, Protocol, Record, Running, Starting, Support, Transport, transport};
use crate::bank::Slot;
use crate::fault::Kind;
use crate::workspace::DeviceConfig;

pub mod client;

const TYPE_NAME: &str = "FieldMock::Point";

pub struct Dds;

impl Protocol for Dds {
    fn meta(&self) -> Meta {
        let mut meta = Meta::new("dds", "DDS (RTPS)", "dds", Support::Partial)
            .field(Field::number("domain", "Domain id", 0.0, 0.0, 232.0))
            .field(Field::number("intervalMs", "Publish interval (ms)", 1000.0, 20.0, 3600000.0))
            .field(Field::text("network", "Network address", "").help("Use only the network interface with this IP address. Leave empty to use all"))
            .address("topic name: letters, digits and _ / : . -", &["plant/line1/temperature"])
            .note("Publishes every point as one topic of the type FieldMock::Point { string name; double value; string text; long long timestamp; } (scaled value, NaN for text; Unix time in ms), reliable and transient local. No subscriptions, no user-defined types, no security. Discovery uses multicast, so the device is visible on the local network and only the FieldMock app can add it")
            .faults(&[Kind::Silent])
            .ready();
        // 여는 포트는 도메인 번호가 정하므로(7400 + 250 × 도메인) 주소·포트 칸이 없는 전송으로 알린다
        meta.transports = vec![Transport::Client];
        meta.standard_port = Some(7400);
        meta
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        let name = point.at.trim();
        let starts = name.starts_with(|letter: char| letter.is_ascii_alphabetic() || letter == '_' || letter == '/');
        let allowed = |byte: u8| byte.is_ascii_alphanumeric() || b"_/:.-".contains(&byte);
        if !starts || name.len() > 255 || !name.bytes().all(allowed) {
            return Err(format!("\"{name}\" is not a topic name such as plant/line1/temperature"));
        }
        Ok(None)
    }

    /// 탐색 멀티캐스트 주소. 루프백이 아니므로 도구는 이 기기를 만들 수 없고,
    /// 한 도메인에 여러 기기가 함께 있을 수 있으므로 독점하는 끝점(`Udp`)이 아니다.
    fn endpoint(&self, device: &DeviceConfig) -> Result<Endpoint, String> {
        let port = 7400 + 250 * u32::from(domain(device)?);
        Ok(Endpoint::Client(format!("239.255.0.1:{port}")))
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            let device = ctx.devices().into_iter().next().ok_or("no device uses this domain")?;
            let domain = domain(&device)?;
            let interval = device.number("intervalMs").unwrap_or(1000.0).clamp(20.0, 3_600_000.0);
            let network = match device.text("network") {
                Some(text) => Some(network(text).await?),
                None => None,
            };
            // `rustdds` 는 자기 스레드를 기다리며 막히므로 전용 스레드에서만 다룬다
            let (stop, stopped) = channel::<()>();
            let (ready, started) = tokio::sync::oneshot::channel();
            let spawned = std::thread::Builder::new()
                .name("dds".into())
                .spawn(move || match Station::open(ctx, domain, network) {
                    Ok(station) => {
                        let _ = ready.send(Ok(()));
                        station.run(&stopped, Duration::from_millis(interval as u64));
                    }
                    Err(error) => {
                        let _ = ready.send(Err(error));
                    }
                });
            spawned.map_err(|error| format!("cannot start DDS: {error}"))?;
            started.await.map_err(|_| "cannot start DDS: the library stopped")??;
            Ok(Running::new(tokio::spawn(async move {
                // 이 태스크가 버려지면 `stop` 도 버려져 스레드가 바로 끝난다
                let _stop = stop;
                std::future::pending::<()>().await;
            })))
        })
    }
}

fn domain(device: &DeviceConfig) -> Result<u16, String> {
    let number = device.number("domain").unwrap_or(0.0);
    if number.fract() != 0.0 || !(0.0..=232.0).contains(&number) {
        return Err("the DDS domain id must be 0 to 232".into());
    }
    Ok(number as u16)
}

async fn network(text: &str) -> Result<IpAddr, String> {
    let address: IpAddr = text.parse().map_err(|_| format!("\"{text}\" is not an IP address"))?;
    transport::bind_udp(SocketAddr::new(address, 0)).await?;
    Ok(address)
}

/// 토픽의 타입. IDL: `module FieldMock { struct Point { string name; double value; string text; long long timestamp; }; };`
#[derive(Debug, Serialize, Deserialize)]
struct Sample {
    name: String,
    value: f64,
    text: String,
    timestamp: i64,
}

impl Sample {
    fn new(name: &str, value: &Value, timestamp: i64) -> Self {
        let number = match value {
            Value::Text(_) => None,
            other => other.as_f64(),
        };
        Sample {
            name: name.into(),
            value: number.unwrap_or(f64::NAN),
            text: value.to_string(),
            timestamp,
        }
    }
}

type Adapter = CDRSerializerAdapter<Sample>;
type Writer = DataWriter<Sample, Adapter>;

fn join(domain: u16, network: Option<IpAddr>) -> Result<DomainParticipant, String> {
    let mut builder = DomainParticipantBuilder::new(domain);
    if let Some(address) = network {
        builder = builder.with_only_networks([address]);
    }
    builder.build().map_err(|error| format!("cannot join DDS domain {domain}: {error}"))
}

/// 늦게 들어온 구독자도 마지막 값을 받는다
fn qos() -> QosPolicies {
    QosPolicyBuilder::new()
        .reliability(Reliability::Reliable {
            max_blocking_time: rustdds::Duration::from_millis(100),
        })
        .durability(Durability::TransientLocal)
        .history(History::KeepLast { depth: 1 })
        .build()
}

struct Station {
    ctx: Context,
    qos: QosPolicies,
    writers: HashMap<String, Writer>,
    publisher: Publisher,
    participant: DomainParticipant,
}

impl Station {
    fn open(ctx: Context, domain: u16, network: Option<IpAddr>) -> Result<Self, String> {
        let failed = |error| format!("cannot join DDS domain {domain}: {error}");
        let participant = join(domain, network)?;
        let qos = qos();
        let publisher = participant.create_publisher(&qos).map_err(failed)?;
        Ok(Station {
            ctx,
            qos,
            writers: HashMap::new(),
            publisher,
            participant,
        })
    }

    fn run(mut self, stopped: &Receiver<()>, interval: Duration) {
        loop {
            self.publish();
            if stopped.recv_timeout(interval) != Err(RecvTimeoutError::Timeout) {
                return;
            }
        }
    }

    fn publish(&mut self) {
        let act = self.ctx.holds_back();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis() as i64);
        let samples = self.ctx.only(|device, bank| {
            let one = |point: &Point| (point.at.trim().to_string(), Sample::new(&point.name, &bank.value(point), now));
            (device.id.clone(), bank.map.points.iter().map(one).collect::<Vec<_>>())
        });
        let Some((device, samples)) = samples else { return };
        self.writers.retain(|topic, _| samples.iter().any(|(wanted, _)| wanted == topic));
        for (topic, sample) in samples {
            let payload = Adapter::to_bytes(&sample).unwrap_or_default();
            let summary = if act.mutes() {
                topic.clone()
            } else {
                match self.write(&topic, sample) {
                    Ok(text) => format!("{topic} = {text}"),
                    Err(error) => format!("{topic}: not published: {error}"),
                }
            };
            self.ctx.log(Record {
                peer: self.ctx.endpoint().to_string(),
                device: Some(device.clone()),
                unasked: true,
                request: &payload,
                summary,
                act,
                ..Record::default()
            });
        }
    }

    fn write(&mut self, topic: &str, sample: Sample) -> Result<String, String> {
        if !self.writers.contains_key(topic) {
            let created = self
                .participant
                .create_topic(topic.into(), TYPE_NAME.into(), &self.qos, TopicKind::NoKey)
                .and_then(|topic| self.publisher.create_datawriter_no_key::<Sample, Adapter>(&topic, None))
                .map_err(|error| error.to_string())?;
            self.writers.insert(topic.into(), created);
        }
        let writer = self.writers.get(topic).ok_or("no writer")?;
        let text = sample.text.clone();
        writer.write(sample, None).map_err(|error| error.to_string())?;
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use fieldmock_core::DataType;

    use super::*;

    #[test]
    fn topic_names_are_checked() {
        let check = |at: &str| Dds.locate(&Point::tag("p", at, DataType::Bool)).is_ok();
        for good in ["plant/line1/temperature", " Temp ", "_a", "rt/topic", "Line-1.Speed"] {
            assert!(check(good), "{good}");
        }
        for bad in ["", "1abc", "a b", "a*", "a?", "온도", &"a".repeat(256)] {
            assert!(!check(bad), "{bad}");
        }
    }

    /// CDR 리틀 엔디언 (DDSI-RTPS 10, CORBA CDR): 글자는 끝의 0 을 포함한 길이 4바이트 뒤에 오고, 8바이트 값은 8의 배수에 놓인다.
    #[test]
    fn samples_are_cdr() {
        let sample = Sample::new("Temp", &Value::Float(1.5), 258);
        let expected = [
            &[5, 0, 0, 0][..],
            b"Temp\0",
            &[0; 7],
            &[0, 0, 0, 0, 0, 0, 0xf8, 0x3f],
            &[4, 0, 0, 0],
            b"1.5\0",
            &[2, 1, 0, 0, 0, 0, 0, 0],
        ];
        assert_eq!(Adapter::to_bytes(&sample).unwrap(), expected.concat());
        assert_eq!(Sample::new("a", &Value::Bool(true), 0).value, 1.0);
        assert!(Sample::new("a", &Value::Text("7".into()), 0).value.is_nan());
    }
}
