use crate::protocol::{Meta, Protocol, Support};

pub struct S7Plus;

impl Protocol for S7Plus {
    fn meta(&self) -> Meta {
        Meta::new("s7plus", "Siemens S7comm-plus", "s7", Support::NotFeasible)
            .tcp(102, 0)
            .note("The session authentication and integrity protection of S7comm-plus are not published, so TIA Portal and current HMIs cannot be made to connect. Simulate S7-1200/1500 through the s7 protocol (PUT/GET access) instead")
    }
}
