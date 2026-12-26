#!/bin/bash
# Usage: gen.sh <scale> <days> - generates a TSBS cpu-only dataset and queries.
set -euo pipefail
SCALE=$1; DAYS=$2
BIN=${TSBS_BIN:-$HOME/esmetrics-ref/bin}
OUT=${DATA_ROOT:-$HOME/esmetrics-ref/data}/cpu-$SCALE-${DAYS}d
START=2026-01-01T00:00:00Z
END=$(date -u -d "2026-01-01 +$DAYS days" +%Y-%m-%dT00:00:00Z)
mkdir -p "$OUT"
COMMON="--format=victoriametrics --use-case=cpu-only --seed=123 --scale=$SCALE --timestamp-start=$START"
"$BIN/tsbs_generate_data" $COMMON --timestamp-end="$END" --log-interval=10s > "$OUT/load.influx"
for q in single-groupby-1-1-1 single-groupby-1-1-12 single-groupby-1-8-1 single-groupby-5-1-1 \
         single-groupby-5-1-12 single-groupby-5-8-1 cpu-max-all-1 cpu-max-all-8 \
         double-groupby-1 double-groupby-5 double-groupby-all; do
  n=1000; [[ $q == double-* ]] && n=100
  "$BIN/tsbs_generate_queries" $COMMON --timestamp-end="${END/00:00:00/00:00:01}" --queries=$n --query-type=$q > "$OUT/q-$q.dat"
done
ls -la "$OUT"
