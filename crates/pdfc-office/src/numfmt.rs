//! Excel number and date formatting (ECMA-376 Part 1 §18.8.30-31), supporting
//! both the 1900 (with Lotus 1-2-3 leap-year serial 60) and 1904 date systems.
use crate::color::{Rgb, parse_hex_rgb};
use std::fmt::Write;

/// Built-in `SpreadsheetML` number format codes (ECMA-376 §18.8.30).
pub(crate) fn builtin_format(id: u32) -> Option<&'static str> {
    Some(match id {
        0 => "General",
        1 => "0",
        2 => "0.00",
        3 => "#,##0",
        4 => "#,##0.00",
        9 => "0%",
        10 => "0.00%",
        11 => "0.00E+00",
        12 => "# ?/?",
        13 => "# ??/??",
        14 => "yyyy-mm-dd",
        15 => "d-mmm-yy",
        16 => "d-mmm",
        17 => "mmm-yy",
        18 => "h:mm AM/PM",
        19 => "h:mm:ss AM/PM",
        20 => "h:mm",
        21 => "h:mm:ss",
        22 => "yyyy-mm-dd h:mm",
        37 => "#,##0 ;(#,##0)",
        38 => "#,##0 ;[Red](#,##0)",
        39 => "#,##0.00;(#,##0.00)",
        40 => "#,##0.00;[Red](#,##0.00)",
        45 => "mm:ss",
        46 => "[h]:mm:ss",
        47 => "mmss.0",
        48 => "##0.0E+0",
        49 => "@",
        _ => return None,
    })
}

/// Formatted cell display text plus an optional section color override (e.g. `[Red]`).
#[derive(Clone, Debug)]
pub(crate) struct Formatted {
    pub text: String,
    pub color: Option<Rgb>,
}

/// Formats a numeric value using an Excel format code and date system flag.
pub(crate) fn format_number(value: f64, code: &str, date1904: bool) -> Formatted {
    if !value.is_finite() {
        return Formatted {
            text: "#NUM!".to_owned(),
            color: None,
        };
    }
    let sections = split_sections(code);
    let (sec, implicit_neg) = if sections.is_empty() {
        ("General", false)
    } else if value > 0.0 {
        (sections[0], false)
    } else if value < 0.0 {
        if sections.len() >= 2 {
            (sections[1], true)
        } else {
            (sections[0], false)
        }
    } else if sections.len() >= 3 {
        (sections[2], false)
    } else {
        (sections[0], false)
    };

    let (color, cleaned) = extract_section_tags(sec);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        // In multi-section formats (e.g. `0.00;-0.00;` or `;;;`), an empty section suppresses output.
        if sections.len() > 1 {
            return Formatted {
                text: String::new(),
                color,
            };
        }
        let v = if implicit_neg { value.abs() } else { value };
        return Formatted {
            text: format_general(v),
            color,
        };
    }
    if trimmed.eq_ignore_ascii_case("General") {
        let v = if implicit_neg { value.abs() } else { value };
        return Formatted {
            text: format_general(v),
            color,
        };
    }
    if is_date_format(trimmed) {
        return Formatted {
            text: format_date_serial(value, trimmed, date1904),
            color,
        };
    }
    let v = if implicit_neg { value.abs() } else { value };
    Formatted {
        text: format_numeric_pattern(v, trimmed, implicit_neg),
        color,
    }
}

/// Formats an ISO-8601 date string (`t="d"` cell) using an optional Excel format code.
pub(crate) fn format_iso_date(raw: &str, code: &str) -> Formatted {
    let sections = split_sections(code);
    let sec = sections.first().copied().unwrap_or("General");
    let (color, cleaned) = extract_section_tags(sec);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("General") || trimmed == "@" {
        return Formatted {
            text: raw.to_owned(),
            color,
        };
    }
    if let Some((y, m, d, hh, mm, ss)) = parse_iso_datetime(raw) {
        let dow = day_of_week(y, m, d);
        let elapsed_secs = u64::from(hh) * 3600 + u64::from(mm) * 60 + u64::from(ss);
        return Formatted {
            text: render_date_pattern(trimmed, y, m, d, dow, hh, mm, ss, elapsed_secs),
            color,
        };
    }
    Formatted {
        text: raw.to_owned(),
        color,
    }
}

