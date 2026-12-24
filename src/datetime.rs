use super::Object;

#[cfg(feature = "chrono")]
mod chrono_impl {
    use crate::Object;
    use crate::datetime::{PdfOffset, date_literal, date_with_offset, normalize_datetime};
    use chrono::prelude::*;

    impl From<DateTime<FixedOffset>> for Object {
        fn from(date: DateTime<FixedOffset>) -> Self {
            date_with_offset(date.format("D:%Y%m%d%H%M%S%:z'").to_string())
        }
    }

    impl From<DateTime<Utc>> for Object {
        fn from(date: DateTime<Utc>) -> Self {
            date_literal(date.format("D:%Y%m%d%H%M%SZ").to_string())
        }
    }

    /// A PDF date states a fixed offset from UT and never a named zone
    /// (ISO 32000-1, 7.9.4), so this is the conversion that keeps what the
    /// file said. Re-expressing it in the machine's own zone is what the
    /// `chrono-clock` feature adds.
    impl TryFrom<super::DateTime> for DateTime<FixedOffset> {
        type Error = chrono::format::ParseError;

        fn try_from(value: super::DateTime) -> Result<DateTime<FixedOffset>, Self::Error> {
            let Some((datetime, offset)) = normalize_datetime(&value.0) else {
                return DateTime::parse_from_str(&value.0, "%Y%m%d%H%M%S%#z");
            };
            match offset {
                PdfOffset::Missing | PdfOffset::Utc => NaiveDateTime::parse_from_str(&datetime, "%Y%m%d%H%M%S")
                    .map(|date| FixedOffset::east_opt(0).unwrap().from_utc_datetime(&date)),
                PdfOffset::Fixed(offset) => DateTime::parse_from_str(&format!("{datetime}{offset}"), "%Y%m%d%H%M%S%#z"),
            }
        }
    }
}

/// The system-local conversions, kept apart from `chrono` because `Local`
/// exists only with chrono's `clock` feature — which brings `iana-time-zone`
/// and its per-platform chain. A PDF date never names a zone, so a consumer
/// that does not want the reading machine's offset applied to someone else's
/// document can have dates for `chrono` and `num-traits` alone.
#[cfg(feature = "chrono-clock")]
mod chrono_clock_impl {
    use crate::Object;
    use crate::datetime::date_with_offset;
    use chrono::prelude::*;

    impl From<DateTime<Local>> for Object {
        fn from(date: DateTime<Local>) -> Self {
            date_with_offset(date.format("D:%Y%m%d%H%M%S%:z'").to_string())
        }
    }

    impl TryFrom<super::DateTime> for DateTime<Local> {
        type Error = chrono::format::ParseError;

        fn try_from(value: super::DateTime) -> Result<DateTime<Local>, Self::Error> {
            DateTime::<FixedOffset>::try_from(value).map(|date| date.with_timezone(&Local))
        }
    }
}

#[cfg(feature = "jiff")]
mod jiff_impl {
    use crate::Object;
    use crate::datetime::{PdfOffset, date_literal, date_with_offset, normalize_datetime};
    use jiff::{Timestamp, ZonedDateTime};

    impl From<ZonedDateTime> for Object {
        fn from(date: ZonedDateTime) -> Self {
            date_with_offset(date.strftime("D:%Y%m%d%H%M%S%:z'").to_string())
        }
    }

    impl From<Timestamp> for Object {
        fn from(date: Timestamp) -> Self {
            date_literal(date.strftime("D:%Y%m%d%H%M%SZ").to_string())
        }
    }

    impl TryFrom<super::DateTime> for ZonedDateTime {
        type Error = jiff::Error;

        fn try_from(value: super::DateTime) -> Result<Self, Self::Error> {
            use jiff::civil::DateTime;

            let Some((datetime, offset)) = normalize_datetime(&value.0) else {
                return ZonedDateTime::strptime("%Y%m%d%H%M%S%#z", &value.0);
            };
            match offset {
                PdfOffset::Missing => DateTime::strptime("%Y%m%d%H%M%S", &datetime).and_then(|dt| dt.in_tz("GMT")),
                PdfOffset::Utc => DateTime::strptime("%Y%m%d%H%M%S", &datetime).and_then(|dt| dt.in_tz("UTC")),
                PdfOffset::Fixed(offset) => ZonedDateTime::strptime("%Y%m%d%H%M%S%#z", format!("{datetime}{offset}")),
            }
        }
    }
}

