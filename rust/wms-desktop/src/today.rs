//! "Today" as the person in front of the screen means it.
//!
//! <para>The server stores UTC instants, but a work date is a calendar day at
//! the site. Asking `Utc::now()` for it is off by the local offset: a 07:00
//! shift in Vietnam (UTC+7) would pre-fill yesterday's date on every form until
//! 14:00 local time, and stale/activity counts would be a day out at the edges
//! of the day.</para>
//!
//! <para>The rule itself takes the offset as a parameter, so it is a pure
//! function a test can point at any time zone — a test that called
//! `Local::now()` would pass or fail depending on the machine it ran on.</para>

use chrono::{DateTime, FixedOffset, NaiveDate, Utc};

/// The calendar date at the instant `now`, read on a clock set to `offset`.
///
/// <para>Comparing dates is done after shifting the instant, not by trimming the
/// UTC timestamp: `2026-11-26T20:30Z` is the 27th in UTC+7 and the 26th in UTC,
/// and both answers are correct for their own clock.</para>
pub fn today_in(now: DateTime<Utc>, offset: FixedOffset) -> NaiveDate {
    now.with_timezone(&offset).date_naive()
}

/// The calendar date of this machine's local clock.
pub fn local_today() -> NaiveDate {
    today_in(Utc::now(), *chrono::Local::now().offset())
}

/// The local date in the `YYYY-MM-DD` shape every date field and API body uses.
pub fn local_today_text() -> String {
    local_today().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .unwrap()
            .with_timezone(&Utc)
    }

    #[test]
    fn an_evening_utc_instant_is_already_tomorrow_in_utc_plus_seven() {
        // 20:30Z = 03:30 next day in UTC+7. A workshop in Vietnam that fills a
        // work date at 03:30 local must get the 27th, not the 26th.
        let now = utc("2026-11-26T20:30:00Z");
        assert_eq!(
            today_in(now, FixedOffset::east_opt(7 * 3600).unwrap()),
            NaiveDate::from_ymd_opt(2026, 11, 27).unwrap()
        );
        assert_eq!(
            today_in(now, FixedOffset::east_opt(0).unwrap()),
            NaiveDate::from_ymd_opt(2026, 11, 26).unwrap()
        );
    }

    #[test]
    fn a_morning_utc_instant_is_the_same_day_in_utc_plus_seven() {
        // 00:30Z = 07:30 the same day in UTC+7: the start of the shift must not
        // roll the date backwards either.
        let now = utc("2026-11-26T00:30:00Z");
        for offset in [0, 7 * 3600] {
            assert_eq!(
                today_in(now, FixedOffset::east_opt(offset).unwrap()),
                NaiveDate::from_ymd_opt(2026, 11, 26).unwrap(),
                "offset {offset}s"
            );
        }
    }

    #[test]
    fn offsets_west_of_utc_move_the_date_back() {
        // 02:00Z is still the previous evening in UTC-5. The helper must not be
        // written as "UTC date plus hours", which only works eastwards.
        let now = utc("2026-11-26T02:00:00Z");
        assert_eq!(
            today_in(now, FixedOffset::west_opt(5 * 3600).unwrap()),
            NaiveDate::from_ymd_opt(2026, 11, 25).unwrap()
        );
    }

    #[test]
    fn the_local_helpers_agree_with_the_local_clock() {
        let expected = chrono::Local::now().date_naive();
        assert_eq!(local_today(), expected);
        assert_eq!(local_today_text(), expected.to_string());
        // The text form is what a `<input type=date>` and the API accept.
        assert_eq!(local_today_text().len(), 10);
        assert!(chrono::NaiveDate::parse_from_str(&local_today_text(), "%Y-%m-%d").is_ok());
    }

    #[test]
    fn a_fixed_instant_maps_to_one_date_per_offset_not_one_per_utc_day() {
        let now = utc("2026-11-26T20:30:00Z");
        let east = FixedOffset::east_opt(7 * 3600).unwrap();
        let utc_offset = FixedOffset::east_opt(0).unwrap();
        // One instant, two calendars: this is the whole reason the offset is an
        // argument instead of a call to `Utc::now()` inside the helper.
        assert_eq!(
            today_in(now, east),
            NaiveDate::from_ymd_opt(2026, 11, 27).unwrap()
        );
        assert_eq!(
            today_in(now, utc_offset),
            NaiveDate::from_ymd_opt(2026, 11, 26).unwrap()
        );
        assert_ne!(today_in(now, east), today_in(now, utc_offset));
    }

    #[test]
    fn a_date_can_be_built_from_a_naive_utc_clock_without_a_local_guess() {
        // Guard against a future "simplification" back to `Utc::now().date_naive()`:
        // this pins the difference the helper exists for.
        let now = utc("2026-11-26T20:30:00Z");
        assert_ne!(
            now.date_naive(),
            today_in(now, FixedOffset::east_opt(7 * 3600).unwrap())
        );
    }
}
