use crate::protocol::{Field, Meta, Protocol, Support};

pub struct CustomTcp;

impl Protocol for CustomTcp {
    fn meta(&self) -> Meta {
        Meta::new("custom-tcp", "Custom TCP frame", "custom", Support::Full)
            .tcp(0, 9100)
            .field(Field::select("mode", "Mode", &["reply", "push"]).help("reply answers every received frame; push sends on a timer"))
            .field(Field::number("intervalMs", "Push interval (ms)", 1000.0, 20.0, 3600000.0))
            .field(Field::text("match", "Request prefix (hex)", "").help("Only frames starting with these bytes are answered. Empty answers all"))
            .field(Field::text("header", "Header (hex)", ""))
            .field(Field::text("trailer", "Trailer (hex)", ""))
            .field(Field::select("checksum", "Checksum", &["none", "sum8", "xor8", "crc16-modbus", "crc16-ccitt"]))
            .address("byte offset in the frame body, or <offset>.<bit>", &["0", "4", "8.0"])
            .note("One fixed frame: header, the points at their byte offsets, checksum, trailer. Sent as a reply or on a timer. Frames received in push mode are written into the points by the same layout")
    }
}