#[cfg(feature = "time")]
mod time_impl {
    use super::{PdfOffset, date_literal, normalize_datetime};
    use crate::Object;
    use time::{OffsetDateTime, PrimitiveDateTime};

    /// The naive datetime is taken to be UTC and rendered with the `Z` suffix
    /// (PDF 32000-1 §7.9.4) — the `time`-crate counterpart of the
    /// `chrono::DateTime<Utc>` and `jiff::Timestamp` impls above.
    ///
    /// (This replaces a `From<time::Time>` impl that never compiled — see
    /// issue #518: it referenced a nonexistent `FormatItem::StringLiteral`
    /// with a strftime pattern, and a bare time-of-day cannot form a valid
    /// PDF date anyway, which must start at the year.)
    impl From<PrimitiveDateTime> for Object {
        fn from(date: PrimitiveDateTime) -> Self {
            // D:%Y%m%d%H%M%SZ
            let format =
                time::format_description::parse_borrowed::<3>("D:[year][month][day][hour][minute][second]Z").unwrap();
            date_literal(date.format(&format).unwrap())
        }
    }

    impl From<OffsetDateTime> for Object {
        fn from(date: OffsetDateTime) -> Self {
            // The `time` crate spells PDF's offset separator directly (the
            // literal `'` in the format), so unlike chrono/jiff there is no
            // `:` to fix up and the bytes are already correct.
            let format = time::format_description::parse_borrowed::<3>(
                "D:[year][month][day][hour][minute][second][offset_hour sign:mandatory]'[offset_minute]'",
            )
            .unwrap();
            date_literal(date.format(&format).unwrap())
        }
    }

    /// WARNING: `tm_wday` (weekday), `tm_yday` (day index in year), `tm_isdst`
    /// (daylight saving time) and `tm_nsec` (nanoseconds of the date from 1970)
    /// are set to 0 since they aren't available in the PDF time format. They could,
    /// however, be calculated manually
    impl TryFrom<super::DateTime> for OffsetDateTime {
        type Error = time::Error;

        fn try_from(value: super::DateTime) -> Result<OffsetDateTime, Self::Error> {
            use time::PrimitiveDateTime;
            use time::format_description::parse_borrowed;

            let Some((datetime, offset)) = normalize_datetime(&value.0) else {
                let format = parse_borrowed::<3>(
                    "[year][month][day][hour][minute][second][offset_hour sign:mandatory][offset_minute]",
                )?;
                return Ok(OffsetDateTime::parse(&value.0, &format)?);
            };
            match offset {
                PdfOffset::Missing | PdfOffset::Utc => {
                    let format = parse_borrowed::<3>("[year][month][day][hour][minute][second]")?;
                    Ok(PrimitiveDateTime::parse(&datetime, &format)?.assume_utc())
                }
                PdfOffset::Fixed(offset) => {
                    let format = parse_borrowed::<3>(
                        "[year][month][day][hour][minute][second][offset_hour sign:mandatory][offset_minute]",
                    )?;
                    Ok(OffsetDateTime::parse(&format!("{datetime}{offset}"), &format)?)
                }
            }
        }
    }
}

#[cfg(any(feature = "chrono", feature = "jiff", feature = "time"))]
enum PdfOffset {
    Missing,
    Utc,
    Fixed(String),
}

