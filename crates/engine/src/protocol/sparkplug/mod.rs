use crate::protocol::{Field, Meta, Protocol, Support};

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
            .field(Field::number("intervalMs", "Publish interval (ms)", 1000.0, 20.0, 3600000.0))
            .address("metric name", &["Line1/Temperature", "Motor/Speed"])
            .note("NBIRTH, DBIRTH, NDATA, DDATA, NDEATH as will, NCMD and DCMD writes, rebirth, sequence numbers. No templates, data sets or aliases")
    }
}
