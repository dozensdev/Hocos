//! Date/time parsing, formatting, arithmetic, timezone offsets and differences
//! (proleptic Gregorian calendar, no timezone database beyond fixed offsets).

use hocos_core::json::{obj, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DateTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub millis: u32,
    /// Offset from UTC in minutes (east positive).
    pub offset_min: i32,
}

pub fn is_leap_year(y: i32) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

pub fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(y) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Days since 1970-01-01 for a civil date.
pub fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y } as i64;
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = ((m as i64) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Civil date (year, month, day) from days since 1970-01-01.
pub fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y as i32, m as u32, d as u32)
}

impl DateTime {
    pub fn new(year: i32, month: u32, day: u32, hour: u32, minute: u32, second: u32, millis: u32, offset_min: i32) -> Result<DateTime, String> {
        if !(1..=12).contains(&month) {
            return Err(format!("invalid month {}", month));
        }
        let dim = days_in_month(year, month);
        if day < 1 || day > dim {
            return Err(format!("invalid day {} for {:04}-{:02} (1..{})", day, year, month, dim));
        }
        if hour > 23 || minute > 59 || second > 60 || millis > 999 {
            return Err(format!("invalid time {:02}:{:02}:{:02}.{:03}", hour, minute, second, millis));
        }
        if offset_min.abs() > 18 * 60 {
            return Err(format!("timezone offset {} minutes is out of range", offset_min));
        }
        Ok(DateTime { year, month, day, hour, minute, second: second.min(59), millis, offset_min })
    }

    /// Milliseconds since the Unix epoch (UTC).
    pub fn timestamp_ms(&self) -> i64 {
        let days = days_from_civil(self.year, self.month, self.day);
        let tod = self.hour as i64 * 3_600_000 + self.minute as i64 * 60_000 + self.second as i64 * 1000 + self.millis as i64;
        days * 86_400_000 + tod - self.offset_min as i64 * 60_000
    }

    /// Build a DateTime from a UTC timestamp rendered at `offset_min`.
    pub fn from_timestamp_ms(ms: i64, offset_min: i32) -> DateTime {
        let local = ms + offset_min as i64 * 60_000;
        let days = local.div_euclid(86_400_000);
        let rem = local.rem_euclid(86_400_000);
        let (year, month, day) = civil_from_days(days);
        let hour = (rem / 3_600_000) as u32;
        let minute = ((rem % 3_600_000) / 60_000) as u32;
        let second = ((rem % 60_000) / 1000) as u32;
        let millis = (rem % 1000) as u32;
        DateTime { year, month, day, hour, minute, second, millis, offset_min }
    }

    pub fn weekday(&self) -> u32 {
        // 0 = Sunday
        (days_from_civil(self.year, self.month, self.day) + 4).rem_euclid(7) as u32
    }

    pub fn to_iso(&self) -> String {
        let frac = if self.millis > 0 { format!(".{:03}", self.millis) } else { String::new() };
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{}{}",
            self.year,
            self.month,
            self.day,
            self.hour,
            self.minute,
            self.second,
            frac,
            format_offset(self.offset_min, true)
        )
    }

    pub fn to_rfc2822(&self) -> String {
        const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
        const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
        format!(
            "{}, {:02} {} {:04} {:02}:{:02}:{:02} {}",
            DAYS[self.weekday() as usize],
            self.day,
            MONTHS[(self.month - 1) as usize],
            self.year,
            self.hour,
            self.minute,
            self.second,
            format_offset(self.offset_min, false)
        )
    }

    pub fn to_value(&self) -> Value {
        obj(vec![
            ("iso", Value::from(self.to_iso())),
            ("rfc2822", Value::from(self.to_rfc2822())),
            ("year", Value::from(self.year)),
            ("month", Value::from(self.month)),
            ("day", Value::from(self.day)),
            ("hour", Value::from(self.hour)),
            ("minute", Value::from(self.minute)),
            ("second", Value::from(self.second)),
            ("millisecond", Value::from(self.millis)),
            ("offset_minutes", Value::from(self.offset_min)),
            ("weekday", Value::from(WEEKDAYS[self.weekday() as usize])),
            ("timestamp", Value::from(self.timestamp_ms() / 1000)),
            ("timestamp_ms", Value::from(self.timestamp_ms())),
        ])
    }
}

const WEEKDAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS_FULL: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

pub fn format_offset(offset_min: i32, colon: bool) -> String {
    if offset_min == 0 {
        return if colon { "Z".into() } else { "+0000".into() };
    }
    let sign = if offset_min < 0 { '-' } else { '+' };
    let abs = offset_min.abs();
    if colon {
        format!("{}{:02}:{:02}", sign, abs / 60, abs % 60)
    } else {
        format!("{}{:02}{:02}", sign, abs / 60, abs % 60)
    }
}

/// Parse timezone specs: Z, UTC, GMT, +05:30, -0800, EST, IST, ...
pub fn parse_offset(s: &str) -> Result<i32, String> {
    let t = s.trim();
    if t.is_empty() {
        return Ok(0);
    }
    let upper = t.to_ascii_uppercase();
    let named = match upper.as_str() {
        "Z" | "UTC" | "GMT" | "UT" => Some(0),
        "EST" => Some(-5 * 60),
        "EDT" => Some(-4 * 60),
        "CST" => Some(-6 * 60),
        "CDT" => Some(-5 * 60),
        "MST" => Some(-7 * 60),
        "MDT" => Some(-6 * 60),
        "PST" => Some(-8 * 60),
        "PDT" => Some(-7 * 60),
        "CET" => Some(60),
        "CEST" => Some(120),
        "IST" => Some(330),
        "JST" => Some(540),
        "AEST" => Some(600),
        "NZST" => Some(720),
        _ => None,
    };
    if let Some(v) = named {
        return Ok(v);
    }
    if let Some(rest) = upper.strip_prefix("UTC").or_else(|| upper.strip_prefix("GMT")) {
        let rest = rest.trim();
        if rest.is_empty() {
            return Ok(0);
        }
        return parse_offset(rest);
    }
    let (sign, rest) = match t.chars().next() {
        Some('+') => (1i32, &t[1..]),
        Some('-') => (-1i32, &t[1..]),
        _ => return Err(format!("invalid timezone '{}': use Z, UTC, +HH:MM, -HHMM or an abbreviation like EST", t)),
    };
    let clean: String = rest.chars().filter(|c| *c != ':').collect();
    if clean.len() != 4 || !clean.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("invalid timezone offset '{}': expected +/-HH:MM", t));
    }
    let hh: i32 = clean[..2].parse().unwrap_or(99);
    let mm: i32 = clean[2..].parse().unwrap_or(99);
    if hh > 18 || mm > 59 {
        return Err(format!("timezone offset '{}' is out of range", t));
    }
    Ok(sign * (hh * 60 + mm))
}

fn month_from_name(s: &str) -> Option<u32> {
    let lower = s.to_ascii_lowercase();
    let names = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    names.iter().position(|n| lower.starts_with(n)).map(|i| i as u32 + 1)
}

/// Parse ISO-8601, RFC 2822, `YYYY/MM/DD HH:MM:SS`, date-only strings and Unix
/// timestamps (seconds, or milliseconds when 13 digits).
pub fn parse_date(input: &str) -> Result<DateTime, String> {
    let s = input.trim();
    if s.is_empty() {
        return Err("empty date string".into());
    }
    // Pure numeric timestamp.
    let numeric = s.strip_prefix('-').unwrap_or(s);
    if !numeric.is_empty() && numeric.chars().all(|c| c.is_ascii_digit()) {
        if numeric.len() <= 10 || (numeric.len() == 13) {
            let v: i64 = s.parse().map_err(|_| format!("invalid timestamp '{}'", s))?;
            let ms = if numeric.len() > 10 { v } else { v * 1000 };
            return Ok(DateTime::from_timestamp_ms(ms, 0));
        }
        if numeric.len() == 8 && s.len() == 8 {
            // Compact date YYYYMMDD
            let y: i32 = s[0..4].parse().map_err(|_| "invalid date")?;
            let m: u32 = s[4..6].parse().map_err(|_| "invalid date")?;
            let d: u32 = s[6..8].parse().map_err(|_| "invalid date")?;
            return DateTime::new(y, m, d, 0, 0, 0, 0, 0);
        }
        return Err(format!("unrecognized numeric date '{}': use Unix seconds/ms or YYYY-MM-DD", s));
    }
    // ISO-like: starts with 4 digits and a '-' or '/'
    let bytes = s.as_bytes();
    if bytes.len() >= 8 && (bytes[4] == b'-' || bytes[4] == b'/') && bytes[..4].iter().all(|b| b.is_ascii_digit()) {
        return parse_iso(s);
    }
    // RFC 2822 / "15 Nov 1994 ..." style
    parse_rfc_like(s)
}

