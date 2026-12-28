use crate::protocol::{Meta, Protocol, Support};

pub struct S7;

impl Protocol for S7 {
    fn meta(&self) -> Meta {
        Meta::new("s7", "Siemens S7comm", "s7", Support::Full)
            .tcp(102, 1102)
            .address("DB<n>.DBX<byte>.<bit> | DB<n>.DBB|DBW|DBD<byte> | M|I|Q<byte>.<bit> | MB|MW|MD|IB|IW|ID|QB|QW|QD<byte>", &["DB1.DBW0", "DB1.DBX4.0", "MW10", "M0.1", "QD4"])
            .note("ISO-on-TCP connect, setup communication, read and write variables in DB, M, I and Q, CPU identification. No block upload, no S7-1200/1500 optimised blocks")
    }
}