/// Formats a text value using an Excel format code (uses 4th section if present,
/// or a 1-section format containing an unquoted `@` placeholder).
pub(crate) fn format_text(raw: &str, code: &str) -> Formatted {
    let sections = split_sections(code);
    if let Some(&sec) = sections.get(3) {
        let (color, cleaned) = extract_section_tags(sec);
        let trimmed = cleaned.trim();
        if trimmed.is_empty() {
            return Formatted {
                text: String::new(),
                color,
            };
        }
        if trimmed.eq_ignore_ascii_case("General") {
            return Formatted {
                text: raw.to_owned(),
                color,
            };
        }
        let text = apply_text_section(raw, &cleaned);
        return Formatted { text, color };
    }
    if sections.len() == 1 {
        let (color, cleaned) = extract_section_tags(sections[0]);
        if has_unquoted_at(&cleaned) {
            let text = apply_text_section(raw, &cleaned);
            return Formatted { text, color };
        }
    }
    Formatted {
        text: raw.to_owned(),
        color: None,
    }
}

fn has_unquoted_at(pattern: &str) -> bool {
    let mut in_quotes = false;
    let mut escaped = false;
    for ch in pattern.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && !in_quotes {
            escaped = true;
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
            continue;
        }
        if !in_quotes && ch == '@' {
            return true;
        }
    }
    false
}

fn apply_text_section(raw: &str, pattern: &str) -> String {
    let mut out = String::new();
    let mut chars = pattern.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                for q in chars.by_ref() {
                    if q == '"' {
                        break;
                    }
                    out.push(q);
                }
            }
            '\\' => {
                if let Some(esc) = chars.next() {
                    out.push(esc);
                }
            }
            '_' | '*' => {
                let _ = chars.next();
                if ch == '_' {
                    out.push(' ');
                }
            }
            '@' => out.push_str(raw),
            other => out.push(other),
        }
    }
    out
}

fn split_sections(code: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut in_quotes = false;
    let mut escaped = false;
    for (idx, ch) in code.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && !in_quotes {
            escaped = true;
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
            continue;
        }
        if ch == ';' && !in_quotes {
            out.push(&code[start..idx]);
            start = idx + 1;
            if out.len() >= 4 {
                break;
            }
        }
    }
    if out.len() < 4 {
        out.push(&code[start..]);
    }
    out
}

/// Extracts `[Red]`/`[Blue]`/... color tags and `[$SYM-LOCALE]` currency literals, keeping `[h]`/`[m]`/`[s]`.
fn extract_section_tags(sec: &str) -> (Option<Rgb>, String) {
    let mut color = None;
    let mut out = String::with_capacity(sec.len());
    let mut chars = sec.chars().peekable();
    let mut in_quotes = false;
    let mut escaped = false;
    while let Some(ch) = chars.next() {
        if escaped {
            escaped = false;
            out.push(ch);
            continue;
        }
        if ch == '\\' && !in_quotes {
            escaped = true;
            out.push(ch);
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
            out.push(ch);
            continue;
        }
        if ch == '[' && !in_quotes {
            let mut tag = String::new();
            for c in chars.by_ref() {
                if c == ']' {
                    break;
                }
                tag.push(c);
            }
            let lower = tag.to_ascii_lowercase();
            if matches!(lower.as_str(), "h" | "hh" | "m" | "mm" | "s" | "ss") {
                out.push('[');
                out.push_str(&tag);
                out.push(']');
            } else if let Some(rest) = tag.strip_prefix('$') {
                // Currency/locale tag like `[$€-2]` or `[$-409]`: keep currency symbol before `-`.
                let sym = rest.split('-').next().unwrap_or("");
                if !sym.is_empty() {
                    out.push('"');
                    out.push_str(sym);
                    out.push('"');
                }
            } else if let Some(rgb) = named_section_color(&lower) {
                color = Some(rgb);
            }
            // Ignore condition tags like `[>100]` or unknown locale tags.
        } else {
            out.push(ch);
        }
    }
    (color, out)
}

fn named_section_color(name: &str) -> Option<Rgb> {
    let hex = match name {
        "black" => "000000",
        "blue" => "0000FF",
        "cyan" => "00FFFF",
        "green" => "008000",
        "magenta" => "FF00FF",
        "red" => "FF0000",
        "white" => "FFFFFF",
        "yellow" => "FFFF00",
        _ => return None,
    };
    parse_hex_rgb(hex)
}

