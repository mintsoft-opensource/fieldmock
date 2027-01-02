//! Sparkplug B 의 에지 노드. 접속과 브로커는 `mqtt` 의 것을 쓰고 여기서는 메시지의 순서와 내용만 정한다.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use fieldmock_core::Point;
use prost::Message as _;

use crate::bank::{Bank, Fault, Slot};
use crate::fault::Kind::Silent;
use crate::protocol::mqtt::client::{self as mqtt, App};
use crate::protocol::mqtt::codec::{Connect, Message};
use crate::protocol::mqtt::{login, payload};
use crate::protocol::{Context, Field, Meta, Protocol, Starting, Support};

pub mod client;
mod proto;

use proto::{Metric, Payload, Raw};

const REBIRTH: &str = "Node Control/Rebirth";

pub struct Sparkplug;

impl Protocol for Sparkplug {
    fn meta(&self) -> Meta {
        Meta::new("sparkplug", "Sparkplug B", "sparkplug", Support::Full)
            .tcp(1883, 1884)
            .client("127.0.0.1:1883")
            .field(Field::select("transport", "Mode", &["tcp", "client"]).help("tcp runs a small broker here; client publishes to the server address"))
            .field(Field::text("group", "Group id", "fieldmock"))
            .field(Field::text("node", "Edge node id", "node1"))
            .field(Field::text("device", "Device id", "").help("Empty publishes the points as node metrics"))
            .field(Field::text("clientId", "Client id", "").help("Empty uses fieldmock- and the device id"))
            .field(Field::text("username", "User name", "").help("The built-in broker asks its clients for it; empty lets everyone in"))
            .field(Field::text("password", "Password", "").help("Stored as plain text in workspace.yaml"))
            .field(Field::number("intervalMs", "Publish interval (ms)", 1000.0, 20.0, 3600000.0))
            .field(
                Field::select("dataTypes", "Data types in NDATA and DDATA", &["yes", "no"])
                    .help("The specification advises against repeating them after the birth, but some hosts cannot read values without them"),
            )
            .address("metric name", &["Line1/Temperature", "Motor/Speed"])
            .note("NBIRTH, DBIRTH, NDATA, DDATA, NDEATH as will, NCMD and DCMD writes, rebirth, seq and bdSeq. Every period sends every metric. No templates, data sets, aliases or primary host STATE")
            .faults(&[Silent])
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        let name = point.at.trim();
        if name.is_empty() {
            return Err("the point needs a metric name".into());
        }
        if name == "bdSeq" || name.starts_with("Node Control/") {
            return Err("bdSeq and Node Control/ metrics are made by the node itself".into());
        }
        if name.len() > 1000 {
            return Err("a metric name cannot be longer than 1000 bytes".into());
        }
        Ok(None)
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            let option = |key: &str| ctx.only(|device, _| device.text(key).map(String::from)).flatten();
            let node = Node {
                group: option("group").unwrap_or_else(|| "fieldmock".into()),
                node: option("node").unwrap_or_else(|| "node1".into()),
                device: option("device"),
                types: option("dataTypes").as_deref() != Some("no"),
                ctx: ctx.clone(),
                seq: 0,
                births: 0,
                revision: 0,
            };
            for id in [Some(&node.group), Some(&node.node), node.device.as_ref()].into_iter().flatten() {
                if id.contains(['/', '+', '#', '\0']) || id.len() > 1000 {
                    return Err(format!("the Sparkplug id {id:?} cannot contain /, + or #"));
                }
            }
            mqtt::launch(ctx, node).await
        })
    }
}

struct Node {
    ctx: Context,
    group: String,
    node: String,
    device: Option<String>,
    /// 탄생 뒤의 메시지에도 타입을 넣는지
    types: bool,
    seq: u8,
    /// 지금까지의 접속 수. 하나 뺀 값을 256 으로 나눈 나머지가 bdSeq 다
    births: u64,
    revision: u64,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

fn metric(name: &str, datatype: u32, value: Option<Raw>) -> Metric {
    Metric {
        name: Some(name.into()),
        timestamp: Some(now()),
        datatype: Some(datatype),
        value,
    }
}

fn metrics(bank: &Bank, pick: impl Fn(&Point) -> bool) -> Vec<Metric> {
    let picked = bank.map.points.iter().filter(|point| pick(point));
    picked
        .map(|point| {
            let datatype = proto::datatype(point);
            metric(point.at.trim(), datatype, proto::encode(datatype, &bank.value(point)))
        })
        .collect()
}

/// `kind` 의 첫 글자를 뺀 이름(`BIRTH`, `DATA`, `CMD`)으로 만든 토픽
fn topic(group: &str, node: &str, kind: &str, device: Option<&str>) -> String {
    match device {
        Some(device) => format!("spBv1.0/{group}/D{kind}/{node}/{device}"),
        None => format!("spBv1.0/{group}/N{kind}/{node}"),
    }
}

impl Node {
    fn topic(&self, kind: &str, device: Option<&str>) -> String {
        topic(&self.group, &self.node, kind, device)
    }

