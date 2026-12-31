//! The parts of progress bars.
use std::sync::LazyLock;

use esm_runtime::clock;

/// The decay of the moving average of the speed, for an average age of 30 samples.
const DECAY: f64 = 2.0 / 31.0;
/// The speed is measured for at least this time, in nanoseconds.
const MIN_SPEED_INTERVAL: i64 = 500_000_000;

pub fn format_number(n: i64, is_bytes: bool) -> String {
    if !is_bytes {
        return n.to_string();
    }
    for (unit, shift) in [("TiB", 40), ("GiB", 30), ("MiB", 20), ("KiB", 10)] {
        if n >= 1 << shift {
            return format!("{:.2} {unit}", n as f64 / (1i64 << shift) as f64);
        }
    }
    format!("{n} B")
}

pub fn counters(current: i64, total: i64, format: impl Fn(i64) -> String) -> String {
    if total > 0 { format!("{} / {}", format(current), format(total)) } else { format(current) }
}

pub fn percent(current: i64, total: i64) -> String {
    if total > 0 { format!("{:.2}%", current as f64 / (total as f64 / 100.0)) } else { "?%".to_owned() }
}

/// The left border, the filled part, its end, the empty part and the right border. Every one takes a cell.
pub fn default_bar() -> [&'static str; 5] {
    static IS_UNICODE: LazyLock<bool> =
        LazyLock::new(|| std::env::var_os("UNICODE_PROGRESS_BAR").is_some_and(|v| v == "true"));
    if *IS_UNICODE { ["\u{ee03}", "\u{ee04}", "\u{ee04}", "\u{ee01}", "\u{ee02}"] } else { ["[", "-", ">", "_", "]"] }
}

/// Draws a bar of `width` cells, which must be positive.
pub fn bar(current: i64, total: i64, finished: bool, width: usize, chars: [&str; 5]) -> String {
    let [left, fill, end, empty, right] = chars;
    if width == 1 {
        return left.to_owned();
    }
    if width == 2 {
        return format!("{left}{right}");
    }
    let inner = width - 2;
    let current = current.unsigned_abs();
    let total = match total.unsigned_abs() {
        0 => 0,
        total => total.max(current),
    };
    let filled = if total > 0 { (current as f64 / total as f64 * inner as f64).ceil() as usize } else { 0 };
    let filled = filled.min(inner);
    let inside = if total == current && finished {
        fill.repeat(filled)
    } else if filled > 0 {
        fill.repeat(filled - 1) + end
    } else {
        String::new()
    };
    format!("{left}{inside}{}{right}", empty.repeat(inner - filled))
}

/// The moving average of the speed.
#[derive(Default)]
pub struct Speed {
    average: f64,
    /// The time in monotonic nanoseconds and the value of the first rendering.
    start: Option<i64>,
    previous: (i64, i64),
}

impl Speed {
    fn update(&mut self, current: i64, finished: bool) -> f64 {
        let now = clock::monotonic_nanos();
        let Some(start) = self.start else {
            self.start = Some(now);
            self.previous = (now, current);
            return 0.0;
        };
        let per_second = |n: f64, nanos: i64| if nanos > 0 { n / (nanos as f64 / 1e9) } else { 0.0 };
        if finished {
            return per_second(current as f64, now - start);
        }
        let (previous_time, previous_value) = self.previous;
        if now - previous_time >= MIN_SPEED_INTERVAL {
            let last = per_second((current - previous_value).abs() as f64, now - previous_time);
            // Zero means that there was no speed yet.
            self.average = if self.average == 0.0 { last } else { last * DECAY + self.average * (1.0 - DECAY) };
            self.previous = (now, current);
        }
        self.average
    }

    pub fn render(&mut self, current: i64, finished: bool, unit: &str, format: impl Fn(i64) -> String) -> String {
        let speed = self.update(current, finished);
        // The text for an unknown speed always has the default unit.
        if speed == 0.0 { "? p/s".to_owned() } else { format!("{} {unit}", format(speed.round() as i64)) }
    }
}
