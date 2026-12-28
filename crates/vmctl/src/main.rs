//! Port of `app/vmctl`: migrates data to VictoriaMetrics.
mod backoff;
mod barpool;
mod cli;
mod gotime;
mod influx;
mod json;
mod limiter;
mod migrationstate;
mod mimir;
mod native;
mod opentsdb;
mod pb;
mod prometheus;
mod remoteread;
mod secrets;
mod stdlog;
mod stepper;
mod terminal;
mod thanos;
mod tsdb;
mod vm;
mod vmctl;
mod vmctlutil;

fn main() {
    vmctl::main();
}
