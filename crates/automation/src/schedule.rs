//! IANA timezone schedules, DST fold/gap handling, countdowns, and solar times.

use crate::model::AutomationError;
use jiff::civil::{Date, Time};
use jiff::tz::{AmbiguousOffset, TimeZone};
use jiff::{SignedDuration, Timestamp};
use std::f64::consts::PI;
use tuya_domain::PropertyValue;

/// Owner-configured geographic coordinates for optional sunrise/sunset schedules.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeoLocation {
    pub latitude_deg: f64,
    pub longitude_deg: f64,
}

impl GeoLocation {
    /// Validate geographic bounds before calculating solar events.
    pub fn new(latitude_deg: f64, longitude_deg: f64) -> Result<Self, AutomationError> {
        if !latitude_deg.is_finite() || !(-90.0..=90.0).contains(&latitude_deg) {
            return Err(AutomationError::InvalidSchedule(
                "latitude must be within [-90, 90]".to_owned(),
            ));
        }
        if !longitude_deg.is_finite() || !(-180.0..=180.0).contains(&longitude_deg) {
            return Err(AutomationError::InvalidSchedule(
                "longitude must be within [-180, 180]".to_owned(),
            ));
        }
        Ok(Self {
            latitude_deg,
            longitude_deg,
        })
    }
}

/// Solar anchor event used for optional sunrise/sunset triggers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SolarEvent {
    Sunrise,
    Sunset,
}

/// Result of evaluating a scheduled trigger at `now_ms`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleDecision {
    Due {
        occurrence_key: String,
        scheduled_ms: i64,
    },
    NotDue,
    /// Local wall time does not exist during a spring-forward DST transition.
    SkippedNonexistent,
    /// Scheduled time passed beyond the grace window (for example during system sleep).
    SkippedMissed,
}

/// Evaluate a daily schedule in an IANA timezone.
///
/// - Spring-forward nonexistent local times return [`ScheduleDecision::SkippedNonexistent`].
/// - Fall-back repeated local times resolve to the earlier occurrence with one shared
///   date-based `occurrence_key`, so a rule runs at most once per local date.
/// - When `skip_missed` is true, timestamps later than `scheduled_ms + grace_ms` are skipped.
pub fn daily_schedule_due(
    tz_name: &str,
    local_date: Date,
    local_time: Time,
    now_ms: i64,
    grace_ms: i64,
    skip_missed: bool,
) -> Result<ScheduleDecision, AutomationError> {
    if grace_ms < 0 {
        return Err(AutomationError::InvalidSchedule(
            "grace window must be non-negative".to_owned(),
        ));
    }
    let tz = TimeZone::get(tz_name).map_err(|e| {
        AutomationError::InvalidSchedule(format!("invalid timezone {tz_name}: {e}"))
    })?;
    let ambiguous = tz.to_ambiguous_zoned_datetime(local_date.to_datetime(local_time));
    let scheduled_ms = match ambiguous.offset() {
        AmbiguousOffset::Gap { .. } => return Ok(ScheduleDecision::SkippedNonexistent),
        AmbiguousOffset::Unambiguous { offset } => offset
            .to_timestamp(local_date.to_datetime(local_time))
            .map_err(|e| AutomationError::InvalidSchedule(e.to_string()))?
            .as_millisecond(),
        AmbiguousOffset::Fold { before, .. } => {
            // Run once on the first occurrence of a repeated DST wall-clock time.
            before
                .to_timestamp(local_date.to_datetime(local_time))
                .map_err(|e| AutomationError::InvalidSchedule(e.to_string()))?
                .as_millisecond()
        }
    };
    let occurrence_key = format!(
        "schedule:{tz_name}:{local_date}:{:02}:{:02}",
        local_time.hour(),
        local_time.minute()
    );
    Ok(classify_due(
        scheduled_ms,
        now_ms,
        grace_ms,
        skip_missed,
        occurrence_key,
    ))
}

/// Evaluate a one-shot countdown timer starting at `started_ms`.
pub fn countdown_due(
    started_ms: i64,
    duration_ms: i64,
    now_ms: i64,
    grace_ms: i64,
    skip_missed: bool,
) -> Result<ScheduleDecision, AutomationError> {
    if duration_ms <= 0 || grace_ms < 0 {
        return Err(AutomationError::InvalidSchedule(
            "countdown duration must be positive and grace non-negative".to_owned(),
        ));
    }
    let scheduled_ms = started_ms
        .checked_add(duration_ms)
        .ok_or_else(|| AutomationError::InvalidSchedule("countdown overflow".to_owned()))?;
    let occurrence_key = format!("countdown:{started_ms}:{duration_ms}");
    Ok(classify_due(
        scheduled_ms,
        now_ms,
        grace_ms,
        skip_missed,
        occurrence_key,
    ))
}

