//! Sizes as a person reads them: « 88,9 Mo », "88.9 MB".
//!
//! Decimal units (1 000, as the desktop's file manager shows them), one
//! decimal from a kilobyte up, the unit's text from the catalog and the
//! digits, grouping and decimal mark from the formatting region
//! ([`I18n::format_number`]).
//!
//! A date is a month and a year, or a weekday, a day and a month (Discover's
//! overline), the names from the catalog: the shared i18n crate is built
//! without calendar data, so dates follow the language, not the formatting
//! region.

use hyprnux_appearance::appearance::daynight::{LocalClock, SystemClock};
use hyprnux_i18n::Num;

use crate::calendar::{civil_from_days, days_from_civil};
use crate::i18n::{keys, I18n, Key};

/// The unit steps, smallest first: the factor and the catalog text.
const UNITS: [(u128, Key); 5] = [
    (1, keys::SIZE_BYTES),
    (1_000, keys::SIZE_KILO),
    (1_000_000, keys::SIZE_MEGA),
    (1_000_000_000, keys::SIZE_GIGA),
    (1_000_000_000_000, keys::SIZE_TERA),
];

/// `bytes` as « 88,9 Mo ». Under a kilobyte the exact count; above, one
/// decimal, rounded to nearest, moving up a unit when the rounding reaches
/// 1 000 (999 950 bytes read « 1,0 Mo », never « 1000,0 Ko »).
pub fn size(i18n: &I18n, bytes: u64) -> String {
    let (unit, tenths) = scaled(bytes);
    let number = if unit == 0 {
        i18n.format_number(bytes)
    } else {
        // Exact below 2^53 tenths, far above any size `u64` bytes reach.
        i18n.format_number(Num::with_decimals(tenths as f64 / 10.0, 1))
    };
    i18n.t_with(UNITS[unit].1, &[("size", &number)])
}

/// The months' catalog texts, January first.
const MONTHS: [Key; 12] = [
    keys::APP_DATE_JANUARY,
    keys::APP_DATE_FEBRUARY,
    keys::APP_DATE_MARCH,
    keys::APP_DATE_APRIL,
    keys::APP_DATE_MAY,
    keys::APP_DATE_JUNE,
    keys::APP_DATE_JULY,
    keys::APP_DATE_AUGUST,
    keys::APP_DATE_SEPTEMBER,
    keys::APP_DATE_OCTOBER,
    keys::APP_DATE_NOVEMBER,
    keys::APP_DATE_DECEMBER,
];

/// The weekdays' catalog texts, Sunday first.
const WEEKDAYS: [Key; 7] = [
    keys::DISCOVER_DATE_SUNDAY,
    keys::DISCOVER_DATE_MONDAY,
    keys::DISCOVER_DATE_TUESDAY,
    keys::DISCOVER_DATE_WEDNESDAY,
    keys::DISCOVER_DATE_THURSDAY,
    keys::DISCOVER_DATE_FRIDAY,
    keys::DISCOVER_DATE_SATURDAY,
];

/// `epoch_secs` (UTC) as « octobre 2026 ». The year is written plain: it is
/// not a quantity, so no grouping separator.
pub fn month_year(i18n: &I18n, epoch_secs: u64) -> String {
    let (year, month, _) = civil_from_days((epoch_secs / 86_400) as i64);
    let name = i18n.t(MONTHS[month as usize - 1]);
    i18n.t_with(
        keys::APP_DATE_MONTH_YEAR,
        &[("month", &name), ("year", &year.to_string())],
    )
}

/// A calendar day, by the proleptic Gregorian calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Day {
    year: i64,
    /// 1 to 12.
    month: u32,
    /// 1 to the month's length.
    day: u32,
}

impl Day {
    /// The day `year`-`month`-`day`, or `None` when the calendar has none.
    pub fn new(year: i64, month: u32, day: u32) -> Option<Self> {
        let length = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
            2 => 28,
            _ => return None,
        };
        (1..=length)
            .contains(&day)
            .then_some(Self { year, month, day })
    }

    /// Today in this computer's time zone (the one the desktop's day and
    /// night schedule follows).
    pub fn today() -> Self {
        let unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs() as i64);
        let (year, month, day) = SystemClock.local_date(unix);
        Self::new(i64::from(year), month, day).unwrap_or(Self {
            year: 1970,
            month: 1,
            day: 1,
        })
    }

    /// `YYYY-MM-DD` as a day, for the debug-only `--qa-date`: four digits,
    /// two, two, a day that exists.
    #[cfg(debug_assertions)]
    pub fn parse_iso(text: &str) -> Option<Self> {
        let mut parts = text.split('-');
        let (year, month, day) = (parts.next()?, parts.next()?, parts.next()?);
        let digits = |part: &str, len: usize| {
            part.len() == len && part.bytes().all(|byte| byte.is_ascii_digit())
        };
        if parts.next().is_some() || !digits(year, 4) || !digits(month, 2) || !digits(day, 2) {
            return None;
        }
        Self::new(year.parse().ok()?, month.parse().ok()?, day.parse().ok()?)
    }

    /// 0 (Sunday) to 6 (Saturday).
    fn weekday(self) -> usize {
        // 1970-01-01 was a Thursday.
        (days_from_civil(self.year, self.month, self.day) + 4).rem_euclid(7) as usize
    }
}

