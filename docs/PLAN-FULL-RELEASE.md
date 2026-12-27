# Plan: the rest of the release

Decided by the user on 2026-12-27 (see docs/STATUS.md). Rules and gates are those of docs/DESIGN.md. Go sources: `~/esmetrics-ref/VictoriaMetrics`
(v1.159.0) and `~/esmetrics-ref/VictoriaMetrics-cluster` (v1.159.0-cluster). Sizes are lines of Go without tests / Go unit tests.

| Wave | Content | Size | Done when |
|---|---|---|---|
| 6 | Security review of the existing code, fixes. Test gaps: 3 exclusions, partial ports, 10x time limits. `TestLegacy*Single*` of apptest, which the filter `TestSingle` skipped so far | - | findings closed, tests pass |
| 7 | Libraries: persistentqueue, jwt, certwatcher, consistenthash, mdx, tenantmetrics, backup (fs, S3, GCS, Azure) | 60 tests | unit tests ported |
| 8a | vmauth | 4.3k / 44 | unit tests, apptest `vmauth_*`, responses equal to Go's |
| 8b | vmagent | 5.4k / 14 | unit tests, apptest `vmagent_*` |
| 8c | vmalert, vmalert-tool | 10.5k / 118 | unit tests |
| 8d | vmbackup, vmrestore | 0.4k / 1 | unit tests, apptest backup and restore; backups exchangeable with Go's |
| 8e | vmctl | 7.9k / 33 | unit tests, apptest `vmctl_*` with the Rust vmctl |
| 9a | Tenants in storage (accountID, projectID in TSID, index keys and metric names), without cost for the single-node server | ~3k changed | cluster variant of the lib/storage tests; data dirs exchangeable with Go's vmstorage |
| 9b | Cluster RPC: handshake, connection pool, vminsertapi, vmselectapi, clusternative | ~2k | unit tests; mixed Go and Rust nodes work together |
| 9c | vmstorage, vminsert, vmselect | ~8k | apptest `TestCluster*`, `TestMixed*`, `TestLegacy*Cluster*` |
| 10 | Security review of the new code; TSBS for the cluster (definitions fixed in bench/README.md before the first Rust numbers); repeat of the single-node benchmark, which must not get worse | - | all gates |

vmui is embedded prebuilt, as before. victoria-logs, vmgateway and vmbackupmanager have no source in this release (enterprise or moved away).

Decisions:
- **Tenants (9a):** decided by a trial on 2026-12-27. A second package `vm-storage-cluster` compiles the files of `vm-storage` through `#[path]`; only
  `tenant.rs` differs (zero-sized for single-node, 8 bytes for the cluster). No features, `cfg` or type parameters. Crates which name storage types and
  serve both products get the same treatment. Both packages must never be linked into one binary. The tenant is a mandatory argument, never a
  default, and every cache key contains it. The trial's single-node build did the same work as before; note that code placement alone moves the load CPU by up to
  3%. The merge of 9a is gated on the 3-day benchmark against `result-fin-*` (tag `single-node-baseline`).
- **Dependencies:** no new ones. S3, GCS and Azure are used over their REST APIs with the HTTP client of vm-http; Go templates, Prometheus blocks and remote read
  are ported as far as the release uses them.
- **Test manifest:** gets a column for the source tree. A test which exists in both trees with different bodies needs its own Rust test.
- **Reference binaries:** `~/esmetrics-ref/release/{vmutils,victoria-metrics}-linux-amd64-v1.159.0*` on agent-2.home, checksums verified.
