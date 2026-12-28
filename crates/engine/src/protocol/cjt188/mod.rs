use crate::protocol::{Field, Meta, Protocol, Support};

pub struct Cjt188;

impl Protocol for Cjt188 {
    fn meta(&self) -> Meta {
        Meta::new("cjt188", "CJ/T 188-2004", "cjt188", Support::Partial)
            .serial()
            .tcp(0, 5188)
            .multidrop()
            .field(Field::text("address", "Meter address", "00000000000001").help("14 decimal digits"))
            .field(Field::select("meterType", "Meter type", &["10", "11", "12", "13", "20", "21", "30", "40"]))
            .address("<data identifier, 4 hex digits>.<field index>", &["901F.0", "901F.1", "810A.0"])
            .note("Read data (01), read address (03), write data (04) for metering data 901F and the address 810A. No valve control. No independent client library exists to check against")
    }
}
