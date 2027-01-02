use chrono::{DateTime, Datelike, FixedOffset, Months, TimeZone};
use serde::{Deserialize, Serialize};
use std::fmt;

const ORIGIN_YEAR: i32 = 2000;

/// The cities offered in the settings by tz database name, about the list
/// TradingView has.
const CITIES: &[&str] = &[
    "Pacific/Honolulu",
    "America/Anchorage",
    "America/Juneau",
    "America/Los_Angeles",
    "America/Phoenix",
    "America/Vancouver",
    "America/Denver",
    "America/Mexico_City",
    "America/El_Salvador",
    "America/Bogota",
    "America/Chicago",
    "America/Lima",
    "America/Caracas",
    "America/New_York",
    "America/Santiago",
    "America/Toronto",
    "America/Halifax",
    "America/St_Johns",
    "America/Argentina/Buenos_Aires",
    "America/Sao_Paulo",
    "Atlantic/Azores",
    "Atlantic/Reykjavik",
    "Africa/Casablanca",
    "Africa/Lagos",
    "Africa/Tunis",
    "Africa/Johannesburg",
    "Africa/Cairo",
    "Africa/Nairobi",
    "Europe/Dublin",
    "Europe/Lisbon",
    "Europe/London",
    "Europe/Amsterdam",
    "Europe/Belgrade",
    "Europe/Berlin",
    "Europe/Bratislava",
    "Europe/Brussels",
    "Europe/Budapest",
    "Europe/Copenhagen",
    "Europe/Luxembourg",
    "Europe/Madrid",
    "Europe/Malta",
    "Europe/Oslo",
    "Europe/Paris",
    "Europe/Prague",
    "Europe/Rome",
    "Europe/Stockholm",
    "Europe/Vienna",
    "Europe/Warsaw",
    "Europe/Zurich",
    "Europe/Athens",
    "Europe/Bucharest",
    "Europe/Helsinki",
    "Europe/Kyiv",
    "Europe/Riga",
    "Europe/Tallinn",
    "Europe/Vilnius",
    "Europe/Istanbul",
    "Europe/Moscow",
    "Asia/Nicosia",
    "Asia/Jerusalem",
    "Asia/Bahrain",
    "Asia/Kuwait",
    "Asia/Qatar",
    "Asia/Riyadh",
    "Asia/Tehran",
    "Asia/Dubai",
    "Asia/Muscat",
    "Asia/Kabul",
    "Asia/Ashgabat",
    "Asia/Karachi",
    "Asia/Almaty",
    "Asia/Colombo",
    "Asia/Kolkata",
    "Asia/Kathmandu",
    "Asia/Dhaka",
    "Asia/Yangon",
    "Asia/Bangkok",
    "Asia/Ho_Chi_Minh",
    "Asia/Jakarta",
    "Asia/Hong_Kong",
    "Asia/Kuala_Lumpur",
    "Asia/Manila",
    "Asia/Shanghai",
    "Asia/Singapore",
    "Asia/Taipei",
    "Asia/Seoul",
    "Asia/Tokyo",
    "Australia/Perth",
    "Australia/Darwin",
    "Australia/Adelaide",
    "Australia/Brisbane",
    "Australia/Sydney",
    "Pacific/Norfolk",
    "Pacific/Auckland",
    "Pacific/Chatham",
    "Pacific/Fakaofo",
];

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize)]
#[serde(into = "SavedTimezone")]
pub enum UserTimezone {
    #[default]
    Utc,
    /// The computer's own time zone.
    Local,
    /// One of [`CITIES`].
    City(&'static str),
}

/// Specifies the *purpose* of a timestamp label when requesting a formatted
/// string from a `UserTimezone` instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeLabelKind<'a> {
    /// Formatting suitable for axis ticks.  Will choose the appropriate
    /// `HH:MM`, `MM:SS`, or `D` style based on the timeframe.
    Axis { timeframe: exchange::Timeframe },
    /// Formatting suitable for axis ticks when the step is not an `exchange::Timeframe` variant.
    AxisStepMs { step_ms: u64 },
    /// Formatting for the crosshair tooltip.
    /// Sub-10-second intervals will show `HH:MM:SS.mmm`,
    /// while larger intervals will show `Day Mon D HH:MM`.
    Crosshair { show_millis: bool },
    /// Arbitrary formatting using the given `chrono` specifier string.
    Custom(&'a str),
}

impl UserTimezone {
    /// Every choice for the settings: UTC, local, then the cities the system
    /// knows from west to east by their offset right now.
    pub fn all() -> Vec<Self> {
        let now = chrono::Utc::now();
        let mut cities: Vec<&'static str> = CITIES.to_vec();
        cities.retain(|name| city_zone(name).is_some());
        cities.sort_by_cached_key(|name| (Self::City(name).offset_secs(now), city_name(name)));
        [Self::Utc, Self::Local]
            .into_iter()
            .chain(cities.into_iter().map(Self::City))
            .collect()
    }

