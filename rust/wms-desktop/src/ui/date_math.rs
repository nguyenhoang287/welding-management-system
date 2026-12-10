//! Pure calendar math and accessibility id helpers for [`super::DateField`].

use dioxus::prelude::*;

/// Which grid the popover is showing. The title button walks Days -> Months ->
/// Years; choosing a month or a year walks back down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CalView {
    Days,
    Months,
    Years,
}

/// One keyboard move, in view-neutral terms. Resolved per view by
/// [`step_cursor`], so the three grids share one keymap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CalStep {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
}

/// Where the keyboard cursor lands after `step`, or `None` at the edge of the
/// representable calendar. Pure: the UI only has to paint the answer.
pub(super) fn step_cursor(
    date: chrono::NaiveDate,
    view: CalView,
    step: CalStep,
) -> Option<chrono::NaiveDate> {
    use chrono::{Datelike, NaiveDate};

    match view {
        CalView::Days => match step {
            CalStep::Left => Some(add_days(date, -1)),
            CalStep::Right => Some(add_days(date, 1)),
            // A week is the unit a shop floor thinks in; Home/End are the ends
            // of that same week, not of the month.
            CalStep::Up => Some(add_days(date, -7)),
            CalStep::Down => Some(add_days(date, 7)),
            CalStep::Home => Some(add_days(
                date,
                -(date.weekday().num_days_from_monday() as i64),
            )),
            CalStep::End => Some(add_days(
                date,
                6 - date.weekday().num_days_from_monday() as i64,
            )),
        },
        CalView::Months => {
            let january = NaiveDate::from_ymd_opt(date.year(), 1, 1)?;
            let december = NaiveDate::from_ymd_opt(date.year(), 12, 1)?;
            match step {
                CalStep::Left => Some(add_months(date, -1)),
                CalStep::Right => Some(add_months(date, 1)),
                // Three months is the width of the 4-column grid: up and down
                // move a visual row, not a calendar quarter.
                CalStep::Up => Some(add_months(date, -3)),
                CalStep::Down => Some(add_months(date, 3)),
                CalStep::Home => Some(january),
                CalStep::End => Some(december),
            }
        }
        CalView::Years => {
            let page = year_page_start(date.year());
            let first = with_year(date, page);
            let last = with_year(date, page + 11);
            match step {
                CalStep::Left => Some(with_year(date, date.year() - 1)),
                CalStep::Right => Some(with_year(date, date.year() + 1)),
                CalStep::Up => Some(with_year(date, date.year() - 3)),
                CalStep::Down => Some(with_year(date, date.year() + 3)),
                CalStep::Home => Some(first),
                CalStep::End => Some(last),
            }
        }
    }
}

/// The first day of `date`'s month, which is what a month choice stands for.
pub(super) fn month_start(date: chrono::NaiveDate) -> chrono::NaiveDate {
    use chrono::Datelike;

    chrono::NaiveDate::from_ymd_opt(date.year(), date.month(), 1).unwrap_or(date)
}

/// The same day in another year, clamped to the last valid day (29 February in
/// a common year becomes the 28th) instead of failing and keeping the old year.
pub(super) fn with_year(date: chrono::NaiveDate, year: i32) -> chrono::NaiveDate {
    use chrono::Datelike;

    let mut day = date.day();
    loop {
        if let Some(moved) = chrono::NaiveDate::from_ymd_opt(year, date.month(), day) {
            return moved;
        }
        if day <= 1 {
            return date;
        }
        day -= 1;
    }
}

/// Add (or subtract) whole months, keeping the day-of-month where the target
/// month has it.
pub(super) fn add_months(date: chrono::NaiveDate, delta: i32) -> chrono::NaiveDate {
    use chrono::Months;

    if delta >= 0 {
        date.checked_add_months(Months::new(delta as u32))
            .unwrap_or(date)
    } else {
        date.checked_sub_months(Months::new(delta.unsigned_abs()))
            .unwrap_or(date)
    }
}

fn add_days(date: chrono::NaiveDate, delta: i64) -> chrono::NaiveDate {
    use chrono::Days;

    if delta >= 0 {
        date.checked_add_days(Days::new(delta as u64))
            .unwrap_or(date)
    } else {
        date.checked_sub_days(Days::new(delta.unsigned_abs()))
            .unwrap_or(date)
    }
}