fn is_date_format(pattern: &str) -> bool {
    let mut in_quotes = false;
    let mut escaped = false;
    let mut has_num = false;
    let mut has_date = false;
    let mut after_sec = false;
    let mut in_sec_frac = false;
    for ch in pattern.chars() {
        if escaped {
            escaped = false;
            after_sec = false;
            in_sec_frac = false;
            continue;
        }
        if ch == '\\' && !in_quotes {
            escaped = true;
            after_sec = false;
            in_sec_frac = false;
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
            after_sec = false;
            in_sec_frac = false;
            continue;
        }
        if in_quotes {
            continue;
        }
        match ch {
            's' | 'S' => {
                has_date = true;
                after_sec = true;
                in_sec_frac = false;
            }
            'y' | 'Y' | 'm' | 'M' | 'd' | 'D' | 'h' | 'H' => {
                has_date = true;
                after_sec = false;
                in_sec_frac = false;
            }
            ']' if after_sec => {}
            '.' if after_sec => {
                after_sec = false;
                in_sec_frac = true;
            }
            '0' if in_sec_frac => {}
            '0' | '#' | '?' => {
                has_num = true;
                after_sec = false;
                in_sec_frac = false;
            }
            _ => {
                after_sec = false;
                in_sec_frac = false;
            }
        }
    }
    has_date && !has_num
}

/// Decoded calendar date/time components from an Excel serial number.
pub(crate) struct DateParts {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub dow: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub elapsed_secs: u64,
}

/// Converts an Excel serial number (1900 or 1904 system) to [`DateParts`].
pub(crate) fn serial_to_datetime(serial: f64, date1904: bool) -> Option<DateParts> {
    if !serial.is_finite() || !(0.0..=2_958_466.0).contains(&serial) {
        return None;
    }
    let total_secs = (serial * 86_400.0).round() as u64;
    let days = (total_secs / 86_400) as i64;
    let rem = (total_secs % 86_400) as u32;
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;

    let (y, m, d, dow) = if date1904 {
        // 1904 system: serial 0 = 1904-01-01 (days since Unix epoch 1970-01-01 is -24107).
        let unix_days = days - 24_107;
        let (y, m, d) = civil_from_unix_days(unix_days);
        (y, m, d, day_of_week(y, m, d))
    } else if days == 0 {
        (1900, 1, 0, 6)
    } else if days <= 59 {
        // 1900-01-01 .. 1900-02-28: Excel's 1900 calendar shifts weekdays back by 1 before
        // the phantom leap day 1900-02-29 (serial 60 = Wed, serial 59 = Tue, serial 1 = Sun).
        let excel_dow = ((days + 6) % 7) as u32;
        if days <= 31 {
            (1900, 1, days as u32, excel_dow)
        } else {
            let day = (days - 31) as u32;
            (1900, 2, day, excel_dow)
        }
    } else if days == 60 {
        // Lotus 1-2-3 phantom leap day: 1900-02-29 (Wednesday).
        (1900, 2, 29, 3)
    } else {
        // Serial 61 = 1900-03-01; 1899-12-30 is -25569 days from Unix epoch 1970-01-01.
        let unix_days = days - 25_569;
        let (y, m, d) = civil_from_unix_days(unix_days);
        (y, m, d, day_of_week(y, m, d))
    };
    Some(DateParts {
        year: y,
        month: m,
        day: d,
        dow,
        hour: hh,
        minute: mm,
        second: ss,
        elapsed_secs: total_secs,
    })
}

/// Howard Hinnant's proleptic Gregorian calendar algorithm from days since 1970-01-01.
fn civil_from_unix_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year as i32, m as u32, d as u32)
}

