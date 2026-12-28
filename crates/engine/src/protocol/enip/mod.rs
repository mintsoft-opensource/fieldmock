use crate::protocol::{Meta, Protocol, Support};

pub struct Enip;

impl Protocol for Enip {
    fn meta(&self) -> Meta {
        Meta::new("enip", "EtherNet/IP CIP (Logix tags)", "cip", Support::Full)
            .tcp(44818, 44818)
            .address("controller tag name", &["Line1_Speed", "Program:Main.Counter", "Recipe[3]"])
            .note("Session, ListIdentity, unconnected and connected messaging (Forward Open), Read Tag, Write Tag and Multiple Service Packet for atomic types. No PCCC (SLC, MicroLogix), no I/O connections, no structures")
    }
}