/// Normalize a stripped PDF date string to `YYYYMMDDHHMMSS` plus its UT offset
/// (ISO 32000-1, 7.9.4). Missing date/time fields default to month/day 01 and
/// hour/minute/second 00; `Z00'` and `Z00'00'` map to UT; hour-only offsets
/// default their minutes to 00.
#[cfg(any(feature = "chrono", feature = "jiff", feature = "time"))]
fn normalize_datetime(raw: &str) -> Option<(String, PdfOffset)> {
    let (date_part, offset_part) = match raw.find(['+', '-', 'Z']) {
        Some(idx) => (&raw[..idx], &raw[idx..]),
        None => (raw, ""),
    };

    if !date_part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }

    let suffix = match date_part.len() {
        4 => "0101000000",
        6 => "01000000",
        8 => "000000",
        10 => "0000",
        12 => "00",
        14 => "",
        _ => return None,
    };

    let offset = match offset_part {
        "" => PdfOffset::Missing,
        "Z" | "Z00" | "Z0000" => PdfOffset::Utc,
        _ => {
            // Numeric offsets require a full date so `YYYY-MM` is not read as an ISO prefix.
            if date_part.len() < 8 {
                return None;
            }
            let (sign, digits) = offset_part.split_at(1);
            if !matches!(sign, "+" | "-") || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            match digits.len() {
                2 => PdfOffset::Fixed(format!("{sign}{digits}00")),
                4 => PdfOffset::Fixed(offset_part.to_string()),
                _ => return None,
            }
        }
    };

    Some((format!("{date_part}{suffix}"), offset))
}

/// A PDF date carrying a fixed UTC offset: `D:YYYYMMDDHHMMSS+HH'mm'`
/// (ISO 32000-1, 7.9.4). The offset uses an apostrophe where the common
/// `%z`/`%:z` conventions use a colon, so the raw formatted bytes need
/// fixing up.
#[cfg(any(feature = "chrono", feature = "jiff"))]
fn date_with_offset(text: String) -> Object {
    let mut bytes = text.into_bytes();
    convert_utc_offset(&mut bytes);
    Object::string_literal(bytes)
}

/// Wrap date text that is already in PDF form. Use this for a date at UTC
/// (`D:YYYYMMDDHHMMSSZ`) and for the `time` crate's offset form, which spells
/// the `'` separator itself; only [`date_with_offset`] needs the fixup.
#[cfg(any(feature = "chrono", feature = "jiff", feature = "time"))]
fn date_literal(text: String) -> Object {
    Object::string_literal(text)
}

// Find the last `:` and turn it into an `'` to account for PDF weirdness
#[allow(dead_code)]
fn convert_utc_offset(bytes: &mut [u8]) {
    let mut index = bytes.len();
    while let Some(last) = bytes[..index].last_mut() {
        if *last == b':' {
            *last = b'\'';
            break;
        }
        index -= 1;
    }
}

#[derive(Clone, Debug)]
pub struct DateTime(String);

impl Object {
    // Parses the `D`, `:` and `\` out of a `Object::String` to parse the date time
    fn datetime_string(&self) -> Option<String> {
        if let Object::String(bytes, _) = self {
            String::from_utf8(bytes.iter().filter(|b| !b"D:'".contains(b)).cloned().collect()).ok()
        } else {
            None
        }
    }

    pub fn as_datetime(&self) -> Option<DateTime> {
        self.datetime_string().map(DateTime)
    }
}

