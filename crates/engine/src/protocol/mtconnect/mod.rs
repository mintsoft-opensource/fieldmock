use crate::protocol::{Field, Meta, Protocol, Support};

pub struct MtConnect;

impl Protocol for MtConnect {
    fn meta(&self) -> Meta {
        Meta::new("mtconnect", "MTConnect agent", "mtconnect", Support::Full)
            .tcp(5000, 5000)
            .field(Field::text("deviceName", "Device name", "fieldmock"))
            .address(
                "<category>/<type>/<data item id>: category is sample, event or condition",
                &["sample/POSITION/x1", "event/EXECUTION/exec", "condition/SYSTEM/sys"],
            )
            .note("probe, current and sample as MTConnect XML with a sequence buffer. No assets, no streaming (interval), read only")
    }
}
