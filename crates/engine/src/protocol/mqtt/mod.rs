use crate::protocol::{Field, Meta, Protocol, Support};

pub struct Mqtt;

impl Protocol for Mqtt {
    fn meta(&self) -> Meta {
        Meta::new("mqtt", "MQTT 3.1.1", "mqtt", Support::Full)
            .tcp(1883, 1883)
            .client("127.0.0.1:1883")
            .field(Field::select("transport", "Mode", &["tcp", "client"]).help("tcp runs a small broker here; client publishes to the server address"))
            .field(Field::text("clientId", "Client id", ""))
            .field(Field::text("username", "User name", ""))
            .field(Field::text("password", "Password", "").help("Stored as plain text in workspace.yaml"))
            .field(Field::select("payload", "Payload", &["json", "plain"]))
            .field(Field::number("intervalMs", "Publish interval (ms)", 1000.0, 20.0, 3600000.0))
            .field(Field::select("qos", "QoS", &["0", "1"]))
            .address("topic. Writes arrive on <topic>/set", &["plant/line1/temperature"])
            .note("Publishes each point to its topic and takes writes from <topic>/set, either through the built-in broker or as a client of another broker. QoS 0 and 1, retained messages. No TLS, no QoS 2, no MQTT 5")
    }
}
