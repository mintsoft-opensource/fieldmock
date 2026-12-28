use crate::protocol::{Field, Meta, Protocol, Support};

pub struct Iec61850;

impl Protocol for Iec61850 {
    fn meta(&self) -> Meta {
        Meta::new("iec61850", "IEC 61850 MMS", "iec61850", Support::Partial)
            .tcp(102, 10102)
            .field(Field::text("ied", "IED name", "FIELDMOCK"))
            .address("<logical device>/<logical node>.<data object>.<attribute>[<FC>]", &["LD0/MMXU1.TotW.mag.f[MX]", "LD0/XCBR1.Pos.stVal[ST]"])
            .note("MMS over ISO transport: initiate, identify, get name list, get variable access attributes, read and write of basic attributes. No reports, no data sets, no control model, no GOOSE or sampled values, no SCL import")
    }
}
