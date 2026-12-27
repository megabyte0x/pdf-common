//! HTTP dates (RFC 9110 §5.6.7): formatting as IMF-fixdate and parsing all
//! three formats a recipient must accept.

use std::cell::Cell;
use std::time::{SystemTime, UNIX_EPOCH};

/// Length of an IMF-fixdate such as `Sun, 06 Nov 1994 08:49:37 GMT`.
pub(crate) const HTTP_DATE_BYTES: usize = 29;

const SECONDS_PER_DAY: u64 = 86_400;
const DAY_NAMES: [&[u8; 3]; 7] = [b"Thu", b"Fri", b"Sat", b"Sun", b"Mon", b"Tue", b"Wed"];
const MONTH_NAMES: [&[u8; 3]; 12] = [
    b"Jan", b"Feb", b"Mar", b"Apr", b"May", b"Jun", b"Jul", b"Aug", b"Sep", b"Oct", b"Nov", b"Dec",
];
/// Latest year this module formats or parses; keeps all arithmetic small.
const YEAR_MAX: u64 = 9999;

const _: () = assert!(DAY_NAMES.len() == 7 && MONTH_NAMES.len() == 12);

/// Converts days since 1970-01-01 to a civil (year, month 1-12, day 1-31).
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    // Shift the epoch to 0000-03-01 so that leap days end each 400-year era.
    let z = days + 719_468;
    let era = z / 146_097;
    let day_of_era = z % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    debug_assert!((1..=12).contains(&month) && (1..=31).contains(&day));
    (year, month, day)
}

/// Converts a civil date to days since 1970-01-01; `None` before 1970.
fn days_from_civil(year: u64, month: u64, day: u64) -> Option<u64> {
    assert!((1..=12).contains(&month) && (1..=31).contains(&day) && year <= YEAR_MAX);
    let year = if month <= 2 {
        year.checked_sub(1)?
    } else {
        year
    };
    let era = year / 400;
    let year_of_era = year % 400;
    let month_shifted = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * month_shifted + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    (era * 146_097 + day_of_era).checked_sub(719_468)
}

fn push_two_digits(out: &mut [u8], at: usize, value: u64) {
    debug_assert!(value < 100);
    out[at] = b'0' + (value / 10) as u8;
    out[at + 1] = b'0' + (value % 10) as u8;
}

/// Formats seconds since the Unix epoch as an IMF-fixdate. Times past the
/// year 9999 are clamped to its last second.
#[must_use]
pub(crate) fn format_http_date(unix_seconds: u64) -> [u8; HTTP_DATE_BYTES] {
    let last_second = days_from_civil(YEAR_MAX, 12, 31).unwrap_or(0) * SECONDS_PER_DAY + 86_399;
    let seconds = unix_seconds.min(last_second);
    let days = seconds / SECONDS_PER_DAY;
    let second_of_day = seconds % SECONDS_PER_DAY;
    let (year, month, day) = civil_from_days(days);
    let mut out = *b"Thu, 01 Jan 1970 00:00:00 GMT";
    out[..3].copy_from_slice(DAY_NAMES[(days % 7) as usize]);
    push_two_digits(&mut out, 5, day);
    out[8..11].copy_from_slice(MONTH_NAMES[(month - 1) as usize]);
    push_two_digits(&mut out, 12, year / 100);
    push_two_digits(&mut out, 14, year % 100);
    push_two_digits(&mut out, 17, second_of_day / 3600);
    push_two_digits(&mut out, 20, second_of_day / 60 % 60);
    push_two_digits(&mut out, 23, second_of_day % 60);
    out
}

/// Seconds since the Unix epoch of `time`, or 0 before it.
#[must_use]
pub(crate) fn unix_seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

thread_local! {
    /// The `Date` value of the current second, formatted once per second
    /// per thread.
    static DATE_CACHE: Cell<(u64, [u8; HTTP_DATE_BYTES])> =
        const { Cell::new((u64::MAX, [0; HTTP_DATE_BYTES])) };
}

/// The current time as an IMF-fixdate, cached for the current second.
#[must_use]
pub(crate) fn now_http_date() -> [u8; HTTP_DATE_BYTES] {
    let now = unix_seconds(SystemTime::now());
    DATE_CACHE.with(|cache| {
        let (second, text) = cache.get();
        if second == now {
            return text;
        }
        let text = format_http_date(now);
        cache.set((now, text));
        text
    })
}

fn parse_digits(text: &[u8]) -> Option<u64> {
    if text.is_empty() || text.len() > 4 {
        return None;
    }
    let mut value = 0_u64;
    for &byte in text {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value * 10 + u64::from(byte - b'0');
    }
    Some(value)
}

