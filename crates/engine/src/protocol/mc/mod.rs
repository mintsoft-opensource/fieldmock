use crate::protocol::{Field, Meta, Protocol, Support};

pub struct Mc;

impl Protocol for Mc {
    fn meta(&self) -> Meta {
        Meta::new("mc", "Mitsubishi MC protocol (SLMP 3E)", "mc", Support::Full)
            .tcp(0, 5007)
            .udp(0, 5007)
            .field(Field::select("frame", "Frame", &["3e-binary", "3e-ascii"]))
            .address("<device><number>: D, W, R, ZR, M, X, Y, B, L, SM, SD. X, Y, B and W take hexadecimal numbers", &["D100", "M10", "X1F", "W1A0"])
            .order("CDAB")
            .note("Batch read and write in word and bit units (0401, 1401), random read and write (0403, 1402), CPU model (0101). No 1E or 4E frames")
    }
}
