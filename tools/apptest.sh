#!/bin/bash
# Runs Go's integration tests (apptest) against a single-node binary.
#
# Usage: apptest.sh <binary> [test regexp, default ^TestSingle]
#
# The tests run in a private copy of the Go tree, which is created on the first run. The other
# apps the tests need (vmagent, vmauth, vmctl, vmbackup, vmrestore) are Go builds from that copy.
# Prints one line per top-level test, and fails if any test fails.
# The full output is in $APPTEST_DIR.out/.
set -euo pipefail
BINARY=$(realpath "$1"); RUN=${2:-^TestSingle}
REF=${VM_REF:-$HOME/esmetrics-ref/VictoriaMetrics}
COPY=${APPTEST_DIR:-$HOME/esmetrics-ref/apptest-copy}
OUT=$COPY.out
export GOFLAGS=-mod=vendor GOPROXY=off

[[ -d $COPY ]] || cp -r "$REF" "$COPY"
mkdir -p "$OUT/tmp"
cd "$COPY"
for app in vmagent vmauth vmctl vmbackup vmrestore; do
  [[ -x bin/$app-race ]] || go build -o "bin/$app-race" "./app/$app"
done

# The tests leave data directories behind in TMPDIR.
trap 'rm -rf "$OUT/tmp"' EXIT
status=0
TMPDIR=$OUT/tmp VMSINGLE_PATH=$BINARY \
  go test ./apptest/tests -run "$RUN" -count=1 -timeout=30m -json > "$OUT/result.json" 2> "$OUT/stderr.txt" || status=$?

python3 - "$OUT" <<'PY'
import collections, json, sys
out, result = sys.argv[1], {}
logs = collections.defaultdict(list)
for line in open(f"{out}/result.json"):
    try:
        e = json.loads(line)
    except ValueError:
        continue
    top = e.get("Test", "").split("/")[0]
    if e["Action"] == "output":
        logs[top].append(e["Output"])
    elif top and e["Action"] == "run":
        result.setdefault(e["Test"], ("running", 0))
    elif top and e["Action"] in ("pass", "fail", "skip"):
        result[e["Test"]] = (e["Action"], e.get("Elapsed", 0))
for name, lines in logs.items():
    with open(f"{out}/{name or 'package'}.log", "w") as f:
        f.writelines(lines)
for name, (action, elapsed) in sorted(result.items()):
    if "/" not in name or action not in ("pass", "skip"):
        print(f"{action:8} {elapsed:7.2f}s  {name}")
print(dict(collections.Counter(a for n, (a, _) in result.items() if "/" not in n)), f"logs: {out}")
PY
exit $status
