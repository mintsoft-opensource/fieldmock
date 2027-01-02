//! 토픽을 구독해 마지막 값을 읽는 클라이언트. `rustdds` 는 막히는 호출이 있어 전용 스레드가 참가자를 가진다.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fieldmock_core::{Point, Value};
use rustdds::no_key::{DataReader, Decode, DefaultDecoder, DeserializerAdapter};
use rustdds::{CDRDeserializerAdapter, DomainParticipant, QosPolicies, RepresentationIdentifier, Subscriber, TopicKind};
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream};
use tokio::time::sleep;

use super::{Sample, TYPE_NAME, domain, join, network, qos};
use crate::chunks;
use crate::client::{Failure, io};
use crate::workspace::DeviceConfig;

const TICK: Duration = Duration::from_millis(20);
/// 발행하는 쪽을 찾고 첫 값을 받기까지 기다리는 시간
pub const LONGEST: Duration = Duration::from_secs(12);

/// 받은 바이트를 화면에 보이려고 값과 함께 둔다
struct Received {
    sample: Sample,
    bytes: Vec<u8>,
}

struct Adapter;

impl DeserializerAdapter<Received> for Adapter {
    type Error = <CDRDeserializerAdapter<Sample> as DeserializerAdapter<Sample>>::Error;
    type Decoded = Received;

    fn supported_encodings() -> &'static [RepresentationIdentifier] {
        CDRDeserializerAdapter::<Sample>::supported_encodings()
    }

    fn transform_decoded(decoded: Received) -> Received {
        decoded
    }
}

#[derive(Clone)]
struct Decoder;

impl DefaultDecoder<Received> for Adapter {
    type Decoder = Decoder;
    const DECODER: Decoder = Decoder;
}

impl Decode<'_, Received> for Decoder {
    type Error = <Adapter as DeserializerAdapter<Received>>::Error;

    fn decode_bytes(self, bytes: &[u8], encoding: RepresentationIdentifier) -> Result<Received, Self::Error> {
        Ok(Received {
            sample: CDRDeserializerAdapter::<Sample>::from_bytes(bytes, encoding)?,
            bytes: bytes.to_vec(),
        })
    }
}

type Last = Arc<Mutex<HashMap<String, (Received, Instant)>>>;

struct Listener {
    subscriber: Subscriber,
    participant: DomainParticipant,
    qos: QosPolicies,
    readers: HashMap<String, DataReader<Received, Adapter>>,
    last: Last,
}

impl Listener {
    fn run(mut self, topics: &Receiver<String>) {
        loop {
            match topics.recv_timeout(TICK) {
                Ok(topic) => {
                    let reader = self
                        .participant
                        .create_topic(topic.clone(), TYPE_NAME.into(), &self.qos, TopicKind::NoKey)
                        .and_then(|topic| self.subscriber.create_datareader_no_key(&topic, None));
                    if let Ok(reader) = reader {
                        self.readers.insert(topic, reader);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            for (topic, reader) in &mut self.readers {
                while let Ok(Some(sample)) = reader.take_next_sample() {
                    let received = (sample.into_value(), Instant::now());
                    self.last.lock().unwrap().insert(topic.clone(), received);
                }
            }
        }
    }
}

/// 도메인에 들어가고, 참가자를 가진 스레드로 이어지는 파이프를 돌려준다. 파이프를 버리면 도메인에서 나온다
pub async fn open(device: &DeviceConfig) -> Result<DuplexStream, Failure> {
    let id = domain(device).map_err(Failure::Io)?;
    let network = match device.text("network") {
        Some(text) => Some(network(text).await.map_err(Failure::Io)?),
        None => None,
    };
    let every = Duration::from_millis(device.number("intervalMs").unwrap_or(1000.0).clamp(20.0, 3_600_000.0) as u64);
    let last = Last::default();
    let (wanted, topics) = channel();
    let (ready, started) = tokio::sync::oneshot::channel();
    let known = last.clone();
    std::thread::Builder::new()
        .name("dds-client".into())
        .spawn(move || {
            let joined = join(id, network).and_then(|participant| {
                let qos = qos();
                let subscriber = participant
                    .create_subscriber(&qos)
                    .map_err(|error| format!("cannot join DDS domain {id}: {error}"))?;
                Ok(Listener {
                    subscriber,
                    participant,
                    qos,
                    readers: HashMap::new(),
                    last: known,
                })
            });
            match joined {
                Ok(listener) => {
                    let _ = ready.send(Ok(()));
                    listener.run(&topics);
                }
                Err(error) => {
                    let _ = ready.send(Err(error));
                }
            }
        })
        .map_err(io)?;
    let started = started
        .await
        .map_err(|_| Failure::Io("cannot start DDS: the library stopped".into()))?;
    started.map_err(Failure::Io)?;
    let (near, far) = tokio::io::duplex(64 * 1024);
    tokio::spawn(answer(far, wanted, last, every));
    Ok(near)
}

async fn answer(mut pipe: DuplexStream, wanted: Sender<String>, last: Last, every: Duration) -> std::io::Result<()> {
    let mut asked = Vec::new();
    loop {
        let topic = String::from_utf8_lossy(&chunks::read(&mut pipe).await?).into_owned();
        if !asked.contains(&topic) {
            let _ = wanted.send(topic.clone());
            asked.push(topic.clone());
        }
        let start = Instant::now();
        let (bytes, text) = loop {
            // 발행이 멈춘 토픽의 옛 값은 지금 값이 아니다
            let fresh = last.lock().unwrap().get(&topic).and_then(|(received, at)| {
                (at.elapsed() < every + Duration::from_millis(500)).then(|| (received.bytes.clone(), received.sample.text.clone()))
            });
            if let Some(found) = fresh {
                break found;
            }
            // 기다리던 쪽이 그만두면 파이프가 닫히므로 답하지 않고 끝낸다
            if start.elapsed() > LONGEST + Duration::from_secs(1) {
                return Ok(());
            }
            sleep(TICK).await;
        };
        chunks::write(&mut pipe, &bytes).await?;
        chunks::write(&mut pipe, text.as_bytes()).await?;
    }
}

pub async fn exchange(pipe: &mut (impl AsyncRead + AsyncWrite + Unpin), topic: &[u8], received: &mut Vec<u8>) -> Result<Vec<u8>, Failure> {
    chunks::write(pipe, topic).await.map_err(io)?;
    *received = chunks::read(pipe).await.map_err(io)?;
    chunks::read(pipe).await.map_err(io)
}

pub fn value(text: &[u8]) -> Value {
    Value::Text(String::from_utf8_lossy(text).into())
}

pub fn topic(point: &Point) -> &[u8] {
    point.at.trim().as_bytes()
}
