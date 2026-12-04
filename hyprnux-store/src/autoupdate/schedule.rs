//! The update schedule as typed values, and the timer drop-in made from
//! them alone.
//!
//! `updates.frequency`, `updates.weekday`, `updates.monthDay` and
//! `updates.time` are read by the config loader into [`Frequency`],
//! [`Weekday`], [`MonthDay`] (1 to 28) and [`Hm`] (`HH:mm`, read strictly on
//! its 5 bytes). A value that is not one of these is the key's default (the
//! loader counts it in `Problems::bad_values`). [`Schedule::on_calendar`]
//! and [`Schedule::dropin`] are `format!`s over these types only: no text
//! the person wrote reaches the drop-in, so no newline, section or directive
//! can be smuggled into it.

use std::fmt;

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// `updates.frequency`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Frequency {
    Daily,
    Weekly,
    Monthly,
}

/// `updates.weekday`, for a weekly schedule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Weekday {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

impl Weekday {
    /// The seven days, Monday first (the tests' table).
    #[cfg(test)]
    pub const ALL: [Self; 7] = [
        Self::Mon,
        Self::Tue,
        Self::Wed,
        Self::Thu,
        Self::Fri,
        Self::Sat,
        Self::Sun,
    ];

    /// systemd's spelling in a calendar event.
    const fn calendar(self) -> &'static str {
        match self {
            Self::Mon => "Mon",
            Self::Tue => "Tue",
            Self::Wed => "Wed",
            Self::Thu => "Thu",
            Self::Fri => "Fri",
            Self::Sat => "Sat",
            Self::Sun => "Sun",
        }
    }
}

/// `updates.monthDay`: a day of the month from 1 to 28, so every month has
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonthDay(u8);

impl MonthDay {
    pub const FIRST: Self = Self(1);
    pub const LAST: u8 = 28;

    pub const fn new(day: u8) -> Option<Self> {
        if day >= 1 && day <= Self::LAST {
            Some(Self(day))
        } else {
            None
        }
    }

    pub const fn get(self) -> u8 {
        self.0
    }
}

impl Serialize for MonthDay {
    fn serialize<S: Serializer>(&self, out: S) -> Result<S::Ok, S::Error> {
        out.serialize_u8(self.0)
    }
}

impl<'de> Deserialize<'de> for MonthDay {
    /// A JSON number that is a whole day from 1 to 28 (Settings' `number`
    /// control may write `3.0`); anything else is refused.
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Day;
        impl Visitor<'_> for Day {
            type Value = MonthDay;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a whole day of the month from 1 to 28")
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<MonthDay, E> {
                u8::try_from(v)
                    .ok()
                    .and_then(MonthDay::new)
                    .ok_or_else(|| E::custom("not a day from 1 to 28"))
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<MonthDay, E> {
                u64::try_from(v)
                    .map_err(|_| E::custom("not a day from 1 to 28"))
                    .and_then(|v| self.visit_u64(v))
            }
            fn visit_f64<E: de::Error>(self, v: f64) -> Result<MonthDay, E> {
                if v.fract() == 0.0 && (1.0..=f64::from(MonthDay::LAST)).contains(&v) {
                    // Whole and in range: the cast is exact.
                    self.visit_u64(v as u64)
                } else {
                    Err(E::custom("not a day from 1 to 28"))
                }
            }
        }
        input.deserialize_any(Day)
    }
}

/// `updates.time`: an hour and a minute, written `HH:mm`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hm {
    hour: u8,
    minute: u8,
}

impl Hm {
    pub const NOON: Self = Self {
        hour: 12,
        minute: 0,
    };

    pub const fn new(hour: u8, minute: u8) -> Option<Self> {
        if hour < 24 && minute < 60 {
            Some(Self { hour, minute })
        } else {
            None
        }
    }

    /// Exactly 5 bytes: two ASCII digits, `:`, two ASCII digits, the hour
    /// below 24 and the minute below 60. Nothing else, no space, no sign,
    /// no seconds.
    pub fn parse(text: &str) -> Option<Self> {
        let [h1, h0, b':', m1, m0] = *text.as_bytes() else {
            return None;
        };
        let digit = |b: u8| b.is_ascii_digit().then(|| b - b'0');
        let hour = digit(h1)? * 10 + digit(h0)?;
        let minute = digit(m1)? * 10 + digit(m0)?;
        Self::new(hour, minute)
    }

    pub const fn hour(self) -> u8 {
        self.hour
    }

    pub const fn minute(self) -> u8 {
        self.minute
    }
}

impl fmt::Display for Hm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.hour, self.minute)
    }
}

impl Serialize for Hm {
    fn serialize<S: Serializer>(&self, out: S) -> Result<S::Ok, S::Error> {
        out.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Hm {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Time;
        impl Visitor<'_> for Time {
            type Value = Hm;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a time of day written HH:mm")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Hm, E> {
                Hm::parse(v).ok_or_else(|| E::custom("not a time written HH:mm"))
            }
        }
        input.deserialize_str(Time)
    }
}

/// When the scheduled run happens: the four settings together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Schedule {
    pub frequency: Frequency,
    /// Read only when weekly.
    pub weekday: Weekday,
    /// Read only when monthly.
    pub month_day: MonthDay,
    pub time: Hm,
}

/// The drop-in's file name, in the timer's `.d` folder.
pub const DROPIN_NAME: &str = "schedule.conf";
/// The timer the drop-in changes, and its `.d` folder.
pub const TIMER_UNIT: &str = "hyprnux-store-updates.timer";
pub const DROPIN_DIR: &str = "hyprnux-store-updates.timer.d";
/// systemd's spread of the start, so every computer set to the same minute
/// does not reach the mirrors at once.
pub const RANDOMIZED_DELAY: &str = "10min";

impl Schedule {
    /// The defaults of the settings, which the packaged timer also has:
    /// every day at noon.
    pub const DEFAULT: Self = Self {
        frequency: Frequency::Daily,
        weekday: Weekday::Mon,
        month_day: MonthDay::FIRST,
        time: Hm::NOON,
    };

    /// The calendar event (`systemd.time(7)`), from the typed values only.
    pub fn on_calendar(&self) -> String {
        let (hour, minute) = (self.time.hour(), self.time.minute());
        match self.frequency {
            Frequency::Daily => format!("*-*-* {hour:02}:{minute:02}:00"),
            Frequency::Weekly => {
                format!("{} *-*-* {hour:02}:{minute:02}:00", self.weekday.calendar())
            }
            Frequency::Monthly => {
                format!("*-*-{:02} {hour:02}:{minute:02}:00", self.month_day.get())
            }
        }
    }

    /// The whole drop-in: a fixed comment, `[Timer]`, the empty
    /// `OnCalendar=` that drops the packaged calendar, the new one, and the
    /// fixed spread and catch-up. Nothing else.
    pub fn dropin(&self) -> String {
        format!(
            "# Written by hyprnux-store --apply-schedule from the Store's settings.\n\
             [Timer]\n\
             OnCalendar=\n\
             OnCalendar={}\n\
             RandomizedDelaySec={RANDOMIZED_DELAY}\n\
             Persistent=true\n",
            self.on_calendar()
        )
    }

    /// The packaged timer already says this: no drop-in is needed.
    pub fn is_default(&self) -> bool {
        self.on_calendar() == Self::DEFAULT.on_calendar()
    }
}

#[cfg(test)]
mod tests;
