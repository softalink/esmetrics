//! Go's `time.Duration` and `time.Time`.
mod duration;
mod format;
mod parse;
#[cfg(test)]
mod tests;

pub use duration::Duration;
pub(crate) use format::{MONTHS, WEEKDAYS};
pub use parse::parse_rfc3339;

use std::ffi::CStr;

const NANOS_PER_SEC: i64 = 1_000_000_000;
const SECS_PER_DAY: i64 = 86_400;
/// The seconds from 0001-01-01, Go's zero time, to 1970-01-01.
const UNIX_TO_ZERO: i64 = 62_135_596_800;

/// `time.RFC3339`.
pub const RFC3339: &str = "2006-01-02T15:04:05Z07:00";
/// `time.RFC3339Nano`.
pub const RFC3339_NANO: &str = "2006-01-02T15:04:05.999999999Z07:00";

/// The time zone in which a [`Time`] is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Location {
    #[default]
    Utc,
    /// The zone of the system.
    Local,
    /// An unnamed zone with an offset in seconds.
    Fixed(i32),
}

impl Location {
    /// `Location.String`.
    pub fn name(self) -> &'static str {
        match self {
            Location::Utc => "UTC",
            Location::Local => "Local",
            Location::Fixed(_) => "",
        }
    }
}

/// `time.Time` without a monotonic clock. The default is Go's zero time.
#[derive(Clone, Copy, Debug)]
pub struct Time {
    /// Since 1970-01-01.
    secs: i64,
    nanos: u32,
    location: Location,
}

impl Default for Time {
    fn default() -> Self {
        Time { secs: -UNIX_TO_ZERO, nanos: 0, location: Location::Utc }
    }
}

/// Times are equal if they are the same instant, as with `Time.Equal`.
impl PartialEq for Time {
    fn eq(&self, other: &Self) -> bool {
        (self.secs, self.nanos) == (other.secs, other.nanos)
    }
}

impl Eq for Time {}

impl PartialOrd for Time {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Time {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.secs, self.nanos).cmp(&(other.secs, other.nanos))
    }
}

/// A date and the time of the day.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Civil {
    pub year: i64,
    pub month: i64,
    pub day: i64,
    /// Since the start of the day.
    pub secs: i64,
    /// Starts with 1.
    pub year_day: i64,
    /// Sunday is 0.
    pub weekday: i64,
}

impl Time {
    /// `time.Now`, in the zone of the system.
    pub fn now() -> Time {
        Time::from_unix_nanos(vm_runtime::clock::now_nanos())
    }

    /// `time.Unix(secs, nanos)`, in the zone of the system.
    pub fn unix(secs: i64, nanos: i64) -> Time {
        let secs = secs.wrapping_add(nanos.div_euclid(NANOS_PER_SEC));
        Time { secs, nanos: nanos.rem_euclid(NANOS_PER_SEC) as u32, location: Location::Local }
    }

    pub fn from_unix_nanos(nanos: i64) -> Time {
        Time::unix(0, nanos)
    }

    /// `time.Date(..., time.UTC)`; the arguments may be out of their ranges.
    pub fn utc_date(year: i64, month: i64, day: i64, hour: i64, min: i64, sec: i64, nanos: i64) -> Time {
        let days = days_from_civil(year, month, 1).wrapping_add(day.wrapping_sub(1));
        let secs = days
            .wrapping_mul(SECS_PER_DAY)
            .wrapping_add(hour.wrapping_mul(3600))
            .wrapping_add(min.wrapping_mul(60))
            .wrapping_add(sec);
        Time::unix(secs, nanos).utc()
    }

    pub fn is_zero(self) -> bool {
        self == Time::default()
    }

    pub fn utc(self) -> Time {
        self.in_location(Location::Utc)
    }

    pub fn local(self) -> Time {
        self.in_location(Location::Local)
    }

    pub fn in_location(self, location: Location) -> Time {
        Time { location, ..self }
    }

    pub fn location(self) -> Location {
        self.location
    }

    /// Seconds since 1970-01-01.
    pub fn unix_secs(self) -> i64 {
        self.secs
    }

    /// Wraps around if the result doesn't fit, as in Go.
    pub fn unix_nanos(self) -> i64 {
        self.secs.wrapping_mul(NANOS_PER_SEC).wrapping_add(i64::from(self.nanos))
    }

    pub fn unix_millis(self) -> i64 {
        self.secs.wrapping_mul(1000).wrapping_add(i64::from(self.nanos / 1_000_000))
    }

    /// The nanoseconds within the second.
    pub fn nanosecond(self) -> u32 {
        self.nanos
    }

