//! `YYYY-MM-DD:HH:MM:SS` 와 1970년부터의 초를 오간다. 시간대는 UTC 다.

use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn system() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |passed| i64::try_from(passed.as_secs()).unwrap_or(0))
}

pub fn now(shift: &AtomicI64) -> i64 {
    system().saturating_add(shift.load(Ordering::Relaxed))
}

fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn month_days(year: i64, month: usize) -> i64 {
    match month {
        2 => 28 + i64::from(is_leap(year)),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// 0001-01-01 부터 그 해 1월 1일까지의 날수
fn days_before(year: i64) -> i64 {
    let past = year - 1;
    past * 365 + past / 4 - past / 100 + past / 400
}

const EPOCH: i64 = 719_162;

pub fn format(seconds: i64) -> String {
    // 네 자리 연도를 벗어나지 않게 한다
    let seconds = seconds.clamp(-EPOCH * 86400, (days_before(10000) - EPOCH) * 86400 - 1);
    let mut days = seconds.div_euclid(86400) + EPOCH;
    let time = seconds.rem_euclid(86400);
    let mut year = days / 366 + 1;
    while days_before(year + 1) <= days {
        year += 1;
    }
    days -= days_before(year);
    let mut month = 1;
    while days >= month_days(year, month) {
        days -= month_days(year, month);
        month += 1;
    }
    format!(
        "{year:04}-{month:02}-{:02}:{:02}:{:02}:{:02}",
        days + 1,
        time / 3600,
        time / 60 % 60,
        time % 60
    )
}

pub fn parse(text: &[u8]) -> Option<i64> {
    let text: &[u8; 19] = text.try_into().ok()?;
    if [text[4], text[7], text[10], text[13], text[16]] != *b"--:::" {
        return None;
    }
    let number = |from: usize, to: usize| {
        text[from..to]
            .iter()
            .try_fold(0i64, |sum, byte| byte.is_ascii_digit().then(|| sum * 10 + i64::from(byte - b'0')))
    };
    let (year, month, day) = (number(0, 4)?, number(5, 7)? as usize, number(8, 10)?);
    let (hour, minute, second) = (number(11, 13)?, number(14, 16)?, number(17, 19)?);
    if year == 0 || !(1..=12).contains(&month) || !(1..=month_days(year, month)).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let days = days_before(year) + (1..month).map(|month| month_days(year, month)).sum::<i64>() + day - 1 - EPOCH;
    Some(days * 86400 + hour * 3600 + minute * 60 + second)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_moments_round_trip() {
        for (seconds, text) in [
            (0, "1970-01-01:00:00:00"),
            (951_782_400, "2000-02-29:00:00:00"),
            (1_000_000_000, "2001-09-09:01:46:40"),
            (4_102_444_799, "2099-12-31:23:59:59"),
        ] {
            assert_eq!(format(seconds), text);
            assert_eq!(parse(text.as_bytes()), Some(seconds));
        }
        assert_eq!(format(i64::MAX), "9999-12-31:23:59:59");
        assert_eq!(format(i64::MIN), "0001-01-01:00:00:00");
        for bad in [
            "2001-02-29:00:00:00",
            "2001-13-01:00:00:00",
            "2001-01-01 00:00:00",
            "2001-01-01:24:00:00",
            "+001-01-01:00:00:00",
            "",
        ] {
            assert_eq!(parse(bad.as_bytes()), None, "{bad}");
        }
    }
}