    /// Seconds this zone is ahead of UTC at `datetime`.
    fn offset_secs(&self, datetime: DateTime<chrono::Utc>) -> i32 {
        self.to_user_datetime(datetime).offset().local_minus_utc()
    }

    pub fn to_user_datetime(
        &self,
        datetime: DateTime<chrono::Utc>,
    ) -> DateTime<chrono::FixedOffset> {
        self.with_user_timezone(datetime, |time_with_zone| time_with_zone)
    }

    /// Formats a Unix timestamp (milliseconds) according to the kind.
    pub fn format_with_kind(&self, timestamp_ms: i64, kind: TimeLabelKind<'_>) -> Option<String> {
        DateTime::from_timestamp_millis(timestamp_ms).map(|datetime| {
            self.with_user_timezone(datetime, |time_with_zone| match kind {
                TimeLabelKind::Axis { timeframe } => {
                    Self::format_by_timeframe(&time_with_zone, timeframe)
                }
                TimeLabelKind::AxisStepMs { step_ms } => {
                    Self::format_by_step_ms(&time_with_zone, step_ms)
                }
                TimeLabelKind::Crosshair { show_millis } => {
                    if show_millis {
                        time_with_zone.format("%H:%M:%S.%3f").to_string()
                    } else {
                        time_with_zone.format("%a %b %-d %H:%M").to_string()
                    }
                }
                TimeLabelKind::Custom(fmt) => time_with_zone.format(fmt).to_string(),
            })
        })
    }

    /// Converts a UTC `DateTime` into the user's configured timezone and normalizes it to
    /// `DateTime<FixedOffset>` so downstream formatting can use one concrete type.
    fn with_user_timezone<T>(
        &self,
        datetime: DateTime<chrono::Utc>,
        formatter: impl FnOnce(DateTime<chrono::FixedOffset>) -> T,
    ) -> T {
        let time_with_zone = match self {
            UserTimezone::Local => datetime.with_timezone(&chrono::Local).fixed_offset(),
            UserTimezone::Utc => datetime.fixed_offset(),
            UserTimezone::City(name) => datetime.with_timezone(&city_offset(name, datetime)),
        };

        formatter(time_with_zone)
    }

    /// Formats an already timezone-adjusted timestamp for axis labels.
    ///
    /// `timeframe` controls whether output is second-level (`MM:SS`) or
    /// minute-level (`HH:MM`); calendar boundaries are rendered separately in
    /// `data::chart::ticks::x`.
    fn format_by_timeframe(
        datetime: &DateTime<chrono::FixedOffset>,
        timeframe: exchange::Timeframe,
    ) -> String {
        let interval = timeframe.to_milliseconds();

        if interval < 10_000 {
            datetime.format("%M:%S").to_string()
        } else {
            datetime.format("%H:%M").to_string()
        }
    }

    fn format_by_step_ms(datetime: &DateTime<chrono::FixedOffset>, step_ms: u64) -> String {
        const S: u64 = 1_000;
        const M: u64 = 60 * S;
        const H: u64 = 60 * M;
        const D: u64 = 24 * H;

        if step_ms < M {
            datetime.format("%H:%M:%S").to_string()
        } else if step_ms < D {
            datetime.format("%H:%M").to_string()
        } else if step_ms < 7 * D {
            datetime.format("%b %d").to_string()
        } else if step_ms < 365 * D {
            datetime.format("%Y-%m").to_string()
        } else {
            datetime.format("%Y").to_string()
        }
    }

