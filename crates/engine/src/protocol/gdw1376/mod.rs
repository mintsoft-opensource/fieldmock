use crate::protocol::{Field, Meta, Protocol, Support};

pub struct Gdw1376;

impl Protocol for Gdw1376 {
    fn meta(&self) -> Meta {
        Meta::new("gdw1376", "Q/GDW 1376.1", "gdw1376", Support::Partial)
            .client("127.0.0.1:5376")
            .tcp(0, 5376)
            .field(Field::select("transport", "Mode", &["client", "tcp"]).help("client connects to the master station; tcp waits for it"))
            .field(Field::text("area", "Area code", "1100").help("4 BCD digits"))
            .field(Field::number("terminal", "Terminal address", 1.0, 1.0, 65535.0))
            .field(Field::number("heartbeatSec", "Heartbeat (s)", 60.0, 5.0, 3600.0))
            .address("<AFN hex>.F<n>.P<n>[.<field index>]", &["0C.F25.P1.0", "0C.F129.P1.0", "0C.F2.P0.0"])
            .note("Login and heartbeat (AFN 02), confirm (00), class 1 real-time data (0C) for the listed Fn. No class 2 history, no parameter set, no relay. No independent client library exists to check against")
    }
}
