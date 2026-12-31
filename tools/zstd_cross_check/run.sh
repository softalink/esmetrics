#!/bin/bash
# Updates crates/esm-encoding/testdata/zstd: writes the frames of the Rust port, checks that both Go decoders read them,
# and writes the frames of the pure Go encoder. The unit tests then compare the former and decode the latter.
#
# Run it after changes in the frames, e.g. when libzstd is updated. The Go sources aren't modified.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
REF=${VM_REF:-$("$ROOT/tools/upstream.py" home)/VictoriaMetrics}
DIR=$ROOT/crates/esm-encoding/testdata/zstd
mkdir -p "$DIR"
(cd "$ROOT" && UPDATE_ZSTD_FRAMES=1 cargo test -p esm-encoding --lib zstd::tests::frames_are_the_ones_checked_with_go)
OVERLAY=$(mktemp)
trap 'rm -f "$OVERLAY"' EXIT
echo "{\"Replace\": {\"$REF/app/zstdcheck/main.go\": \"$ROOT/tools/zstd_cross_check/main.go\"}}" > "$OVERLAY"
cd "$REF" && go run -overlay "$OVERLAY" ./app/zstdcheck "$DIR"