    /// The calendar date of `datetime` in the user's timezone.
    fn local_date(&self, datetime: DateTime<chrono::Utc>) -> chrono::NaiveDate {
        match self {
            UserTimezone::Utc => datetime.date_naive(),
            UserTimezone::Local => datetime.with_timezone(&chrono::Local).date_naive(),
            UserTimezone::City(name) => datetime
                .with_timezone(&city_offset(name, datetime))
                .date_naive(),
        }
    }

    /// The UTC timestamp of local midnight (00:00 in the user's timezone) on
    /// `date`, or of the day's first moment where midnight is skipped (see
    /// [`start_of_day`]).
    pub(crate) fn local_midnight_utc_ms(&self, date: chrono::NaiveDate) -> Option<u64> {
        let utc = match self {
            UserTimezone::Utc => date.and_hms_opt(0, 0, 0)?.and_utc(),
            UserTimezone::Local => start_of_day(&chrono::Local, date)?,
            UserTimezone::City(name) => match city_zone(name) {
                Some(zone) => return city_start_of_day(zone, date),
                None => date.and_hms_opt(0, 0, 0)?.and_utc(),
            },
        };
        utc.timestamp_millis().try_into().ok()
    }

    /// Start of the user's local day containing `timestamp_ms`, as UTC ms.
    pub(crate) fn start_of_local_day_utc_ms(&self, timestamp_ms: u64) -> Option<u64> {
        let datetime = DateTime::from_timestamp_millis(timestamp_ms as i64)?;
        self.local_midnight_utc_ms(self.local_date(datetime))
    }

    /// Start of the user's local month containing `timestamp_ms`, as UTC ms.
    pub(crate) fn start_of_local_month_utc_ms(&self, timestamp_ms: u64) -> Option<u64> {
        let datetime = DateTime::from_timestamp_millis(timestamp_ms as i64)?;
        self.local_midnight_utc_ms(self.local_date(datetime).with_day(1)?)
    }

    /// Start of the user's local year containing `timestamp_ms`, as UTC ms.
    pub(crate) fn start_of_local_year_utc_ms(&self, timestamp_ms: u64) -> Option<u64> {
        let datetime = DateTime::from_timestamp_millis(timestamp_ms as i64)?;
        self.local_midnight_utc_ms(self.local_date(datetime).with_month(1)?.with_day(1)?)
    }

    /// Start of the user's local day after `timestamp_ms`, as UTC ms.
    pub(crate) fn next_local_day_utc_ms(&self, timestamp_ms: u64) -> Option<u64> {
        let datetime = DateTime::from_timestamp_millis(timestamp_ms as i64)?;
        self.local_midnight_utc_ms(self.local_date(datetime).succ_opt()?)
    }

    /// Start of the user's local month after `timestamp_ms`, as UTC ms.
    pub(crate) fn next_local_month_utc_ms(&self, timestamp_ms: u64) -> Option<u64> {
        let datetime = DateTime::from_timestamp_millis(timestamp_ms as i64)?;
        self.local_midnight_utc_ms(
            self.local_date(datetime)
                .checked_add_months(Months::new(1))?,
        )
    }

    /// Start of the user's local year after `timestamp_ms`, as UTC ms.
    pub(crate) fn next_local_year_utc_ms(&self, timestamp_ms: u64) -> Option<u64> {
        let datetime = DateTime::from_timestamp_millis(timestamp_ms as i64)?;
        self.local_midnight_utc_ms(
            self.local_date(datetime)
                .checked_add_months(Months::new(12))?,
        )
    }

    /// Advance `timestamp_ms` to the first local midnight whose date lies on
    /// the `skip_days`-period grid anchored at a fixed origin date
    /// (2000-01-01). Used to phase-align thinned boundary series (e.g. daily
    /// marks) to *absolute* dates so the collected set stays fixed while the
    /// view pans; without this, the thinning re-anchors to the sliding visible
    /// edge and the whole day-label set shifts by one day whenever the edge
    /// crosses a midnight.
    pub(crate) fn align_to_skip_grid(&self, timestamp_ms: u64, skip_days: u64) -> Option<u64> {
        let origin = chrono::NaiveDate::from_ymd_opt(ORIGIN_YEAR, 1, 1)?;
        let datetime = DateTime::from_timestamp_millis(timestamp_ms as i64)?;
        let date = self.local_date(datetime);
        let days = date.signed_duration_since(origin).num_days();
        let advance = advance_to_grid(skip_days, days);
        self.local_midnight_utc_ms(date.checked_add_days(chrono::Days::new(advance))?)
    }

