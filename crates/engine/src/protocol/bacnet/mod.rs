use crate::protocol::{Field, Meta, Protocol, Support};

pub struct Bacnet;

impl Protocol for Bacnet {
    fn meta(&self) -> Meta {
        Meta::new("bacnet", "BACnet/IP", "bacnet", Support::Full)
            .udp(47808, 47808)
            .field(Field::number("deviceInstance", "Device instance", 1234.0, 0.0, 4194302.0))
            .address("<object type>:<instance>: AI, AO, AV, BI, BO, BV, MSI, MSO, MSV, or the full type name", &["AI:1", "BV:3", "analog-value:7"])
            .note("Who-Is and I-Am, Who-Has, ReadProperty, ReadPropertyMultiple and WriteProperty on present-value and the required object properties. No COV, no segmentation, no BBMD, no MS/TP")
    }
}