fn parse_month(text: &[u8]) -> Option<u64> {
    let index = MONTH_NAMES
        .iter()
        .position(|name| name.as_slice() == text)?;
    Some(index as u64 + 1)
}

/// Parses `HH:MM:SS` into seconds of the day.
fn parse_time_of_day(text: &[u8]) -> Option<u64> {
    if text.len() != 8 || text[2] != b':' || text[5] != b':' {
        return None;
    }
    let hours = parse_digits(&text[0..2])?;
    let minutes = parse_digits(&text[3..5])?;
    let seconds = parse_digits(&text[6..8])?;
    // 60 allows a leap second, as RFC 9110 does.
    if hours > 23 || minutes > 59 || seconds > 60 {
        return None;
    }
    Some(hours * 3600 + minutes * 60 + seconds)
}

fn combine(year: u64, month: u64, day: u64, second_of_day: u64) -> Option<u64> {
    if !(1..=31).contains(&day) || year > YEAR_MAX {
        return None;
    }
    let days = days_from_civil(year, month, day)?;
    Some(days * SECONDS_PER_DAY + second_of_day)
}

/// Parses an HTTP date in IMF-fixdate, RFC 850 or asctime format into
/// seconds since the Unix epoch. Dates before 1970 or malformed text give
/// `None`.
#[must_use]
pub(crate) fn parse_http_date(text: &str) -> Option<u64> {
    let fields: Vec<&[u8]> = text
        .as_bytes()
        .split(|&b| b == b' ')
        .filter(|field| !field.is_empty())
        .take(7)
        .collect();
    match fields.as_slice() {
        // Sun, 06 Nov 1994 08:49:37 GMT
        [_, day, month, year, time, b"GMT"] if year.len() == 4 => combine(
            parse_digits(year)?,
            parse_month(month)?,
            parse_digits(day)?,
            parse_time_of_day(time)?,
        ),
        // Sunday, 06-Nov-94 08:49:37 GMT
        [_, date, time, b"GMT"] => {
            let parts: Vec<&[u8]> = date.split(|&b| b == b'-').take(4).collect();
            let [day, month, year] = parts.as_slice() else {
                return None;
            };
            let two_digit = parse_digits(year).filter(|_| year.len() == 2)?;
            // RFC 9110: a two-digit year more than 50 years ahead is in the past century.
            let full = if two_digit >= 70 {
                1900 + two_digit
            } else {
                2000 + two_digit
            };
            combine(
                full,
                parse_month(month)?,
                parse_digits(day)?,
                parse_time_of_day(time)?,
            )
        }
        // Sun Nov  6 08:49:37 1994
        [_, month, day, time, year] => combine(
            parse_digits(year)?,
            parse_month(month)?,
            parse_digits(day)?,
            parse_time_of_day(time)?,
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_known_dates() {
        assert_eq!(&format_http_date(0), b"Thu, 01 Jan 1970 00:00:00 GMT");
        assert_eq!(
            &format_http_date(784_111_777),
            b"Sun, 06 Nov 1994 08:49:37 GMT"
        );
        assert_eq!(
            &format_http_date(951_782_400),
            b"Tue, 29 Feb 2000 00:00:00 GMT"
        );
        assert_eq!(&format_http_date(u64::MAX)[12..16], b"9999");
    }

    #[test]
    fn parses_all_three_formats() {
        let expected = Some(784_111_777);
        assert_eq!(parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT"), expected);
        assert_eq!(parse_http_date("Sunday, 06-Nov-94 08:49:37 GMT"), expected);
        assert_eq!(parse_http_date("Sun Nov  6 08:49:37 1994"), expected);
    }

    #[test]
    fn round_trips_many_days() {
        for days in (0..2_932_896_u64).step_by(9_973) {
            let seconds = days * SECONDS_PER_DAY + days % SECONDS_PER_DAY;
            let text = format_http_date(seconds);
            let text = std::str::from_utf8(&text).unwrap_or_default();
            assert_eq!(parse_http_date(text), Some(seconds), "{text}");
        }
    }

    #[test]
    fn rejects_malformed_dates() {
        for bad in [
            "",
            "yesterday",
            "Sun, 06 Nov 1994 08:49:37 UTC",
            "Sun, 32 Nov 1994 08:49:37 GMT",
            "Sun, 06 Foo 1994 08:49:37 GMT",
            "Sun, 06 Nov 1994 24:00:00 GMT",
            "Sun, 06 Nov 1969 00:00:00 GMT",
            "Sun, 06 Nov 99999 00:00:00 GMT",
        ] {
            assert_eq!(parse_http_date(bad), None, "{bad}");
        }
    }

    #[test]
    fn cached_date_has_the_right_shape() {
        let date = now_http_date();
        assert_eq!(&date[25..], b" GMT");
        assert_eq!(now_http_date().len(), HTTP_DATE_BYTES);
    }
}
