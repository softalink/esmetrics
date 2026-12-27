//! Port of `app/vmctl`: migrates data to VictoriaMetrics.
#![allow(dead_code)]
mod backoff;
mod gotime;
mod limiter;
mod migrationstate;
mod prometheus;
mod secrets;
mod stdlog;
mod stepper;
mod terminal;
mod thanos;
mod tsdb;
mod vmctlutil;

fn main() {}