/// Check whether an incoming sensor observation matches the trigger target value.
pub fn sensor_matches(observed: &PropertyValue, expected: &PropertyValue) -> bool {
    observed == expected
}

/// Calculate approximate UTC sunrise and sunset timestamps for `date` and `location`.
///
/// Uses the NOAA solar declination/equation-of-time approximation (accurate within ~1-2 min
/// outside polar day/night latitudes).
pub fn sunrise_sunset_utc(
    date: Date,
    location: GeoLocation,
) -> Result<(Timestamp, Timestamp), AutomationError> {
    let day = f64::from(date.day_of_year());
    let gamma = (2.0 * PI / 365.0) * (day - 1.0);
    let eqtime = 229.18
        * (0.000_075 + 0.001_868 * gamma.cos()
            - 0.032_077 * gamma.sin()
            - 0.014_615 * (2.0 * gamma).cos()
            - 0.040_849 * (2.0 * gamma).sin());
    let decl = 0.006_918 - 0.399_912 * gamma.cos() + 0.070_257 * gamma.sin()
        - 0.006_758 * (2.0 * gamma).cos()
        + 0.000_907 * (2.0 * gamma).sin()
        - 0.002_697 * (3.0 * gamma).cos()
        + 0.001_48 * (3.0 * gamma).sin();
    let lat = location.latitude_deg.to_radians();
    let zenith = 90.833_f64.to_radians();
    let cos_ha = (zenith.cos() / (lat.cos() * decl.cos())) - lat.tan() * decl.tan();
    if !cos_ha.is_finite() || !(-1.0..=1.0).contains(&cos_ha) {
        return Err(AutomationError::InvalidSchedule(
            "sunrise/sunset unavailable at this latitude and date".to_owned(),
        ));
    }
    let ha_deg = cos_ha.acos().to_degrees();
    let sunrise_min = 720.0 - 4.0 * (location.longitude_deg + ha_deg) - eqtime;
    let sunset_min = 720.0 - 4.0 * (location.longitude_deg - ha_deg) - eqtime;

    let midnight = TimeZone::UTC
        .to_ambiguous_zoned_datetime(date.to_datetime(Time::midnight()))
        .compatible()
        .map_err(|e| AutomationError::InvalidSchedule(e.to_string()))?
        .timestamp();
    let rise = add_minutes(midnight, sunrise_min)?;
    let set = add_minutes(midnight, sunset_min)?;
    Ok((rise, set))
}

/// Evaluate an optional sunrise/sunset schedule with a signed minute offset.
pub fn solar_event_due(
    event: SolarEvent,
    date: Date,
    location: GeoLocation,
    offset_minutes: i64,
    now_ms: i64,
    grace_ms: i64,
    skip_missed: bool,
) -> Result<ScheduleDecision, AutomationError> {
    if grace_ms < 0 {
        return Err(AutomationError::InvalidSchedule(
            "grace window must be non-negative".to_owned(),
        ));
    }
    let (rise, set) = sunrise_sunset_utc(date, location)?;
    let base = match event {
        SolarEvent::Sunrise => rise,
        SolarEvent::Sunset => set,
    };
    let base_ms = base.as_millisecond();
    let offset_ms = offset_minutes
        .checked_mul(60_000)
        .ok_or_else(|| AutomationError::InvalidSchedule("solar offset overflow".to_owned()))?;
    let scheduled_ms = base_ms
        .checked_add(offset_ms)
        .ok_or_else(|| AutomationError::InvalidSchedule("solar timestamp overflow".to_owned()))?;
    let label = match event {
        SolarEvent::Sunrise => "sunrise",
        SolarEvent::Sunset => "sunset",
    };
    let key = format!("solar:{label}:{date}:{offset_minutes}");
    Ok(classify_due(
        scheduled_ms,
        now_ms,
        grace_ms,
        skip_missed,
        key,
    ))
}

fn add_minutes(base: Timestamp, minutes: f64) -> Result<Timestamp, AutomationError> {
    let secs = (minutes * 60.0).round() as i64;
    base.checked_add(SignedDuration::from_secs(secs))
        .map_err(|e| AutomationError::InvalidSchedule(e.to_string()))
}

fn classify_due(
    scheduled_ms: i64,
    now_ms: i64,
    grace_ms: i64,
    skip_missed: bool,
    occurrence_key: String,
) -> ScheduleDecision {
    if now_ms < scheduled_ms {
        return ScheduleDecision::NotDue;
    }
    if skip_missed && now_ms > scheduled_ms.saturating_add(grace_ms) {
        return ScheduleDecision::SkippedMissed;
    }
    ScheduleDecision::Due {
        occurrence_key,
        scheduled_ms,
    }
}
