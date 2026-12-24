use chrono::{
    DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, Offset, TimeZone, Timelike,
    Utc,
};
use chrono_tz::Tz;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Error, MAX_AUTO_BUCKETS, MAX_BUCKETS, Result};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TimeRange {
    #[serde(rename = "last_15m")]
    Last15m,
    #[serde(rename = "last_1h")]
    Last1h,
    #[serde(rename = "last_6h")]
    Last6h,
    #[serde(rename = "last_24h")]
    Last24h,
    #[default]
    #[serde(rename = "last_7d")]
    Last7d,
    #[serde(rename = "last_30d")]
    Last30d,
    #[serde(rename = "last_90d")]
    Last90d,
    Today,
    ThisWeek,
    ThisMonth,
    ThisYear,
    Custom {
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    },
}

impl TimeRange {
    pub fn is_relative(&self) -> bool {
        !matches!(self, Self::Custom { .. })
    }

    pub fn from_preset(preset: &str) -> Option<Self> {
        Some(match preset {
            "last_15m" => Self::Last15m,
            "last_1h" => Self::Last1h,
            "last_6h" => Self::Last6h,
            "last_24h" => Self::Last24h,
            "last_7d" => Self::Last7d,
            "last_30d" => Self::Last30d,
            "last_90d" => Self::Last90d,
            "today" => Self::Today,
            "this_week" => Self::ThisWeek,
            "this_month" => Self::ThisMonth,
            "this_year" => Self::ThisYear,
            _ => return None,
        })
    }

    pub fn preset_key(&self) -> &'static str {
        match self {
            Self::Last15m => "last_15m",
            Self::Last1h => "last_1h",
            Self::Last6h => "last_6h",
            Self::Last24h => "last_24h",
            Self::Last7d => "last_7d",
            Self::Last30d => "last_30d",
            Self::Last90d => "last_90d",
            Self::Today => "today",
            Self::ThisWeek => "this_week",
            Self::ThisMonth => "this_month",
            Self::ThisYear => "this_year",
            Self::Custom { .. } => "custom",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BucketSize {
    #[default]
    Auto,
    Minute,
    Hour,
    Day,
    Week,
    Month,
}

impl BucketSize {
    pub const FIXED: [Self; 5] = [Self::Minute, Self::Hour, Self::Day, Self::Week, Self::Month];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Minute => "minute",
            Self::Hour => "hour",
            Self::Day => "day",
            Self::Week => "week",
            Self::Month => "month",
        }
    }
}

/// Half-open `[start, end)` UTC instant range resolved once per refresh.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ResolvedRange {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub time_zone: String,
    pub start_date: NaiveDate,
    pub end_date_exclusive: NaiveDate,
}

/// One bucket spanning `[start, end)` in UTC, with its local label and date range.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TimeBucket {
    pub index: usize,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub local_start: String,
    pub local_end: String,
    pub start_date: String,
    pub end_date_exclusive: String,
    pub label: String,
}

/// A contiguous UTC interval where the timezone keeps a constant offset from UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OffsetSegment {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub offset_seconds: i32,
}

pub fn parse_timezone(name: Option<&str>) -> Result<Tz> {
    match name.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(Tz::UTC),
        Some(value) => value
            .parse::<Tz>()
            .map_err(|_| Error::Invalid(format!("unknown time zone `{value}`"))),
    }
}

/// Round a timestamp down to a 10-second boundary so concurrent viewers share results.
pub fn round_down_10s(now: DateTime<Utc>) -> DateTime<Utc> {
    let secs = now.timestamp().div_euclid(10) * 10;
    Utc.timestamp_opt(secs, 0)
        .single()
        .expect("rounded timestamp stays in range")
}

/// Convert a local `NaiveDateTime` to UTC, choosing the earlier instant for ambiguous
/// fall-back times and the first valid instant after a spring-forward gap.
pub fn local_to_utc(tz: Tz, local: NaiveDateTime) -> DateTime<Utc> {
    match tz.from_local_datetime(&local) {
        chrono::LocalResult::Single(dt) => dt.with_timezone(&Utc),
        chrono::LocalResult::Ambiguous(first, _) => first.with_timezone(&Utc),
        chrono::LocalResult::None => {
            // Walk forward up to 3 hours to find the first valid instant after a DST gap.
            for minutes in 1..=180 {
                let candidate = local + Duration::minutes(minutes);
                if let chrono::LocalResult::Single(dt) = tz.from_local_datetime(&candidate) {
                    return dt.with_timezone(&Utc);
                }
            }
            tz.from_utc_datetime(&local).with_timezone(&Utc)
        }
    }
}

