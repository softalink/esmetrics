#!/bin/bash
# Builds the Go programs of the ported version which bench/rounds.py needs on Windows, with the flags of upstream's releases. Prints their directory.
set -euo pipefail
cd "$(dirname "$0")/.."
home=$(tools/upstream.py home) version=$(head -1 UPSTREAM)
out=$home/windows
if [[ ! -d $out ]]; then
  rm -rf "$out.partial"
  export CGO_ENABLED=0 GOOS=windows GOARCH=amd64
  for app in victoria-metrics vmstorage vminsert vmselect; do
    tree=VictoriaMetrics-cluster
    [[ $app != victoria-metrics ]] || tree=VictoriaMetrics
    (cd "$home/$tree" && go build -mod=vendor -trimpath -buildvcs=false -tags 'netgo osusergo' \
      -ldflags "-X github.com/VictoriaMetrics/VictoriaMetrics/lib/buildinfo.Version=$app-20260101-000000-tags-$version" \
      -o "$out.partial/$app-windows-amd64-prod.exe" "./app/$app")
  done
  mv "$out.partial" "$out"
fi
echo "$out"
