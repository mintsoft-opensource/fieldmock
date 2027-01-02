use crate::protocol::{Meta, Protocol, Support};

pub struct EtherCat;

impl Protocol for EtherCat {
    fn meta(&self) -> Meta {
        Meta::new("ethercat", "EtherCAT", "ethercat", Support::NotFeasible)
            .raw()
            .note("An EtherCAT slave processes Ethernet frames on the fly at layer 2 with hardware timing. A desktop program without a raw-socket driver and administrator rights cannot be seen by a master, and none is bundled in this release")
    }
}
