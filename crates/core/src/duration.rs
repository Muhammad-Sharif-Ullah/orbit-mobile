//! Human durations: `500ms`, `10s`, `1.5s`, `5m`, `1h`, and plain numbers meaning milliseconds.

use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid duration {input:?}: use a number with a unit, like 500ms, 10s, 1.5s or 5m")]
pub struct DurationParseError {
    pub input: String,
}

/// Parse a duration. A bare number is milliseconds.
pub fn parse_duration(input: &str) -> Result<Duration, DurationParseError> {
    let err = || DurationParseError { input: input.to_string() };
    let s = input.trim();
    let split = s.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(s.len());
    let (num, unit) = s.split_at(split);
    let value: f64 = num.parse().map_err(|_| err())?;
    let ms = match unit.trim() {
        "" | "ms" => value,
        "s" | "sec" => value * 1_000.0,
        "m" | "min" => value * 60_000.0,
        "h" => value * 3_600_000.0,
        _ => return Err(err()),
    };
    if !ms.is_finite() || ms < 0.0 || ms > 1e12 {
        return Err(err());
    }
    // `as u64` on a finite, non-negative, bounded f64 is exact enough and cannot overflow.
    Ok(Duration::from_millis(ms.round() as u64))
}

/// Format for humans: `850ms`, `2.4s`, `3m 05s`.
pub fn format_duration(d: Duration) -> String {
    let ms = d.as_millis();
    if ms < 1_000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", d.as_secs_f64())
    } else {
        format!("{}m {:02}s", ms / 60_000, (ms % 60_000) / 1_000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_units() {
        assert_eq!(parse_duration("500ms").unwrap(), Duration::from_millis(500));
        assert_eq!(parse_duration("10s").unwrap(), Duration::from_secs(10));
        assert_eq!(parse_duration("1.5s").unwrap(), Duration::from_millis(1500));
        assert_eq!(parse_duration("5m").unwrap(), Duration::from_secs(300));
        assert_eq!(parse_duration("250").unwrap(), Duration::from_millis(250));
        assert_eq!(parse_duration(" 2 s ").unwrap(), Duration::from_secs(2));
    }

    #[test]
    fn rejects_garbage() {
        for bad in ["", "s", "10 parsecs", "-1s", "1e400s", "1.2.3s"] {
            assert!(parse_duration(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn formats() {
        assert_eq!(format_duration(Duration::from_millis(850)), "850ms");
        assert_eq!(format_duration(Duration::from_millis(2400)), "2.4s");
        assert_eq!(format_duration(Duration::from_secs(185)), "3m 05s");
    }
}
