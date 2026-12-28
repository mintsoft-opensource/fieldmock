use crate::protocol::{Field, Meta, Protocol, Support};

pub struct Dlt698;

impl Protocol for Dlt698 {
    fn meta(&self) -> Meta {
        Meta::new("dlt698", "DL/T 698.45", "dlt698", Support::Partial)
            .serial()
            .tcp(0, 5698)
            .multidrop()
            .field(Field::text("address", "Server address", "000000000001"))
            .address("OAD, 8 hex digits: OI, attribute, index", &["00100200", "20000201", "40000200"])
            .note("Frame with HCS and FCS, GET-Request Normal and NormalList, SET-Request Normal, link login and heartbeat. No security (ESAM), no records, no reports, no fragmentation")
    }
}
