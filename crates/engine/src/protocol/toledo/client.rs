//! 연속 출력을 받는 쪽. 흘러오는 바이트에서 프레임을 찾아 무게와 상태를 꺼낸다.

use std::ops::Range;

use fieldmock_core::{Point, Value};

use super::{interval_of, sends_checksum};
use crate::client::{Failure, mismatch};
use crate::workspace::DeviceConfig;

const SIZE: usize = 17;

pub struct Scale {
    checksum: bool,
    pub every: std::time::Duration,
}

impl Scale {
    pub fn new(device: &DeviceConfig) -> Self {
        Scale {
            checksum: sends_checksum(device),
            every: interval_of(device),
        }
    }

    pub fn size(&self) -> usize {
        SIZE + usize::from(self.checksum)
    }

    /// 처음 나오는 온전한 프레임. 중간부터 받은 조각은 건너뛴다
    pub fn find(&self, bytes: &[u8]) -> Option<Range<usize>> {
        (0..=bytes.len().checked_sub(self.size())?)
            .map(|start| start..start + self.size())
            .find(|range| self.is_frame(&bytes[range.clone()]))
    }

    fn is_frame(&self, frame: &[u8]) -> bool {
        let digits = |byte: &u8| *byte == b' ' || byte.is_ascii_digit();
        frame[0] == 0x02
            && frame[SIZE - 1] == b'\r'
            && frame[1..4].iter().all(|status| status & 0x20 != 0)
            && frame[4..SIZE - 1].iter().all(digits)
            && (!self.checksum || frame.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)) & 0x7f == 0)
    }
}

pub fn value(frame: &[u8], point: &Point) -> Result<Value, Failure> {
    let digits = |range: Range<usize>| -> Result<f64, Failure> {
        let text = frame
            .get(range)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .ok_or_else(mismatch)?;
        text.trim().parse().map_err(|_| mismatch())
    };
    let (a, b) = (frame[1], frame[2]);
    let places = i32::from(a & 7) - 2;
    let shown = digits(4..10)? * if b & 2 != 0 { -1.0 } else { 1.0 };
    let tare = digits(10..16)?;
    // 자리수를 정수로 더한 뒤에 나눠야 끝자리가 틀어지지 않는다
    let weight = |digits: f64| {
        Value::Float(if places < 0 {
            digits * 10f64.powi(-places)
        } else {
            digits / 10f64.powi(places)
        })
    };
    Ok(match point.at.trim() {
        // 순중량으로 표시할 때는 용기를 더해야 총중량이다
        "gross" => weight(shown + if b & 1 != 0 { tare } else { 0.0 }),
        "tare" => weight(tare),
        "motion" => Value::Bool(b & 8 != 0),
        "overload" => Value::Bool(b & 4 != 0),
        "decimals" => Value::Int(places.max(0).into()),
        _ => return Err(Failure::Unmapped),
    })
}