/// The first year of the twelve-year page that contains `year`. Euclidean
/// division keeps the page aligned for years before 1 as well, instead of
/// jumping a page at zero.
pub(super) fn year_page_start(year: i32) -> i32 {
    year.div_euclid(12) * 12
}

/// Space arrives as a printable character, not a named key, so it needs its own
/// predicate: `<button>` activates on it and the calendar must too.
pub(super) fn is_space_key(key: &Key) -> bool {
    matches!(key, Key::Character(text) if text == " ")
}

pub(super) fn next_datefield_id() -> String {
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    format!(
        "df{}",
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}

pub(super) fn day_cell_id(prefix: &str, date: chrono::NaiveDate) -> String {
    format!("{prefix}-d{}", date.format("%Y%m%d"))
}

pub(super) fn month_cell_id(prefix: &str, year: i32, month: u32) -> String {
    format!("{prefix}-m{year}{month:02}")
}

pub(super) fn year_cell_id(prefix: &str, year: i32) -> String {
    format!("{prefix}-y{year}")
}

/// Put focus back on an element we kept a handle for. Fire-and-forget: a
/// renderer that cannot focus is not worth an error path on the screen.
pub(super) fn restore_focus(target: Signal<Option<std::rc::Rc<MountedData>>>) {
    let Some(element) = target.read().clone() else {
        return;
    };
    spawn(async move {
        let _ = element.set_focus(true).await;
    });
}

/// The six full weeks that contain `month`, plus the month's own first day.
/// Cells outside the month are drawn muted but still clickable, so a person can
/// reach the 1st of next month without pressing an arrow.
pub(super) fn month_grid(
    month: chrono::NaiveDate,
) -> (chrono::NaiveDate, Vec<(chrono::NaiveDate, bool)>) {
    use chrono::{Datelike, Duration, NaiveDate};

    let first = NaiveDate::from_ymd_opt(month.year(), month.month(), 1).unwrap_or(month);
    // Monday-first, matching the rest of Europe-facing industry calendars; the
    // offset turns chrono's Monday=0..Sunday=6 into a count of leading days.
    let lead = first.weekday().num_days_from_monday() as i64;
    let start = first - Duration::days(lead);

    let mut cells = Vec::with_capacity(42);
    for offset in 0..42 {
        let date = start + Duration::days(offset);
        cells.push((date, date.month() == first.month()));
    }
    (first, cells)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn date(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).expect("test date must exist")
    }

    /// A month choice against a 31st must not silently move the field to the
    /// next month, so the day is clamped rather than carried over.
    #[test]
    fn add_months_keeps_the_day_and_clamps_when_the_month_is_shorter() {
        assert_eq!(add_months(date(2026, 1, 31), 1), date(2026, 2, 28));
        assert_eq!(add_months(date(2024, 1, 31), 1), date(2024, 2, 29));
        assert_eq!(add_months(date(2026, 3, 15), -1), date(2026, 2, 15));
    }

    #[test]
    fn add_months_crosses_the_year_in_both_directions() {
        assert_eq!(add_months(date(2026, 12, 10), 1), date(2027, 1, 10));
        assert_eq!(add_months(date(2026, 1, 10), -1), date(2025, 12, 10));
        assert_eq!(add_months(date(2026, 6, 1), -18), date(2024, 12, 1));
    }

    #[test]
    fn with_year_clamps_the_leap_day() {
        assert_eq!(with_year(date(2024, 2, 29), 2025), date(2025, 2, 28));
        assert_eq!(with_year(date(2024, 2, 29), 2028), date(2028, 2, 29));
        assert_eq!(with_year(date(2026, 7, 4), 2019), date(2019, 7, 4));
    }

    #[test]
    fn month_start_is_the_first_of_its_own_month() {
        assert_eq!(month_start(date(2026, 11, 26)), date(2026, 11, 1));
        assert_eq!(month_start(date(2026, 11, 1)), date(2026, 11, 1));
    }

    /// The year page must be twelve wide and aligned, including before year 1
    /// where truncating division would put the page boundary in the wrong place.
    /// Pages start at multiples of 12, so 2026 lives on 2016..2027.
    #[test]
    fn year_pages_are_aligned_twelve_year_blocks() {
        assert_eq!(year_page_start(2026), 2016);
        assert_eq!(year_page_start(2016), 2016);
        assert_eq!(year_page_start(2027), 2016);
        assert_eq!(year_page_start(2028), 2028);
        assert_eq!(year_page_start(-1), -12);
        assert_eq!(year_page_start(0), 0);
        assert_eq!(year_page_start(-12), -12);
    }

    /// Arrows on the day grid move by one and by one week; Home/End are the ends
    /// of the Monday-first week, which is what the header row draws.
    #[test]
    fn day_steps_follow_a_monday_first_week() {
        let wednesday = date(2026, 11, 25);
        assert_eq!(
            step_cursor(wednesday, CalView::Days, CalStep::Left),
            Some(date(2026, 11, 24))
        );
        assert_eq!(
            step_cursor(wednesday, CalView::Days, CalStep::Down),
            Some(date(2026, 12, 2))
        );
        assert_eq!(
            step_cursor(wednesday, CalView::Days, CalStep::Home),
            Some(date(2026, 11, 23))
        );
        assert_eq!(
            step_cursor(wednesday, CalView::Days, CalStep::End),
            Some(date(2026, 11, 29))
        );
        // Sunday is the last day of its week, so End must not jump a week.
        let sunday = date(2026, 11, 29);
        assert_eq!(
            step_cursor(sunday, CalView::Days, CalStep::End),
            Some(date(2026, 11, 29))
        );
    }

    #[test]
    fn month_steps_move_a_year_and_wrap_inside_it() {
        let march = date(2026, 3, 1);
        assert_eq!(
            step_cursor(march, CalView::Months, CalStep::Left),
            Some(date(2026, 2, 1))
        );
        assert_eq!(
            step_cursor(date(2026, 1, 1), CalView::Months, CalStep::Left),
            Some(date(2025, 12, 1))
        );
        assert_eq!(
            step_cursor(march, CalView::Months, CalStep::Down),
            Some(date(2026, 6, 1))
        );
        assert_eq!(
            step_cursor(march, CalView::Months, CalStep::Home),
            Some(date(2026, 1, 1))
        );
        assert_eq!(
            step_cursor(march, CalView::Months, CalStep::End),
            Some(date(2026, 12, 1))
        );
    }

    /// Home/End are the ends of the PAGE on screen (2016..2027 for 2026), not of
    /// the whole calendar, or the grid and the keyboard would disagree.
    #[test]
    fn year_steps_stay_inside_the_twelve_year_page() {
        let year = date(2026, 11, 26);
        assert_eq!(
            step_cursor(year, CalView::Years, CalStep::Right),
            Some(date(2027, 11, 26))
        );
        assert_eq!(
            step_cursor(year, CalView::Years, CalStep::Home),
            Some(date(2016, 11, 26))
        );
        assert_eq!(
            step_cursor(year, CalView::Years, CalStep::End),
            Some(date(2027, 11, 26))
        );
        assert_eq!(
            step_cursor(year, CalView::Years, CalStep::Up),
            Some(date(2023, 11, 26))
        );
        assert_eq!(
            step_cursor(year, CalView::Years, CalStep::Down),
            Some(date(2029, 11, 26))
        );
    }

    /// Ids are the contract between aria-activedescendant and the cells, so two
    /// instances must never mint the same one.
    #[test]
    fn every_instance_gets_a_distinct_id_prefix() {
        let first = next_datefield_id();
        let second = next_datefield_id();
        assert_ne!(first, second);
        assert_ne!(
            day_cell_id(&first, date(2026, 11, 26)),
            day_cell_id(&second, date(2026, 11, 26))
        );
        assert_eq!(
            day_cell_id(&first, date(2026, 1, 5)),
            format!("{first}-d20260105")
        );
        assert_eq!(month_cell_id(&first, 2026, 3), format!("{first}-m202603"));
        assert_eq!(year_cell_id(&first, 2026), format!("{first}-y2026"));
    }

    #[test]
    fn space_is_a_character_key_but_the_named_keys_are_not() {
        assert!(is_space_key(&Key::Character(" ".into())));
        assert!(!is_space_key(&Key::Character("a".into())));
        assert!(!is_space_key(&Key::Enter));
        assert!(!is_space_key(&Key::Escape));
    }
}
