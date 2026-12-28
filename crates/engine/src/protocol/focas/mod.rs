use crate::protocol::{Meta, Protocol, Support};

pub struct Focas;

impl Protocol for Focas {
    fn meta(&self) -> Meta {
        Meta::new("focas", "FANUC FOCAS2 Ethernet", "focas", Support::Partial)
            .tcp(8193, 8193)
            .address("<kind>:<number>: macro, param, diag, pmc<area>, axis", &["macro:500", "param:1320", "pmcR:100", "axis:1"])
            .note("FANUC publishes the library interface but not the wire protocol, so this follows what open-source clients send: connect, system info, status, macro variables, parameters, PMC ranges and axis positions. The FANUC FOCAS library itself is not guaranteed to connect")
    }
}
