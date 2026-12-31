#!/bin/bash
# Runs the checks which decide whether the port of the version in UPSTREAM is complete. Compares with the official programs, so
# `tools/upstream.py fetch` must have created the reference directory.
#
# Usage: gates.sh [gate...]     all the gates by default; `gates.sh -l` lists them
#
# Runs every gate even if others fail, prints a line for each, and exits with 1 if any failed. The working tree must be committed, and stays
# so: some gates regenerate files of the repository, and fail if these change. Logs and summary.txt are in <reference directory>/gates/<commit>.
set -uo pipefail
cd "$(dirname "$0")/.."
ROOT=$PWD
[[ -f ~/esmetrics-ref/env.sh ]] && . ~/esmetrics-ref/env.sh

GATES=(open-items version own-names fmt clippy build unit-tests manifest licenses help web-interface
  mergeset-format storage-format tenant-format tenant-exchange zstd-format
  apptest-single apptest-cluster responses responses-cluster esmagent esmctl
  esstorage esinsert esselect mixed-cluster)
[[ ${1:-} == -l ]] && { printf '%s\n' "${GATES[@]}"; exit; }
for gate in "$@"; do
  [[ " ${GATES[*]} " == *" $gate "* ]] || { echo "unknown gate: $gate" >&2; exit 2; }
done
[[ $# -gt 0 ]] && GATES=("$@")

read -r VERSION < UPSTREAM
UPSTREAM_DIR=$(tools/upstream.py home) || exit 2
[[ -z $(git status --porcelain) ]] || { echo "commit the changes first" >&2; exit 2; }
OUT=$UPSTREAM_DIR/gates/$(git rev-parse --short HEAD)
export TMPDIR=$OUT/tmp
mkdir -p "$TMPDIR"
BIN=$ROOT/target/release
GO_SINGLE=$UPSTREAM_DIR/release/victoria-metrics-prod
GO_UTILS=$UPSTREAM_DIR/release/vmutils-linux-amd64-$VERSION
GO_CLUSTER=$UPSTREAM_DIR/release/victoria-metrics-linux-amd64-$VERSION-cluster

# Fails if the gate changed files of the repository, and shows how. The changes stay for a review.
unchanged() { git diff --stat -- "$@"; [[ -z $(git status --porcelain -- "$@") ]]; }

# The comparisons of clusters fail at midnight UTC, when vmstorage creates the index entries of the next day.
avoid_midnight() { while [[ $(date -u +%H) == 23 ]]; do sleep 60; done; }

run_gate() {
  case $1 in
    open-items) tools/upstream.py open ;;
    version) # Every program has the version in its default build info.
      [[ $(git grep -hoE -e '-esmetrics-", env!\("CARGO_PKG_VERSION"\), "-tags-v[^"]+' -- crates | sed -E 's/.*-tags-//; s/-cluster$//' | sort | uniq -c | xargs) == "11 $VERSION" ]] ;;
    own-names) # The comparisons accept upstream's names and logo in these places, as the official programs have them. The logo is its SVG paths.
      ! git grep -nE 'component of VictoriaMetrics|<h2>(vmagent|VictoriaMetrics|Single-node Victoria)|<title>vm|VictoriaMetrics is (Healthy|Ready)|M24\.5475|M6\.12 10\.48|M6\.11767' -- crates &&
        ! cmp -s crates/esm-http/src/httpserver/favicon.ico "$UPSTREAM_DIR/VictoriaMetrics/lib/httpserver/favicon.ico" ;;
    fmt) cargo fmt --all -- --check ;;
    clippy) cargo clippy --workspace --all-targets --locked -- -D warnings ;;
    build) cargo build --release --locked --workspace ;;
    unit-tests) cargo test --workspace --release --locked --no-fail-fast ;;
    manifest) tools/test_manifest.py gen && unchanged docs/tests && tools/test_manifest.py check --complete ;;
    licenses) tools/third_party_licenses.py > "$TMPDIR/licenses" && cp "$TMPDIR/licenses" THIRD_PARTY_LICENSES.txt && unchanged THIRD_PARTY_LICENSES.txt ;;
    help) tools/compare_help.py --no-build ;;
    web-interface) tools/build_esmui.sh && unchanged crates/esm-app-select ;;
    mergeset-format) crates/esm-mergeset/interop/run.sh ;;
    storage-format) crates/esm-storage/gocompat/run.sh check ;;
    tenant-format) tools/tenant_format/run.sh && unchanged crates ;;
    tenant-exchange) cargo build --release --locked -p esm-storage-cluster --example exchange &&
      tools/tenant_format/exchange.py "$GO_CLUSTER" "$BIN/examples/exchange" ;;
    zstd-format) tools/zstd_cross_check/run.sh && unchanged crates ;;
    apptest-single) apptest "$BIN/esmetrics" ;;
    apptest-cluster) apptest "$BIN" ;;
    responses) tools/compare_responses.py --rust "$BIN/esmetrics" ;;
    responses-cluster) tools/compare_cluster_tsbs.py --rust "$BIN" ;;
    # Aggregates of 1s depend on the time of the start: Go against Go also differs in a part of the runs.
    esmagent) for _ in 1 2 3 4; do
        tools/compare_esmagent.py --go "$GO_UTILS/vmagent-prod" --rust "$BIN/esmagent" && return
        echo "=== compare_esmagent.py failed"
      done; return 1 ;;
    esmctl) tools/compare_esmctl.py "$GO_UTILS/vmctl-prod" "$BIN/esmctl" ;;
    esstorage) avoid_midnight; tools/cluster_compat.py "$GO_CLUSTER" "$BIN/esstorage" ;;
    esinsert) avoid_midnight; tools/esinsert_compat.py "$GO_CLUSTER" "$BIN/esinsert" ;;
    esselect) avoid_midnight; tools/esselect_compat.py "$GO_CLUSTER" "$BIN/esselect" ;;
    mixed-cluster) avoid_midnight; tools/mixed_cluster.py "$GO_CLUSTER" "$BIN" ;;
  esac
}

# Go's integration tests with Rust programs only.
apptest() {
  VMAGENT_PATH=$BIN/esmagent VMAUTH_PATH=$BIN/esmauth VMCTL_PATH=$BIN/esmctl VMBACKUP_PATH=$BIN/esbackup VMRESTORE_PATH=$BIN/esrestore \
    tools/apptest.sh "$1"
}

# For the shell which `timeout` starts.
export -f run_gate apptest unchanged avoid_midnight
export ROOT VERSION UPSTREAM_DIR BIN GO_SINGLE GO_UTILS GO_CLUSTER

failed=0
echo "$VERSION, commit $(git rev-parse --short HEAD), logs in $OUT" | tee "$OUT/summary.txt"
for gate in "${GATES[@]}"; do
  start=$SECONDS
  # A deadlock in the port must not stop everything. The limit includes the wait for midnight.
  if timeout -k 1m 3h bash -uo pipefail -c 'run_gate "$1"' _ "$gate" > "$OUT/$gate.log" 2>&1 < /dev/null; then result=ok; else result=FAILED; failed=1; fi
  retries=$(grep -c '^=== .* failed$' "$OUT/$gate.log")
  [[ $retries == 0 || $result == FAILED ]] || result="ok after $retries failed runs"
  printf '%-18s %5ds  %s\n' "$gate" $((SECONDS - start)) "$result" | tee -a "$OUT/summary.txt"
done
if [[ $failed == 0 ]]; then echo "all of these gates passed"; else echo "some gates FAILED"; fi | tee -a "$OUT/summary.txt"
exit $failed
