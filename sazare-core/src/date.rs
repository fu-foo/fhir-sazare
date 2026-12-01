//! FHIR date / dateTime values as time ranges.

use chrono::{DateTime, NaiveDate, TimeZone, Utc};

/// Parse a FHIR date/dateTime string into a half-open epoch-**microsecond**
/// range `[start, end)` that reflects the value's precision ("The limits
/// implied by the precision of the value", search.html): a year spans a year,
/// a date a day, a whole-second dateTime one second, and a fraction as many
/// digits as are written (`.5` a tenth of a second, `.123` a millisecond, six
/// or more a microsecond, the finest the index keeps). An instant is a point:
/// [`instant_as_point`] writes it to the microsecond. Returns `None` if the
/// value cannot be parsed.
pub fn fhir_date_range(value: &str) -> Option<(i64, i64)> {
    let v = value.trim();
    if v.contains('T') {
        // dateTime — require a timezone per FHIR; try RFC3339, then assume UTC.
        // Minute precision (`YYYY-MM-DDThh:mm`, no seconds) is a valid FHIR
        // dateTime and spans one minute.
        if let Ok(dt) = DateTime::parse_from_rfc3339(v) {
            let start = dt.with_timezone(&Utc).timestamp_micros();
            return Some((start, start + fraction_width(v)));
        }
        if let Ok(n) = chrono::NaiveDateTime::parse_from_str(v, "%Y-%m-%dT%H:%M:%S") {
            let start = Utc.from_utc_datetime(&n).timestamp_micros();
            return Some((start, start + 1_000_000));
        }
        // Minute precision, with or without a trailing `Z` (offset forms at
        // minute precision are uncommon and left unparsed).
        let naive = v.trim_end_matches('Z');
        if let Ok(n) = chrono::NaiveDateTime::parse_from_str(naive, "%Y-%m-%dT%H:%M") {
            let start = Utc.from_utc_datetime(&n).timestamp_micros();
            return Some((start, start + 60_000_000));
        }
        return None;
    }
    // A date is ASCII digits with `-` between the parts: anything else isn't
    // one (and slicing by bytes below is then safe).
    let shape_ok = v.is_ascii()
        && v.bytes().enumerate().all(|(i, b)| if i == 4 || i == 7 { b == b'-' } else { b.is_ascii_digit() });
    if !shape_ok {
        return None;
    }
    match v.len() {
        4 => {
            let year: i32 = v.parse().ok()?;
            let start = Utc.with_ymd_and_hms(year, 1, 1, 0, 0, 0).single()?;
            let end = Utc.with_ymd_and_hms(year + 1, 1, 1, 0, 0, 0).single()?;
            Some((start.timestamp_micros(), end.timestamp_micros()))
        }
        7 => {
            let year: i32 = v[0..4].parse().ok()?;
            let month: u32 = v[5..7].parse().ok()?;
            let start = Utc.with_ymd_and_hms(year, month, 1, 0, 0, 0).single()?;
            let (ny, nm) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
            let end = Utc.with_ymd_and_hms(ny, nm, 1, 0, 0, 0).single()?;
            Some((start.timestamp_micros(), end.timestamp_micros()))
        }
        10 => {
            let d = NaiveDate::parse_from_str(v, "%Y-%m-%d").ok()?;
            let start = Utc.from_utc_datetime(&d.and_hms_opt(0, 0, 0)?);
            let end = start + chrono::Duration::days(1);
            Some((start.timestamp_micros(), end.timestamp_micros()))
        }
        _ => None,
    }
}

/// Now, as an instant written with the host's time-zone offset
/// (`2026-01-01T08:30:00.123456+09:00`), to the microsecond: every instant
/// sazare writes (`meta.lastUpdated`, an export's `transactionTime`). The
/// point in time is the same written in any zone; written in the host's, a
/// search by date without a zone (`_lastUpdated=2026-01-01`), compared with
/// the value as written, finds it on the local day — written in UTC, a
/// morning update in Japan, an evening one in America, was the day before or
/// after. A host on UTC (a container without `TZ`) writes `+00:00`.
pub fn now_instant() -> String {
    chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, false)
}

/// The width of a time's last digit in microseconds: a second without a
/// fraction, else 10^(6 - digits), at least 1.
fn fraction_width(v: &str) -> i64 {
    let Some((_, frac)) = v.split_once('.') else { return 1_000_000 };
    let digits = frac.bytes().take_while(u8::is_ascii_digit).count() as u32;
    10i64.pow(6u32.saturating_sub(digits))
}

/// An instant as a point: "an interval with an effective width of 0"
/// (search.html), written to the microsecond (`2013-01-14T10:00:00Z` →
/// `2013-01-14T10:00:00.000000Z`) so its range is the finest there is. `None`
/// for a value that isn't a time with seconds.
pub fn instant_as_point(value: &str) -> Option<String> {
    let v = value.trim();
    let (date, time) = v.split_once('T')?;
    let zone_at = time.find(['Z', '+', '-']).unwrap_or(time.len());
    let (clock, zone) = time.split_at(zone_at);
    let (hms, frac) = clock.split_once('.').unwrap_or((clock, ""));
    if hms.len() != 8 || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let frac = if frac.len() >= 6 { frac.to_string() } else { format!("{frac:0<6}") };
    Some(format!("{date}T{hms}.{frac}{zone}"))
}