fn start_of_day(tz: Tz, date: NaiveDate) -> DateTime<Utc> {
    local_to_utc(tz, date.and_time(NaiveTime::MIN))
}

fn next_month(date: NaiveDate) -> Result<NaiveDate> {
    let (year, month) = if date.month() == 12 {
        (date.year() + 1, 1)
    } else {
        (date.year(), date.month() + 1)
    };
    NaiveDate::from_ymd_opt(year, month, 1)
        .ok_or_else(|| Error::Invalid("date range exceeds supported calendar bounds".into()))
}

fn next_year(date: NaiveDate) -> Result<NaiveDate> {
    NaiveDate::from_ymd_opt(date.year() + 1, 1, 1)
        .ok_or_else(|| Error::Invalid("date range exceeds supported calendar bounds".into()))
}

pub fn resolve_range(
    range: &TimeRange,
    tz: Tz,
    now: DateTime<Utc>,
    round_relative: bool,
) -> Result<ResolvedRange> {
    let anchor = if round_relative && range.is_relative() {
        round_down_10s(now)
    } else {
        now
    };
    let local_now = anchor.with_timezone(&tz);
    let today = local_now.date_naive();

    let (start, end) = match range {
        TimeRange::Last15m => (anchor - Duration::minutes(15), anchor),
        TimeRange::Last1h => (anchor - Duration::hours(1), anchor),
        TimeRange::Last6h => (anchor - Duration::hours(6), anchor),
        TimeRange::Last24h => (anchor - Duration::hours(24), anchor),
        TimeRange::Last7d => (anchor - Duration::days(7), anchor),
        TimeRange::Last30d => (anchor - Duration::days(30), anchor),
        TimeRange::Last90d => (anchor - Duration::days(90), anchor),
        TimeRange::Today => {
            let tomorrow = today
                .succ_opt()
                .ok_or_else(|| Error::Invalid("date range out of bounds".into()))?;
            (start_of_day(tz, today), start_of_day(tz, tomorrow))
        }
        TimeRange::ThisWeek => {
            let days_since_monday = i64::from(today.weekday().num_days_from_monday());
            let monday = today - Duration::days(days_since_monday);
            let next_monday = monday + Duration::days(7);
            (start_of_day(tz, monday), start_of_day(tz, next_monday))
        }
        TimeRange::ThisMonth => {
            let first = NaiveDate::from_ymd_opt(today.year(), today.month(), 1)
                .ok_or_else(|| Error::Invalid("date range out of bounds".into()))?;
            let after = next_month(first)?;
            (start_of_day(tz, first), start_of_day(tz, after))
        }
        TimeRange::ThisYear => {
            let first = NaiveDate::from_ymd_opt(today.year(), 1, 1)
                .ok_or_else(|| Error::Invalid("date range out of bounds".into()))?;
            let after = next_year(first)?;
            (start_of_day(tz, first), start_of_day(tz, after))
        }
        TimeRange::Custom { start, end } => {
            if start >= end {
                return Err(Error::Invalid("time range start must be before end".into()));
            }
            (*start, *end)
        }
    };

    if start >= end {
        return Err(Error::Invalid("time range start must be before end".into()));
    }

    let start_date = start.with_timezone(&tz).date_naive();
    // Since the interval is half-open `[start, end)`, subtract 1 nanosecond to find
    // the last touched instant, then add 1 day for the exclusive date bound.
    let last_instant = end - Duration::nanoseconds(1);
    let last_date = last_instant.with_timezone(&tz).date_naive();
    let end_date_exclusive = last_date
        .succ_opt()
        .ok_or_else(|| Error::Invalid("date range out of bounds".into()))?;

    Ok(ResolvedRange {
        start,
        end,
        time_zone: tz.name().to_owned(),
        start_date,
        end_date_exclusive,
    })
}

