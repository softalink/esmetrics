#!/bin/bash
# Builds the embedded web interface, EsMetrics UI, from upstream's vmui: copies the sources, applies tools/esmui/rebrand.patch, builds and
# checks the result, and replaces crates/esm-app-select/esmui and the list of its files. Nothing changes here if a step before fails.
# See tools/esmui/README.md.
#
# Usage: build_esmui.sh [VictoriaMetrics]   the directory of upstream's single-node sources; by default those of the ported version
#
# Needs Docker, rustfmt, and access to the npm registry. The result is reproducible.
set -euo pipefail
cd "$(dirname "$0")/.."
SOURCE=${1:-$(tools/upstream.py home)/VictoriaMetrics}
# As in upstream's app/vmui/Dockerfile-build, with the full version. An unpatched build equals upstream's prebuilt files.
NODE=node:22.24.0-alpine3.24
CRATE=crates/esm-app-select

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
cp -r "$SOURCE/app/vmui/packages/vmui/." "$WORK"
cp "$SOURCE/docs/victoriametrics/MetricsQL.md" "$WORK/src/assets/"
patch -d "$WORK" -p1 --no-backup-if-mismatch < tools/esmui/rebrand.patch
rm "$WORK/public/preview.jpg"

docker run --rm --user "$(id -u):$(id -g)" -e NPM_CONFIG_CACHE=/tmp/npm -v "$WORK:/build" -w /build "$NODE" \
  sh -c "npm ci --no-audit --no-fund --loglevel=error && npm run lint && npm run typecheck && npm run test && npm run build"

fail() { echo "$1" >&2; exit 1; }
BUILD=$WORK/build
grep -q "<title>EsMetrics UI</title>" "$BUILD/index.html" || fail "the title isn't EsMetrics UI"
grep -qF "graph|vmui|esmui" "$BUILD"/assets/index-*.js || fail "the interface doesn't find the API from /esmui/"
! grep -rnoE ".{0,40}(//|www\.)victoriametrics\.com" "$BUILD" --include=*.html --include=*.js --include=*.json || fail "links to upstream's site"
echo "Texts which name VictoriaMetrics; only the copyright and names in the code should be left:"
grep -rn VictoriaMetrics "$WORK/src" --include=*.ts --include=*.tsx | grep -v "github.com/VictoriaMetrics" | sed "s|^$WORK/||"

rm -r "$CRATE/esmui"
cp -r "$BUILD" "$CRATE/esmui"
LIST=$CRATE/src/esmui/files.rs
{
  sed '/&\[$/q' "$LIST"
  (cd "$CRATE" && find esmui -type f | LC_ALL=C sort) | sed 's|^es\(.*\)|    ("v\1", include_bytes!("../../es\1")),|'
  echo "];"
} > "$WORK/files.rs"
rustfmt --edition 2024 --config-path rustfmt.toml "$WORK/files.rs"
cp "$WORK/files.rs" "$LIST"