    /// Advance `timestamp_ms` to the first month-start that lies on the
    /// `step_months`-period grid anchored at 2000-01, in the user's timezone.
    pub(crate) fn align_to_month_grid(&self, timestamp_ms: u64, step_months: u64) -> Option<u64> {
        let datetime = DateTime::from_timestamp_millis(timestamp_ms as i64)?;
        let date = self.local_date(datetime);
        let months = (date.year() - ORIGIN_YEAR) as i64 * 12 + i64::from(date.month0());
        let first = date.with_day(1)?;
        self.local_midnight_utc_ms(
            first.checked_add_months(Months::new(advance_to_grid(step_months, months) as u32))?,
        )
    }

    /// Advance `timestamp_ms` to the first year-start that lies on the
    /// `step_years`-period grid anchored at 2000-01-01, in the user's timezone.
    pub(crate) fn align_to_year_grid(&self, timestamp_ms: u64, step_years: u64) -> Option<u64> {
        let datetime = DateTime::from_timestamp_millis(timestamp_ms as i64)?;
        let date = self.local_date(datetime);
        let years = (date.year() - ORIGIN_YEAR) as i64;
        let first = date.with_month(1)?.with_day(1)?;
        self.local_midnight_utc_ms(first.checked_add_months(Months::new(
            (advance_to_grid(step_years, years) * 12) as u32,
        ))?)
    }
}

/// Forward distance from `offset` to the next multiple of `step` (0 when
/// already aligned).
fn advance_to_grid(step: u64, offset: i64) -> u64 {
    let step = step.max(1) as i64;
    ((step - offset.rem_euclid(step)) % step) as u64
}

/// A city's zone from the system's tz database, which jiff keeps in memory
/// and rereads when it was updated. `None` when the system does not have it.
fn city_zone(name: &str) -> Option<jiff::tz::TimeZone> {
    jiff::tz::TimeZone::get(name).ok()
}

/// A city's offset from UTC at `datetime`; none for an unknown city.
fn city_offset(name: &str, datetime: DateTime<chrono::Utc>) -> FixedOffset {
    let utc = FixedOffset::east_opt(0).expect("zero is a valid offset");
    let Some(zone) = city_zone(name) else {
        return utc;
    };
    jiff::Timestamp::from_millisecond(datetime.timestamp_millis())
        .ok()
        .and_then(|time| FixedOffset::east_opt(zone.to_offset(time).seconds()))
        .unwrap_or(utc)
}

/// The first moment of `date` in a city's `zone`, as UTC ms. Not midnight on
/// the day that clocks skip it (Cairo, Santiago, the Azores).
fn city_start_of_day(zone: jiff::tz::TimeZone, date: chrono::NaiveDate) -> Option<u64> {
    let date = jiff::civil::Date::new(
        date.year().try_into().ok()?,
        date.month().try_into().ok()?,
        date.day().try_into().ok()?,
    )
    .ok()?;
    let start = date.to_zoned_datetime(zone).ok()?.start_of_day().ok()?;
    start.timestamp().as_millisecond().try_into().ok()
}

/// The first moment of `date` in `zone`. That is midnight, except in zones
/// that change their clocks at midnight (Cairo, Santiago, the Azores): there
/// the day can start at 01:00, and a repeated midnight must not resolve to a
/// moment whose clock still shows the day before.
fn start_of_day<Z: TimeZone>(zone: &Z, date: chrono::NaiveDate) -> Option<DateTime<chrono::Utc>> {
    let midnight = date.and_hms_opt(0, 0, 0)?;
    (0..=12).find_map(|quarters| {
        let clock = midnight + chrono::Duration::minutes(15 * quarters);
        let candidates = zone.from_local_datetime(&clock);
        [candidates.clone().earliest(), candidates.latest()]
            .into_iter()
            .flatten()
            .map(|time| time.with_timezone(&chrono::Utc))
            .find(|time| time.with_timezone(zone).date_naive() == date)
    })
}

/// An offset from UTC as the time zone list shows it: `UTC`, `UTC-5`,
/// `UTC+5:30`.
fn format_offset(offset_secs: i32) -> String {
    if offset_secs == 0 {
        return "UTC".to_string();
    }
    let sign = if offset_secs < 0 { '-' } else { '+' };
    let minutes = offset_secs.abs() / 60;
    match minutes % 60 {
        0 => format!("UTC{sign}{}", minutes / 60),
        rest => format!("UTC{sign}{}:{rest:02}", minutes / 60),
    }
}

/// The name shown for a zone: the city of its tz database name, or the
/// current name where that one is outdated or not a city people look for.
fn city_name(name: &str) -> String {
    match name {
        "Pacific/Auckland" => "New Zealand".to_string(),
        "Pacific/Chatham" => "Chatham Islands".to_string(),
        "Pacific/Fakaofo" => "Tokelau".to_string(),
        "Pacific/Norfolk" => "Norfolk Island".to_string(),
        "America/St_Johns" => "St. John's".to_string(),
        _ => name.rsplit('/').next().unwrap_or(name).replace('_', " "),
    }
}

impl fmt::Display for UserTimezone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let offset = format_offset(self.offset_secs(chrono::Utc::now()));
        match self {
            UserTimezone::Utc => write!(f, "UTC"),
            UserTimezone::Local => write!(f, "Local ({offset})"),
            UserTimezone::City(name) => write!(f, "({offset}) {}", city_name(name)),
        }
    }
}

