use crate::protocol::{Meta, Protocol, Support};

pub struct Mewtocol;

impl Protocol for Mewtocol {
    fn meta(&self) -> Meta {
        Meta::new("mewtocol", "Panasonic MEWTOCOL-COM", "mewtocol", Support::Partial)
            .serial()
            .tcp(0, 9094)
            .shared("Station", 1, 99)
            .address(
                "<area><number>: DT, LD, FL data registers; R, X, Y, L contacts as word+hex bit",
                &["DT100", "R10A", "X0", "Y1F"],
            )
            .note("RD, WD, RCS, WCS, RCC, WCC and RT with BCC. No program transfer. No independent client library exists to check against")
    }
}
