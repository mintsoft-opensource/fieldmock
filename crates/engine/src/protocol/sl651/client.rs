//! SL 651 의 중심국. 보고를 확인하며 측정소를 붙들어 두고(ESC), 요소를 하나씩 묻는다(3A).

use fieldmock_core::{Point, Value};

use super::clock::{self, bcd};
use super::element::{self, Format};
use super::frame::{ESC, Site, crc};
use super::{ASK_SOME, KEEP_ALIVE, hex, site};
use crate::client::{Failure, mismatch};
use crate::master::{Courtesy, Master};
use crate::protocol::dlt698::stream::Look;
use crate::workspace::DeviceConfig;

const HEAD: usize = 14;
const STX: u8 = 0x02;
const ENQ: u8 = 0x05;

pub struct Reader {
    site: Site,
    device: DeviceConfig,
}

impl Reader {
    pub fn new(device: &DeviceConfig) -> Result<Self, String> {
        Ok(Reader {
            site: site(device)?,
            device: device.clone(),
        })
    }
}

/// 측정소가 올려 보낸 프레임. 여러 패킷으로 나눈 것(SYN)은 다루지 않는다
fn look(bytes: &[u8]) -> Look {
    match bytes {
        [0x7e] => return Look::More,
        [0x7e, 0x7e, ..] => {}
        _ => return Look::Bad,
    }
    let Some([high, low, start]) = bytes.get(11..HEAD) else {
        return Look::More;
    };
    if high >> 4 != 0 || *start != STX {
        return Look::Bad;
    }
    let end = HEAD + usize::from(u16::from_be_bytes([*high, *low])) + 1;
    let (Some(covered), Some(sum)) = (bytes.get(..end), bytes.get(end..end + 2)) else {
        return Look::More;
    };
    if crc(covered) == sum { Look::Frame(end + 2) } else { Look::Bad }
}

fn station(frame: &[u8]) -> Option<[u8; 5]> {
    frame.get(3..8)?.try_into().ok()
}

fn body(frame: &[u8]) -> &[u8] {
    frame.get(HEAD..frame.len().saturating_sub(3)).unwrap_or_default()
}

/// 내려가는 프레임은 측정소 주소가 중심국 주소보다 먼저 온다 (표 21)
fn down(site: Site, function: u8, body: &[u8], end: u8) -> Vec<u8> {
    let mut out = vec![0x7e, 0x7e];
    out.extend(site.station);
    out.push(site.centre);
    out.extend(site.password);
    out.extend([function, 0x80 | (body.len() >> 8) as u8, body.len() as u8, STX]);
    out.extend(body);
    out.push(end);
    out.extend(crc(&out));
    out
}

/// 자료 정의 바이트: 길이와 소수 자리
fn definition(format: Format) -> u8 {
    match format {
        Format::Digits(digits, decimals) => digits.div_ceil(2) << 3 | decimals,
        Format::Status => 4 << 3,
        Format::Rain => 12 << 3,
        Format::Levels => 24 << 3,
    }
}

/// 요소의 값. 모두 1 인 틀린 자료면 `None`
fn number(format: Format, data: &[u8], decimals: u8) -> Result<Option<f64>, Failure> {
    let last = |size: usize, factor: f64| {
        let known = data.chunks(size).rfind(|one| one.iter().any(|byte| *byte != 0xff));
        known.map(|one| one.iter().fold(0.0, |sum, byte| sum * 256.0 + f64::from(*byte)) / factor)
    };
    match format {
        Format::Status => return Ok(last(4, 1.0)),
        Format::Rain => return Ok(last(1, 10.0)),
        Format::Levels => return Ok(last(2, 100.0)),
        Format::Digits(..) => {}
    }
    if data.iter().all(|byte| *byte == 0xff) {
        return Ok(None);
    }
    let (sign, digits) = match data {
        [0xff, rest @ ..] => (-1.0, rest),
        _ => (1.0, data),
    };
    let whole = digits.iter().try_fold(0u64, |sum, byte| {
        let pair = (byte >> 4 < 10 && byte & 15 < 10).then(|| u64::from(byte >> 4) * 10 + u64::from(byte & 15))?;
        sum.checked_mul(100)?.checked_add(pair)
    });
    let whole = whole.ok_or(Failure::WrongType)?;
    Ok(Some(sign * whole as f64 / 10f64.powi(decimals.into())))
}

impl Master for Reader {
    fn look(&self) -> fn(&[u8]) -> Look {
        look
    }

    fn own(&self) -> Vec<u8> {
        self.site.station.to_vec()
    }

    fn sender(&self, frame: &[u8]) -> Option<Vec<u8>> {
        station(frame).map(|station| station.to_vec())
    }

    fn courtesy(&self, frame: &[u8]) -> Courtesy {
        let (Some(function), Some(station)) = (frame.get(10), station(frame)) else {
            return Courtesy::Ignore;
        };
        match *function {
            KEEP_ALIVE => Courtesy::Ignore,
            0x30..=0x36 => {
                let site = Site {
                    centre: frame[2],
                    station,
                    password: [frame[8], frame[9]],
                };
                let head = body(frame).get(..8).unwrap_or_default();
                Courtesy::Answer(down(site, *function, head, ESC))
            }
            _ => Courtesy::Pass,
        }
    }

    fn request(&self, point: &Point, _: Option<&Value>, id: u16) -> Result<Vec<u8>, String> {
        let (_, format) = element::locate(point)?;
        let now = clock::now(&self.device);
        let mut body = id.max(1).to_be_bytes().to_vec();
        body.extend([(now.year % 100) as u8, now.month, now.day, now.hour, now.minute, now.second].map(bcd));
        match hex::<2>(point.at.trim()) {
            Some(extended) => body.extend(extended),
            None => body.extend(hex::<1>(point.at.trim()).unwrap_or_default()),
        }
        body.push(definition(format));
        Ok(down(self.site, ASK_SOME, &body, ENQ))
    }

    fn answers(&self, _: &[u8], frame: &[u8]) -> bool {
        frame.get(10) == Some(&ASK_SOME) && station(frame) == Some(self.site.station)
    }

    fn value(&self, frame: &[u8], point: &Point) -> Result<Value, Failure> {
        let (wanted, format) = element::locate(point).map_err(Failure::Io)?;
        // 일련번호와 시각 다음에 F1F1 과 측정소 주소, 분류가 온다
        let mut rest = body(frame).get(8..).unwrap_or_default();
        if let [0xf1, 0xf1, more @ ..] = rest {
            rest = more.get(6..).unwrap_or_default();
        }
        loop {
            let (id, tail) = match rest {
                [] => return Err(Failure::Unmapped),
                [0xf0, 0xf0, tail @ ..] => {
                    rest = tail.get(5..).ok_or_else(mismatch)?;
                    continue;
                }
                [0xff, extra, tail @ ..] => ([0xff, *extra], tail),
                [id, tail @ ..] => ([*id, 0], tail),
            };
            let [definition, tail @ ..] = tail else { return Err(mismatch()) };
            let (data, tail) = tail.split_at_checked(usize::from(definition >> 3)).ok_or_else(mismatch)?;
            if id == wanted {
                let value = number(format, data, definition & 7)?;
                return value.map(Value::Float).ok_or(Failure::Unmapped);
            }
            rest = tail;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_that_is_too_long_is_refused() {
        assert_eq!(number(Format::Digits(3, 0), &[0x99; 16], 0), Err(Failure::WrongType));
    }
}
