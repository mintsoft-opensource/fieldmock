//! 단말 시계. 중국 전력·수문 프로토콜은 현지 시각을 달력 필드로 보낸다.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::protocol::Field;
use crate::workspace::DeviceConfig;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Moment {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    /// 0 = 일요일
    pub weekday: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub milli: u16,
}

pub fn field() -> Field {
    Field::number("utcOffset", "Clock offset from UTC (h)", 8.0, -12.0, 14.0)
        .help("The device clock is this computer's clock shifted to this zone")
}

pub fn now(device: &DeviceConfig) -> Moment {
    before(device, Duration::ZERO)
}

/// 지금보다 `ago` 만큼 앞선 시각
pub fn before(device: &DeviceConfig, ago: Duration) -> Moment {
    let hours = device.number("utcOffset").unwrap_or(8.0).clamp(-12.0, 14.0);
    let utc = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    at(utc.saturating_sub(ago), (hours * 3600.0) as i64)
}

/// 1970년부터 흐른 시간을 달력으로 바꾼다 (그레고리력, 3월 1일에 시작하는 해로 센다).
pub fn at(utc: Duration, offset_seconds: i64) -> Moment {
    let seconds = i64::try_from(utc.as_secs()).unwrap_or(0).saturating_add(offset_seconds);
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let month = if shifted_month < 10 { shifted_month + 3 } else { shifted_month - 9 };
    Moment {
        year: (era * 400 + year_of_era + i64::from(month <= 2)) as u16,
        month: month as u8,
        day: (day_of_year - (153 * shifted_month + 2) / 5 + 1) as u8,
        weekday: (days + 4).rem_euclid(7) as u8,
        hour: (rest / 3600) as u8,
        minute: (rest / 60 % 60) as u8,
        second: (rest % 60) as u8,
        milli: utc.subsec_millis() as u16,
    }
}

/// 0–99 를 BCD 한 바이트로
pub fn bcd(value: u8) -> u8 {
    ((value / 10 % 10) << 4) | (value % 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_fields_match_known_instants() {
        let moment = at(Duration::from_millis(1_463_616_300_164), 0);
        assert_eq!((moment.year, moment.month, moment.day, moment.weekday), (2016, 5, 19, 4));
        assert_eq!((moment.hour, moment.minute, moment.second, moment.milli), (0, 5, 0, 164));
        let leap = at(Duration::from_secs(1_709_164_800), 8 * 3600);
        assert_eq!((leap.year, leap.month, leap.day, leap.hour), (2024, 2, 29, 8));
        let before = at(Duration::from_secs(1_704_067_200), -3600);
        assert_eq!((before.year, before.month, before.day, before.hour), (2023, 12, 31, 23));
        assert_eq!(bcd(59), 0x59);
    }
}