fn bucket_start_utc(instant: DateTime<Utc>, tz: Tz, size: BucketSize) -> DateTime<Utc> {
    match size {
        BucketSize::Minute => {
            let secs = instant.timestamp().div_euclid(60) * 60;
            Utc.timestamp_opt(secs, 0).single().expect("valid minute")
        }
        BucketSize::Hour => {
            // Align on UTC hour boundaries? Actually for DST zones with whole-hour offsets
            // local hour and UTC hour match; for half-hour zones (e.g. Asia/Kolkata), align locally.
            let local = instant.with_timezone(&tz);
            let aligned = local
                .date_naive()
                .and_hms_opt(local.hour(), 0, 0)
                .expect("valid hour");
            let offset_secs = local.offset().fix().local_minus_utc();
            let utc = aligned - Duration::seconds(i64::from(offset_secs));
            Utc.from_utc_datetime(&utc)
        }
        BucketSize::Day => start_of_day(tz, instant.with_timezone(&tz).date_naive()),
        BucketSize::Week => {
            let date = instant.with_timezone(&tz).date_naive();
            let monday = date - Duration::days(i64::from(date.weekday().num_days_from_monday()));
            start_of_day(tz, monday)
        }
        BucketSize::Month => {
            let date = instant.with_timezone(&tz).date_naive();
            let first =
                NaiveDate::from_ymd_opt(date.year(), date.month(), 1).expect("valid month start");
            start_of_day(tz, first)
        }
        BucketSize::Auto => unreachable!("resolved before bucketing"),
    }
}

fn step_bucket(current: DateTime<Utc>, tz: Tz, size: BucketSize) -> Result<DateTime<Utc>> {
    Ok(match size {
        BucketSize::Minute => current + Duration::minutes(1),
        BucketSize::Hour => current + Duration::hours(1),
        BucketSize::Day => {
            let next_date = current
                .with_timezone(&tz)
                .date_naive()
                .succ_opt()
                .ok_or_else(|| Error::Invalid("date range out of bounds".into()))?;
            start_of_day(tz, next_date)
        }
        BucketSize::Week => {
            let next_date = current.with_timezone(&tz).date_naive() + Duration::days(7);
            start_of_day(tz, next_date)
        }
        BucketSize::Month => {
            let date = current.with_timezone(&tz).date_naive();
            let first = next_month(date)?;
            start_of_day(tz, first)
        }
        BucketSize::Auto => unreachable!("resolved before stepping"),
    })
}

fn format_label(start: DateTime<Utc>, tz: Tz, size: BucketSize) -> String {
    let local = start.with_timezone(&tz);
    match size {
        BucketSize::Minute | BucketSize::Hour => local.format("%Y-%m-%d %H:%M").to_string(),
        BucketSize::Day | BucketSize::Week => local.format("%Y-%m-%d").to_string(),
        BucketSize::Month => local.format("%Y-%m").to_string(),
        BucketSize::Auto => unreachable!("resolved before formatting"),
    }
}

/// Generate buckets covering `[range.start, range.end)` up to `limit` buckets.
/// Returns `None` if more than `limit` buckets would be produced.
fn generate_buckets(
    range: &ResolvedRange,
    tz: Tz,
    size: BucketSize,
    limit: usize,
) -> Result<Option<Vec<TimeBucket>>> {
    let mut current = bucket_start_utc(range.start, tz, size);
    let mut buckets = Vec::new();
    while current < range.end {
        let next = step_bucket(current, tz, size)?;
        let next = if next <= current {
            // Defensive guard against unexpected DST corner cases.
            current + Duration::hours(1)
        } else {
            next
        };
        if buckets.len() >= limit {
            return Ok(None);
        }
        let local_start_dt = current.with_timezone(&tz).naive_local();
        let local_end_dt = next.with_timezone(&tz).naive_local();
        let start_date = local_start_dt.date();
        let end_date_exclusive = match size {
            BucketSize::Minute | BucketSize::Hour => (next - Duration::nanoseconds(1))
                .with_timezone(&tz)
                .date_naive()
                .succ_opt()
                .unwrap_or(start_date),
            _ => local_end_dt.date(),
        };
        buckets.push(TimeBucket {
            index: buckets.len(),
            start: current,
            end: next,
            local_start: local_start_dt.format("%Y-%m-%dT%H:%M:%S").to_string(),
            local_end: local_end_dt.format("%Y-%m-%dT%H:%M:%S").to_string(),
            start_date: start_date.to_string(),
            end_date_exclusive: end_date_exclusive.to_string(),
            label: format_label(current, tz, size),
        });
        current = next;
    }
    Ok(Some(buckets))
}