fn parse_iso(s: &str) -> Result<DateTime, String> {
    let sep = if s.as_bytes()[4] == b'/' { '/' } else { '-' };
    let parts: Vec<&str> = s.splitn(3, sep).collect();
    if parts.len() != 3 {
        return Err(format!("invalid date '{}'", s));
    }
    let year: i32 = parts[0].parse().map_err(|_| format!("invalid year in '{}'", s))?;
    let month: u32 = parts[1].parse().map_err(|_| format!("invalid month in '{}'", s))?;
    let (day_str, rest) = match parts[2].find(['T', 't', ' ']) {
        Some(p) => (&parts[2][..p], Some(parts[2][p + 1..].trim())),
        None => (parts[2], None),
    };
    let day: u32 = day_str.parse().map_err(|_| format!("invalid day in '{}'", s))?;
    let (mut hour, mut minute, mut second, mut millis) = (0u32, 0u32, 0u32, 0u32);
    let mut offset = 0i32;
    if let Some(time_part) = rest {
        if time_part.is_empty() {
            return Err(format!("missing time after date in '{}'", s));
        }
        // Split off timezone: Z or +/-HH:MM or +/-HHMM
        let mut t = time_part;
        if let Some(stripped) = t.strip_suffix(['Z', 'z']) {
            t = stripped;
            offset = 0;
        } else if let Some(pos) = t.rfind(['+', '-']) {
            offset = parse_offset(&t[pos..])?;
            t = &t[..pos];
        }
        let t = t.trim();
        let (hms, frac) = match t.split_once('.') {
            Some((a, b)) => (a, Some(b)),
            None => (t, None),
        };
        let tp: Vec<&str> = hms.split(':').collect();
        if tp.len() < 2 || tp.len() > 3 {
            return Err(format!("invalid time '{}' in '{}'", t, s));
        }
        hour = tp[0].parse().map_err(|_| format!("invalid hour in '{}'", s))?;
        minute = tp[1].parse().map_err(|_| format!("invalid minute in '{}'", s))?;
        if tp.len() == 3 {
            second = tp[2].parse().map_err(|_| format!("invalid second in '{}'", s))?;
        }
        if let Some(f) = frac {
            let digits: String = f.chars().take_while(|c| c.is_ascii_digit()).collect();
            if digits.is_empty() {
                return Err(format!("invalid fractional seconds in '{}'", s));
            }
            let mut ms = digits.clone();
            while ms.len() < 3 {
                ms.push('0');
            }
            millis = ms[..3].parse().unwrap_or(0);
        }
    }
    DateTime::new(year, month, day, hour, minute, second, millis, offset)
}

