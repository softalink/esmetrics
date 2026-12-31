use std::fmt::{Display, Formatter};

/// `time.Duration`: signed nanoseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Duration(pub i64);

impl Duration {
    pub const ZERO: Duration = Duration(0);
    pub const MILLISECOND: Duration = Duration(1_000_000);
    pub const SECOND: Duration = Duration(1_000_000_000);
    pub const MINUTE: Duration = Duration(60 * Self::SECOND.0);
    pub const HOUR: Duration = Duration(60 * Self::MINUTE.0);

    pub const fn from_secs(secs: i64) -> Duration {
        Duration(secs * Self::SECOND.0)
    }

    /// The float operations are those of Go, so the rounding matches.
    fn in_units(self, unit: Duration) -> f64 {
        (self.0 / unit.0) as f64 + (self.0 % unit.0) as f64 / unit.0 as f64
    }

    pub fn seconds(self) -> f64 {
        self.in_units(Self::SECOND)
    }

    pub fn minutes(self) -> f64 {
        self.in_units(Self::MINUTE)
    }

    pub fn hours(self) -> f64 {
        self.in_units(Self::HOUR)
    }

    pub fn abs(self) -> Duration {
        Duration(self.0.saturating_abs())
    }

    pub fn truncate(self, m: Duration) -> Duration {
        if m.0 <= 0 { self } else { Duration(self.0 - self.0 % m.0) }
    }

    /// Rounds half away from zero.
    pub fn round(self, m: Duration) -> Duration {
        if m.0 <= 0 {
            return self;
        }
        let r = self.0 % m.0;
        if r.unsigned_abs() < (m.0 - r.abs()).unsigned_abs() {
            return Duration(self.0 - r);
        }
        let up = self.0.signum() * (m.0 - r.abs());
        Duration(self.0.saturating_add(up))
    }

    /// For sleeping; negative durations are zero.
    pub fn to_std(self) -> std::time::Duration {
        std::time::Duration::from_nanos(u64::try_from(self.0).unwrap_or(0))
    }
}

impl From<std::time::Duration> for Duration {
    fn from(d: std::time::Duration) -> Self {
        Duration(i64::try_from(d.as_nanos()).unwrap_or(i64::MAX))
    }
}

/// `Duration.String`, such as `1h0m0s`.
impl Display for Duration {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let s = esm_runtime::gofmt::format_duration(std::time::Duration::from_nanos(self.0.unsigned_abs()));
        f.pad(&if self.0 < 0 { format!("-{s}") } else { s })
    }
}