impl DateTime {
    /// The date's characters with `D`, `:` and `'` removed.
    ///
    /// Every typed conversion of this value needs a date backend — `chrono`,
    /// `jiff` or `time` — but [`Object::as_datetime`] itself needs none. A
    /// build that enables no backend could therefore obtain a `DateTime` and
    /// have no way to read it. This is that way.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[test]
fn a_datetime_is_readable_without_a_backend() {
    let text = Object::string_literal("D:20260710143000+02'00'");
    // The `D`, `:` and apostrophes are filtered out on the way in; the
    // relation sign survives, because it is what the offset means.
    assert_eq!(text.as_datetime().unwrap().as_str(), "20260710143000+0200");
    assert!(Object::Integer(20260710).as_datetime().is_none());
}

#[cfg(feature = "chrono")]
#[test]
fn parse_datetime_fixed_offset_keeps_the_offset_the_file_stated() {
    use chrono::prelude::*;

    let text = Object::string_literal("D:20260710143000+02'00'");
    let date: DateTime<FixedOffset> = text.as_datetime().unwrap().try_into().unwrap();
    // Not shifted into UTC, and not into the reading machine's zone either.
    assert_eq!(date.offset().local_minus_utc(), 2 * 3600);
    assert_eq!(date.hour(), 14);
    // And it round-trips back to the same text.
    let back: Object = date.into();
    assert_eq!(back, Object::string_literal("D:20260710143000+02'00'"));
}

#[cfg(feature = "chrono")]
#[test]
fn parse_datetime_fixed_offset_round_trip() {
    use chrono::prelude::*;

    // A fixed instant: `Utc::now` needs chrono's `clock` feature, which this row lacks.
    let time = FixedOffset::east_opt(-5 * 3600 - 30 * 60)
        .unwrap()
        .with_ymd_and_hms(2026, 7, 10, 14, 30, 0)
        .unwrap();
    let text: Object = time.into();
    let time2: Option<DateTime<FixedOffset>> = text.as_datetime().and_then(|dt| dt.try_into().ok());
    assert_eq!(time2, Some(time));
}

#[cfg(feature = "chrono-clock")]
#[test]
fn parse_datetime_local() {
    use chrono::prelude::*;

    let time = Local::now().with_nanosecond(0).unwrap();
    let text: Object = time.into();
    let time2: Option<DateTime<Local>> = text.as_datetime().and_then(|dt| dt.try_into().ok());
    assert_eq!(time2, Some(time));
}

#[cfg(feature = "chrono")]
#[test]
fn parse_datetime_utc() {
    use chrono::prelude::*;

    let time = Utc.with_ymd_and_hms(2026, 7, 10, 14, 30, 0).unwrap();
    let text: Object = time.into();
    let time2: Option<DateTime<FixedOffset>> = text.as_datetime().and_then(|dt| dt.try_into().ok());
    assert_eq!(time2, Some(time.fixed_offset()));
}

#[cfg(feature = "jiff")]
#[test]
fn parse_zoned() {
    use jiff::ZonedDateTime;

    let time = ZonedDateTime::now().with().subsec_nanosecond(0).build().unwrap();
    let text: Object = time.clone().into();
    let time2: Option<ZonedDateTime> = text.as_datetime().and_then(|dt| dt.try_into().ok());
    assert_eq!(time2, Some(time));
}

#[cfg(feature = "jiff")]
#[test]
fn parse_timestamp() {
    use jiff::ZonedDateTime;

    let time = ZonedDateTime::now().with().subsec_nanosecond(0).build().unwrap();
    let text: Object = time.timestamp().into();
    let time2: Option<ZonedDateTime> = text.as_datetime().and_then(|dt| dt.try_into().ok());
    assert_eq!(time2, Some(time));
}

#[cfg(feature = "chrono")]
#[test]
fn parse_datetime_seconds_missing_chrono() {
    use chrono::prelude::*;

    // this is the example from the PDF reference, version 1.7, chapter 3.8.3
    let text = Object::string_literal("D:199812231952-08'00'");
    let dt: Option<DateTime<FixedOffset>> = text.as_datetime().and_then(|dt| dt.try_into().ok());
    assert!(dt.is_some());
}

#[cfg(feature = "chrono")]
#[test]
fn parse_datetime_time_missing_chrono() {
    use chrono::prelude::*;

    let text = Object::string_literal("D:20040229");
    let dt: Option<DateTime<FixedOffset>> = text.as_datetime().and_then(|dt| dt.try_into().ok());
    assert!(dt.is_some());
}

#[cfg(feature = "jiff")]
#[test]
fn parse_datetime_seconds_missing_jiff() {
    use jiff::ZonedDateTime;

    // this is the example from the PDF reference, version 1.7, chapter 3.8.3
    let text = Object::string_literal("D:199812231952-08'00'");
    let dt: Option<ZonedDateTime> = text.as_datetime().and_then(|dt| dt.try_into().ok());
    assert!(dt.is_some());
}

#[cfg(feature = "jiff")]
#[test]
fn parse_datetime_time_missing_jiff() {
    use jiff::ZonedDateTime;

    let text = Object::string_literal("D:20040229");
    let dt: Option<ZonedDateTime> = text.as_datetime().and_then(|dt| dt.try_into().ok());
    assert!(dt.is_some());
}

#[cfg(feature = "time")]
#[test]
fn format_primitive_datetime_as_utc() {
    use time::{Date, Month, PrimitiveDateTime, Time};

    // The example date from the PDF reference (1.7, §3.8.3), as a naive
    // datetime: it must serialize with the year first and the `Z` suffix.
    let date = Date::from_calendar_date(1998, Month::December, 23).unwrap();
    let time = Time::from_hms(19, 52, 0).unwrap();
    let text: Object = PrimitiveDateTime::new(date, time).into();
    match &text {
        Object::String(bytes, _) => assert_eq!(bytes.as_slice(), b"D:19981223195200Z"),
        other => panic!("expected a string literal, got {other:?}"),
    }
}

#[cfg(feature = "time")]
#[test]
fn parse_datetime() {
    use time::OffsetDateTime;

    let time = OffsetDateTime::now_utc();

    let text: Object = time.into();
    let time2: OffsetDateTime = text.as_datetime().unwrap().try_into().unwrap();

    assert_eq!(time2.date(), time.date());

    // Ignore nanoseconds
    // - not important in the date parsing
    assert_eq!(time2.time().hour(), time.time().hour());
    assert_eq!(time2.time().minute(), time.time().minute());
    assert_eq!(time2.time().second(), time.time().second());
}

#[cfg(feature = "time")]
#[test]
fn parse_datetime_utc_time() {
    use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time};

