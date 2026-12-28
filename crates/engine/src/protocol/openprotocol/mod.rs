use crate::protocol::{Meta, Protocol, Support};

pub struct OpenProtocol;

impl Protocol for OpenProtocol {
    fn meta(&self) -> Meta {
        Meta::new("open-protocol", "Atlas Copco Open Protocol", "open-protocol", Support::Partial)
            .tcp(4545, 4545)
            .address("<MID>.<parameter id>", &["0061.15", "0061.19", "0061.09"])
            .note("Communication start and stop (0001-0005), keep alive (9999), last tightening result subscription and data (0060-0063), parameter set selection (0018), time (0080-0082). Revision 1 of each MID. No job, tool or alarm messages")
    }
}
