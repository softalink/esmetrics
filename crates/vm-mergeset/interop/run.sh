#!/usr/bin/env bash
# Checks that Go VictoriaMetrics reads and merges tables written by this crate, and the reverse.
# The Go sources aren't modified: main.go is added to the build via -overlay.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
ref=${VM_REF:-$("$here/../../../tools/upstream.py" home)/VictoriaMetrics}
mkdir -p "${TMPDIR:-/tmp}/vm-mergeset"
work=$(mktemp -d "${TMPDIR:-/tmp}/vm-mergeset/interop.XXXX")
trap 'rm -r "$work"' EXIT

echo "{\"Replace\":{\"$ref/app/mergeset-interop/main.go\":\"$here/main.go\"}}" >"$work/overlay.json"
(cd "$ref" && GOFLAGS=-mod=vendor GOPROXY=off go build -overlay "$work/overlay.json" -o "$work/go" ./app/mergeset-interop)
cargo build -q --release --manifest-path "$here/../Cargo.toml" --example interop
ln -s "$here/../../../target/release/examples/interop" "$work/rust"

for pair in "go rust" "rust go"; do
    read -r writer reader <<<"$pair"
    dir="$work/$writer-table"
    echo "== written by $writer, read and merged by $reader"
    "$work/$writer" write "$dir"
    "$work/$reader" check "$dir"
    # Tables created before v1.90.0 have no list of parts.
    rm "$dir/parts.json"
    "$work/$reader" merge "$dir"
    "$work/$reader" check "$dir"
    "$work/$writer" check "$dir"
    echo "size: $(du -bs "$dir" | cut -f1) bytes"
done 2> >(grep -v $'\tinfo\t' >&2)
echo OK
