use derive_more::Display;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::str::FromStr;
#[cfg(feature = "server")]
use std::sync::LazyLock;

use crate::ValidError;
#[cfg(feature = "server")]
use crate::{DateTime, Hour};

const UTC: &str = "UTC";

/// The time zone database bundled into the server, so that it never depends on the host's.
#[cfg(feature = "server")]
static DATABASE: LazyLock<jiff::tz::TimeZoneDatabase> =
    LazyLock::new(jiff::tz::TimeZoneDatabase::bundled);

/// An IANA time zone, such as `America/New_York`.
///
/// The server knows a name only if its time zone database does, and keeps it as that database
/// spells it. A client passes any name that is not empty and leaves the check to the server.
#[typeshare::typeshare]
#[derive(Debug, Display, Clone, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(try_from = "String")]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Text))]
pub struct TimeZone(String);

#[cfg(feature = "db")]
crate::typed_string!(TimeZone);

impl Default for TimeZone {
    fn default() -> Self {
        Self(UTC.to_owned())
    }
}

impl TryFrom<String> for TimeZone {
    type Error = ValidError;

    #[cfg(feature = "server")]
    fn try_from(time_zone: String) -> Result<Self, Self::Error> {
        known(&time_zone)
            .and_then(|zone| zone.iana_name().map(|name| Self(name.to_owned())))
            .ok_or(ValidError::TimeZone(time_zone))
    }

    #[cfg(not(feature = "server"))]
    fn try_from(time_zone: String) -> Result<Self, Self::Error> {
        if crate::is_valid_non_empty(&time_zone) {
            Ok(Self(time_zone))
        } else {
            Err(ValidError::TimeZone(time_zone))
        }
    }
}

impl FromStr for TimeZone {
    type Err = ValidError;

    fn from_str(time_zone: &str) -> Result<Self, Self::Err> {
        Self::try_from(time_zone.to_owned())
    }
}

impl AsRef<str> for TimeZone {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<TimeZone> for String {
    fn from(time_zone: TimeZone) -> Self {
        time_zone.0
    }
}

#[cfg(feature = "server")]
impl TimeZone {
    /// The hour of the day it is here at `date_time`.
    pub fn hour(&self, date_time: DateTime) -> Hour {
        let zone = known(&self.0).unwrap_or(jiff::tz::TimeZone::UTC);
        let hour = jiff::Timestamp::from_second(date_time.timestamp())
            .map_or_default(|timestamp| timestamp.to_zoned_datetime(zone).hour());
        Hour::of_clock(hour)
    }

    /// The date it is here at `date_time`.
    pub fn date(&self, date_time: DateTime) -> chrono::NaiveDate {
        let zone = known(&self.0).unwrap_or(jiff::tz::TimeZone::UTC);
        jiff::Timestamp::from_second(date_time.timestamp())
            .ok()
            .map(|timestamp| timestamp.to_zoned_datetime(zone).date())
            .and_then(|date| {
                chrono::NaiveDate::from_ymd_opt(
                    date.year().into(),
                    date.month().unsigned_abs().into(),
                    date.day().unsigned_abs().into(),
                )
            })
            .unwrap_or_else(|| date_time.into_inner().date_naive())
    }

    /// The latest instant at or before `date_time` when the clocks here strike `hour`.
    ///
    /// An hour that the clocks skip strikes when they resume, and an hour that they repeat
    /// strikes at its first pass.
    pub fn struck(&self, hour: Hour, date_time: DateTime) -> Option<DateTime> {
        let zone = known(&self.0).unwrap_or(jiff::tz::TimeZone::UTC);
        let date_time = jiff::Timestamp::from_second(date_time.timestamp()).ok()?;
        let hour = i8::try_from(u8::from(hour)).ok()?;
        let struck_on = |date: jiff::civil::Date| {
            zone.to_ambiguous_zoned_datetime(date.at(hour, 0, 0, 0))
                .compatible()
                .ok()
                .map(|zoned| zoned.timestamp())
        };
        let today = date_time.to_zoned_datetime(zone.clone()).date();
        // The hour of a date the zone skipped whole resolves past that date, so look one more back.
        let struck = std::iter::successors(Some(today), |date| date.yesterday().ok())
            .take(3)
            .filter_map(struck_on)
            .find(|struck| *struck <= date_time)?;
        DateTime::try_from(struck.as_second()).ok()
    }
}

/// The zone the bundled database has for `name`, in any case.
#[cfg(feature = "server")]
fn known(name: &str) -> Option<jiff::tz::TimeZone> {
    DATABASE.get(name).ok()
}

#[cfg(all(test, feature = "server"))]
mod tests {
    use pretty_assertions::assert_eq;

