use crate::protocol::{Meta, Protocol, Support};

pub struct OpcUa;

impl Protocol for OpcUa {
    fn meta(&self) -> Meta {
        Meta::new("opcua", "OPC UA", "opcua", Support::Full)
            .tcp(4840, 4840)
            .address("node id", &["ns=2;s=Line1.Temperature", "ns=2;i=1001"])
            .note("Browse, read, write and subscriptions over opc.tcp with security policy None and anonymous users. No signing or encryption, no methods, no history")
    }
}
