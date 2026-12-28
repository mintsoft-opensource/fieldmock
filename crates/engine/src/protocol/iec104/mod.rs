use crate::protocol::{Field, Meta, Protocol, Support};

pub struct Iec104;

impl Protocol for Iec104 {
    fn meta(&self) -> Meta {
        Meta::new("iec104", "IEC 60870-5-104", "iec104", Support::Full)
            .tcp(2404, 2404)
            .field(Field::number("commonAddress", "Common address", 1.0, 1.0, 65534.0))
            .address("<type>:<information object address>", &["M_SP_NA_1:100", "M_ME_NC_1:1001", "C_SC_NA_1:5000", "C_SE_NC_1:6000"])
            .note("STARTDT, STOPDT, TESTFR, I and S frames with k and w windows, general interrogation, clock synchronisation, single, double and measured values with and without time tags, spontaneous changes, single, double and set-point commands (direct execute). No file transfer, no select-before-operate, no redundancy groups")
    }
}
