use crate::protocol::{Field, Meta, Protocol, Support};

pub struct Dnp3;

impl Protocol for Dnp3 {
    fn meta(&self) -> Meta {
        Meta::new("dnp3", "DNP3 outstation", "dnp3", Support::Partial)
            .tcp(20000, 20000)
            .serial()
            .field(Field::number("address", "Outstation address", 10.0, 0.0, 65519.0))
            .address("<group>:<index>: BI, BO, AI, AO, CTR", &["AI:0", "BI:3", "CTR:1", "BO:2"])
            .note("Link layer with CRC, transport segmentation, READ of class 0-3 and of static groups 1, 10, 20, 30 and 40, WRITE of IIN, SELECT, OPERATE and DIRECT OPERATE on groups 12 and 41. No unsolicited responses, no events with time, no secure authentication, no file transfer")
    }
}
