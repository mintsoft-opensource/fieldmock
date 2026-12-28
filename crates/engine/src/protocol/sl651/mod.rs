use crate::protocol::{Field, Meta, Protocol, Support};

pub struct Sl651;

impl Protocol for Sl651 {
    fn meta(&self) -> Meta {
        Meta::new("sl651", "SL 651-2014", "sl651", Support::Partial)
            .client("127.0.0.1:5651")
            .field(Field::text("station", "Station address", "0000000001").help("10 BCD digits"))
            .field(Field::number("centre", "Centre address", 1.0, 0.0, 255.0))
            .field(Field::number("intervalSec", "Report interval (s)", 300.0, 1.0, 86400.0))
            .address("element identifier, 2 hex digits", &["39", "26", "20", "38"])
            .note("Hex frames (7E7E) with CRC-16: link keep-alive (2F), test (30), timed report (32), additional report (33), hourly report (34) and their confirmations. No ASCII frames, no images. No independent client library exists to check against")
    }
}