    // The `Z` form written by `From<PrimitiveDateTime>` must parse back.
    let date = Date::from_calendar_date(1998, Month::December, 23).unwrap();
    let time = PrimitiveDateTime::new(date, Time::from_hms(19, 52, 0).unwrap());
    let text: Object = time.into();
    let time2: Option<OffsetDateTime> = text.as_datetime().and_then(|dt| dt.try_into().ok());
    assert_eq!(time2, Some(time.assume_utc()));
}

#[cfg(feature = "time")]
#[test]
fn parse_datetime_seconds_missing_time() {
    use time::{OffsetDateTime, UtcOffset};

    // this is the example from the PDF reference, version 1.7, chapter 3.8.3
    let text = Object::string_literal("D:199812231952-08'00'");
    let dt: OffsetDateTime = text.as_datetime().unwrap().try_into().unwrap();
    assert_eq!((dt.hour(), dt.minute(), dt.second()), (19, 52, 0));
    assert_eq!(dt.offset(), UtcOffset::from_hms(-8, 0, 0).unwrap());
}

#[cfg(feature = "time")]
#[test]
fn parse_datetime_time_missing_time() {
    use time::{Date, Month, OffsetDateTime};

    let text = Object::string_literal("D:20040229");
    let dt: OffsetDateTime = text.as_datetime().unwrap().try_into().unwrap();
    let date = Date::from_calendar_date(2004, Month::February, 29).unwrap();
    assert_eq!(dt, date.midnight().assume_utc());
}

/// A date without the UT offset is read as GMT, as a date without a time of day
/// already is. Producers often leave the offset out.
#[cfg(feature = "chrono")]
#[test]
fn parse_datetime_offset_missing_chrono() {
    use chrono::prelude::*;

    let expected = Utc.with_ymd_and_hms(2024, 1, 15, 12, 30, 45).unwrap().fixed_offset();
    let text = Object::string_literal("D:20240115123045");
    let dt: Option<DateTime<FixedOffset>> = text.as_datetime().and_then(|dt| dt.try_into().ok());
    assert_eq!(dt, Some(expected));

    let expected = Utc.with_ymd_and_hms(2024, 1, 15, 12, 30, 0).unwrap().fixed_offset();
    let text = Object::string_literal("D:202401151230");
    let dt: Option<DateTime<FixedOffset>> = text.as_datetime().and_then(|dt| dt.try_into().ok());
    assert_eq!(dt, Some(expected));
}

