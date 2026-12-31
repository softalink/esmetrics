//! `app/vmctl/stepper`: splits a time range into steps.
use anyhow::{Result, bail};

use crate::gotime::{Date, Time};

pub const STEP_MONTH: &str = "month";
pub const STEP_WEEK: &str = "week";
pub const STEP_DAY: &str = "day";
pub const STEP_HOUR: &str = "hour";
pub const STEP_MINUTE: &str = "minute";

const MINUTE: i128 = 60 * 1_000_000_000;
const HOUR: i128 = 60 * MINUTE;

pub type Range = [Time; 2];

/// The start of the month which is `months` after the one of `t`.
fn start_of_month(t: Time, months: i64) -> Time {
    let Date { year, month, .. } = t.date();
    Time::from_date(Date { year, month: month + months, day: 1, nanos: 0 }, t.zone)
}

fn month_step(t: Time) -> Range {
    let end_of_month = start_of_month(t, 1).add_nanos(-1);
    if t != end_of_month {
        return [t, end_of_month];
    }
    [start_of_month(t, 1), start_of_month(t, 2).add_nanos(-1)]
}

fn day_step(t: Time) -> Range {
    let date = t.date();
    [t, Time::from_date(Date { day: date.day + 1, ..date }, t.zone)]
}

/// Splits the range from `start` to `end` into ranges respecting the given step.
///
/// The ranges of [`STEP_MONTH`] are aligned to the 1st of each month in order to improve export efficiency at block
/// transfer level.
pub fn split_date_range(start: Time, end: Time, step: &str, time_reverse: bool) -> Result<Vec<Range>> {
    if start > end {
        bail!("start time {:?} should come before end time {:?}", start.rfc3339(), end.rfc3339());
    }
    let next_step: fn(Time) -> Range = match step {
        STEP_MONTH => month_step,
        STEP_DAY => day_step,
        STEP_WEEK => |t| [t, t.add_nanos(7 * 24 * HOUR)],
        STEP_HOUR => |t| [t, t.add_nanos(HOUR)],
        STEP_MINUTE => |t| [t, t.add_nanos(MINUTE)],
        _ => bail!(
            "failed to parse step value, valid values are: '{STEP_MONTH}', '{STEP_DAY}', '{STEP_HOUR}', \
             '{STEP_MINUTE}'. provided: '{step}'"
        ),
    };
    let mut ranges = Vec::new();
    let mut current = start;
    while end > current {
        let [from, to] = next_step(current);
        let to = if to > end { end } else { to };
        ranges.push([from, to]);
        current = to;
    }
    if time_reverse {
        // The ranges are in ascending order.
        ranges.reverse();
    }
    Ok(ranges)
}

#[cfg(test)]
mod tests;
