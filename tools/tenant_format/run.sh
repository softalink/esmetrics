#!/bin/bash
# Updates crates/esm-storage-cluster/testdata/go_format.txt with the encodings of the Go cluster version, runs the tests which
# compare the Rust port with it, and checks that Go reads the index and the data dir written by these tests.
# Then it passes a storage with legacy indexes between both sides.
# The Go sources aren't modified.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
REF=${VM_CLUSTER_REF:-$("$ROOT/tools/upstream.py" home)/VictoriaMetrics-cluster}
GOLDEN=$ROOT/crates/esm-storage-cluster/testdata/go_format.txt
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
cat > "$TMP/overlay.json" <<JSON
{"Replace": {"$REF/app/tenantformat/main.go": "$ROOT/tools/tenant_format/main.go",
             "$REF/lib/storage/tenant_format_export.go": "$ROOT/tools/tenant_format/export.go",
             "$REF/lib/storage/tenant_legacy_test.go": "$ROOT/tools/tenant_format/legacy_test.go"}}
JSON
run_go() { (cd "$REF" && go run -overlay "$TMP/overlay.json" ./app/tenantformat "$@"); }
run_go "$GOLDEN"
(cd "$ROOT" && TENANT_FORMAT_DIR="$TMP/rust" cargo test -p esm-storage-cluster --test go_format)
run_go "$GOLDEN" "$TMP/rust"

# A storage with legacy indexes is changed by both sides in turn.
export TENANT_LEGACY_DIR="$TMP/legacy"
legacy_go() { (cd "$REF" && TENANT_LEGACY_STEP=$1 go test -overlay "$TMP/overlay.json" -count=1 -run '^TestTenantLegacy$' ./lib/storage); }
legacy_rust() { (cd "$ROOT" && cargo run -q -p esm-storage-cluster --example legacy -- "$TENANT_LEGACY_DIR" "$1"); }
legacy_go write
legacy_rust 1
legacy_go read
legacy_rust 2
