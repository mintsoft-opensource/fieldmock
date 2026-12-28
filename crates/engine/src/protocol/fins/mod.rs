use crate::protocol::{Field, Meta, Protocol, Support};

pub struct Fins;

impl Protocol for Fins {
    fn meta(&self) -> Meta {
        Meta::new("fins", "Omron FINS", "fins", Support::Full)
            .udp(9600, 9600)
            .tcp(9600, 9600)
            .field(Field::number("node", "FINS node", 1.0, 0.0, 254.0))
            .address("<area><word>[.<bit>]: CIO, W, H, A, D, E<bank>_", &["D100", "CIO10.03", "W5", "E0_200"])
            .note("Memory area read, write, fill and multiple read (0101, 0102, 0103, 0104), controller data and status read (0501, 0601), FINS/TCP node handshake")
    }
}