/// How the time zone is saved. A city gets its own field and leaves
/// `timezone` at "UTC": versions up to 0.13.23 know only "UTC" and "Local",
/// and one that is still running (`orbit-tape watch`) would set the whole
/// state file aside as corrupted if it found anything else there.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct SavedTimezone {
    timezone: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    timezone_city: Option<String>,
}

// Derived, this would ask for input that lives forever, for the city's name.
impl<'de> Deserialize<'de> for UserTimezone {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        SavedTimezone::deserialize(deserializer).map(Self::from)
    }
}

impl From<SavedTimezone> for UserTimezone {
    /// Anything unknown becomes UTC, so a bad name never costs the user the
    /// rest of the saved state.
    fn from(saved: SavedTimezone) -> Self {
        if let Some(name) = saved.timezone_city {
            match CITIES.iter().find(|city| **city == name) {
                Some(city) => return UserTimezone::City(city),
                None => log::warn!("Unknown time zone '{name}' in the saved state"),
            }
        }
        if saved.timezone.eq_ignore_ascii_case("local") {
            UserTimezone::Local
        } else {
            UserTimezone::Utc
        }
    }
}

impl From<UserTimezone> for SavedTimezone {
    fn from(timezone: UserTimezone) -> Self {
        let (timezone, city) = match timezone {
            UserTimezone::Utc => ("UTC", None),
            UserTimezone::Local => ("Local", None),
            UserTimezone::City(name) => ("UTC", Some(name.to_string())),
        };
        SavedTimezone {
            timezone: timezone.to_string(),
            timezone_city: city,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn utc(text: &str) -> DateTime<chrono::Utc> {
        text.parse().unwrap()
    }

    #[test]
    fn the_system_knows_every_city() {
        for name in CITIES {
            assert!(city_zone(name).is_some(), "{name} (is tzdata installed?)");
        }
        // One it does not know shows UTC instead of failing.
        let unknown = UserTimezone::City("Mars/Olympus");
        assert_eq!(unknown.offset_secs(chrono::Utc::now()), 0);
        let date = NaiveDate::from_ymd_opt(2026, 7, 1).unwrap();
        assert_eq!(
            unknown.local_midnight_utc_ms(date),
            UserTimezone::Utc.local_midnight_utc_ms(date)
        );
    }

    /// The axis walks from day to day with these; a day that cannot be found
    /// ends the labels, and one that does not advance would never end.
    #[test]
    fn every_day_of_every_city_starts_on_its_date_and_advances() {
        for zone in CITIES.iter().copied() {
            let timezone = UserTimezone::City(zone);
            let mut date = NaiveDate::from_ymd_opt(2015, 1, 1).unwrap();
            let end = NaiveDate::from_ymd_opt(2036, 1, 1).unwrap();
            let mut start = timezone.local_midnight_utc_ms(date).unwrap();
            while date < end {
                let next_date = date.succ_opt().unwrap();
                let next = timezone.next_local_day_utc_ms(start);
                assert_eq!(
                    next,
                    timezone.local_midnight_utc_ms(next_date),
                    "{zone} {date}"
                );
                let next = next.unwrap_or_else(|| panic!("{zone} {next_date}"));
                let hours = (next - start) as f64 / 3_600_000.0;
                assert!((22.5..=25.5).contains(&hours), "{zone} {date}: {hours} h");
                let last = DateTime::from_timestamp_millis(next as i64 - 1).unwrap();
                assert_eq!(timezone.local_date(last), date, "{zone}");
                (date, start) = (next_date, next);
            }
        }
    }

    #[test]
    fn a_day_without_midnight_starts_when_the_clock_does() {
        // Cairo went from 00:00 to 01:00 on 26 April 2024.
        let date = NaiveDate::from_ymd_opt(2024, 4, 26).unwrap();
        let start = UserTimezone::City("Africa/Cairo").local_midnight_utc_ms(date);
        let expected = utc("2024-04-25T22:00:00Z").timestamp_millis() as u64;
        assert_eq!(start, Some(expected));
    }

    #[test]
    fn cities_follow_daylight_saving() {
        let new_york = UserTimezone::City("America/New_York");
        let clock = |time: &str| {
            new_york
                .format_with_kind(utc(time).timestamp_millis(), TimeLabelKind::Custom("%H:%M"))
                .unwrap()
        };
        assert_eq!(clock("2026-01-15T14:30:00Z"), "09:30");
        assert_eq!(clock("2026-07-15T13:30:00Z"), "09:30");
    }

    #[test]
    fn the_list_has_utc_and_local_first_then_cities_from_west_to_east() {
        let all = UserTimezone::all();
        assert_eq!(all[..2], [UserTimezone::Utc, UserTimezone::Local]);
        assert_eq!(all.len(), CITIES.len() + 2);
        let now = chrono::Utc::now();
        assert!(all[2..].is_sorted_by_key(|zone| zone.offset_secs(now)));
        let labels: std::collections::HashSet<_> = all.iter().map(ToString::to_string).collect();
        assert_eq!(labels.len(), all.len());
    }

    #[test]
    fn labels_show_the_offset_and_the_city() {
        assert_eq!(format_offset(0), "UTC");
        assert_eq!(format_offset(-5 * 3600), "UTC-5");
        assert_eq!(format_offset(5 * 3600 + 1800), "UTC+5:30");
        assert_eq!(format_offset(-(3 * 3600 + 1800)), "UTC-3:30");
        let label = UserTimezone::City("Asia/Ho_Chi_Minh").to_string();
        assert_eq!(label, "(UTC+7) Ho Chi Minh");
    }

    #[test]
    fn a_city_is_saved_beside_a_value_older_versions_can_read() {
        let state = |timezone| crate::State {
            timezone,
            ..Default::default()
        };
        let json = serde_json::to_value(state(UserTimezone::City("Europe/London"))).unwrap();
        assert_eq!(json["timezone"], "UTC");
        assert_eq!(json["timezone_city"], "Europe/London");

        for timezone in UserTimezone::all() {
            let json = serde_json::to_string(&state(timezone)).unwrap();
            let read: crate::State = serde_json::from_str(&json).unwrap();
            assert_eq!(read.timezone, timezone);
        }
    }

    #[test]
    fn older_and_damaged_states_still_load() {
        let read = |json: &str| serde_json::from_str::<crate::State>(json).unwrap().timezone;
        assert_eq!(read("{}"), UserTimezone::Utc);
        assert_eq!(read(r#"{"timezone":"UTC"}"#), UserTimezone::Utc);
        assert_eq!(read(r#"{"timezone":"Local"}"#), UserTimezone::Local);
        assert_eq!(
            read(r#"{"timezone":"UTC","timezone_city":"Mars/Olympus"}"#),
            UserTimezone::Utc
        );
    }
}
