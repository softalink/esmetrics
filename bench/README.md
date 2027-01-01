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

## Cluster (defined on 2026-12-28, before any Rust numbers of the cluster existed)

`run_cluster.py`: one vminsert, two vmstorage and one vmselect on the same machine, all with default flags, against the official
v1.159.0-cluster binaries. Tenant 0, no replication. Data, queries, CPU pinning, number of runs, metrics and guard rails are those above, with
these definitions for several processes:

- CPU: the sum over the four processes. Memory: the sum of their peak RSS, and the peak of the sum of their anonymous RSS.
- Storage: both data directories and the cache directory of vmselect; "without cache" leaves out the latter.
- The final result is for 3 days, like for the single-node server, with 3 alternating runs per side.

## Windows (defined on 2026-12-29, before any Rust numbers on Windows existed)

The same comparison on Windows, natively: `run.py` and `run_cluster.py` on windows-1.home (Windows Server 2025, i7-7700, 32 GB, NVMe) against the official
v1.159.0 windows-amd64 release binaries (sha256 of `victoria-metrics-windows-amd64-prod.exe` 419500b5...b36d8). Data, queries, flags, numbers of runs
and guard rails are those above, single-node and cluster, 1 day and finally 3 days. These definitions replace those which only Linux has:

- **CPU:** user and kernel time from `GetProcessTimes`.
- **Memory, Rust must be lower on ALL of them:** the peak working set (`PeakWorkingSetSize`, which includes mapped files, like `VmHWM`), the peak
  private working set (sampled every 100 ms, like the anonymous RSS), and the peak commit charge (`PeakPagefileUsage`), since Windows has no overcommit.
- **CPU pinning:** by the affinity mask, which the processes inherit: logical CPUs 0-3 (2 physical cores) for the server, 4-7 for the clients.
- **Stopping:** Ctrl+Break, which both programs handle as a graceful shutdown.
- **The host stays as it is, for both sides:** real-time protection of Defender is on without exclusions, and the power scheme is "Balanced". The results record both.
- **Durability:** each file is flushed with `FlushFileBuffers` before the part list refers to it. Directories can't be synced, neither in Go.
  Go also flushes after every write to a file which should stay out of the page cache. That is a side effect of a stub for `fadvise` and
  doesn't change what survives a crash, so the port doesn't have to do it.

## The check of every port (defined on 2027-01-01, before its first numbers)

`rounds.py` decides without supervision whether a new port still beats the Go version it is a port of. `tools/upgrade.sh` runs it on the Linux and the Windows host.

- 1 day of data, single-node and cluster, 3 alternating runs per side, everything else as above. The runs start when the host is idle.
- **Opponent:** the programs in the reference directory of the version on Linux. On Windows, Go programs built from the same commits with upstream's build flags (`go_windows.sh`), also for releases.
- **Fails** if the median of Rust isn't lower in any primary metric, if runs don't settle or store different numbers of samples, or if a guard rail is broken: the ingest rate or the
  mean latency of a query type is worse in every run of Rust than in every run of Go.
- If the numbers fail, 2 more runs per side follow, and the verdict over all 5 counts. A run of Rust which crashes, hangs or doesn't settle fails at once. Such a run of Go is repeated once; after the
  second one there is no verdict.

It doesn't replace the final results for 3 days, and doesn't change the numbers in the main README.

## Notes on the results

The definitions above are fixed. This section only explains what the results do and don't show.

- **Final results:** see the last entry of `docs/STATUS.md` (3 days, 3 alternating runs per side on agent-2.home). Rust wins on every
  primary metric. Round r1 there is an earlier round with an older binary.
- **Settled storage depends on the load speed.** The load runs as fast as the server accepts it, so the slower side goes through
  more flush cycles and ends up with other unmerged parts. In r1 the settled size of Go varied between 158.6 and 174.1 MB
  for the same input. The merged size is the more reliable one. `workloads.py rw-paced` loads both sides at the same rate and
  reports the numbers of parts.
- **TSBS cpu-only favours the port.** Ten fields share one label set there, which the port hashes once, and the values are small
  integers, for which its literal-only zstd frames beat Go's compression level. See below for other data.

### Other workloads

`workloads.py`, 2026-12-26 on agent-2.home, built from commit 70f968a, against Go v1.159.0. The first three rows are medians of
3 runs, except for `rw-paced`; the others are single runs. Sizes don't include `cache/`.

| Workload | CPU, s: Go -> Rust | Peak RSS, MB | Settled, MB | Merged, MB |
|---|---|---|---|---|
| `rw`: remote write, 50k series, unpaced | 13.42 -> 7.56 | 291 -> 175 | 20.49 -> 17.45 | 12.08 -> 12.02 |
| `churn`: 300k new series | 10.34 -> 6.95 | 498 -> 367 | 26.28 -> 26.06 | 26.28 -> 26.06 |
| `rw-paced`: 125k samples/s (1 run) | 23.32 -> 12.93 | 187 -> 103 | 27.14 -> 27.67 | 18.03 -> 17.93 |
| `random-float` | 4.79 -> 2.87 | 237 -> 120 | 24.39 -> 24.41 | 24.39 -> 24.41 |
| `gauge-3-decimals` | 3.90 -> 2.35 | 206 -> 100 | 4.93 -> 4.96 | 4.93 -> 4.96 |
| `gauge-full-precision` | 4.68 -> 2.81 | 227 -> 114 | 18.31 -> 18.32 | 18.31 -> 18.32 |
| `int-counter` | 3.97 -> 2.28 | 208 -> 101 | 5.71 -> 5.72 | 5.71 -> 5.72 |
| `float-counter` | 3.93 -> 2.34 | 207 -> 101 | 5.05 -> 5.05 | 5.05 -> 5.05 |
| `sparse-gauge` | 2.06 -> 1.23 | 136 -> 67 | 0.44 -> 0.46 | 0.44 -> 0.46 |
| `irregular-timestamps` | 3.79 -> 2.35 | 209 -> 104 | 8.22 -> 8.25 | 8.22 -> 8.25 |
| `small-int`: integers 0..4 | 3.72 -> 2.24 | 199 -> 96 | 1.33 -> 1.23 | 1.33 -> 1.23 |
| `periodic-0-1` | 3.66 -> 2.20 | 197 -> 97 | 0.09 -> 0.09 | 0.09 -> 0.09 |

So ingestion CPU is about 0.55-0.7 of Go's rather than the 0.17 of TSBS, and storage is at parity, slightly larger for
some data; only low-entropy integers are smaller.
