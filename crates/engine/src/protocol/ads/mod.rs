use crate::protocol::{Field, Meta, Protocol, Support};

pub struct Ads;

impl Protocol for Ads {
    fn meta(&self) -> Meta {
        Meta::new("ads", "Beckhoff ADS", "ads", Support::Full)
            .tcp(48898, 48898)
            .field(Field::text("netId", "AMS Net ID", "127.0.0.1.1.1"))
            .field(Field::number("amsPort", "AMS port", 851.0, 1.0, 65535.0))
            .address(
                "symbol name, or <index group>:<index offset> in hex",
                &["MAIN.temperature", "GVL.counter", "0x4020:0x10"],
            )
            .note("Read device info and state, read, write, read-write by symbol handle, sum commands. No notifications, no symbol upload")
    }
}