/// `day` as Discover's overline: « samedi 3 octobre », "Saturday, October
/// 3" (the page header sets it in capitals). The first of the month is
/// « 1er » in French, a plain 1 in English.
pub fn day_overline(i18n: &I18n, day: Day) -> String {
    let weekday = i18n.t(WEEKDAYS[day.weekday()]);
    let month = i18n.t(MONTHS[day.month as usize - 1]);
    let number = if day.day == 1 {
        i18n.t(keys::DISCOVER_DATE_FIRST)
    } else {
        day.day.to_string()
    };
    i18n.t_with(
        keys::DISCOVER_DATE_FORMAT,
        &[("weekday", &weekday), ("day", &number), ("month", &month)],
    )
}

/// The unit's index in [`UNITS`] and the size in tenths of that unit
/// (unused for bytes).
fn scaled(bytes: u64) -> (usize, u128) {
    let bytes = u128::from(bytes);
    let mut unit = UNITS
        .iter()
        .rposition(|(factor, _)| bytes >= *factor)
        .unwrap_or(0);
    let tenths = |unit: usize| {
        let factor = UNITS[unit].0;
        (bytes * 10 + factor / 2) / factor
    };
    let mut value = tenths(unit);
    // 999 950 bytes round to 1 000,0 Ko: that is 1,0 Mo.
    if unit > 0 && unit + 1 < UNITS.len() && value >= 10_000 {
        unit += 1;
        value = tenths(unit);
    }
    (unit, value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fr(bytes: u64) -> String {
        size(&I18n::builtin_for("fr"), bytes)
    }

    fn en(bytes: u64) -> String {
        size(&I18n::builtin_for("en"), bytes)
    }

    #[test]
    fn a_size_has_one_decimal_and_the_units_of_the_language() {
        assert_eq!(fr(88_900_000), "88,9 Mo");
        assert_eq!(en(88_900_000), "88.9 MB");
        assert_eq!(fr(1_500), "1,5 Ko");
        assert_eq!(en(1_500), "1.5 kB");
        assert_eq!(fr(2_345_000_000), "2,3 Go");
        assert_eq!(en(2_345_000_000), "2.3 GB");
        assert_eq!(fr(1_200_000_000_000), "1,2 To");
    }

    #[test]
    fn a_pinned_language_shows_its_own_decimal_mark_on_a_desktop_with_another_region() {
        use crate::i18n::language::region_of_run;
        use hyprnux_i18n::baseline::Baseline;
        use hyprnux_i18n::locale::parse_tag;
        let fr_desktop = Baseline::parse("LC_NUMERIC=fr_FR.UTF-8");
        let tag = |text: &str| parse_tag(text).expect("a tag");
        let pinned = |text: &str| {
            let region = region_of_run(Some(text), "auto", &fr_desktop, &tag(text));
            I18n::builtin_with_region(text, &region)
        };
        assert_eq!(size(&pinned("en"), 2_100_000), "2.1 MB");
        assert_eq!(size(&pinned("en"), 198_000), "198.0 kB");
        assert_eq!(size(&pinned("fr"), 2_100_000), "2,1 Mo");
        assert_eq!(size(&pinned("fr"), 198_000), "198,0 Ko");
        // Without the pin the desktop's region decides, as for every number.
        let unpinned = region_of_run(None, "auto", &fr_desktop, &tag("en"));
        assert_eq!(
            size(&I18n::builtin_with_region("en", &unpinned), 2_100_000),
            "2,1 MB"
        );
    }

    /// Digits, grouping and the decimal mark all follow the formatting
    /// region, whatever language the unit is in.
    #[test]
    fn the_decimal_mark_follows_the_formatting_region_not_the_string_language() {
        let tag = |text: &str| hyprnux_i18n::locale::parse_tag(text).expect("a tag");
        let in_region = |ui: &str, region: &str, bytes: u64| {
            size(&I18n::builtin_with_region(ui, &tag(region)), bytes)
        };
        assert_eq!(in_region("en", "de-DE", 88_900_000), "88,9 MB");
        assert_eq!(in_region("en", "en", 88_900_000), "88.9 MB");
        assert_eq!(in_region("fr", "en-GB", 88_900_000), "88.9 Mo");
        assert_eq!(
            in_region("fr", "fr-FR", 999_950_000_000_000),
            "1\u{202f}000,0 To"
        );
    }

    #[test]
    fn a_size_under_a_kilobyte_is_the_exact_count() {
        assert_eq!(fr(0), "0 o");
        assert_eq!(fr(999), "999 o");
        assert_eq!(en(512), "512 B");
        assert_eq!(en(1_000), "1.0 kB");
    }

    #[test]
    fn rounding_up_to_a_thousand_moves_to_the_next_unit() {
        assert_eq!(fr(999_949), "999,9 Ko");
        assert_eq!(fr(999_950), "1,0 Mo");
        assert_eq!(en(999_950_000), "1.0 GB");
        // The biggest unit keeps counting, it has no next one.
        assert_eq!(en(999_950_000_000_000), "1,000.0 TB");
    }

    #[test]
    fn the_largest_size_does_not_overflow() {
        assert_eq!(en(u64::MAX), "18,446,744.1 TB");
    }

    #[test]
    fn a_date_is_a_month_and_a_year_in_the_language() {
        let at = |secs| {
            (
                month_year(&I18n::builtin_for("fr"), secs),
                month_year(&I18n::builtin_for("en"), secs),
            )
        };
        assert_eq!(
            at(1_759_449_600),
            ("octobre 2025".to_string(), "October 2025".to_string())
        );
        // The edges: the epoch, a leap day, the last second of a year.
        assert_eq!(at(0).1, "January 1970");
        assert_eq!(at(951_782_400).1, "February 2000");
        assert_eq!(at(1_709_164_800).0, "février 2024");
        assert_eq!(at(1_767_225_599).1, "December 2025");
        assert_eq!(at(1_767_225_600).1, "January 2026");
    }

    fn day(year: i64, month: u32, day: u32) -> Day {
        Day::new(year, month, day).expect("a real day")
    }

    fn overline(tag: &str, day: Day) -> String {
        day_overline(&I18n::builtin_for(tag), day)
    }

    #[test]
    fn the_overline_is_the_weekday_the_day_and_the_month_in_the_language() {
        // 2026-10-03 was a Saturday.
        assert_eq!(overline("fr", day(2026, 10, 3)), "samedi 3 octobre");
        assert_eq!(overline("en", day(2026, 10, 3)), "Saturday, October 3");
        // A leap day, and the epoch (a Thursday).
        assert_eq!(overline("fr", day(2024, 2, 29)), "jeudi 29 février");
        assert_eq!(overline("en", day(1970, 1, 15)), "Thursday, January 15");
        // Every weekday has its name: a week of consecutive days.
        let week: Vec<String> = (4..=10)
            .map(|number| overline("en", day(2026, 10, number)))
            .collect();
        assert_eq!(
            week,
            [
                "Sunday, October 4",
                "Monday, October 5",
                "Tuesday, October 6",
                "Wednesday, October 7",
                "Thursday, October 8",
                "Friday, October 9",
                "Saturday, October 10",
            ]
        );
    }

    #[test]
    fn the_first_of_the_month_is_the_first_in_french_and_one_in_english() {
        assert_eq!(overline("fr", day(2026, 11, 1)), "dimanche 1er novembre");
        assert_eq!(overline("en", day(2026, 11, 1)), "Sunday, November 1");
        // Only the first: the eleventh is not « 11er ».
        assert_eq!(overline("fr", day(2026, 11, 11)), "mercredi 11 novembre");
    }

    #[test]
    fn a_day_that_the_calendar_has_not_is_refused() {
        for (year, month, number) in [
            (2026, 2, 29),
            (2026, 4, 31),
            (2026, 13, 1),
            (2026, 0, 1),
            (2026, 1, 0),
            (1900, 2, 29),
        ] {
            assert_eq!(
                Day::new(year, month, number),
                None,
                "{year}-{month}-{number}"
            );
        }
        assert!(Day::new(2000, 2, 29).is_some(), "2000 is a leap year");
    }

    #[test]
    fn today_is_a_real_day() {
        let today = Day::today();
        assert!(Day::new(today.year, today.month, today.day).is_some());
    }

    #[cfg(debug_assertions)]
    #[test]
    fn the_qa_date_is_four_two_two_digits_and_a_real_day() {
        assert_eq!(Day::parse_iso("2026-10-03"), Some(day(2026, 10, 3)));
        for bad in [
            "",
            "2026",
            "2026-10",
            "2026-10-3",
            "26-10-03",
            "2026-13-01",
            "2026-02-30",
            "2026-10-03-1",
            "2026/10/03",
            "+026-10-03",
            "2026-1a-03",
            " 2026-10-03",
        ] {
            assert_eq!(Day::parse_iso(bad), None, "{bad:?}");
        }
    }
}
