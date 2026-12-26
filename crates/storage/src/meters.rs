//! Storage helpers for verified meter samples and counter-reset-safe daily totals.

use crate::error::StorageError;
use rusqlite::{Connection, OptionalExtension, params};
use tuya_domain::{ChannelId, HomeId};

/// One verified meter measurement recorded with unit and timestamp.
#[derive(Debug, Clone, PartialEq)]
pub struct MeterSample {
    pub sampled_ms: i64,
    pub value: f64,
    pub unit: String,
    pub is_cumulative: bool,
}

/// Aggregated daily meter total preserving missing-gap and counter-reset counts.
#[derive(Debug, Clone, PartialEq)]
pub struct DailyMeterTotal {
    pub local_date: String,
    pub unit: String,
    pub total: f64,
    pub sample_count: u64,
    pub missing_gaps: u64,
    pub counter_resets: u64,
}

/// Insert a sample only when the target channel is a verified meter with a valid unit.
pub fn record_meter_sample(
    conn: &Connection,
    home_id: &HomeId,
    channel_id: &ChannelId,
    sample: &MeterSample,
) -> Result<(), StorageError> {
    if !sample.value.is_finite() || sample.value < 0.0 {
        return Err(StorageError::Invariant {
            message: "meter sample value must be finite and non-negative".to_owned(),
        });
    }
    let unit = sample.unit.trim();
    if unit.is_empty() {
        return Err(StorageError::Invariant {
            message: "meter sample unit must not be empty".to_owned(),
        });
    }

    let row: Option<(String, i64, i64)> = conn
        .query_row(
            "SELECT kind, lan_verified, cloud_verified
             FROM channels WHERE home_id = ?1 AND id = ?2;",
            params![home_id.as_str(), channel_id.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((kind, lan_verified, cloud_verified)) = row else {
        return Err(StorageError::Invariant {
            message: format!("meter channel {channel_id} not found in home {home_id}"),
        });
    };
    if kind != "meter" || (lan_verified == 0 && cloud_verified == 0) {
        return Err(StorageError::Invariant {
            message: format!("channel {channel_id} is not a verified meter"),
        });
    }

    conn.execute(
        "INSERT INTO meter_samples (home_id, channel_id, sampled_ms, value, unit, is_cumulative)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(home_id, channel_id, sampled_ms) DO UPDATE SET
           value = excluded.value,
           unit = excluded.unit,
           is_cumulative = excluded.is_cumulative;",
        params![
            home_id.as_str(),
            channel_id.as_str(),
            sample.sampled_ms,
            sample.value,
            unit,
            i64::from(sample.is_cumulative),
        ],
    )?;
    Ok(())
}

/// Compute and persist a daily total for `[start_ms, end_ms)`.
///
/// Rejects mixed units, counts intervals exceeding `expected_interval_ms` as missing
/// gaps, and handles cumulative counter resets without producing negative deltas.
pub fn compute_daily_total(
    conn: &Connection,
    home_id: &HomeId,
    channel_id: &ChannelId,
    local_date: &str,
    start_ms: i64,
    end_ms: i64,
    expected_interval_ms: i64,
) -> Result<DailyMeterTotal, StorageError> {
    if end_ms <= start_ms || expected_interval_ms <= 0 {
        return Err(StorageError::Invariant {
            message: "invalid daily total window or interval".to_owned(),
        });
    }

    let mut stmt = conn.prepare(
        "SELECT sampled_ms, value, unit, is_cumulative
         FROM meter_samples
         WHERE home_id = ?1 AND channel_id = ?2 AND sampled_ms >= ?3 AND sampled_ms < ?4
         ORDER BY sampled_ms ASC;",
    )?;
    let samples = stmt
        .query_map(
            params![home_id.as_str(), channel_id.as_str(), start_ms, end_ms],
            |r| {
                Ok(MeterSample {
                    sampled_ms: r.get(0)?,
                    value: r.get(1)?,
                    unit: r.get(2)?,
                    is_cumulative: r.get::<_, i64>(3)? == 1,
                })
            },
        )?
        .collect::<Result<Vec<_>, _>>()?;

    let Some(first) = samples.first() else {
        return Err(StorageError::Invariant {
            message: format!("no meter samples for {channel_id} on {local_date}"),
        });
    };

    let unit = first.unit.clone();
    let cumulative = first.is_cumulative;
    let mut total = if cumulative { 0.0 } else { first.value };
    let mut missing_gaps = 0u64;
    let mut counter_resets = 0u64;
    let mut prev = first;

    for sample in &samples[1..] {
        if sample.unit != unit || sample.is_cumulative != cumulative {
            return Err(StorageError::Invariant {
                message: format!(
                    "inconsistent meter unit or mode for {channel_id} on {local_date}"
                ),
            });
        }
        let dt = sample.sampled_ms - prev.sampled_ms;
        if dt > expected_interval_ms {
            let skipped = (dt / expected_interval_ms).saturating_sub(1);
            missing_gaps = missing_gaps.saturating_add(u64::try_from(skipped).unwrap_or(0));
        }
        if cumulative {
            if sample.value < prev.value {
                counter_resets = counter_resets.saturating_add(1);
                total += sample.value;
            } else {
                total += sample.value - prev.value;
            }
        } else {
            total += sample.value;
        }
        prev = sample;
    }

    let rollup = DailyMeterTotal {
        local_date: local_date.to_owned(),
        unit,
        total,
        sample_count: u64::try_from(samples.len()).unwrap_or(u64::MAX),
        missing_gaps,
        counter_resets,
    };
    conn.execute(
        "INSERT INTO daily_totals
           (home_id, channel_id, local_date, unit, total, sample_count, missing_gaps, counter_resets)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(home_id, channel_id, local_date) DO UPDATE SET
           unit = excluded.unit,
           total = excluded.total,
           sample_count = excluded.sample_count,
           missing_gaps = excluded.missing_gaps,
           counter_resets = excluded.counter_resets;",
        params![
            home_id.as_str(),
            channel_id.as_str(),
            rollup.local_date,
            rollup.unit,
            rollup.total,
            i64::try_from(rollup.sample_count).unwrap_or(i64::MAX),
            i64::try_from(rollup.missing_gaps).unwrap_or(i64::MAX),
            i64::try_from(rollup.counter_resets).unwrap_or(i64::MAX),
        ],
    )?;
    Ok(rollup)
}
