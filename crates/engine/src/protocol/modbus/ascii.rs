use fieldmock_core::Point;

use super::{FAMILY, locate};
use crate::bank::Slot;
use crate::protocol::{Meta, Protocol, Support};

pub struct Ascii;

impl Protocol for Ascii {
    fn meta(&self) -> Meta {
        Meta::new("modbus-ascii", "Modbus ASCII", FAMILY, Support::Full)
            .serial()
            .tcp(0, 5022)
            .shared("Unit id", 0, 247)
            .address(
                "area (coil, discrete, input, holding) and a 0-based address",
                &["holding 0", "coil 12"],
            )
            .note("Function codes 1-6, 15 and 16 with ':' ... LRC CR LF framing, on a serial port or over TCP")
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        locate(point)
    }
}
