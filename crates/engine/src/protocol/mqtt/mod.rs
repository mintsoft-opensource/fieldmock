//! MQTT 3.1.1. 기기는 언제나 클라이언트(`client`)로 발행하고, 접속할 브로커가 우리 것(`broker`)이거나 사용자의 것이다.

use std::time::Duration;

use fieldmock_core::Point;

use crate::bank::{Fault, Slot};
use crate::fault::Kind::Silent;
use crate::protocol::{Context, Field, Meta, Protocol, Starting, Support};

pub mod broker;
pub mod client;
pub mod codec;
pub mod payload;
pub(crate) mod reader;

use client::App;
use codec::{Connect, Message};

const SET: &str = "/set";

pub struct Mqtt;

impl Protocol for Mqtt {
    fn meta(&self) -> Meta {
        Meta::new("mqtt", "MQTT 3.1.1", "mqtt", Support::Full)
            .tcp(1883, 1883)
            .client("127.0.0.1:1883")
            .field(Field::select("transport", "Mode", &["tcp", "client"]).help("tcp runs a small broker here; client publishes to the server address"))
            .field(Field::text("clientId", "Client id", "").help("Empty uses fieldmock- and the device id"))
            .field(Field::text("username", "User name", "").help("The built-in broker asks its clients for it; empty lets everyone in"))
            .field(Field::text("password", "Password", "").help("Stored as plain text in workspace.yaml"))
            .field(
                Field::select("payload", "Payload", &["json", "plain"])
                    .help("json sends {\"name\", \"value\", \"unit\"} and takes a JSON value or {\"value\"}; plain sends and takes the value as text"),
            )
            .field(Field::number("intervalMs", "Publish interval (ms)", 1000.0, 20.0, 3600000.0))
            .field(Field::select("qos", "QoS", &["0", "1"]))
            .address("topic, without wildcards. Writes arrive on <topic>/set", &["plant/line1/temperature"])
            .note("Publishes each point to its topic as a retained message and takes writes from <topic>/set, either through the built-in broker or as a client of another broker. QoS 0 and 1. No TLS, no QoS 2, no MQTT 5, and the built-in broker keeps no session after a disconnect")
            .faults(&[Silent])
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        let topic = point.at.trim();
        if !codec::is_topic(topic) {
            return Err("a topic cannot be empty or contain + or #".into());
        }
        if topic.len() > 1000 {
            return Err("a topic cannot be longer than 1000 bytes".into());
        }
        if topic.starts_with('$') || topic.ends_with(SET) {
            return Err("topics that start with $ or end in /set are reserved".into());
        }
        Ok(None)
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move { client::launch(ctx.clone(), Publisher { ctx }).await })
    }
}

struct Publisher {
    ctx: Context,
}

impl Publisher {
    /// `pick` 이 고른 항목의 지금 값
    fn messages(&self, pick: impl Fn(&Point) -> bool) -> Vec<Message> {
        self.ctx
            .only(|device, bank| {
                let plain = device.text("payload") == Some("plain");
                let qos = u8::from(device.number("qos") == Some(1.0));
                let picked = bank.map.points.iter().filter(|point| pick(point));
                picked
                    .map(|point| Message {
                        topic: point.at.trim().into(),
                        payload: payload::encode(bank, point, plain),
                        qos,
                        retain: true,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn write(&self, message: &Message) -> Result<String, Fault> {
        let topic = message.topic.strip_suffix(SET).ok_or(Fault::Unmapped)?;
        let write = self.ctx.only(|device, bank| {
            let point = bank.map.points.iter().find(|point| point.at.trim() == topic);
            let name = point.map(|point| point.name.clone()).ok_or(Fault::Unmapped)?;
            let value = payload::decode(&message.payload, device.text("payload") == Some("plain"))?;
            bank.set(&name, &value).map(|()| name)
        });
        write.unwrap_or(Err(Fault::Unmapped))
    }
}

/// 접속 설정 가운데 두 프로토콜이 같이 쓰는 것
pub fn login(ctx: &Context) -> Connect {
    ctx.only(|device, _| {
        let password = device.text("password").map(|text| text.as_bytes().to_vec());
        Connect {
            client: device
                .text("clientId")
                .map_or_else(|| format!("fieldmock-{}", device.id), String::from),
            clean: true,
            // 3.1.2.9: 이름 없이 비밀번호만 보낼 수 없다
            password: device.text("username").and(password),
            username: device.text("username").map(String::from),
            ..Connect::default()
        }
    })
    .unwrap_or_default()
}

impl App for Publisher {
    fn connect(&mut self) -> Connect {
        login(&self.ctx)
    }

    fn filters(&mut self) -> Vec<String> {
        self.ctx
            .only(|_, bank| bank.map.points.iter().map(|point| format!("{}{SET}", point.at.trim())).collect())
            .unwrap_or_default()
    }

    fn period(&self) -> Duration {
        client::period(&self.ctx)
    }

    fn online(&mut self) -> Vec<Message> {
        self.messages(|_| true)
    }

    fn tick(&mut self) -> Vec<Message> {
        self.messages(|_| true)
    }

    fn receive(&mut self, message: &Message) -> (Vec<Message>, String) {
        // 보존된 쓰기는 예전 명령이다. 접속할 때마다 다시 적용하지 않는다.
        if message.retain {
            return (Vec::new(), format!("ignored a retained write on {}", message.topic));
        }
        match self.write(message) {
            Ok(name) => (self.messages(|point| point.name == name), format!("write {name}")),
            Err(fault) => (Vec::new(), format!("refused {}: {}", message.topic, payload::reason(fault))),
        }
    }
}
