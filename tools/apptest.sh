#!/bin/bash
# Runs Go's integration tests (apptest) against a single-node binary, or against the programs of a cluster.
#
# Usage: apptest.sh <binary> [test regexp, default ^Test(Single|Legacy[0-9]+Single)]
#        apptest.sh <dir with esstorage, esinsert, esselect and esmetrics> [test regexp, default ^Test(Cluster|Mixed|Legacy[0-9]+Cluster)]
#
# For a cluster, VMSTORAGE_PATH, VMINSERT_PATH, VMSELECT_PATH and VMSINGLE_PATH (used by TestMixed*) replace single programs, e.g. with official ones.
#
# The tests run in a private copy of the Go tree, which is created on the first run. For the other apps the tests
# need, the usual variables of apptest select the binary: VMAGENT_PATH, VMAUTH_PATH, VMCTL_PATH, VMBACKUP_PATH and
# VMRESTORE_PATH. Without them the apps are Go builds from that copy.
#
# The TestLegacy* tests need the official binaries of old releases: VMSINGLE_V1_132_0_PATH and VMSINGLE_V1_157_0_PATH,
# by default victoria-metrics-linux-amd64-<version>/victoria-metrics-prod in $VM_RELEASES (those which `tools/upstream.py fetch` downloaded).
# For a cluster these are VMSTORAGE_V1_132_0_PATH and VMSTORAGE_V1_157_0_PATH, by default vmstorage-prod in
# victoria-metrics-linux-amd64-<version>-cluster.
#
# The tests of backups run one after the other, since they use the same port. PARALLEL_BACKUPS=1 runs them in parallel, as plain `go test` does.
#
# Tests which failed because a port was in use are repeated once, one after the other, if no test failed for another reason.
#
# Prints the binaries used and one line per top-level test, and fails if any test fails.
# The full output is in $APPTEST_DIR.out/.
set -euo pipefail

# Prints the absolute path of an executable, since the tests run in another directory.
executable() {
  [[ -f $1 && -x $1 ]] || { echo "not an executable file: $1" >&2; return 1; }
  realpath "$1"
}

if [[ -d $1 ]]; then
  RUN=${2:-^Test(Cluster|Mixed|Legacy[0-9]+Cluster)}
  OLD_APP=vmstorage; SUFFIX=-cluster
  for app in vmstorage:esstorage vminsert:esinsert vmselect:esselect vmsingle:esmetrics; do
    var=${app%:*}; var=${var^^}_PATH
    path=$(executable "${!var:-$1/${app#*:}}"); export "$var=$path"
    echo "${app%:*}: $path"
  done
else
  RUN=${2:-^Test(Single|Legacy[0-9]+Single)}
  OLD_APP=vmsingle; SUFFIX=
  VMSINGLE_PATH=$(executable "$1"); export VMSINGLE_PATH
  echo "vmsingle: $VMSINGLE_PATH"
fi
TOOLS=$(cd "$(dirname "$0")" && pwd)
REF=${VM_REF:-$("$TOOLS/upstream.py" home)/VictoriaMetrics$SUFFIX}
RELEASES=${VM_RELEASES:-$("$TOOLS/upstream.py" home)/release}
if [[ $RUN == *Legacy* ]]; then
  for version in $(grep -rhoE "${OLD_APP^^}_V[0-9_]+_PATH" "$REF/apptest" | sed -E 's/.*_V([0-9]+)_([0-9]+)_([0-9]+)_PATH/v\1.\2.\3/' | sort -u); do
    var=${OLD_APP^^}_${version^^}_PATH; var=${var//./_}
    old=$RELEASES/victoria-metrics-linux-amd64-$version$SUFFIX/${OLD_APP/vmsingle/victoria-metrics}-prod
    path=$(executable "${!var:-$old}"); export "$var=$path"
    echo "$OLD_APP $version: $path"
  done
fi
COPY=${APPTEST_DIR:-$("$TOOLS/upstream.py" home)/apptest-copy$SUFFIX}
OUT=$COPY.out
START_DIR=$PWD
export GOFLAGS=-mod=vendor GOPROXY=off

[[ -d $COPY ]] || cp -r "$REF" "$COPY"
mkdir -p "$OUT/tmp"
cd "$COPY"
for app in vmagent vmauth vmctl vmbackup vmrestore; do
  var=${app^^}_PATH
  if [[ -n ${!var:-} ]]; then
    path=$(cd "$START_DIR" && executable "${!var}"); export "$var=$path"
    echo "$app: $path"
  else
    [[ -x bin/$app-race ]] || go build -o "bin/$app-race" "./app/$app"
    echo "$app: Go build from $COPY"
  fi
done

# The tests leave data directories behind in TMPDIR.
trap 'rm -rf "$OUT/tmp"' EXIT
# A failed test leaves its data in the tree, which makes it fail again in the next run.
rm -rf apptest/tests/Test*/
status=0
run_tests() {
  TMPDIR=$OUT/tmp go test ./apptest/tests -count=1 -timeout=30m -json "$@" >> "$OUT/result.json" 2>> "$OUT/stderr.txt" || status=$?
}
rm -f "$OUT/result.json" "$OUT/stderr.txt"
# The tests start vmbackup and vmrestore with their default port, so those which run at the same time can fail.
BACKUPS=$(go test ./apptest/tests -list "$RUN" | grep '^Test.*BackupRestore$' | paste -sd'|') || BACKUPS=
if [[ -n $BACKUPS && -z ${PARALLEL_BACKUPS:-} ]]; then
  run_tests -run "$RUN" -skip "^($BACKUPS)\$"
  run_tests -run "^($BACKUPS)\$" -parallel=1
else
  run_tests -run "$RUN"
fi

# Some tests use fixed ports which the system also gives to outgoing connections. Repeat those which failed for this reason, if all did.
TAKEN=$(python3 - "$OUT/result.json" <<'PY'
import collections, json, re, sys
logs, failed = collections.defaultdict(str), set()
for line in open(sys.argv[1]):
    try:
        e = json.loads(line)
    except ValueError:
        continue
    top = e.get("Test", "").split("/")[0]
    logs[top] += e.get("Output", "")
    if top and e["Action"] == "fail":
        failed.add(top)
if all(re.search("address already in use", logs[t], re.I) for t in failed):
    print("|".join(sorted(failed)))
PY
)
if [[ $status != 0 && -n $TAKEN ]]; then
  echo "=== a port was in use: $TAKEN failed"
  rm -rf apptest/tests/Test*/
  status=0
  run_tests -run "^($TAKEN)\$" -parallel=1
fi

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
