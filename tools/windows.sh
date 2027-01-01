#!/bin/bash
# Builds, checks or tests the working tree of the current directory on a Windows host. This isn't one of the gates.
#
# Usage: windows.sh <ssh host> check                  clippy for all the programs and tests
#        windows.sh <ssh host> test [cargo args]      cargo test, for the whole workspace by default
#        windows.sh <ssh host> build <dir>            release build; copies the programs to %USERPROFILE%\esmetrics-ref\<dir>
#        windows.sh <ssh host> run <cmd.exe command>  anything else, e.g. a benchmark or one of tools/*.py
#
# The host needs OpenSSH, Git, Python 3 and the C++ build tools of Visual Studio. The sources are copied to %USERPROFILE%\esmetrics, files which are gone
# here are deleted there. %USERPROFILE%\esmetrics-ref\env.cmd is called first, if it exists, e.g. to select a Rust toolchain. The host runs one command at a
# time; what a stopped call left running there is ended.
#
# The exit code is 1 if the command failed, and 120 or more if the copy or the connection did.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
HOST=$1 ACTION=$2; shift 2
exec 8> "${ESMETRICS_REF:-$HOME/esmetrics-ref}/windows.lock"
flock 8
TMP=$(mktemp -d); trap 'rm -rf "$TMP"' EXIT

git ls-files -co --exclude-standard | while read -r f; do [[ ! -e $f ]] || echo "$f"; done > "$TMP/files.txt"
# The files keep their times, so cargo builds only what has changed.
tar -czf "$TMP/src.tgz" -T "$TMP/files.txt"

case $ACTION in
  check) COMMAND='cargo clippy --workspace --all-targets --locked -- -D warnings' ;;
  test) COMMAND="cargo test --no-fail-fast ${*:---workspace}" ;;
  build) COMMAND="cargo build --release --locked --workspace --bins || exit /b 1
if not exist ..\\esmetrics-ref\\$1 mkdir ..\\esmetrics-ref\\$1
copy /y target\\release\\*.exe ..\\esmetrics-ref\\$1\\" ;;
  run) COMMAND=$* ;;
  *) echo "unknown action: $ACTION" >&2; exit 2 ;;
esac

cat > "$TMP/unpack.ps1" <<'PS'
$ErrorActionPreference = 'Stop'
$ref, $src = "$HOME\esmetrics-ref", "$HOME\esmetrics"
New-Item -ItemType Directory -Force $src | Out-Null
Set-Location $src
# The benchmarks come first, as they would start the next server. Their Python is the one of the system.
Get-CimInstance Win32_Process | Where-Object { $_.Name -like 'python*' -and $_.CommandLine -match '\\esmetrics\\bench[\\/](rounds|run|run_cluster)\.py' } |
    ForEach-Object { Stop-Process -Force -Id $_.ProcessId -ErrorAction SilentlyContinue }
Get-Process | Where-Object { $_.Path -and ($_.Path.StartsWith("$src\") -or $_.Path.StartsWith("$ref\")) } | Stop-Process -Force -ErrorAction SilentlyContinue
if (Test-Path "$ref\files.last") {
    $new = [Collections.Generic.HashSet[string]][string[]](Get-Content "$ref\files.txt")
    Get-Content "$ref\files.last" | Where-Object { $_ -and -not $new.Contains($_) } | ForEach-Object { Remove-Item $_ -ErrorAction SilentlyContinue }
    # Cargo takes every directory in crates for a package, also an empty one.
    Get-ChildItem crates -Recurse -Directory | Sort-Object { $_.FullName.Length } -Descending |
        Where-Object { -not (Get-ChildItem $_.FullName -Force) } | Remove-Item
}
tar -xf "$ref\src.tgz"
if ($LASTEXITCODE) { exit 1 }
Move-Item -Force "$ref\files.txt" "$ref\files.last"
exit 0
PS
printf '@echo off\nif exist %%USERPROFILE%%\\esmetrics-ref\\env.cmd call %%USERPROFILE%%\\esmetrics-ref\\env.cmd\ncd /d %%USERPROFILE%%\\esmetrics || exit /b 9\n%s\n' "$COMMAND" |
  sed 's/$/\r/' > "$TMP/action.cmd"

# The default shell of the host may be cmd.exe or PowerShell, so each command is one which both understand.
{
  ssh -n "$HOST" 'powershell -NoProfile -Command "New-Item -ItemType Directory -Force esmetrics-ref | Out-Null"' &&
    scp -q "$TMP"/{src.tgz,files.txt,unpack.ps1,action.cmd} "$HOST:esmetrics-ref/" &&
    ssh -n "$HOST" 'powershell -NoProfile -ExecutionPolicy Bypass -File esmetrics-ref\unpack.ps1'
} || { echo "windows.sh: can't copy the files to $HOST" >&2; exit 120; }
ssh -n "$HOST" 'cmd /c esmetrics-ref\action.cmd'