    /// The nanoseconds since Go's zero time modulo `d`.
    fn since_zero_modulo(self, d: Duration) -> i64 {
        let n = (i128::from(self.secs) + i128::from(UNIX_TO_ZERO)) * i128::from(NANOS_PER_SEC) + i128::from(self.nanos);
        n.rem_euclid(i128::from(d.0)) as i64
    }

    /// Rounds down to a multiple of `d` since the zero time.
    pub fn truncate(self, d: Duration) -> Time {
        if d.0 <= 0 { self } else { self + Duration(-self.since_zero_modulo(d)) }
    }

    pub fn round(self, d: Duration) -> Time {
        if d.0 <= 0 {
            return self;
        }
        let r = self.since_zero_modulo(d);
        self + Duration(if r < d.0 - r { -r } else { d.0 - r })
    }

    /// The name of the zone, its offset in seconds, and whether daylight saving time is in effect.
    pub(crate) fn zone(self) -> (String, i64, bool) {
        match self.location {
            Location::Utc => ("UTC".to_owned(), 0, false),
            Location::Fixed(offset) => (String::new(), i64::from(offset), false),
            Location::Local => local_zone(self.secs),
        }
    }

    pub(crate) fn civil(self) -> Civil {
        let secs = self.secs.saturating_add(self.zone().1);
        let days = secs.div_euclid(SECS_PER_DAY);
        let (year, month, day) = civil_from_days(days);
        Civil {
            year,
            month,
            day,
            secs: secs.rem_euclid(SECS_PER_DAY),
            year_day: days - days_from_civil(year, 1, 1) + 1,
            weekday: (days + 4).rem_euclid(7),
        }
    }

    /// `Time.AddDate`.
    pub(crate) fn add_date(self, years: i64, months: i64, days: i64) -> Time {
        let c = self.civil();
        let days = days_from_civil(c.year.wrapping_add(years), c.month.wrapping_add(months), 1)
            .wrapping_add(c.day - 1)
            .wrapping_add(days);
        let wall = days.wrapping_mul(SECS_PER_DAY).wrapping_add(c.secs);
        // The offset at the result may differ from the current one.
        let guess = Time { secs: wall.wrapping_sub(self.zone().1), ..self };
        Time { secs: wall.wrapping_sub(guess.zone().1), ..self }
    }
}

impl std::ops::Add<Duration> for Time {
    type Output = Time;

    fn add(self, d: Duration) -> Time {
        let nanos = i64::from(self.nanos) + d.0 % NANOS_PER_SEC;
        let secs = self.secs.wrapping_add(d.0 / NANOS_PER_SEC).wrapping_add(nanos.div_euclid(NANOS_PER_SEC));
        Time { secs, nanos: nanos.rem_euclid(NANOS_PER_SEC) as u32, ..self }
    }
}

impl std::ops::Sub<Duration> for Time {
    type Output = Time;

    fn sub(self, d: Duration) -> Time {
        std::ops::Add::add(self, Duration(d.0.saturating_neg()))
    }
}

impl std::ops::Sub for Time {
    type Output = Duration;

    /// `t.Sub(u)`, saturating.
    fn sub(self, u: Time) -> Duration {
        let d = (i128::from(self.secs) - i128::from(u.secs)) * i128::from(NANOS_PER_SEC) + i128::from(self.nanos)
            - i128::from(u.nanos);
        Duration(i64::try_from(d).unwrap_or(if d < 0 { i64::MIN } else { i64::MAX }))
    }
}

fn local_zone(secs: i64) -> (String, i64, bool) {
    // SAFETY: all-zero bytes are a valid `tm`, whose pointer is null.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the call, and `localtime_r` is thread-safe.
    if unsafe { libc::localtime_r(&raw const secs, &raw mut tm) }.is_null() || tm.tm_zone.is_null() {
        return ("UTC".to_owned(), 0, false);
    }
    // SAFETY: `tm_zone` points to a NUL-terminated name, which libc keeps for the process lifetime.
    let name = unsafe { CStr::from_ptr(tm.tm_zone) }.to_string_lossy().into_owned();
    (name, tm.tm_gmtoff, tm.tm_isdst > 0)
}

/// Days since 1970-01-01; the month may be out of range.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let m0 = m.wrapping_sub(1);
    let y = y.wrapping_add(m0.div_euclid(12));
    let m = m0.rem_euclid(12) + 1;
    let y = if m <= 2 { y.wrapping_sub(1) } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * ((m + 9) % 12) + 2) / 5;
    era.wrapping_mul(146_097).wrapping_add(yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468 + d - 1)
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, doy - (153 * mp + 2) / 5 + 1)
}