/// Whether a date value carries a time zone: a time with `Z` or an offset.
/// A date, or a time written without one, doesn't.
pub fn has_zone(value: &str) -> bool {
    let v = value.trim();
    v.split_once('T').is_some_and(|(_, time)| time.ends_with('Z') || time.contains(['+', '-']))
}

/// The value's range by the date and time **as written**, its zone dropped:
/// `2026-01-01T08:00:00+09:00` spans the second of 08:00 on 2026-01-01, as
/// `2026-01-01T08:00:00` would (search.html: "Dates do not have time zones,
/// and time zones should not be considered"). A value without a zone: as
/// [`fhir_date_range`]. A search value without a zone is compared with this.
pub fn fhir_date_range_as_written(value: &str) -> Option<(i64, i64)> {
    let v = value.trim();
    if !has_zone(v) {
        return fhir_date_range(v);
    }
    // Parse with its zone first: what isn't a date with one isn't one without.
    fhir_date_range(v)?;
    let (date, time) = v.split_once('T')?;
    let local = time.strip_suffix('Z').unwrap_or_else(|| &time[..time.rfind(['+', '-']).unwrap_or(time.len())]);
    fhir_date_range(&format!("{date}T{local}Z"))
}

#[cfg(test)]
mod tests {
    use super::{fhir_date_range, fhir_date_range_as_written, has_zone, instant_as_point};

    /// A fraction spans its last digit; an instant is a point (one
    /// microsecond).
    /// `now_instant` is a valid instant, to the microsecond, with an offset
    /// (never `Z`, so a reader sees the host's zone).
    #[test]
    fn now_is_an_instant_with_the_hosts_offset() {
        let now = super::now_instant();
        let re = regex::Regex::new(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{6}[+-]\d{2}:\d{2}$").unwrap();
        assert!(re.is_match(&now), "{now}");
        assert_eq!(fhir_date_range(&now).map(|(a, b)| b - a), Some(1));
    }

    #[test]
    fn precision_of_a_fraction_and_an_instant() {
        let width = |v| fhir_date_range(v).map(|(a, b)| b - a);
        assert_eq!(width("2013-01-14T10:00:00Z"), Some(1_000_000));
        assert_eq!(width("2013-01-14T10:00:00.5Z"), Some(100_000));
        assert_eq!(width("2013-01-14T10:00:00.55Z"), Some(10_000));
        assert_eq!(width("2013-01-14T10:00:00.123+09:00"), Some(1_000));
        assert_eq!(width("2013-01-14T10:00:00.123456Z"), Some(1));
        assert_eq!(width("2013-01-14T10:00:00.1234567Z"), Some(1));
        assert_eq!(fhir_date_range("2013-01-14T10:00:00.55Z").map(|r| r.0), fhir_date_range("2013-01-14T10:00:00.550Z").map(|r| r.0));
        assert_eq!(instant_as_point("2013-01-14T10:00:00Z").as_deref(), Some("2013-01-14T10:00:00.000000Z"));
        assert_eq!(instant_as_point("2013-01-14T10:00:00.5+09:00").as_deref(), Some("2013-01-14T10:00:00.500000+09:00"));
        assert_eq!(instant_as_point("2013-01-14T10:00:00.1234567Z").as_deref(), Some("2013-01-14T10:00:00.1234567Z"));
        assert_eq!(width(&instant_as_point("2013-01-14T10:00:00-05:00").unwrap()), Some(1));
        assert_eq!(instant_as_point("2013-01-14"), None);
        assert_eq!(instant_as_point("2013-01-14T10:00Z"), None);
    }

    /// As written: the zone dropped, the precision kept; without a zone, the
    /// same range.
    #[test]
    fn as_written() {
        let r = |v| fhir_date_range(v).unwrap();
        assert_eq!(fhir_date_range_as_written("2026-01-01T08:00:00+09:00"), Some(r("2026-01-01T08:00:00Z")));
        assert_eq!(fhir_date_range_as_written("1931-01-01T23:30:00-05:00"), Some(r("1931-01-01T23:30:00Z")));
        assert_eq!(fhir_date_range_as_written("2026-01-01T08:00:00.123+09:00"), Some(r("2026-01-01T08:00:00.123Z")));
        assert_eq!(fhir_date_range_as_written("2026-01-01T08:00:00Z"), Some(r("2026-01-01T08:00:00Z")));
        for v in ["2026", "2026-01", "2026-01-01", "2026-01-01T08:00:00", "2026-01-01T08:00"] {
            assert_eq!(fhir_date_range_as_written(v), fhir_date_range(v), "{v}");
            assert!(!has_zone(v), "{v}");
        }
        for v in ["2026-01-01T08:00:00Z", "2026-01-01T08:00:00+09:00", "2026-01-01T08:00:00-05:00"] {
            assert!(has_zone(v), "{v}");
        }
        assert_eq!(fhir_date_range_as_written("2026-01-01T08:00:00+9"), None);
    }

    #[test]
    fn dates_and_not_dates() {
        for ok in ["2024", "2024-06", "2024-06-15", "2024-06-15T10:00:00Z", "2024-06-15T10:00:00+09:00", "2024-06-15T10:00"] {
            assert!(fhir_date_range(ok).is_some(), "{ok}");
        }
        // Not dates, and none panics (2024é1 is 7 bytes: slicing it by bytes would).
        for bad in ["2024X06", "2024é1", "2024年1", "20x4", "2024-6", "2024-06-1", "2024-13", "2024-02-30", "", "abcd-ef"] {
            assert!(fhir_date_range(bad).is_none(), "{bad}");
        }
    }
}