/// Sakamoto's day of week: 0 = Sunday .. 6 = Saturday.
fn day_of_week(y: i32, m: u32, d: u32) -> u32 {
    const T: [i64; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let y = i64::from(y) - i64::from(m < 3);
    let m_idx = m.clamp(1, 12) as usize - 1;
    (y + y / 4 - y / 100 + y / 400 + T[m_idx] + i64::from(d)).rem_euclid(7) as u32
}

fn format_date_serial(serial: f64, pattern: &str, date1904: bool) -> String {
    let Some(dp) = serial_to_datetime(serial, date1904) else {
        return "###".to_owned();
    };
    render_date_pattern(
        pattern,
        dp.year,
        dp.month,
        dp.day,
        dp.dow,
        dp.hour,
        dp.minute,
        dp.second,
        dp.elapsed_secs,
    )
}

#[derive(Clone, Debug)]
enum DateTok {
    Lit(String),
    Year(usize),
    MonthOrMin(usize),
    Day(usize),
    Hour(usize),
    ElapsedHour(usize),
    ElapsedMin(usize),
    ElapsedSec(usize),
    Sec(usize),
    AmPm(bool), // true = AM/PM, false = A/P
}

#[allow(clippy::too_many_arguments)]
fn render_date_pattern(
    pattern: &str,
    y: i32,
    m: u32,
    d: u32,
    dow: u32,
    hh: u32,
    mm: u32,
    ss: u32,
    elapsed_secs: u64,
) -> String {
    const MONTHS_SHORT: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    const MONTHS_LONG: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    const DAYS_SHORT: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const DAYS_LONG: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];

    let lower_full = pattern.to_ascii_lowercase();
    let has_ampm = lower_full.contains("am/pm") || lower_full.contains("a/p");
    let hour12 = if has_ampm {
        match hh % 12 {
            0 => 12,
            h => h,
        }
    } else {
        hh
    };

    // Tokenize first so `m` after `h` or before `s` is disambiguated as minutes.
    let bytes = pattern.as_bytes();
    let mut i = 0usize;
    let mut toks = Vec::new();
    while i < bytes.len() {
        let ch = pattern[i..].chars().next().unwrap_or('\0');
        match ch {
            '"' => {
                i += 1;
                let mut lit = String::new();
                while i < bytes.len() {
                    let c = pattern[i..].chars().next().unwrap_or('\0');
                    i += c.len_utf8();
                    if c == '"' {
                        break;
                    }
                    lit.push(c);
                }
                toks.push(DateTok::Lit(lit));
            }
            '\\' => {
                i += 1;
                if i < bytes.len() {
                    let c = pattern[i..].chars().next().unwrap_or('\0');
                    i += c.len_utf8();
                    toks.push(DateTok::Lit(c.to_string()));
                }
            }
            '_' | '*' => {
                i += 1;
                if i < bytes.len() {
                    let c = pattern[i..].chars().next().unwrap_or('\0');
                    i += c.len_utf8();
                }
                if ch == '_' {
                    toks.push(DateTok::Lit(" ".to_owned()));
                }
            }
            '[' => {
                if let Some(end) = pattern[i..].find(']') {
                    let inner = &pattern[i + 1..i + end];
                    i += end + 1;
                    if inner.eq_ignore_ascii_case("h") {
                        toks.push(DateTok::ElapsedHour(1));
                    } else if inner.eq_ignore_ascii_case("hh") {
                        toks.push(DateTok::ElapsedHour(2));
                    } else if inner.eq_ignore_ascii_case("m") {
                        toks.push(DateTok::ElapsedMin(1));
                    } else if inner.eq_ignore_ascii_case("mm") {
                        toks.push(DateTok::ElapsedMin(2));
                    } else if inner.eq_ignore_ascii_case("s") {
                        toks.push(DateTok::ElapsedSec(1));
                    } else if inner.eq_ignore_ascii_case("ss") {
                        toks.push(DateTok::ElapsedSec(2));
                    }
                } else {
                    i += 1;
                }
            }
            'a' | 'A' => {
                let rem = &pattern[i..];
                if rem
                    .as_bytes()
                    .get(..5)
                    .is_some_and(|b| b.eq_ignore_ascii_case(b"am/pm"))
                {
                    toks.push(DateTok::AmPm(true));
                    i += 5;
                } else if rem
                    .as_bytes()
                    .get(..3)
                    .is_some_and(|b| b.eq_ignore_ascii_case(b"a/p"))
                {
                    toks.push(DateTok::AmPm(false));
                    i += 3;
                } else {
                    toks.push(DateTok::Lit(ch.to_string()));
                    i += 1;
                }
            }
            'y' | 'Y' | 'm' | 'M' | 'd' | 'D' | 'h' | 'H' | 's' | 'S' => {
                let target = ch.to_ascii_lowercase();
                let mut count = 0usize;
                while i < bytes.len() && bytes[i].to_ascii_lowercase() == target as u8 {
                    count += 1;
                    i += 1;
                }
                match target {
                    'y' => toks.push(DateTok::Year(count)),
                    'm' => toks.push(DateTok::MonthOrMin(count)),
                    'd' => toks.push(DateTok::Day(count)),
                    'h' => toks.push(DateTok::Hour(count)),
                    's' => toks.push(DateTok::Sec(count)),
                    _ => (),
                }
            }
            _ => {
                i += ch.len_utf8();
                toks.push(DateTok::Lit(ch.to_string()));
            }
        }
    }

    let mut out = String::new();
    for (idx, tok) in toks.iter().enumerate() {
        match *tok {
            DateTok::Lit(ref s) => out.push_str(s),
            DateTok::Year(n) => {
                if n <= 2 {
                    let _ = write!(out, "{:02}", y.rem_euclid(100));
                } else {
                    let _ = write!(out, "{y:04}");
                }
            }
            DateTok::MonthOrMin(n) => {
                let prev_is_hour = toks[..idx]
                    .iter()
                    .rev()
                    .find(|t| !matches!(t, DateTok::Lit(_)))
                    .is_some_and(|t| matches!(t, DateTok::Hour(_) | DateTok::ElapsedHour(_)));
                let next_is_sec = toks[idx + 1..]
                    .iter()
                    .find(|t| !matches!(t, DateTok::Lit(_)))
                    .is_some_and(|t| matches!(t, DateTok::Sec(_) | DateTok::ElapsedSec(_)));
                if (prev_is_hour || next_is_sec) && n <= 2 {
                    if n == 1 {
                        let _ = write!(out, "{mm}");
                    } else {
                        let _ = write!(out, "{mm:02}");
                    }
                } else {
                    let mi = m.clamp(1, 12) as usize - 1;
                    match n {
                        1 => {
                            let _ = write!(out, "{m}");
                        }
                        2 => {
                            let _ = write!(out, "{m:02}");
                        }
                        3 => out.push_str(MONTHS_SHORT[mi]),
                        4 => out.push_str(MONTHS_LONG[mi]),
                        _ => {
                            if let Some(first) = MONTHS_SHORT[mi].chars().next() {
                                out.push(first);
                            }
                        }
                    }
                }
            }
            DateTok::Day(n) => {
                let di = (dow as usize) % 7;
                match n {
                    1 => {
                        let _ = write!(out, "{d}");
                    }
                    2 => {
                        let _ = write!(out, "{d:02}");
                    }
                    3 => out.push_str(DAYS_SHORT[di]),
                    _ => out.push_str(DAYS_LONG[di]),
                }
            }
            DateTok::Hour(n) => {
                if n == 1 {
                    let _ = write!(out, "{hour12}");
                } else {
                    let _ = write!(out, "{hour12:02}");
                }
            }
            DateTok::ElapsedHour(n) => {
                let elapsed_h = elapsed_secs / 3600;
                if n == 1 {
                    let _ = write!(out, "{elapsed_h}");
                } else {
                    let _ = write!(out, "{elapsed_h:02}");
                }
            }
            DateTok::ElapsedMin(n) => {
                let elapsed_m = elapsed_secs / 60;
                if n == 1 {
                    let _ = write!(out, "{elapsed_m}");
                } else {
                    let _ = write!(out, "{elapsed_m:02}");
                }
            }
            DateTok::ElapsedSec(n) => {
                if n == 1 {
                    let _ = write!(out, "{elapsed_secs}");
                } else {
                    let _ = write!(out, "{elapsed_secs:02}");
                }
            }
            DateTok::Sec(n) => {
                if n == 1 {
                    let _ = write!(out, "{ss}");
                } else {
                    let _ = write!(out, "{ss:02}");
                }
            }
            DateTok::AmPm(full) => {
                if full {
                    out.push_str(if hh < 12 { "AM" } else { "PM" });
                } else {
                    out.push_str(if hh < 12 { "A" } else { "P" });
                }
            }
        }
    }
    out
}