#[cfg(feature = "jiff")]
#[test]
fn parse_datetime_offset_missing_jiff() {
    use jiff::{Timestamp, ZonedDateTime};

    let text = Object::string_literal("D:20240115123045");
    let dt: Option<ZonedDateTime> = text.as_datetime().and_then(|dt| dt.try_into().ok());
    let expected: Timestamp = "2024-01-15T12:30:45Z".parse().unwrap();
    assert_eq!(dt.map(|dt| dt.timestamp()), Some(expected));

    let text = Object::string_literal("D:202401151230");
    let dt: Option<ZonedDateTime> = text.as_datetime().and_then(|dt| dt.try_into().ok());
    let expected: Timestamp = "2024-01-15T12:30:00Z".parse().unwrap();
    assert_eq!(dt.map(|dt| dt.timestamp()), Some(expected));
}

#[cfg(feature = "time")]
#[test]
fn parse_datetime_offset_missing_time() {
    use time::{Date, Month, OffsetDateTime, Time};

    let date = Date::from_calendar_date(2024, Month::January, 15).unwrap();

    let text = Object::string_literal("D:20240115123045");
    let dt: Option<OffsetDateTime> = text.as_datetime().and_then(|dt| dt.try_into().ok());
    let expected = date.with_time(Time::from_hms(12, 30, 45).unwrap()).assume_utc();
    assert_eq!(dt, Some(expected));

    let text = Object::string_literal("D:202401151230");
    let dt: Option<OffsetDateTime> = text.as_datetime().and_then(|dt| dt.try_into().ok());
    let expected = date.with_time(Time::from_hms(12, 30, 0).unwrap()).assume_utc();
    assert_eq!(dt, Some(expected));
}

#[cfg(all(test, any(feature = "chrono", feature = "jiff", feature = "time")))]
const INVALID_DATETIME_VARIANTS: &[&str] = &[
    "D:20240115123045Z05'00'",
    "2024-05",
    "D:20240115123045+020",
    "D:2024-05",
    "D:2024+02'",
];

#[cfg(feature = "chrono")]
#[test]
fn parse_datetime_iso_variants_chrono() {
    use chrono::prelude::*;

    let cases: &[(&str, DateTime<FixedOffset>)] = &[
        (
            "D:20240115123045Z00'00'",
            Utc.with_ymd_and_hms(2024, 1, 15, 12, 30, 45).unwrap().fixed_offset(),
        ),
        (
            "D:20240115123045Z00'",
            Utc.with_ymd_and_hms(2024, 1, 15, 12, 30, 45).unwrap().fixed_offset(),
        ),
        (
            "D:20240115123045+02'",
            FixedOffset::east_opt(2 * 3600)
                .unwrap()
                .with_ymd_and_hms(2024, 1, 15, 12, 30, 45)
                .unwrap(),
        ),
        (
            "D:20240115123045-05",
            FixedOffset::west_opt(5 * 3600)
                .unwrap()
                .with_ymd_and_hms(2024, 1, 15, 12, 30, 45)
                .unwrap(),
        ),
        (
            "D:2024",
            Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap().fixed_offset(),
        ),
        (
            "D:202405",
            Utc.with_ymd_and_hms(2024, 5, 1, 0, 0, 0).unwrap().fixed_offset(),
        ),
        (
            "D:2024051512",
            Utc.with_ymd_and_hms(2024, 5, 15, 12, 0, 0).unwrap().fixed_offset(),
        ),
        (
            "D:2024051512+02'00'",
            FixedOffset::east_opt(2 * 3600)
                .unwrap()
                .with_ymd_and_hms(2024, 5, 15, 12, 0, 0)
                .unwrap(),
        ),
        (
            "D:20240101Z",
            Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap().fixed_offset(),
        ),
        (
            "D:20240101+02'00'",
            FixedOffset::east_opt(2 * 3600)
                .unwrap()
                .with_ymd_and_hms(2024, 1, 1, 0, 0, 0)
                .unwrap(),
        ),
    ];
    for &(raw, expected) in cases {
        let dt: Option<DateTime<FixedOffset>> = Object::string_literal(raw)
            .as_datetime()
            .and_then(|dt| dt.try_into().ok());
        assert_eq!(dt, Some(expected), "{raw}");
    }

    for &invalid in INVALID_DATETIME_VARIANTS {
        let dt: Result<DateTime<FixedOffset>, _> = Object::string_literal(invalid).as_datetime().unwrap().try_into();
        assert!(dt.is_err(), "{invalid}");
    }
}

