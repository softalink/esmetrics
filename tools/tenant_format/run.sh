#!/bin/bash
# Updates crates/vm-storage-cluster/testdata/go_format.txt with the encodings of the Go cluster version, runs the tests which
# compare the Rust port with it, and checks that Go reads the index and the data dir written by these tests.
# The Go sources aren't modified.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
REF=${VM_CLUSTER_REF:-$HOME/esmetrics-ref/VictoriaMetrics-cluster}
GOLDEN=$ROOT/crates/vm-storage-cluster/testdata/go_format.txt
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
cat > "$TMP/overlay.json" <<JSON
{"Replace": {"$REF/app/tenantformat/main.go": "$ROOT/tools/tenant_format/main.go",
             "$REF/lib/storage/tenant_format_export.go": "$ROOT/tools/tenant_format/export.go"}}
JSON
run_go() { (cd "$REF" && go run -overlay "$TMP/overlay.json" ./app/tenantformat "$@"); }
run_go "$GOLDEN"
(cd "$ROOT" && TENANT_FORMAT_DIR="$TMP/rust" cargo test -p vm-storage-cluster --test go_format)
run_go "$GOLDEN" "$TMP/rust"
