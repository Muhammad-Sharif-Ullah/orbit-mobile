//! Saved runs carry the time in UTC; people read it in their own.

use jiff::Timestamp;
use jiff::tz::TimeZone;

/// "31 Dec 09:33" on this computer's clock.
pub fn local(utc: &str) -> String {
    in_zone(utc, TimeZone::system())
}

fn in_zone(utc: &str, zone: TimeZone) -> String {
    match utc.parse::<Timestamp>() {
        Ok(t) => t.to_zoned(zone).strftime("%-d %b %H:%M").to_string(),
        // Better the time as it is written than none.
        Err(_) => utc.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_is_shown_on_the_local_clock() {
        let dhaka = TimeZone::fixed(jiff::tz::offset(6));
        assert_eq!(in_zone("2026-12-31T21:05:09Z", dhaka.clone()), "1 Jan 03:05");
        assert_eq!(in_zone("2026-12-31T09:33:00.250Z", TimeZone::UTC), "31 Dec 09:33");
        assert_eq!(in_zone("yesterday", dhaka), "yesterday");
    }
}
