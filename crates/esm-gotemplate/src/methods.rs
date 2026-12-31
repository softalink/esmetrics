//! The methods of `time.Time`, `time.Duration` and the types they return.
//!
//! Marshaling and `Append*` are left out.
use std::ops::Add;

use crate::Result;
use crate::funcs::{ArgType, Func};
use crate::time::{Duration, Time};
use crate::value::Value;

const TIME: ArgType = ArgType::Named("time.Time");
const LOCATION: ArgType = ArgType::Named("*time.Location");

fn getter(v: Value) -> Func {
    Func::new(&[], move |_| Ok(v.clone()))
}

/// A method with several results, which Go refuses to call.
fn unusable(error: impl Into<String>) -> Func {
    Func { unusable: Some(error.into()), ..Func::new(&[], |_| Ok(Value::Invalid)) }
}

fn time_arg(v: &Value) -> Time {
    if let Value::Time(t) = v { *t } else { Time::default() }
}

fn duration_arg(v: &Value) -> Duration {
    Duration(v.as_int().unwrap_or(0))
}

/// The method `name` of `v`.
pub(crate) fn find(v: &Value, name: &str) -> Option<Func> {
    match v {
        Value::Duration(d) => duration_method(*d, name),
        Value::Time(t) => time_method(*t, name),
        _ if name == "String" => v.stringer().map(|s| getter(s.into())),
        _ => None,
    }
}

fn duration_method(d: Duration, name: &str) -> Option<Func> {
    let with_duration = |f: fn(Duration, Duration) -> Duration| {
        Func::new(&[ArgType::Duration], move |args| Ok(Value::Duration(f(d, duration_arg(&args[0])))))
    };
    Some(match name {
        "Hours" => getter(Value::Float(d.hours())),
        "Minutes" => getter(Value::Float(d.minutes())),
        "Seconds" => getter(Value::Float(d.seconds())),
        "Milliseconds" => getter(Value::Int64(d.0 / 1_000_000)),
        "Microseconds" => getter(Value::Int64(d.0 / 1000)),
        "Nanoseconds" => getter(Value::Int64(d.0)),
        "Abs" => getter(Value::Duration(d.abs())),
        "String" => getter(d.to_string().into()),
        "Round" => with_duration(Duration::round),
        "Truncate" => with_duration(Duration::truncate),
        _ => return None,
    })
}

fn time_method(t: Time, name: &str) -> Option<Func> {
    let compare =
        |f: fn(&Time, &Time) -> bool| Func::new(&[TIME], move |args| Ok(Value::Bool(f(&t, &time_arg(&args[0])))));
    let with_duration = |f: fn(Time, Duration) -> Time| {
        Func::new(&[ArgType::Duration], move |args| Ok(Value::Time(f(t, duration_arg(&args[0])))))
    };
    let nanos = i64::from(t.nanosecond());
    if let Some(v) = date_part(t, name) {
        return Some(getter(v));
    }
    Some(match name {
        "Add" => with_duration(Time::add),
        "Round" => with_duration(Time::round),
        "Truncate" => with_duration(Time::truncate),
        "AddDate" => Func::new(&[ArgType::Int; 3], move |args| {
            let n = |i: usize| args[i].as_int().unwrap_or(0);
            Ok(Value::Time(t.add_date(n(0), n(1), n(2))))
        }),
        "After" => compare(|t, u| t > u),
        "Before" => compare(|t, u| t < u),
        "Equal" => compare(|t, u| t == u),
        "Compare" => Func::new(&[TIME], move |args| Ok(Value::Int(t.cmp(&time_arg(&args[0])) as i64))),
        "Sub" => Func::new(&[TIME], move |args| Ok(Value::Duration(t - time_arg(&args[0])))),
        "Format" => {
            Func::new(&[ArgType::String], move |args| Ok(t.format(args[0].as_str().unwrap_or_default()).into()))
        }
        "In" => Func::new(&[LOCATION], move |args| in_location(t, &args[0])),
        "IsDST" => getter(Value::Bool(t.zone().2)),
        "IsZero" => getter(Value::Bool(t.is_zero())),
        "Local" => getter(Value::Time(t.local())),
        "Location" => getter(Value::Location(t.location())),
        "Nanosecond" => getter(Value::Int(nanos)),
        "String" => getter(t.to_string().into()),
        "UTC" => getter(Value::Time(t.utc())),
        "Unix" => getter(Value::Int64(t.unix_secs())),
        "UnixMilli" => getter(Value::Int64(t.unix_millis())),
        "UnixMicro" => getter(Value::Int64(t.unix_secs().wrapping_mul(1_000_000).wrapping_add(nanos / 1000))),
        "UnixNano" => getter(Value::Int64(t.unix_nanos())),
        "Clock" | "Date" => unusable(format!("function {name} has 3 return values; should be 1 or 2")),
        "ISOWeek" | "Zone" | "ZoneBounds" => {
            let second = if name == "ZoneBounds" { "time.Time" } else { "int" };
            unusable(format!("invalid function signature for {name}: second return value should be error; is {second}"))
        }
        _ => return None,
    })
}

fn date_part(t: Time, name: &str) -> Option<Value> {
    let c = t.civil();
    Some(match name {
        "Year" => Value::Int(c.year),
        "Month" => Value::Month(c.month),
        "Day" => Value::Int(c.day),
        "Hour" => Value::Int(c.secs / 3600),
        "Minute" => Value::Int(c.secs / 60 % 60),
        "Second" => Value::Int(c.secs % 60),
        "YearDay" => Value::Int(c.year_day),
        "Weekday" => Value::Weekday(c.weekday),
        _ => return None,
    })
}

fn in_location(t: Time, location: &Value) -> Result<Value> {
    match location {
        Value::Location(l) => Ok(Value::Time(t.in_location(*l))),
        // Go panics here, which the template engine turns into an error.
        _ => Err("time: missing Location in call to Time.In".to_owned()),
    }
}