fn parse_rfc_like(s: &str) -> Result<DateTime, String> {
    // Drop optional weekday prefix "Tue,".
    let body = match s.find(',') {
        Some(p) if !s[..p].trim().chars().any(|c| c.is_ascii_digit()) => s[p + 1..].trim(),
        _ => s,
    };
    let tokens: Vec<&str> = body.split(|c: char| c.is_whitespace() || c == ',').filter(|t| !t.is_empty()).collect();
    if tokens.is_empty() {
        return Err(format!("invalid date '{}'", s));
    }
    // Find the month token.
    let month_pos = tokens.iter().position(|t| t.len() >= 3 && month_from_name(t).is_some() && !t.chars().next().unwrap().is_ascii_digit());
    let Some(mp) = month_pos else {
        return Err(format!(
            "unrecognized date format '{}': use ISO-8601 (2024-01-31T12:00:00Z), RFC 2822 (Wed, 31 Jan 2024 12:00:00 +0000) or a Unix timestamp",
            s
        ));
    };
    if mp == 0 || mp + 1 >= tokens.len() {
        return Err(format!("incomplete date '{}'", s));
    }
    let day: u32 = tokens[mp - 1].parse().map_err(|_| format!("invalid day in '{}'", s))?;
    let month = month_from_name(tokens[mp]).unwrap();
    let year: i32 = tokens[mp + 1].parse().map_err(|_| format!("invalid year in '{}'", s))?;
    let mut hour = 0u32;
    let mut minute = 0u32;
    let mut second = 0u32;
    let mut offset = 0i32;
    if mp + 2 < tokens.len() {
        let tp: Vec<&str> = tokens[mp + 2].split(':').collect();
        if tp.len() >= 2 {
            hour = tp[0].parse().map_err(|_| format!("invalid hour in '{}'", s))?;
            minute = tp[1].parse().map_err(|_| format!("invalid minute in '{}'", s))?;
            if tp.len() >= 3 {
                second = tp[2].parse().map_err(|_| format!("invalid second in '{}'", s))?;
            }
        }
        if mp + 3 < tokens.len() {
            offset = parse_offset(tokens[mp + 3])?;
        }
    }
    DateTime::new(year, month, day, hour, minute, second, 0, offset)
}

