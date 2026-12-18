use std::time::{SystemTime, UNIX_EPOCH};

/// Current time as epoch milliseconds.
pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Days → (y, m, d), Howard Hinnant's civil_from_days algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// RFC3339 UTC timestamp from epoch ms (§7.2 `created_at`).
pub fn rfc3339_utc(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (h, mi, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let (y, m, d) = civil_from_days(days);
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z", y, m, d, h, mi, s, millis)
}

/// Local-time display `YYYY-MM-DD HH:MM` (used by CLI/TUI tables).
pub fn local_display(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (h, mi, _) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let (y, m, d) = civil_from_days(days);
    format!("{:04}-{:02}-{:02} {:02}:{:02}", y, m, d, h, mi)
}

/// Compact UTC stamp for txn ids: `yyyymmdd-hhmmss`.
pub fn txn_stamp(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (h, mi, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let (y, m, d) = civil_from_days(days);
    format!("{:04}{:02}{:02}-{:02}{:02}{:02}", y, m, d, h, mi, s)
}

/// Lenient RFC3339/ISO-8601 parser → epoch ms. Accepts fractional seconds and `Z` or ±HH:MM
/// offsets. Used by harness adapters whose logs carry timestamp strings.
pub fn parse_rfc3339_to_ms(s: &str) -> Option<i64> {
    let s = s.trim();
    let bytes = s.as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    // Expect YYYY-MM-DDTHH:MM:SS
    let num = |range: std::ops::Range<usize>| -> Option<i64> { s.get(range)?.parse::<i64>().ok() };
    let year = num(0..4)?;
    if s.as_bytes().get(4) != Some(&b'-') || s.as_bytes().get(7) != Some(&b'-') {
        return None;
    }
    let month = num(5..7)?;
    let day = num(8..10)?;
    let sep = s.as_bytes().get(10);
    if !matches!(sep, Some(b'T') | Some(b't') | Some(b' ')) {
        return None;
    }
    let hour = num(11..13)?;
    if s.as_bytes().get(13) != Some(&b':') {
        return None;
    }
    let min = num(14..16)?;
    let sec = num(17..19)?;

    // Days since epoch for the civil date.
    let mut days = days_from_civil(year, month as u32, day as u32);
    let mut secs = days * 86_400 + hour * 3600 + min * 60 + sec;

    // Fractional seconds right after the seconds field.
    let mut i = 19usize;
    let mut millis = 0i64;
    if s.as_bytes().get(i) == Some(&b'.') || s.as_bytes().get(i) == Some(&b',') {
        i += 1;
        let mut frac = String::new();
        while s.len() > i && s.as_bytes()[i].is_ascii_digit() {
            frac.push(s.as_bytes()[i] as char);
            i += 1;
            if frac.len() == 3 {
                break;
            }
        }
        while frac.len() < 3 {
            frac.push('0');
        }
        millis = frac.parse::<i64>().unwrap_or(0);
    }

    // Timezone offset.
    let rest = s.get(i..).unwrap_or("");
    if !rest.is_empty() && rest != "Z" && rest != "z" && (rest.starts_with('+') || rest.starts_with('-')) {
        let sign = if rest.starts_with('-') { -1 } else { 1 };
        let rb = rest.as_bytes();
        let (oh, om) = if rb.len() >= 5 && rb.get(3) == Some(&b':') {
            (rest[1..3].parse::<i64>().ok()?, rest[4..6].parse::<i64>().ok()?)
        } else if rb.len() >= 4 {
            (rest[1..3].parse::<i64>().ok()?, rest[3..5].parse::<i64>().ok().unwrap_or(0))
        } else {
            (0, 0)
        };
        secs -= sign * (oh * 3600 + om * 60);
    }
    let _ = &mut days;
    Some(secs * 1000 + millis)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let mp = if m > 2 { m as i64 - 3 } else { m as i64 + 9 }; // [0, 11]
    let doy = (153 * mp + 2) / 5 + d as i64 - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Flexible time extraction: epoch ms/s numbers or RFC3339 strings.
pub fn parse_time_flexible(v: &serde_json::Value) -> Option<i64> {
    match v {
        serde_json::Value::Number(n) => {
            if let Some(ms) = n.as_i64() {
                // Heuristic: values below year-2262-in-seconds are epoch seconds.
                if ms > 0 && ms < 100_000_000_000 {
                    Some(ms * 1000)
                } else {
                    Some(ms)
                }
            } else {
                n.as_f64().map(|f| (f * 1000.0) as i64)
            }
        }
        serde_json::Value::String(s) => parse_rfc3339_to_ms(s),
        _ => None,
    }
}

/// Parse durations like `30d`, `12h`, `2w` (§8.5). Returns milliseconds.
pub fn parse_duration(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.len() < 2 {
        return None;
    }
    let (num, unit) = s.split_at(s.len() - 1);
    let n: i64 = num.trim().parse().ok()?;
    if n < 0 {
        return None;
    }
    let mult = match unit {
        "s" => 1_000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        "w" => 604_800_000,
        _ => return None,
    };
    Some(n.saturating_mul(mult))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_known_values() {
        assert_eq!(rfc3339_utc(0), "1970-01-01T00:00:00.000Z");
        // 2025-01-01T00:00:00Z = 1735689600
        assert_eq!(rfc3339_utc(1_735_689_600_000), "2025-01-01T00:00:00.000Z");
    }

    #[test]
    fn rfc3339_leap_day() {
        // 2024-02-29T00:00:00Z = 1709164800000
        assert_eq!(rfc3339_utc(1_709_164_800_000), "2024-02-29T00:00:00.000Z");
    }

    #[test]
    fn parse_durations() {
        assert_eq!(parse_duration("30d"), Some(30 * 86_400_000));
        assert_eq!(parse_duration("12h"), Some(12 * 3_600_000));
        assert_eq!(parse_duration("2w"), Some(2 * 604_800_000));
        assert_eq!(parse_duration("90s"), Some(90_000));
        assert_eq!(parse_duration("5x"), None);
        assert_eq!(parse_duration(""), None);
    }

    #[test]
    fn parse_rfc3339() {
        assert_eq!(parse_rfc3339_to_ms("2025-01-01T00:00:00Z"), Some(1_735_689_600_000));
        assert_eq!(parse_rfc3339_to_ms("2025-01-01T00:00:00.250Z"), Some(1_735_689_600_250));
        assert_eq!(parse_rfc3339_to_ms("2025-01-01T03:00:00+03:00"), Some(1_735_689_600_000));
        assert_eq!(parse_rfc3339_to_ms("2025-01-01T00:00:00.25Z"), Some(1_735_689_600_250));
        assert_eq!(parse_rfc3339_to_ms("not a date"), None);
    }

    #[test]
    fn parse_time_flexible_units() {
        assert_eq!(parse_time_flexible(&serde_json::json!(1735689600)), Some(1_735_689_600_000));
        assert_eq!(parse_time_flexible(&serde_json::json!(1735689600000i64)), Some(1_735_689_600_000));
        assert_eq!(parse_time_flexible(&serde_json::json!("2025-01-01T00:00:00Z")), Some(1_735_689_600_000));
    }

    #[test]
    fn txn_stamp_shape() {
        let s = txn_stamp(1_766_071_800_000);
        assert_eq!(s.len(), 15);
        assert!(s.contains('-'));
    }
}
