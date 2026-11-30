//! Pure rules behind the manager dashboard. The .NET panel computes these
//! inline in StatsRepository/PostgresServiceController; keeping the decisions
//! here means the Rust UI can render the same numbers with no hidden policy.

use chrono::NaiveDate;

/// Fill a date-indexed series with zeroes. The anchor is the local "today" the
/// caller chooses; a day with no observation is a real zero, not a missing
/// point that a chart would silently join over. Duplicate observations on one
/// day are summed so a second query cannot overwrite the first.
pub fn zero_fill(
    anchor: NaiveDate,
    days: u32,
    observed: &[(NaiveDate, i64)],
) -> Vec<(NaiveDate, i64)> {
    // StatsRepository.Daily returns oldest-first: the chart uses Points[0]
    // and Points[^1] as the axis ends. Reversing here would mirror the series.
    let mut result: Vec<(NaiveDate, i64)> = (0..days)
        .rev()
        .map(|back| (anchor - chrono::Duration::days(back as i64), 0))
        .collect();
    for (day, value) in observed {
        if let Some(entry) = result.iter_mut().find(|(candidate, _)| candidate == day) {
            entry.1 += *value;
        }
    }
    result
}

/// Two samples of Windows GetSystemTimes idle/total ticks. The .NET panel
/// ignores a delta shorter than 200 ms: on a fast refresh the tick difference
/// is often zero, and showing 0% would be a lie, not a measurement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuSample {
    pub idle_ticks: i64,
    pub total_ticks: i64,
    pub observed_at_ms: u128,
}

pub fn cpu_percent(previous: CpuSample, current: CpuSample) -> Option<f64> {
    let elapsed = current
        .observed_at_ms
        .checked_sub(previous.observed_at_ms)?;
    if elapsed <= 200 {
        return None;
    }
    let idle_delta = current.idle_ticks.checked_sub(previous.idle_ticks)?;
    let total_delta = current.total_ticks.checked_sub(previous.total_ticks)?;
    if total_delta <= 0 || idle_delta < 0 || idle_delta > total_delta {
        return None;
    }
    Some((100.0 * (total_delta - idle_delta) as f64 / total_delta as f64).clamp(0.0, 100.0))
}

/// GiB as the panel prints it: one decimal place, no unit in the value.
pub fn gib(bytes: u64) -> f64 {
    ((bytes as f64 / 1024.0 / 1024.0 / 1024.0) * 10.0).round() / 10.0
}

/// Percentage for a fixed drive. A zero-sized volume is 0%, never NaN - a
/// chart cannot render NaN and a broken drive should not break the page.
pub fn disk_percent(used_bytes: u64, total_bytes: u64) -> f64 {
    if total_bytes == 0 {
        return 0.0;
    }
    ((used_bytes as f64 / total_bytes as f64) * 1000.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_fill_anchors_on_today_and_inserts_missing_days() {
        let anchor = NaiveDate::from_ymd_opt(2026, 11, 30).unwrap();
        let series = zero_fill(
            anchor,
            3,
            &[(anchor, 2), (anchor - chrono::Duration::days(2), 5)],
        );
        assert_eq!(
            series,
            vec![
                (anchor - chrono::Duration::days(2), 5),
                (anchor - chrono::Duration::days(1), 0),
                (anchor, 2),
            ]
        );
    }

    #[test]
    fn a_day_with_two_observations_is_summed_not_overwritten() {
        let anchor = NaiveDate::from_ymd_opt(2026, 11, 30).unwrap();
        let series = zero_fill(anchor, 2, &[(anchor, 1), (anchor, 3)]);
        assert_eq!(series.last().unwrap().1, 4);
    }

    #[test]
    fn cpu_needs_two_samples_more_than_200ms_apart() {
        let first = CpuSample {
            idle_ticks: 100,
            total_ticks: 200,
            observed_at_ms: 1_000,
        };
        let too_soon = CpuSample {
            idle_ticks: 150,
            total_ticks: 300,
            observed_at_ms: 1_200,
        };
        assert_eq!(cpu_percent(first, too_soon), None);
        let later = CpuSample {
            idle_ticks: 150,
            total_ticks: 300,
            observed_at_ms: 1_201,
        };
        assert_eq!(cpu_percent(first, later), Some(50.0));
    }

    #[test]
    fn cpu_clamps_and_refuses_counter_wraparound() {
        let first = CpuSample {
            idle_ticks: 500,
            total_ticks: 1_000,
            observed_at_ms: 0,
        };
        let wrapped = CpuSample {
            idle_ticks: 1,
            total_ticks: 10,
            observed_at_ms: 1_000,
        };
        assert_eq!(cpu_percent(first, wrapped), None);
        let busy = CpuSample {
            idle_ticks: 500,
            total_ticks: 2_000,
            observed_at_ms: 1_000,
        };
        assert_eq!(cpu_percent(first, busy), Some(100.0));
    }
}