/// Format a DateTime with tokens: YYYY YY MMMM MMM MM M DD D HH H mm ss SSS dddd ddd Z ZZ X x
pub fn format_date(dt: &DateTime, fmt: &str) -> String {
    const DAYS_SHORT: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let chars: Vec<char> = fmt.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    let rest_matches = |i: usize, tok: &str| -> bool {
        let t: Vec<char> = tok.chars().collect();
        if i + t.len() > chars.len() {
            return false;
        }
        chars[i..i + t.len()] == t[..]
    };
    while i < chars.len() {
        let mut matched = true;
        // Longest tokens first.
        if rest_matches(i, "YYYY") {
            out.push_str(&format!("{:04}", dt.year));
            i += 4;
        } else if rest_matches(i, "MMMM") {
            out.push_str(MONTHS_FULL[(dt.month - 1) as usize]);
            i += 4;
        } else if rest_matches(i, "MMM") {
            out.push_str(&MONTHS_FULL[(dt.month - 1) as usize][..3]);
            i += 3;
        } else if rest_matches(i, "dddd") {
            out.push_str(WEEKDAYS[dt.weekday() as usize]);
            i += 4;
        } else if rest_matches(i, "ddd") {
            out.push_str(DAYS_SHORT[dt.weekday() as usize]);
            i += 3;
        } else if rest_matches(i, "SSS") {
            out.push_str(&format!("{:03}", dt.millis));
            i += 3;
        } else if rest_matches(i, "YY") {
            out.push_str(&format!("{:02}", dt.year.rem_euclid(100)));
            i += 2;
        } else if rest_matches(i, "MM") {
            out.push_str(&format!("{:02}", dt.month));
            i += 2;
        } else if rest_matches(i, "DD") {
            out.push_str(&format!("{:02}", dt.day));
            i += 2;
        } else if rest_matches(i, "HH") {
            out.push_str(&format!("{:02}", dt.hour));
            i += 2;
        } else if rest_matches(i, "mm") {
            out.push_str(&format!("{:02}", dt.minute));
            i += 2;
        } else if rest_matches(i, "ss") {
            out.push_str(&format!("{:02}", dt.second));
            i += 2;
        } else if rest_matches(i, "ZZ") {
            out.push_str(&format_offset(dt.offset_min, false));
            i += 2;
        } else if rest_matches(i, "Z") {
            out.push_str(&format_offset(dt.offset_min, true));
            i += 1;
        } else if rest_matches(i, "X") {
            out.push_str(&(dt.timestamp_ms() / 1000).to_string());
            i += 1;
        } else if rest_matches(i, "x") {
            out.push_str(&dt.timestamp_ms().to_string());
            i += 1;
        } else if rest_matches(i, "M") {
            out.push_str(&dt.month.to_string());
            i += 1;
        } else if rest_matches(i, "D") {
            out.push_str(&dt.day.to_string());
            i += 1;
        } else if rest_matches(i, "H") {
            out.push_str(&dt.hour.to_string());
            i += 1;
        } else {
            matched = false;
        }
        if !matched {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

#[derive(Clone, Copy, Debug, Default)]
pub struct UnitDelta {
    pub years: i64,
    pub months: i64,
    pub weeks: i64,
    pub days: i64,
    pub hours: i64,
    pub minutes: i64,
    pub seconds: i64,
    pub millis: i64,
}

/// Add a calendar-aware duration to a DateTime, keeping its UTC offset.
pub fn add_duration(dt: &DateTime, d: UnitDelta) -> Result<DateTime, String> {
    // Calendar years/months first (on local wall time).
    let mut y = dt.year as i64 + d.years;
    let total_months = (dt.month as i64 - 1) + d.months;
    y += total_months.div_euclid(12);
    let month = total_months.rem_euclid(12) as u32 + 1;
    if y < -9999 || y > 9999 {
        return Err("resulting year is out of range".into());
    }
    let day = dt.day.min(days_in_month(y as i32, month));
    let base = DateTime::new(y as i32, month, day, dt.hour, dt.minute, dt.second, dt.millis, dt.offset_min)?;
    let extra_ms = d.weeks * 7 * 86_400_000 + d.days * 86_400_000 + d.hours * 3_600_000 + d.minutes * 60_000 + d.seconds * 1000 + d.millis;
    let ms = base.timestamp_ms().checked_add(extra_ms).ok_or("date arithmetic overflow")?;
    let out = DateTime::from_timestamp_ms(ms, dt.offset_min);
    if !(-9999..=9999).contains(&out.year) {
        return Err("resulting year is out of range".into());
    }
    Ok(out)
}

pub fn diff_ms(a: &DateTime, b: &DateTime) -> i64 {
    b.timestamp_ms() - a.timestamp_ms()
}

/// Human-readable duration from milliseconds.
pub fn humanize_ms(ms: i64) -> String {
    let neg = ms < 0;
    let mut rem = ms.unsigned_abs();
    let ms_part = rem % 1000;
    rem /= 1000;
    let s = rem % 60;
    rem /= 60;
    let m = rem % 60;
    rem /= 60;
    let h = rem % 24;
    let days = rem / 24;
    let mut parts = Vec::new();
    if days > 0 {
        parts.push(format!("{} day{}", days, if days == 1 { "" } else { "s" }));
    }
    if h > 0 {
        parts.push(format!("{} hour{}", h, if h == 1 { "" } else { "s" }));
    }
    if m > 0 {
        parts.push(format!("{} minute{}", m, if m == 1 { "" } else { "s" }));
    }
    if s > 0 {
        parts.push(format!("{} second{}", s, if s == 1 { "" } else { "s" }));
    }
    if ms_part > 0 && parts.is_empty() {
        parts.push(format!("{} ms", ms_part));
    }
    if parts.is_empty() {
        parts.push("0 seconds".into());
    }
    format!("{}{}", if neg { "-" } else { "" }, parts.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_conversions() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(days_from_civil(2000, 3, 1) - days_from_civil(2000, 2, 28), 2); // leap year
        assert_eq!(civil_from_days(days_from_civil(2024, 2, 29)), (2024, 2, 29));
        assert_eq!(civil_from_days(days_from_civil(1969, 12, 31)), (1969, 12, 31));
        assert!(is_leap_year(2000) && !is_leap_year(1900) && is_leap_year(2024));
    }

    #[test]
    fn parse_formats() {
        let dt = parse_date("2024-03-15T10:30:45Z").unwrap();
        assert_eq!((dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second), (2024, 3, 15, 10, 30, 45));
        assert_eq!(dt.offset_min, 0);
        assert_eq!(dt.timestamp_ms(), 1710498645000);
        let dt2 = parse_date("2024-03-15T12:30:45+02:00").unwrap();
        assert_eq!(dt2.timestamp_ms(), dt.timestamp_ms());
        assert_eq!(dt2.to_iso(), "2024-03-15T12:30:45+02:00");
        let d3 = parse_date("2024-03-15").unwrap();
        assert_eq!(d3.to_iso(), "2024-03-15T00:00:00Z");
        let d4 = parse_date("2024/03/15 10:30:45.250").unwrap();
        assert_eq!(d4.millis, 250);
        let rfc = parse_date("Fri, 15 Mar 2024 10:30:45 +0000").unwrap();
        assert_eq!(rfc.timestamp_ms(), dt.timestamp_ms());
        assert_eq!(dt.to_rfc2822(), "Fri, 15 Mar 2024 10:30:45 +0000");
        let ts = parse_date("1710498645").unwrap();
        assert_eq!(ts.to_iso(), "2024-03-15T10:30:45Z");
        let ms = parse_date("1710498645000").unwrap();
        assert_eq!(ms.to_iso(), "2024-03-15T10:30:45Z");
        assert!(parse_date("2024-02-30").is_err());
        assert!(parse_date("not a date").is_err());
        assert!(parse_date("").is_err());
    }

    #[test]
    fn format_and_weekday() {
        let dt = parse_date("2024-03-15T10:30:45.123+05:30").unwrap();
        assert_eq!(format_date(&dt, "YYYY-MM-DD HH:mm:ss.SSS"), "2024-03-15 10:30:45.123");
        assert_eq!(format_date(&dt, "ddd, DD MMM YYYY"), "Fri, 15 Mar 2024");
        assert_eq!(format_date(&dt, "dddd MMMM D, YY"), "Friday March 15, 24");
        assert_eq!(format_date(&dt, "Z ZZ"), "+05:30 +0530");
        assert_eq!(format_date(&dt, "X"), (dt.timestamp_ms() / 1000).to_string());
        assert_eq!(dt.weekday(), 5);
    }

    #[test]
    fn arithmetic_and_timezone() {
        let dt = parse_date("2024-01-31T12:00:00Z").unwrap();
        let plus = add_duration(&dt, UnitDelta { months: 1, ..Default::default() }).unwrap();
        assert_eq!(plus.to_iso(), "2024-02-29T12:00:00Z"); // clamped to leap Feb
        let plus_year = add_duration(&dt, UnitDelta { years: 1, days: 1, ..Default::default() }).unwrap();
        assert_eq!(plus_year.to_iso(), "2025-02-01T12:00:00Z");
        let hours = add_duration(&dt, UnitDelta { hours: 25, ..Default::default() }).unwrap();
        assert_eq!(hours.to_iso(), "2024-02-01T13:00:00Z");
        let back = add_duration(&dt, UnitDelta { days: -2, ..Default::default() }).unwrap();
        assert_eq!(back.to_iso(), "2024-01-29T12:00:00Z");
        let ist = DateTime::from_timestamp_ms(dt.timestamp_ms(), 330);
        assert_eq!(ist.to_iso(), "2024-01-31T17:30:00+05:30");
        assert_eq!(format_offset(330, false), "+0530");
        assert_eq!(parse_offset("UTC").unwrap(), 0);
        assert_eq!(parse_offset("-0800").unwrap(), -480);
        assert_eq!(parse_offset("IST").unwrap(), 330);
        assert!(parse_offset("XYZ").is_err());
    }

    #[test]
    fn differences() {
        let a = parse_date("2024-01-01T00:00:00Z").unwrap();
        let b = parse_date("2024-01-02T01:00:00Z").unwrap();
        let ms = diff_ms(&a, &b);
        assert_eq!(ms, 25 * 3_600_000);
        assert_eq!(humanize_ms(ms), "1 day, 1 hour");
        assert_eq!(humanize_ms(-500), "-500 ms");
        assert_eq!(humanize_ms(0), "0 seconds");
        assert_eq!(a.to_value().get_str("weekday"), Some("Monday"));
    }
}
