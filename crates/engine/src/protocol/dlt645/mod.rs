use crate::protocol::{Field, Meta, Protocol, Support};

pub struct Dlt645;

impl Protocol for Dlt645 {
    fn meta(&self) -> Meta {
        Meta::new("dlt645", "DL/T 645-2007", "dlt645", Support::Full)
            .serial()
            .tcp(0, 5645)
            .multidrop()
            .field(Field::text("address", "Meter address", "000000000001").help("12 decimal digits"))
            .address("data identifier, 8 hex digits DI3 DI2 DI1 DI0", &["00010000", "02010100", "02030000"])
            .note("Read data (11), read follow-up (12), write data (14), read address (13), broadcast time (08). Values are sent as BCD of the point's raw integer. No DL/T 645-1997, no security authentication")
    }
}