    fn bd_seq(&self) -> Metric {
        metric("bdSeq", proto::INT64, Some(Raw::Long(self.births.saturating_sub(1) % 256)))
    }

    fn message(&mut self, topic: String, metrics: Vec<Metric>) -> Message {
        let payload = Payload {
            timestamp: Some(now()),
            metrics,
            seq: Some(self.seq.into()),
        };
        self.seq = self.seq.wrapping_add(1);
        Message {
            topic,
            payload: payload.encode_to_vec(),
            qos: 0,
            retain: false,
        }
    }

    fn birth(&mut self) -> Vec<Message> {
        let (revision, points) = self
            .ctx
            .only(|_, bank| (bank.revision, metrics(bank, |_| true)))
            .unwrap_or_default();
        self.revision = revision;
        self.seq = 0;
        let mut node = vec![self.bd_seq(), metric(REBIRTH, proto::BOOLEAN, Some(Raw::Boolean(false)))];
        match self.device.clone() {
            Some(device) => {
                let first = self.message(self.topic("BIRTH", None), node);
                vec![first, self.message(self.topic("BIRTH", Some(&device)), points)]
            }
            None => {
                node.extend(points);
                vec![self.message(self.topic("BIRTH", None), node)]
            }
        }
    }

    fn data(&mut self, pick: impl Fn(&Point) -> bool) -> Vec<Message> {
        let mut changed = self.ctx.only(|_, bank| metrics(bank, pick)).unwrap_or_default();
        if changed.is_empty() {
            return Vec::new();
        }
        if !self.types {
            changed.iter_mut().for_each(|metric| metric.datatype = None);
        }
        let topic = self.topic("DATA", self.device.as_deref());
        vec![self.message(topic, changed)]
    }

    fn write(&self, metric: &Metric) -> Result<(), Fault> {
        let name = metric.name.as_deref().ok_or(Fault::Unmapped)?;
        let write = self.ctx.only(|_, bank| {
            let point = bank
                .map
                .points
                .iter()
                .find(|point| point.at.trim() == name)
                .ok_or(Fault::Unmapped)?;
            let value = proto::decode(metric, point).ok_or(Fault::Invalid)?;
            let name = point.name.clone();
            bank.set(&name, &value)
        });
        write.unwrap_or(Err(Fault::Unmapped))
    }
}

impl App for Node {
    fn connect(&mut self) -> Connect {
        self.births += 1;
        let death = Payload {
            timestamp: Some(now()),
            metrics: vec![self.bd_seq()],
            seq: None,
        };
        Connect {
            will: Some(Message {
                topic: self.topic("DEATH", None),
                payload: death.encode_to_vec(),
                qos: 1,
                retain: false,
            }),
            ..login(&self.ctx)
        }
    }

    fn filters(&mut self) -> Vec<String> {
        let device = self.device.as_deref().map(|device| self.topic("CMD", Some(device)));
        [Some(self.topic("CMD", None)), device].into_iter().flatten().collect()
    }

    fn period(&self) -> Duration {
        mqtt::period(&self.ctx)
    }

    fn online(&mut self) -> Vec<Message> {
        self.birth()
    }

    fn tick(&mut self) -> Vec<Message> {
        // 탄생에 없던 지표를 보낼 수 없으므로 맵이 바뀌면 다시 태어난다
        let revision = self.ctx.only(|_, bank| bank.revision);
        if revision.is_some_and(|revision| revision != self.revision) {
            self.birth()
        } else {
            self.data(|_| true)
        }
    }

    fn receive(&mut self, message: &Message) -> (Vec<Message>, String) {
        let Ok(command) = Payload::decode(&message.payload[..]) else {
            return (Vec::new(), format!("refused {}: not a Sparkplug B payload", message.topic));
        };
        if message.retain {
            return (Vec::new(), format!("ignored a retained command on {}", message.topic));
        }
        let to_node = message.topic == self.topic("CMD", None);
        let rebirth = |metric: &Metric| metric.name.as_deref() == Some(REBIRTH) && metric.value == Some(Raw::Boolean(true));
        if to_node && command.metrics.iter().any(rebirth) {
            return (self.birth(), "rebirth".into());
        }
        let mut written = Vec::new();
        let mut summary = String::from(if to_node { "NCMD" } else { "DCMD" });
        for metric in &command.metrics {
            let name = metric.name.as_deref().unwrap_or("(no name)");
            let result = if to_node && self.device.is_some() {
                Err(Fault::Unmapped)
            } else {
                self.write(metric)
            };
            let text = match result {
                Ok(()) => {
                    written.push(name);
                    format!(" write {name}")
                }
                Err(fault) => format!(" refused {name}: {}", payload::reason(fault)),
            };
            if summary.len() < 500 {
                summary.push_str(&text);
            }
        }
        (self.data(|point| written.contains(&point.at.trim())), summary)
    }
}