fn parse_iso_datetime(raw: &str) -> Option<(i32, u32, u32, u32, u32, u32)> {
    let s = raw.trim();
    let (date_part, time_part) = s.split_once('T').unwrap_or((s, ""));
    let mut dp = date_part.split('-');
    let y = dp.next()?.parse::<i32>().ok()?;
    let m = dp.next()?.parse::<u32>().ok()?;
    let d = dp.next()?.parse::<u32>().ok()?;
    if !(-9999..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let (mut hh, mut mm, mut ss) = (0, 0, 0);
    if !time_part.is_empty() {
        let clean = time_part.trim_end_matches('Z');
        let mut tp = clean.split(':');
        if let Some(h) = tp.next() {
            hh = h.parse::<u32>().ok()?.min(23);
        }
        if let Some(mi) = tp.next() {
            mm = mi.parse::<u32>().ok()?.min(59);
        }
        if let Some(sc) = tp.next() {
            ss = sc
                .split('.')
                .next()
                .unwrap_or("0")
                .parse::<u32>()
                .ok()?
                .min(59);
        }
    }
    Some((y, m, d, hh, mm, ss))
}

fn format_general(v: f64) -> String {
    if v == 0.0 {
        return "0".to_owned();
    }
    let abs = v.abs();
    if abs >= 1e11 || (abs > 0.0 && abs < 1e-4) {
        return format!("{v:.5E}");
    }
    // Round to 10 significant digits to eliminate IEEE-754 binary noise like 0.30000000000000004.
    let s = format!("{v:.10}");
    if s.contains('.') {
        let trimmed = s.trim_end_matches('0').trim_end_matches('.');
        if trimmed == "-0" {
            "0".to_owned()
        } else {
            trimmed.to_owned()
        }
    } else {
        s
    }
}

fn format_numeric_pattern(mut value: f64, pattern: &str, implicit_neg: bool) -> String {
    if let Some(frac_out) = try_format_fraction(value, pattern, implicit_neg) {
        return frac_out;
    }

    // Parse prefix literals, numeric core (integer/decimal/exponent), and suffix literals.
    let mut prefix = String::new();
    let mut suffix = String::new();
    let mut core = String::new();
    let mut seen_digit = false;
    let mut in_core = false;
    let mut percent_count = 0u32;
    let mut chars = pattern.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                let target = if seen_digit { &mut suffix } else { &mut prefix };
                for c in chars.by_ref() {
                    if c == '"' {
                        break;
                    }
                    target.push(c);
                }
            }
            '\\' => {
                if let Some(c) = chars.next() {
                    let target = if seen_digit { &mut suffix } else { &mut prefix };
                    target.push(c);
                }
            }
            '_' => {
                let _ = chars.next();
                let target = if seen_digit { &mut suffix } else { &mut prefix };
                target.push(' ');
            }
            '*' => {
                let _ = chars.next();
            }
            '%' => {
                percent_count += 1;
                suffix.push('%');
            }
            '0' | '#' | '?' | '.' | ',' => {
                if !seen_digit {
                    seen_digit = true;
                    in_core = true;
                }
                if in_core {
                    core.push(ch);
                } else {
                    suffix.push(ch);
                }
            }
            'E' | 'e' if in_core => {
                core.push(ch);
                if matches!(chars.peek(), Some('+' | '-')) {
                    core.push(chars.next().unwrap_or('+'));
                }
            }
            '+' | '-' if in_core && core.ends_with(['E', 'e']) => {
                core.push(ch);
            }
            other => {
                if seen_digit {
                    in_core = false;
                    suffix.push(other);
                } else {
                    prefix.push(other);
                }
            }
        }
    }

    if !seen_digit {
        return format!("{prefix}{suffix}");
    }

    for _ in 0..percent_count {
        value *= 100.0;
        if !value.is_finite() {
            return "#NUM!".to_owned();
        }
    }

    let neg = !implicit_neg && value < 0.0;
    let abs = value.abs();

    // Scientific notation (e.g. `0.00E+00`)
    if let Some(e_pos) = core.find(['E', 'e']) {
        let mantissa_pat = &core[..e_pos];
        let exp_pat = &core[e_pos + 1..];
        let decimals = mantissa_pat
            .split_once('.')
            .map_or(0, |(_, f)| {
                f.chars().filter(|c| matches!(c, '0' | '#' | '?')).count()
            })
            .min(15);
        let exp_plus = exp_pat.starts_with('+');
        let exp_digits = exp_pat
            .chars()
            .filter(|c| matches!(c, '0' | '#' | '?'))
            .count()
            .clamp(1, 10);
        let sci = format!("{abs:.decimals$E}");
        let (mant_str, exp) = match sci.split_once('E') {
            Some((m, e)) => (m, e.parse::<i32>().unwrap_or(0)),
            None => (sci.as_str(), 0),
        };
        let sign = if neg && abs != 0.0 { "-" } else { "" };
        let e_sign = if exp < 0 {
            "-"
        } else if exp_plus {
            "+"
        } else {
            ""
        };
        let e_abs = exp.unsigned_abs();
        return format!("{sign}{prefix}{mant_str}E{e_sign}{e_abs:0exp_digits$}{suffix}");
    }

    // Standard decimal/thousands formatting.
    let (int_pat, frac_pat) = core.split_once('.').unwrap_or((&core, ""));

    // Trailing commas after the integer pattern scale by 1000 each.
    let mut trailing_commas = 0u32;
    let int_trimmed = int_pat.trim_end_matches(|c| {
        if c == ',' {
            trailing_commas = trailing_commas.saturating_add(1);
            true
        } else {
            false
        }
    });
    let scaled = if trailing_commas > 103 {
        0.0
    } else if trailing_commas > 0 {
        abs / 1000.0_f64.powi(trailing_commas as i32)
    } else {
        abs
    };

    let use_thousands = int_trimmed.contains(',');
    let min_int_zeros = int_trimmed.chars().filter(|&c| c == '0').count();
    let max_frac = frac_pat
        .chars()
        .filter(|c| matches!(c, '0' | '#' | '?'))
        .count()
        .min(12);
    let min_frac = frac_pat.chars().filter(|&c| c == '0').count().min(max_frac);

    let formatted = format!("{scaled:.max_frac$}");
    let (int_raw, frac_raw) = formatted.split_once('.').unwrap_or((&formatted, ""));

    let mut int_str = if int_raw == "0" && min_int_zeros == 0 && !frac_raw.is_empty() {
        String::new()
    } else if int_raw.len() < min_int_zeros {
        format!("{}{int_raw}", "0".repeat(min_int_zeros - int_raw.len()))
    } else {
        int_raw.to_owned()
    };

    if use_thousands && int_str.len() > 3 {
        let mut grouped = String::with_capacity(int_str.len() + int_str.len() / 3);
        let len = int_str.len();
        for (idx, ch) in int_str.chars().enumerate() {
            if idx > 0 && (len - idx) % 3 == 0 {
                grouped.push(',');
            }
            grouped.push(ch);
        }
        int_str = grouped;
    }

    let mut frac_str = frac_raw.to_owned();
    while frac_str.len() > min_frac && frac_str.ends_with('0') {
        frac_str.pop();
    }

    let sign = if neg && scaled != 0.0 { "-" } else { "" };
    if frac_str.is_empty() {
        format!("{sign}{prefix}{int_str}{suffix}")
    } else {
        format!("{sign}{prefix}{int_str}.{frac_str}{suffix}")
    }
}

