//! The schedule's strict reading and the drop-in made from it.

use serde_json::json;

use super::*;

fn schedule(frequency: Frequency, weekday: Weekday, day: u8, hour: u8, minute: u8) -> Schedule {
    Schedule {
        frequency,
        weekday,
        month_day: MonthDay::new(day).unwrap(),
        time: Hm::new(hour, minute).unwrap(),
    }
}

#[test]
fn the_calendar_is_a_table_of_the_typed_values() {
    use Frequency::*;
    use Weekday::*;
    for (schedule, calendar) in [
        (schedule(Daily, Mon, 1, 12, 0), "*-*-* 12:00:00"),
        (schedule(Daily, Sun, 28, 0, 0), "*-*-* 00:00:00"),
        (schedule(Daily, Wed, 9, 23, 59), "*-*-* 23:59:00"),
        (schedule(Weekly, Mon, 1, 7, 5), "Mon *-*-* 07:05:00"),
        (schedule(Weekly, Sun, 15, 19, 30), "Sun *-*-* 19:30:00"),
        (schedule(Weekly, Thu, 1, 0, 1), "Thu *-*-* 00:01:00"),
        (schedule(Monthly, Fri, 1, 12, 0), "*-*-01 12:00:00"),
        (schedule(Monthly, Mon, 28, 23, 59), "*-*-28 23:59:00"),
        (schedule(Monthly, Mon, 9, 6, 0), "*-*-09 06:00:00"),
    ] {
        assert_eq!(schedule.on_calendar(), calendar, "{schedule:?}");
    }
    assert_eq!(Schedule::DEFAULT.on_calendar(), "*-*-* 12:00:00");
}

#[test]
fn every_weekday_has_its_systemd_name() {
    let names: Vec<String> = Weekday::ALL
        .iter()
        .map(|day| {
            schedule(Frequency::Weekly, *day, 1, 1, 1)
                .on_calendar()
                .split(' ')
                .next()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(names, ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]);
}

#[test]
fn the_dropin_holds_one_timer_section_and_these_lines_only() {
    let text = schedule(Frequency::Weekly, Weekday::Tue, 1, 8, 15).dropin();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines,
        [
            "# Written by hyprnux-store --apply-schedule from the Store's settings.",
            "[Timer]",
            "OnCalendar=",
            "OnCalendar=Tue *-*-* 08:15:00",
            "RandomizedDelaySec=10min",
            "Persistent=true",
        ]
    );
    assert!(text.ends_with('\n'));
}

#[test]
fn the_time_is_read_strictly_on_five_bytes() {
    for (text, expected) in [
        ("00:00", Some((0, 0))),
        ("12:00", Some((12, 0))),
        ("23:59", Some((23, 59))),
        ("07:05", Some((7, 5))),
    ] {
        assert_eq!(
            Hm::parse(text).map(|hm| (hm.hour(), hm.minute())),
            expected,
            "{text}"
        );
    }
    for bad in [
        "",
        "7:05",
        "07:5",
        "24:00",
        "23:60",
        "99:99",
        "12:00 ",
        " 12:00",
        "12:00:00",
        "12-00",
        "12h00",
        "+1:00",
        "-1:00",
        "1a:00",
        "12:00\n",
        "12:0\n",
        "\n12:0",
        "12:00\n[Install]",
        "１２:００",
        "12:00\u{0}",
    ] {
        assert_eq!(Hm::parse(bad), None, "{bad:?}");
        assert!(serde_json::from_value::<Hm>(json!(bad)).is_err(), "{bad:?}");
    }
    assert!(serde_json::from_value::<Hm>(json!(1200)).is_err());
    assert!(serde_json::from_value::<Hm>(json!(null)).is_err());
    assert_eq!(serde_json::to_value(Hm::NOON).unwrap(), json!("12:00"));
    assert_eq!(
        serde_json::to_value(Hm::new(7, 5).unwrap()).unwrap(),
        json!("07:05")
    );
}

