#!/bin/sh
# Usage: run.sh check|bench|bench-index|bench-ingest
#
# check: Go v1.159.0 and Rust read parts, partitions, indexes and whole storages written by each other.
# bench: the same work with samples in Go and Rust on a single CPU.
# bench-index: the same work with the index in Go and Rust.
# bench-ingest: ingestion of GOCOMPAT_STEPS (1000 by default) samples for each of 40K series in Go and Rust.
#
# The Go code is added to package lib/storage via a build overlay, so the reference tree isn't modified.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
ref=${VM_REF:-$("$here/../../../tools/upstream.py" home)/VictoriaMetrics}
dir=$(mktemp -d)
log=$dir/log
trap 'rm -rf "$dir"' EXIT
export GOCOMPAT_DIR="$dir"

printf '{"Replace":{"%s/lib/storage/zz_gocompat_test.go":"%s/compat_test.go","%s/lib/storage/zz_goindexcompat_test.go":"%s/index_compat_test.go","%s/lib/storage/zz_gostoragecompat_test.go":"%s/storage_compat_test.go"}}' "$ref" "$here" "$ref" "$here" "$ref" "$here" >"$dir/overlay.json"
(cd "$ref" && go test -mod=vendor -overlay "$dir/overlay.json" -c -o "$dir/go.test" ./lib/storage)
(cd "$here" && cargo build -q --release --example gocompat)
target=$(cd "$here" && cargo metadata --format-version 1 --no-deps | sed 's/.*"target_directory":"\([^"]*\)".*/\1/')
rust="$target/release/examples/gocompat"
mkdir "$dir/go" "$dir/rust" "$dir/cwd"
cd "$dir/cwd"

case "$1" in
check)
    "$dir/go.test" -test.run '^TestGoCompat(Index|Storage)?Write$' >>"$log" 2>&1
    "$rust" write 2>>"$log"
    "$rust" read 2>>"$log"
    "$dir/go.test" -test.run '^TestGoCompat(Index)?Read$' >>"$log" 2>&1
    # Both sides dump the data written by both sides. Parts are written from the same rows, so all their dumps
    # must be equal. The set of parts in a partition depends on timing, so compare only what the readers see.
    for name in part0 part1 part2 part3 merged remerged; do
        for dump in "go-$name.by-rust" "rust-$name.by-go" "rust-$name.by-rust"; do
            cmp "$dir/go-$name.by-go" "$dir/$dump"
        done
        echo "ok $name: $(wc -l <"$dir/go-$name.by-go") lines"
    done
    # Both sides write the same entries and find the same data.
    for name in index-per-day index-global; do
        for dump in "go-$name.by-rust" "rust-$name.by-go" "rust-$name.by-rust"; do
            cmp "$dir/go-$name.by-go" "$dir/$dump"
        done
        echo "ok $name: $(wc -l <"$dir/go-$name.by-go") lines"
    done
    for side in go rust; do
        cmp "$dir/$side-partition.by-go" "$dir/$side-partition.by-rust"
        echo "ok $side partition: $(wc -l <"$dir/$side-partition.by-go") lines"
    done
    cmp "$dir/go-merged.by-go" "$dir/go-remerged.by-go"
    # Both sides open the same storages in turn. The caches are left in place, so they are also written by the other side.
    for pass in 1 2; do
        GOCOMPAT_PASS=$pass "$rust" read-storage 2>>"$log" || { tail -n 20 "$log"; exit 1; }
        GOCOMPAT_PASS=$pass "$dir/go.test" -test.run '^TestGoCompatStorageRead$' >>"$log" 2>&1 || { tail -n 20 "$log"; exit 1; }
    done
    for name in storage-per-day storage-global storage-legacy; do
        for dump in "$dir"/*-$name.by-*; do
            cmp "$dir/go-$name.by-go1" "$dump"
        done
        echo "ok $name: $(wc -l <"$dir/go-$name.by-go1") lines, $(ls "$dir"/*-$name.by-* | wc -l) equal dumps"
    done
    echo "ok caches: $(grep -c 'ignoring the cache at' "$log") ignored by Rust, $(grep -c 'invalid cache at' "$log") reset by Go"
    for name in part0 merged; do
        for side in go rust; do
            echo "$side/$name: $(cd "$dir/$side/$name" && wc -c *.bin | tr -s ' \n' ' ')"
        done
    done
    ;;
bench)
    # Take the best of a few runs on a busy machine.
    taskset -c 2 "$dir/go.test" -test.run '^$' -test.bench GoCompat -test.benchtime 1s -test.count 4
    taskset -c 2 "$rust" bench
    ;;
bench-ingest)
    export GOCOMPAT_STEPS="${GOCOMPAT_STEPS:-1000}"
    ingest() {
        "$dir/go.test" -test.run '^TestGoCompatIngestBench$' 2>>"$log" | grep samples
        "$rust" bench-ingest shared 2>>"$log"
        "$rust" bench-ingest rows 2>>"$log"
    }
    for run in 1 2 3; do
        mkdir "$dir/run$run"
        GOCOMPAT_DIR="$dir/run$run" ingest
    done
    (cd "$dir/run3" && du -sk ./*/data ./*/cache)
    echo "generation of samples only:"
    GOCOMPAT_GENERATE_ONLY=1 ingest
    ;;
bench-index)
    "$dir/go.test" -test.run '^TestGoCompatIndexBench$' 2>>"$log" | grep -E 'cpu-ns|parts'
    "$rust" bench-index 2>>"$log"
    ;;
esac
