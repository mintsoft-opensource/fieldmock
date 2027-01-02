use crate::protocol::{Meta, Protocol, Support};

pub struct OpcDa;

impl Protocol for OpcDa {
    fn meta(&self) -> Meta {
        Meta::new("opcda", "OPC DA", "opcda", Support::NotFeasible)
            .note("OPC DA is a Windows COM/DCOM interface, not a network protocol that can be served from a portable program. Use OPC UA, or an OPC DA to UA wrapper in front of it")
    }
}