    use super::TimeZone;
    use crate::{DateTime, Hour};

    /// 2026-01-15T23:30:00Z, in winter north of the equator.
    const JANUARY: i64 = 1_768_519_800;
    /// 2026-07-15T23:30:00Z, in summer north of the equator.
    const JULY: i64 = 1_784_158_200;

    #[test]
    fn time_zone_is_known_to_the_bundled_database() {
        for (name, spelled) in [
            ("UTC", "UTC"),
            ("utc", "UTC"),
            ("America/New_York", "America/New_York"),
            ("america/new_york", "America/New_York"),
            // Browsers still name some zones by their older links.
            ("Asia/Calcutta", "Asia/Calcutta"),
            ("Asia/Kolkata", "Asia/Kolkata"),
            ("Europe/Kiev", "Europe/Kiev"),
            ("Etc/GMT+5", "Etc/GMT+5"),
        ] {
            let time_zone: TimeZone = name.parse().unwrap();
            assert_eq!(time_zone.as_ref(), spelled, "{name}");
        }
        for name in [
            "",
            " ",
            "Mars/Olympus_Mons",
            "Etc/Unknown",
            "/etc/localtime",
            "+05:30",
        ] {
            name.parse::<TimeZone>().unwrap_err();
        }
    }

    #[test]
    fn hour_follows_the_zone_and_its_daylight_saving() {
        for (name, january, july) in [
            ("UTC", 23, 23),
            ("Asia/Kolkata", 5, 5),
            ("America/New_York", 18, 19),
            ("America/St_Johns", 20, 21),
            ("Asia/Kathmandu", 5, 5),
            ("Australia/Sydney", 10, 9),
        ] {
            let time_zone: TimeZone = name.parse().unwrap();
            for (timestamp, hour) in [(JANUARY, january), (JULY, july)] {
                let date_time = DateTime::try_from(timestamp).unwrap();
                assert_eq!(
                    u8::from(time_zone.hour(date_time)),
                    hour,
                    "{name} {date_time}"
                );
            }
        }
    }

    // Kills: the date in UTC, and a zone with no daylight saving.
    #[test]
    fn date_follows_the_zone_and_its_daylight_saving() {
        for (name, january, july) in [
            ("UTC", (2026, 1, 15), (2026, 7, 15)),
            ("Asia/Kathmandu", (2026, 1, 16), (2026, 7, 16)),
            ("America/New_York", (2026, 1, 15), (2026, 7, 15)),
            // An hour ahead of UTC in summer alone.
            ("Europe/London", (2026, 1, 15), (2026, 7, 16)),
        ] {
            let time_zone: TimeZone = name.parse().unwrap();
            for (timestamp, (year, month, day)) in [(JANUARY, january), (JULY, july)] {
                let date_time = DateTime::try_from(timestamp).unwrap();
                assert_eq!(
                    Some(time_zone.date(date_time)),
                    chrono::NaiveDate::from_ymd_opt(year, month, day),
                    "{name} {date_time}"
                );
            }
        }
    }

    // Samoa skipped 2011-12-30 whole, so at 10:00 on 2011-12-31 the latest noon is 2011-12-29's.
    #[test]
    fn struck_steps_back_over_a_skipped_date() {
        let apia: TimeZone = "Pacific/Apia".parse().unwrap();
        let wake = DateTime::try_from(1_325_275_200).unwrap();
        assert_eq!(
            apia.struck(Hour::try_from(12).unwrap(), wake),
            Some(DateTime::try_from(1_325_196_000).unwrap()),
        );
    }
}