/// Pick the finest bucket size with at most `MAX_AUTO_BUCKETS` (120) buckets for `Auto`,
/// or validate an explicit bucket size against `MAX_BUCKETS` (500).
pub fn build_buckets(
    range: &ResolvedRange,
    tz: Tz,
    requested: BucketSize,
    is_date_only: bool,
) -> Result<(BucketSize, Vec<TimeBucket>)> {
    let candidates: &[BucketSize] = if is_date_only {
        &[BucketSize::Day, BucketSize::Week, BucketSize::Month]
    } else {
        &BucketSize::FIXED
    };

    if requested == BucketSize::Auto {
        for &size in candidates {
            if let Some(buckets) = generate_buckets(range, tz, size, MAX_AUTO_BUCKETS)? {
                return Ok((size, buckets));
            }
        }
        // Fallback to month checked against hard cap.
        let buckets =
            generate_buckets(range, tz, BucketSize::Month, MAX_BUCKETS)?.ok_or_else(|| {
                Error::Limit(format!(
                    "time range produces more than {MAX_BUCKETS} monthly buckets; narrow the range"
                ))
            })?;
        return Ok((BucketSize::Month, buckets));
    }

    if is_date_only && matches!(requested, BucketSize::Minute | BucketSize::Hour) {
        return Err(Error::Invalid(
            "Date columns cannot be bucketed by minute or hour".into(),
        ));
    }

    let buckets = generate_buckets(range, tz, requested, MAX_BUCKETS)?.ok_or_else(|| {
        Error::Limit(format!(
            "time range produces more than {MAX_BUCKETS} {} buckets; choose a coarser bucket or narrow the range",
            requested.as_str()
        ))
    })?;
    Ok((requested, buckets))
}

