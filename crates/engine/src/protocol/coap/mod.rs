use crate::protocol::{Field, Meta, Protocol, Support};

pub struct Coap;

impl Protocol for Coap {
    fn meta(&self) -> Meta {
        Meta::new("coap", "CoAP", "coap", Support::Full)
            .udp(5683, 5683)
            .field(Field::select("payload", "Payload", &["plain", "json"]))
            .address("resource path", &["/sensors/temperature"])
            .note("GET and PUT on one resource per point, /.well-known/core, confirmable and non-confirmable messages, Observe. No block-wise transfer, no DTLS")
    }
}
