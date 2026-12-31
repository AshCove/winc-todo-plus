use chrono::{Local, NaiveDateTime};

pub const TIMESTAMP_FORMAT: &str = "%y-%m-%d %H:%M:%S";

pub fn now_local() -> NaiveDateTime {
    Local::now().naive_local()
}

pub fn format_timestamp(dt: NaiveDateTime) -> String {
    dt.format(TIMESTAMP_FORMAT).to_string()
}

pub fn parse_timestamp(raw: &str) -> Option<NaiveDateTime> {
    let s = raw.trim();
    const FORMATS: &[&str] = &[
        TIMESTAMP_FORMAT,
        "%y-%m-%d %H:%M",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
    ];
    for fmt in FORMATS {
        if let Ok(dt) = NaiveDateTime::parse_from_str(s, fmt) {
            return Some(dt);
        }
    }
    None
}

pub fn compute_lasted(started_raw: &str, ended: NaiveDateTime) -> Option<String> {
    let started = parse_timestamp(started_raw)?;
    let secs = (ended - started).num_seconds().max(0);
    Some(format_duration_secs(secs))
}

/// Formats seconds into Todo+ compact duration strings like `1w2d3h4m`, `45m`, or `8s`.
pub fn format_duration_secs(total_secs: i64) -> String {
    let secs = total_secs.max(0);
    if secs < 60 {
        return format!("{secs}s");
    }

    let weeks = secs / (7 * 86_400);
    let rem = secs % (7 * 86_400);
    let days = rem / 86_400;
    let rem = rem % 86_400;
    let hours = rem / 3_600;
    let rem = rem % 3_600;
    let mins = rem / 60;

    let mut out = String::new();
    if weeks > 0 {
        out.push_str(&format!("{weeks}w"));
    }
    if days > 0 {
        out.push_str(&format!("{days}d"));
    }
    if hours > 0 {
        out.push_str(&format!("{hours}h"));
    }
    if mins > 0 {
        out.push_str(&format!("{mins}m"));
    }
    out
}

/// Parses `@est(...)` duration values such as `2h30m`, `3 hours`, `1.5h`, `45m`, `1d 2h`.
pub fn parse_duration_secs(raw: &str) -> Option<i64> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }

    let mut total: f64 = 0.0;
    let mut matched = false;
    let bytes = s.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }

        let num_start = i;
        while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
            i += 1;
        }
        if i == num_start {
            return None;
        }
        let value: f64 = s[num_start..i].parse().ok()?;

        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let unit_start = i;
        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
            i += 1;
        }
        let unit = &s[unit_start..i];
        let multiplier = match unit {
            "w" | "wk" | "wks" | "week" | "weeks" => 7.0 * 86_400.0,
            "d" | "day" | "days" => 86_400.0,
            "h" | "hr" | "hrs" | "hour" | "hours" => 3_600.0,
            "m" | "min" | "mins" | "minute" | "minutes" | "" => 60.0,
            "s" | "sec" | "secs" | "second" | "seconds" => 1.0,
            _ => return None,
        };
        total += value * multiplier;
        matched = true;
    }

    if matched {
        Some(total.round() as i64)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_and_parses_timestamps() {
        let dt = parse_timestamp("26-12-30 15:30").unwrap();
        assert_eq!(format_timestamp(dt), "26-12-30 15:30:00");
        assert_eq!(parse_timestamp("2026-12-30 15:30"), Some(dt));
        let precise = parse_timestamp("2026-12-30 15:30:48").unwrap();
        assert_eq!(format_timestamp(precise), "26-12-30 15:30:48");
        assert_eq!(parse_timestamp(&format_timestamp(precise)), Some(precise));

        let end = parse_timestamp("26-12-30 17:45").unwrap();
        assert_eq!(
            compute_lasted("26-12-30 15:30", end).as_deref(),
            Some("2h15m")
        );
    }

    #[test]
    fn parses_estimate_durations() {
        assert_eq!(parse_duration_secs("2h30m"), Some(9_000));
        assert_eq!(parse_duration_secs("3 hours"), Some(10_800));
        assert_eq!(parse_duration_secs("1.5h"), Some(5_400));
        assert_eq!(parse_duration_secs("45m"), Some(2_700));
        assert_eq!(parse_duration_secs("invalid"), None);
    }

    #[test]
    fn formats_durations() {
        assert_eq!(format_duration_secs(0), "0s");
        assert_eq!(format_duration_secs(42), "42s");
        assert_eq!(format_duration_secs(120), "2m");
        assert_eq!(format_duration_secs(9_000), "2h30m");
    }
}
