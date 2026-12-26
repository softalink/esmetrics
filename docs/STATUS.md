# Status ledger (source of truth; update after every wave)

| Wave | Content | State |
|---|---|---|
| 0 | Go baseline, profiles, storage experiment, test manifest | done |
| 1 | Foundation crates: util, runtime, encoding, fs, cache, metricsql | in progress |
| 2 | Vertical slice: mergeset, storage, http, influx ingest, promql + query_range -> TSBS runs | - |
| 3 | Breadth: other protocols, relabel, promscrape + discovery, streamaggr, graphite, UI | - |
| 4 | apptest suite, Go/Rust response and on-disk equivalence | - |
| 5 | Tuning until every benchmark metric beats Go; final 3-day confirmation | - |

## Log
- 2026-12-26: Go baseline run go-1 (`~/esmetrics-ref/work/result-go-1.json`). Still to do: 2 more Go runs, alternating with Rust.
