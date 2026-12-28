use crate::protocol::{Field, Meta, Protocol, Support};

pub struct Dds;

impl Protocol for Dds {
    fn meta(&self) -> Meta {
        Meta::new("dds", "DDS (RTPS)", "dds", Support::Partial)
            .udp(7400, 0)
            .field(Field::number("domain", "Domain id", 0.0, 0.0, 232.0))
            .field(Field::number("intervalMs", "Publish interval (ms)", 1000.0, 20.0, 3600000.0))
            .address("topic name", &["plant/line1/temperature"])
            .note("Publishes every point as one topic of a fixed type (name, numeric value, text value, timestamp) through RTPS discovery. No subscriptions, no user-defined types, no security. Discovery uses multicast, so the device is visible on the local network")
    }
}