/// Formats Excel fraction patterns such as `# ?/?`, `# ??/??`, `?/?`, or `# ?/8`.
fn try_format_fraction(value: f64, pattern: &str, implicit_neg: bool) -> Option<String> {
    // Locate the first unquoted, unescaped `/`.
    let mut in_quotes = false;
    let mut escaped = false;
    let mut slash_idx = None;
    for (idx, ch) in pattern.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && !in_quotes {
            escaped = true;
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
            continue;
        }
        if !in_quotes && ch == '/' {
            slash_idx = Some(idx);
            break;
        }
    }
    let slash_idx = slash_idx?;
    let left = &pattern[..slash_idx];
    let right = &pattern[slash_idx + 1..];

    // Parse numerator/integer part on the left of `/`.
    let mut prefix = String::new();
    let mut int_digits = 0usize;
    let mut int_zeros = 0usize;
    let mut num_digits = 0usize;
    let mut seen_space_after_digits = false;
    let mut chars = left.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                for c in chars.by_ref() {
                    if c == '"' {
                        break;
                    }
                    if int_digits == 0 && num_digits == 0 {
                        prefix.push(c);
                    }
                }
            }
            '\\' => {
                if let Some(c) = chars.next()
                    && int_digits == 0
                    && num_digits == 0
                {
                    prefix.push(c);
                }
            }
            '_' | '*' => {
                let _ = chars.next();
                if ch == '_' && int_digits == 0 && num_digits == 0 {
                    prefix.push(' ');
                }
            }
            '0' | '#' | '?' => {
                if seen_space_after_digits {
                    num_digits += 1;
                } else {
                    int_digits += 1;
                    if ch == '0' {
                        int_zeros += 1;
                    }
                }
            }
            ' ' => {
                if int_digits > 0 && num_digits == 0 {
                    seen_space_after_digits = true;
                } else if int_digits == 0 {
                    prefix.push(' ');
                }
            }
            other => {
                if int_digits == 0 && num_digits == 0 {
                    prefix.push(other);
                }
            }
        }
    }
    let has_mixed_int = seen_space_after_digits && num_digits > 0;
    if !has_mixed_int {
        // Pure fraction like `?/?` (all left placeholders belong to the numerator).
        num_digits = int_digits;
        int_zeros = 0;
    }
    if num_digits == 0 {
        return None;
    }

    // Parse denominator and trailing suffix on the right of `/`.
    let mut den_placeholders = 0usize;
    let mut fixed_den_str = String::new();
    let mut suffix = String::new();
    let mut in_den = true;
    let mut rchars = right.chars().peekable();
    while let Some(ch) = rchars.next() {
        match ch {
            '"' => {
                in_den = false;
                for c in rchars.by_ref() {
                    if c == '"' {
                        break;
                    }
                    suffix.push(c);
                }
            }
            '\\' => {
                in_den = false;
                if let Some(c) = rchars.next() {
                    suffix.push(c);
                }
            }
            '_' => {
                in_den = false;
                let _ = rchars.next();
                suffix.push(' ');
            }
            '*' => {
                in_den = false;
                let _ = rchars.next();
            }
            '?' | '#' if in_den && fixed_den_str.bytes().all(|b| b == b'0') => {
                den_placeholders += fixed_den_str.len() + 1;
                fixed_den_str.clear();
            }
            '0' if in_den && den_placeholders > 0 => {
                den_placeholders += 1;
            }
            '0'..='9' if in_den && den_placeholders == 0 => {
                fixed_den_str.push(ch);
            }
            other => {
                in_den = false;
                suffix.push(other);
            }
        }
    }
    if !fixed_den_str.is_empty() && fixed_den_str.bytes().all(|b| b == b'0') {
        den_placeholders += fixed_den_str.len();
        fixed_den_str.clear();
    }
    let fixed_den: Option<u64> = if fixed_den_str.is_empty() {
        None
    } else {
        fixed_den_str
            .parse::<u64>()
            .ok()
            .filter(|d| (1..=9999).contains(d))
    };
    if fixed_den.is_none() && den_placeholders == 0 {
        return None;
    }

    let neg = !implicit_neg && value < 0.0;
    let abs = value.abs();
    if !abs.is_finite() || abs > 1e12 {
        return Some(format_general(value));
    }
    let max_den = match fixed_den {
        Some(d) => d,
        None => 10_u64.pow(den_placeholders.min(3) as u32) - 1,
    };

    let (whole_opt, num, den) = if has_mixed_int {
        let mut whole = abs.trunc() as u64;
        let frac = abs - (whole as f64);
        let (mut best_n, mut best_d) = (0u64, 1u64);
        if let Some(d) = fixed_den {
            best_n = (frac * d as f64).round() as u64;
            best_d = d;
        } else {
            let mut best_err = frac;
            for d in 1..=max_den {
                let n = (frac * d as f64).round() as u64;
                let err = (frac - (n as f64) / (d as f64)).abs();
                if err + 1e-12 < best_err {
                    best_err = err;
                    best_n = n;
                    best_d = d;
                    if err < 1e-12 {
                        break;
                    }
                }
            }
        }
        if best_n >= best_d {
            whole = whole.saturating_add(best_n / best_d);
            best_n %= best_d;
        }
        (Some(whole), best_n, best_d)
    } else {
        let (mut best_n, mut best_d) = (abs.round() as u64, 1u64);
        if let Some(d) = fixed_den {
            best_n = (abs * d as f64).round() as u64;
            best_d = d;
        } else {
            let mut best_err = (abs - best_n as f64).abs();
            for d in 1..=max_den {
                let n = (abs * d as f64).round() as u64;
                let err = (abs - (n as f64) / (d as f64)).abs();
                if err + 1e-12 < best_err {
                    best_err = err;
                    best_n = n;
                    best_d = d;
                    if err < 1e-12 {
                        break;
                    }
                }
            }
        }
        (None, best_n, best_d)
    };

    let is_zero = whole_opt.unwrap_or(0) == 0 && num == 0;
    let sign = if neg && !is_zero { "-" } else { "" };
    if let Some(whole) = whole_opt {
        if num == 0 {
            Some(format!("{sign}{prefix}{whole}{suffix}"))
        } else if whole == 0 && int_zeros == 0 {
            Some(format!("{sign}{prefix}{num}/{den}{suffix}"))
        } else {
            Some(format!("{sign}{prefix}{whole} {num}/{den}{suffix}"))
        }
    } else if num == 0 {
        Some(format!("{sign}{prefix}0{suffix}"))
    } else {
        Some(format!("{sign}{prefix}{num}/{den}{suffix}"))
    }
}