#[test]
fn the_day_of_the_month_is_a_whole_day_from_1_to_28() {
    for (value, day) in [
        (json!(1), 1),
        (json!(28), 28),
        (json!(15), 15),
        (json!(3.0), 3),
    ] {
        assert_eq!(
            serde_json::from_value::<MonthDay>(value.clone())
                .unwrap()
                .get(),
            day,
            "{value}"
        );
    }
    for bad in [
        json!(0),
        json!(29),
        json!(31),
        json!(-1),
        json!(1.5),
        json!(256),
        json!(f64::MAX),
        json!("1"),
        json!(null),
        json!(true),
        json!([1]),
    ] {
        assert!(
            serde_json::from_value::<MonthDay>(bad.clone()).is_err(),
            "{bad}"
        );
    }
    assert_eq!(MonthDay::new(0), None);
    assert_eq!(MonthDay::new(29), None);
    assert_eq!(serde_json::to_value(MonthDay::FIRST).unwrap(), json!(1));
}

#[test]
fn the_choices_take_only_their_own_spellings() {
    for (text, frequency) in [
        ("daily", Frequency::Daily),
        ("weekly", Frequency::Weekly),
        ("monthly", Frequency::Monthly),
    ] {
        assert_eq!(
            serde_json::from_value::<Frequency>(json!(text)).unwrap(),
            frequency
        );
    }
    for bad in ["Daily", "hourly", "daily\n", "", "*-*-* 00:00:00"] {
        assert!(serde_json::from_value::<Frequency>(json!(bad)).is_err());
    }
    for (day, text) in Weekday::ALL
        .iter()
        .zip(["mon", "tue", "wed", "thu", "fri", "sat", "sun"])
    {
        assert_eq!(serde_json::to_value(day).unwrap(), json!(text));
        assert_eq!(
            serde_json::from_value::<Weekday>(json!(text)).unwrap(),
            *day
        );
    }
    for bad in ["Mon", "monday", "mon\nOnCalendar=minutely", "1"] {
        assert!(serde_json::from_value::<Weekday>(json!(bad)).is_err());
    }
}

#[test]
fn only_the_default_schedule_is_the_packaged_one() {
    assert!(Schedule::DEFAULT.is_default());
    // Unused fields of a daily schedule change nothing.
    assert!(schedule(Frequency::Daily, Weekday::Fri, 20, 12, 0).is_default());
    assert!(!schedule(Frequency::Daily, Weekday::Mon, 1, 12, 1).is_default());
    assert!(!schedule(Frequency::Weekly, Weekday::Mon, 1, 12, 0).is_default());
}

/// The coherence check of the plan: systemd itself reads each calendar the
/// generator gives as written (its normalized form is the same text). Local,
/// no network; skipped where `systemd-analyze` is not installed.
#[test]
fn systemd_reads_each_calendar_as_written() {
    let program = std::path::Path::new("/usr/bin/systemd-analyze");
    if !program.is_file() {
        eprintln!("systemd-analyze is not installed: the coherence check is skipped");
        return;
    }
    let mut calendars = Vec::new();
    for frequency in [Frequency::Daily, Frequency::Weekly, Frequency::Monthly] {
        for day in Weekday::ALL {
            for (month_day, hour, minute) in [(1, 0, 0), (28, 23, 59), (9, 7, 5)] {
                calendars.push(schedule(frequency, day, month_day, hour, minute).on_calendar());
            }
        }
    }
    calendars.sort();
    calendars.dedup();
    // A test's own reading of a local tool; the store never starts it.
    #[allow(clippy::disallowed_methods)]
    let output = std::process::Command::new(program)
        .arg("calendar")
        .args(&calendars)
        .env_clear()
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    let normalized: Vec<&str> = text
        .lines()
        .filter_map(|line| line.trim().strip_prefix("Normalized form: "))
        .collect();
    assert_eq!(normalized, calendars);
}
