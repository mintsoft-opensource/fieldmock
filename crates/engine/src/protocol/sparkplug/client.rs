//! 브로커에 호스트로 접속해 에지 노드의 지표를 하나씩 읽고 쓰는 클라이언트. 소켓은 `crate::client` 가 맡는다.

use std::pin::pin;
use std::time::Duration;

use fieldmock_core::{DataType, Point, Value};
use prost::Message as _;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::time::{Instant, sleep_until};

use super::proto::{self, Metric, Payload, Raw};
use super::{REBIRTH, metric, now, topic};
use crate::client::{Failure, io};
use crate::protocol::mqtt::codec::{self, Message, PUBLISH, SUBACK};
use crate::protocol::mqtt::reader::unsubscribe;
use crate::workspace::DeviceConfig;

/// 값이 바뀔 때만 보내는 노드가 있어, 이만큼 기다려도 오지 않으면 모든 지표를 다시 보내 달라고 한다
const QUIET: Duration = Duration::from_millis(700);

/// 노드는 모든 지표를 한 패킷에 담는다
const LARGEST: usize = 16 * 1024 * 1024;

pub struct Place {
    group: String,
    node: String,
    device: Option<String>,
}

impl Place {
    pub fn new(device: &DeviceConfig) -> Self {
        let text = |key: &str| device.text(key).map(String::from);
        Place {
            group: text("group").unwrap_or_else(|| "fieldmock".into()),
            node: text("node").unwrap_or_else(|| "node1".into()),
            device: text("device"),
        }
    }

    fn topic(&self, kind: &str) -> String {
        topic(&self.group, &self.node, kind, self.device.as_deref())
    }
}

/// `command` 가 있으면 보내고 노드가 그 값을 다시 알릴 때까지, 없으면 `name` 의 값이 올 때까지 기다린다.
pub async fn exchange(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    id: u16,
    place: &Place,
    name: &str,
    command: &[u8],
    sent: &mut Vec<u8>,
    received: &mut Vec<u8>,
) -> Result<Vec<u8>, Failure> {
    let id = id.max(1);
    let topics = [place.topic("BIRTH"), place.topic("DATA")];
    let subscribe = codec::subscribe(id, &topics, 0);
    stream.write_all(&subscribe).await.map_err(io)?;
    sent.clone_from(&subscribe);
    loop {
        let packet = codec::read(stream, LARGEST).await.map_err(io)?;
        if packet.kind() == SUBACK {
            if packet.body().get(2..).is_some_and(|codes| codes.contains(&0x80)) {
                *received = packet.bytes;
                return Err(Failure::Exception(0x80));
            }
            break;
        }
    }
    let wanted = (!command.is_empty()).then(|| Metric::decode(command).ok()).flatten();
    if !command.is_empty() {
        let command = Metric::decode(command).map_err(|_| Failure::WrongType)?;
        *sent = publish(place.topic("CMD"), command);
        stream.write_all(sent).await.map_err(io)?;
    }
    let (mut from, mut to) = tokio::io::split(&mut *stream);
    let mut quiet = Some(Instant::now() + QUIET);
    let found = loop {
        // 읽던 것을 버리면 다음 패킷의 시작을 잃으므로, 다시 보내 달라고 할 때도 이어서 읽는다
        let mut reading = pin!(codec::read(&mut from, LARGEST));
        let packet = loop {
            let Some(until) = quiet else { break reading.await };
            tokio::select! {
                packet = &mut reading => break packet,
                () = sleep_until(until) => {
                    quiet = None;
                    let node = topic(&place.group, &place.node, "CMD", None);
                    let rebirth = metric(REBIRTH, proto::BOOLEAN, Some(Raw::Boolean(true)));
                    to.write_all(&publish(node, rebirth)).await.map_err(io)?;
                }
            }
        }
        .map_err(io)?;
        if packet.kind() != PUBLISH {
            continue;
        }
        let Some((message, _)) = codec::parse_publish(&packet).filter(|(message, _)| topics.contains(&message.topic)) else {
            continue;
        };
        let Ok(payload) = Payload::decode(&message.payload[..]) else {
            continue;
        };
        let metric = payload.metrics.into_iter().find(|metric| metric.name.as_deref() == Some(name));
        if let Some(metric) = metric
            && wanted.as_ref().is_none_or(|wanted| same(wanted, &metric))
        {
            *received = packet.bytes;
            break metric;
        }
    };
    drop((from, to));
    unsubscribe(stream, id, &topics).await?;
    Ok(found.encode_to_vec())
}

/// 노드가 같은 값을 다른 폭으로 알릴 수 있다. 음수를 32비트로 늘려 보내는 노드도 있다
fn same(wanted: &Metric, told: &Metric) -> bool {
    let point = Point::tag("", "", DataType::Bool);
    let read = |value: &Metric| {
        let datatype = wanted.datatype;
        proto::decode(&Metric { datatype, ..value.clone() }, &point)
    };
    match (read(wanted), read(told)) {
        (Some(Value::Float(one)), Some(other)) => other.as_f64().is_some_and(|other| other as f32 == one as f32),
        (Some(one), Some(other)) => one == other,
        _ => false,
    }
}

/// 규격이 정한 대로 QoS 0 이고 보존하지 않는다
fn publish(topic: String, metric: Metric) -> Vec<u8> {
    let payload = Payload {
        timestamp: Some(now()),
        metrics: vec![metric],
        seq: None,
    };
    let message = Message {
        topic,
        payload: payload.encode_to_vec(),
        qos: 0,
        retain: false,
    };
    codec::publish(&message, 0, false, 0)
}

pub fn command(point: &Point, value: &Value) -> Result<Vec<u8>, Failure> {
    let datatype = proto::datatype(point);
    let value = proto::encode(datatype, value).ok_or(Failure::WrongType)?;
    Ok(metric(point.at.trim(), datatype, Some(value)).encode_to_vec())
}

pub fn value(data: &[u8], point: &Point) -> Result<Value, Failure> {
    let metric = Metric::decode(data).map_err(|_| Failure::WrongType)?;
    proto::decode(&metric, point).ok_or(Failure::WrongType)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_may_tell_the_value_in_another_width() {
        let metric = |datatype, value| Metric {
            datatype,
            value: Some(value),
            ..Metric::default()
        };
        let wanted = metric(Some(2), Raw::Int(0xfffb));
        for told in [Raw::Int(0xfffb), Raw::Int(0xffff_fffb), Raw::Long(0xffff_ffff_ffff_fffb)] {
            assert!(same(&wanted, &metric(None, told.clone())), "{told:?}");
        }
        assert!(!same(&wanted, &metric(None, Raw::Int(5))));
        assert!(!same(&wanted, &metric(None, Raw::Text("-5".into()))));
        let wanted = metric(Some(9), Raw::Float(0.1));
        assert!(same(&wanted, &metric(None, Raw::Double(0.1))) && !same(&wanted, &metric(None, Raw::Double(0.2))));
    }
}
