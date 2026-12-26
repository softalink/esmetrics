# TSBS benchmark: definitions (fixed before any Rust numbers existed)

Opponent: official `victoria-metrics-prod` v1.159.0 linux-amd64 release binary
(sha256 of the tarball 0c618112…806127f). Same flags, same data, same machine.

## Workload
- TSBS `cpu-only` (TSBS default use case), seed 123, scale 4000, 10s interval,
  1 day from 2026-01-01 (345.6M samples). Final confirmation also uses TSBS's default 3 days.
- Load: `tsbs_load_victoriametrics`, 4 workers, batch 10000 (Influx line protocol on `/write`).
- Queries: every query type TSBS supports for VictoriaMetrics, 1000 queries each
  (100 for `double-groupby-*`), 4 workers.
- Server pinned to CPUs 0,1,4,5 (2 physical cores), clients to 2,3,6,7.
- At least 3 runs per side, alternating Go/Rust. Compare medians; report min/max.

## Primary metrics - Rust must be lower on ALL of them
| Metric | Definition |
|---|---|
| CPU, load | process utime+stime from start until ingested data is flushed, settled |
| CPU, queries | process utime+stime across all query batches |
| Memory | peak RSS (`VmHWM`) over the whole run, AND peak anonymous RSS |
| Storage | bytes of the data dir after graceful shutdown, both (a) settled without forced merge and (b) after `/internal/force_merge`. Measured with and without `cache/` (persisted query-result cache, whose size depends on the queries run); Rust must win on both |

## Guard rails - a win does not count if any of these fails
- Ingest rate and per-query-type mean latency no worse than Go beyond noise.
- Same number of samples stored; `/api/v1/export` and TSBS query responses match Go.
- Default flags on both sides, no Rust-only tuning flags, and no weaker durability
  (fsync behaviour, flush intervals, retention, precision).
