use crate::protocol::{Meta, Protocol, Support};

pub struct Profinet;

impl Protocol for Profinet {
    fn meta(&self) -> Meta {
        Meta::new("profinet", "PROFINET IO", "profinet", Support::NotFeasible)
            .raw()
            .note("A PROFINET IO device is found through DCP and exchanges cyclic data as layer 2 frames (EtherType 0x8892) under real-time deadlines. That needs a raw-socket driver and administrator rights, which this release does not bundle")
    }
}
