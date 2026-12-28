use crate::protocol::{Field, Meta, Protocol, Support};

pub struct Toledo;

impl Protocol for Toledo {
    fn meta(&self) -> Meta {
        Meta::new("toledo", "Mettler Toledo continuous output", "toledo", Support::Full)
            .serial()
            .tcp(0, 1701)
            .field(Field::number("intervalMs", "Send interval (ms)", 200.0, 20.0, 60000.0))
            .field(Field::flag("checksum", "Append checksum", true))
            .address(
                "field name: gross, tare, motion, overload, negative, decimals",
                &["gross", "tare", "motion"],
            )
            .note("The 17 or 18 byte continuous output frame, sent to every connection or out of the serial port. No command mode")
    }
}