#[cfg(feature = "jiff")]
#[test]
fn parse_datetime_iso_variants_jiff() {
    use jiff::{Timestamp, ZonedDateTime};

    let cases: &[(&str, &str)] = &[
        ("D:20240115123045Z00'00'", "2024-01-15T12:30:45Z"),
        ("D:20240115123045Z00'", "2024-01-15T12:30:45Z"),
        ("D:20240115123045+02'", "2024-01-15T10:30:45Z"),
        ("D:20240115123045-05", "2024-01-15T17:30:45Z"),
        ("D:2024", "2024-01-01T00:00:00Z"),
        ("D:202405", "2024-05-01T00:00:00Z"),
        ("D:2024051512", "2024-05-15T12:00:00Z"),
        ("D:2024051512+02'00'", "2024-05-15T10:00:00Z"),
        ("D:20240101Z", "2024-01-01T00:00:00Z"),
        ("D:20240101+02'00'", "2023-12-31T22:00:00Z"),
    ];
    for &(raw, expected_ts) in cases {
        let dt: ZonedDateTime = Object::string_literal(raw).as_datetime().unwrap().try_into().unwrap();
        let expected: Timestamp = expected_ts.parse().unwrap();
        assert_eq!(dt.timestamp(), expected, "{raw}");
    }

    for &invalid in INVALID_DATETIME_VARIANTS {
        let dt: Result<ZonedDateTime, _> = Object::string_literal(invalid).as_datetime().unwrap().try_into();
        assert!(dt.is_err(), "{invalid}");
    }
}

#[cfg(feature = "time")]
#[test]
fn parse_datetime_iso_variants_time() {
    use time::{Date, Month, OffsetDateTime, Time, UtcOffset};

    let d0 = Date::from_calendar_date(2024, Month::January, 1).unwrap();
    let d1 = Date::from_calendar_date(2024, Month::January, 15).unwrap();
    let t1 = Time::from_hms(12, 30, 45).unwrap();
    let d2 = Date::from_calendar_date(2024, Month::May, 15).unwrap();

    let cases: &[(&str, OffsetDateTime)] = &[
        ("D:20240115123045Z00'00'", d1.with_time(t1).assume_utc()),
        ("D:20240115123045Z00'", d1.with_time(t1).assume_utc()),
        (
            "D:20240115123045+02'",
            d1.with_time(t1).assume_offset(UtcOffset::from_hms(2, 0, 0).unwrap()),
        ),
        (
            "D:20240115123045-05",
            d1.with_time(t1).assume_offset(UtcOffset::from_hms(-5, 0, 0).unwrap()),
        ),
        ("D:2024", d0.midnight().assume_utc()),
        (
            "D:202405",
            Date::from_calendar_date(2024, Month::May, 1)
                .unwrap()
                .midnight()
                .assume_utc(),
        ),
        (
            "D:2024051512",
            d2.with_time(Time::from_hms(12, 0, 0).unwrap()).assume_utc(),
        ),
        (
            "D:2024051512+02'00'",
            d2.with_time(Time::from_hms(12, 0, 0).unwrap())
                .assume_offset(UtcOffset::from_hms(2, 0, 0).unwrap()),
        ),
        ("D:20240101Z", d0.midnight().assume_utc()),
        (
            "D:20240101+02'00'",
            d0.midnight().assume_offset(UtcOffset::from_hms(2, 0, 0).unwrap()),
        ),
    ];
    for &(raw, expected) in cases {
        let dt: OffsetDateTime = Object::string_literal(raw).as_datetime().unwrap().try_into().unwrap();
        assert_eq!(dt, expected, "{raw}");
    }

    for &invalid in INVALID_DATETIME_VARIANTS {
        let dt: Result<OffsetDateTime, _> = Object::string_literal(invalid).as_datetime().unwrap().try_into();
        assert!(dt.is_err(), "{invalid}");
    }
}
