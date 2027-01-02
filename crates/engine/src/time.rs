use std::time::{SystemTime, UNIX_EPOCH};

/// 지금. 초까지만 적는다
pub fn now() -> String {
    let seconds = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs());
    timestamp(seconds, 0).replace(".000Z", "Z")
}

/// UTC 의 ISO 8601. 400년(146097일) 주기로 날짜를 센다. 해는 3월에 시작하는 것으로 두어 윤일이 끝에 온다.
pub fn timestamp(seconds: u64, millis: u32) -> String {
    let (days, clock) = (seconds / 86_400 + 719_468, seconds % 86_400);
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let date = day - (153 * month + 2) / 5 + 1;
    let (month, turn) = if month < 10 { (month + 3, 0) } else { (month - 9, 1) };
    format!(
        "{:04}-{month:02}-{date:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        era * 400 + year + turn,
        clock / 3600,
        clock / 60 % 60,
        clock % 60
    )
}