/// Build constant-offset UTC intervals covering `[start, end)` so SQL dialects
/// without timezone tables (MySQL, SQL Server) convert instants to local time accurately.
pub fn offset_segments(start: DateTime<Utc>, end: DateTime<Utc>, tz: Tz) -> Vec<OffsetSegment> {
    if start >= end {
        return Vec::new();
    }
    let mut segments = Vec::new();
    let mut seg_start = start;
    let mut current_offset = start.with_timezone(&tz).offset().fix().local_minus_utc();

    // Sample hourly, and binary-search exact transition moments when the offset changes.
    let step = Duration::hours(1);
    let mut probe = start + step;
    while probe < end {
        let off = probe.with_timezone(&tz).offset().fix().local_minus_utc();
        if off != current_offset {
            let mut lo = probe - step;
            let mut hi = probe;
            while (hi - lo) > Duration::seconds(1) {
                let mid = lo + (hi - lo) / 2;
                let mid_off = mid.with_timezone(&tz).offset().fix().local_minus_utc();
                if mid_off == current_offset {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            let transition = hi;
            if transition > seg_start {
                segments.push(OffsetSegment {
                    start: seg_start,
                    end: transition,
                    offset_seconds: current_offset,
                });
            }
            seg_start = transition;
            current_offset = off;
        }
        probe += step;
    }
    // Check final edge in case a transition fell in the last partial hour.
    let end_probe = end - Duration::seconds(1);
    if end_probe > seg_start {
        let end_off = end_probe
            .with_timezone(&tz)
            .offset()
            .fix()
            .local_minus_utc();
        if end_off != current_offset {
            let mut lo = (probe - step).max(seg_start);
            let mut hi = end_probe;
            while (hi - lo) > Duration::seconds(1) {
                let mid = lo + (hi - lo) / 2;
                let mid_off = mid.with_timezone(&tz).offset().fix().local_minus_utc();
                if mid_off == current_offset {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            if hi > seg_start {
                segments.push(OffsetSegment {
                    start: seg_start,
                    end: hi,
                    offset_seconds: current_offset,
                });
                seg_start = hi;
                current_offset = end_off;
            }
        }
    }
    segments.push(OffsetSegment {
        start: seg_start,
        end,
        offset_seconds: current_offset,
    });
    segments
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn europe_berlin_spring_forward_and_fall_back() {
        let berlin: Tz = "Europe/Berlin".parse().unwrap();

        // Spring forward: 2026-03-29 01:00 UTC -> 02:00 CET jumps to 03:00 CEST.
        let spring_range = resolve_range(
            &TimeRange::Custom {
                start: utc("2026-03-28T23:00:00Z"),
                end: utc("2026-03-29T22:00:00Z"),
            },
            berlin,
            utc("2026-03-30T00:00:00Z"),
            false,
        )
        .unwrap();
        let (size, buckets) =
            build_buckets(&spring_range, berlin, BucketSize::Hour, false).unwrap();
        assert_eq!(size, BucketSize::Hour);
        assert_eq!(buckets.len(), 23); // 23-hour day!
        assert_eq!(buckets[0].label, "2026-03-29 00:00");
        assert_eq!(buckets[1].label, "2026-03-29 01:00");
        assert_eq!(buckets[2].label, "2026-03-29 03:00");

        let segs = offset_segments(spring_range.start, spring_range.end, berlin);
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].offset_seconds, 3600);
        assert_eq!(segs[1].offset_seconds, 7200);
        assert_eq!(segs[0].end, utc("2026-03-29T01:00:00Z"));

        // Fall back: 2026-10-25 01:00 UTC -> 03:00 CEST falls back to 02:00 CET.
        let fall_range = resolve_range(
            &TimeRange::Custom {
                start: utc("2026-10-24T22:00:00Z"),
                end: utc("2026-10-25T23:00:00Z"),
            },
            berlin,
            utc("2026-10-26T00:00:00Z"),
            false,
        )
        .unwrap();
        let (_, buckets) = build_buckets(&fall_range, berlin, BucketSize::Hour, false).unwrap();
        assert_eq!(buckets.len(), 25); // 25-hour day!
        assert_eq!(buckets[2].label, "2026-10-25 02:00");
        assert_eq!(buckets[3].label, "2026-10-25 02:00");
        assert_ne!(buckets[2].start, buckets[3].start);

        let segs = offset_segments(fall_range.start, fall_range.end, berlin);
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].offset_seconds, 7200);
        assert_eq!(segs[1].offset_seconds, 3600);
        assert_eq!(segs[0].end, utc("2026-10-25T01:00:00Z"));
    }

    #[test]
    fn leap_day_and_week_monday_start() {
        let utc_tz = Tz::UTC;
        let range = resolve_range(
            &TimeRange::Custom {
                start: utc("2024-02-28T00:00:00Z"),
                end: utc("2024-03-02T00:00:00Z"),
            },
            utc_tz,
            utc("2024-03-03T00:00:00Z"),
            false,
        )
        .unwrap();
        let (_, buckets) = build_buckets(&range, utc_tz, BucketSize::Day, true).unwrap();
        let labels: Vec<_> = buckets.iter().map(|b| b.label.as_str()).collect();
        assert_eq!(labels, vec!["2024-02-28", "2024-02-29", "2024-03-01"]);

        // 2024-02-29 is Thursday -> ThisWeek starts Monday 2024-02-26.
        let week = resolve_range(
            &TimeRange::ThisWeek,
            utc_tz,
            utc("2024-02-29T12:00:00Z"),
            false,
        )
        .unwrap();
        assert_eq!(week.start, utc("2024-02-26T00:00:00Z"));
        assert_eq!(week.end, utc("2024-03-04T00:00:00Z"));
    }

    #[test]
    fn auto_bucket_and_max_limit() {
        let range_7d = resolve_range(
            &TimeRange::Last7d,
            Tz::UTC,
            utc("2026-06-10T12:00:00Z"),
            false,
        )
        .unwrap();
        // 7 days = 168 hours > 120, so auto picks Day (8 buckets including partial edges).
        let (size, buckets) = build_buckets(&range_7d, Tz::UTC, BucketSize::Auto, false).unwrap();
        assert_eq!(size, BucketSize::Day);
        assert!(buckets.len() <= MAX_AUTO_BUCKETS);

        // Requesting minute buckets for 7 days (> 500) must fail.
        assert!(build_buckets(&range_7d, Tz::UTC, BucketSize::Minute, false).is_err());

        // Relative range rounding aligns to 10s.
        let r = resolve_range(
            &TimeRange::Last15m,
            Tz::UTC,
            utc("2026-06-10T12:00:17Z"),
            true,
        )
        .unwrap();
        assert_eq!(r.end, utc("2026-06-10T12:00:10Z"));
    }

    #[test]
    fn rejects_date_minute_or_hour_buckets() {
        let range = resolve_range(
            &TimeRange::Today,
            Tz::UTC,
            utc("2026-06-10T12:00:00Z"),
            false,
        )
        .unwrap();
        assert!(build_buckets(&range, Tz::UTC, BucketSize::Hour, true).is_err());
        assert!(build_buckets(&range, Tz::UTC, BucketSize::Minute, true).is_err());
        let (size, _) = build_buckets(&range, Tz::UTC, BucketSize::Auto, true).unwrap();
        assert_eq!(size, BucketSize::Day);
    }

    #[test]
    fn preset_serde_matches_preset_keys() {
        for key in [
            "last_15m",
            "last_1h",
            "last_6h",
            "last_24h",
            "last_7d",
            "last_30d",
            "last_90d",
            "today",
            "this_week",
            "this_month",
            "this_year",
        ] {
            let expected = TimeRange::from_preset(key).unwrap();
            let raw = serde_json::json!({ "kind": key });
            let parsed: TimeRange = serde_json::from_value(raw.clone()).unwrap();
            assert_eq!(parsed, expected);
            assert_eq!(parsed.preset_key(), key);
            assert_eq!(serde_json::to_value(&parsed).unwrap(), raw);
        }
    }
}
