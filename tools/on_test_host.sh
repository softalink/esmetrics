#!/bin/bash
# Runs a command for the working tree in the current directory on the Linux host for builds and tests, $ESMETRICS_TEST_HOST, or here if that isn't set.
#
# Usage: on_test_host.sh <command> [args...]    e.g. on_test_host.sh cargo test -p esm-storage, or on_test_host.sh tools/gates.sh
#        on_test_host.sh --sources [version...] fetch the upstream sources from the host to ~/esmetrics-ref here, by default those of the ported version
#        on_test_host.sh --clean                delete the copy of this branch on the host
#
# The host gets a copy of the tree with the uncommitted changes in ~/esmetrics-test, which is no place to work in: every call replaces it, but keeps
# target/. What the command changes in the tree is applied here, too, and so are the logs of the gates. The host runs one command at a time. If this
# script is stopped, its command goes on there, and the next one waits for its end. A command is stopped after 12 hours, with the exit code 124.
#
# The exit code is the one of the command, or 120 or more if the copy, the connection or applying the changes failed. The host needs bash, SSH access
# with a key, rsync, git, and what the command needs, such as the toolchains in its ~/esmetrics-ref/env.sh.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
BASE=${ESMETRICS_REF:-$HOME/esmetrics-ref}
[[ -n ${ESMETRICS_TEST_HOST+set} || ! -f $BASE/env.sh ]] || . "$BASE/env.sh"
HOST=${ESMETRICS_TEST_HOST:-}
[[ $# -gt 0 ]] || { sed -n '2,/^set /{/^#/p}' "$0" >&2; exit 2; }
fail() { echo "on_test_host.sh: $1" >&2; exit "${2:-120}"; }

commit=$(git rev-parse HEAD) version=$(head -1 UPSTREAM)
if [[ $1 == --sources ]]; then
  shift
  [[ -n $HOST ]] || exit 0
  for v in "${@:-$version}"; do
    mkdir -p "$BASE/$v"
    rsync -a --delete "$HOST:esmetrics-ref/$v/"{VictoriaMetrics,VictoriaMetrics-cluster,ext} "$BASE/$v/" || fail "can't fetch the sources of $v"
  done
  exit
fi
if [[ -z $HOST ]]; then
  [[ $1 == --clean ]] || exec "$@"
  exit 0
fi

branch=$(git symbolic-ref -q --short HEAD || echo detached)
# The hash tells branches of the same name in other clones apart.
COPY=esmetrics-test/${branch//[^A-Za-z0-9._-]/-}-$(printf '%s\n' "$HOSTNAME" "$PWD" "$branch" | sha256sum | head -c 8)
# shellcheck disable=SC2029
if [[ $1 == --clean ]]; then
  ssh -n "$HOST" "rm -rf ~/$COPY ~/$COPY.new ~/$COPY.new.patch"
  exit
fi

# upgrade.sh forbids Git to push and to use SSH. This is no publishing, so it is allowed here.
to_host() { env -u GIT_SSH_COMMAND -u GIT_CONFIG_COUNT "$@"; }

exec 8> "$(git rev-parse --git-path on_test_host.lock)"
flock 8
# A command of a stopped call may still use the copy, so the new files wait beside it for the lock of the host.
# shellcheck disable=SC2029
ssh -n "$HOST" "mkdir -p ~/$COPY.new && { [[ -d $COPY/.git ]] || git init -q -b copy $COPY; } && rm -f $COPY.new.patch" || fail "can't prepare $HOST"
to_host git push -q --force "$HOST:$COPY" "HEAD:refs/incoming/head" || fail "can't copy the commit"
rsync -a --delete --exclude=/.git --exclude=/target '--filter=:- .gitignore' ./ "$HOST:$COPY.new/" || fail "can't copy the files"

rc=0
# shellcheck disable=SC2029
ssh -n "$HOST" "bash -c $(printf '%q' "$(cat <<REMOTE
set -uo pipefail
exec 9> ~/esmetrics-test/lock; flock -w 50000 9 || exit 120
cd ~/$COPY && git update-ref refs/heads/copy $commit && git symbolic-ref HEAD refs/heads/copy || exit 120
# Changed files get the time of this host, not the one of the edit: Cargo would take a file for old which was edited during the previous build.
rsync -rlp --checksum --delete --exclude=/.git --exclude=/target '--filter=:- .gitignore' ../$(basename "$COPY").new/ ./ && git reset -q || exit 120
[[ ! -f ~/esmetrics-ref/env.sh ]] || . ~/esmetrics-ref/env.sh
unset ESMETRICS_TEST_HOST
export GH_CONFIG_DIR=/nonexistent GIT_SSH_COMMAND=false GIT_TERMINAL_PROMPT=0
# A tree with all the files, without touching the index.
snapshot() { cp .git/index .git/snapshot && GIT_INDEX_FILE=.git/snapshot git add -A && GIT_INDEX_FILE=.git/snapshot git write-tree; }
before=\$(snapshot) || exit 120
timeout -k 1m 12h $(printf '%q ' "$@") 9>&-
rc=\$?
after=\$(snapshot) && git diff --binary "\$before" "\$after" > ~/$COPY.new.patch || exit 120
exit \$rc
REMOTE
)")" || rc=$?
[[ $rc != 255 ]] || fail "no connection to $HOST, or it was lost" 121

patch=$(git rev-parse --git-path on_test_host.patch)
rm -f "$patch"
rsync -a "$HOST:$COPY.new.patch" "$patch" || fail "the command didn't run to its end on $HOST"
[[ ! -s $patch ]] || git apply --whitespace=nowarn "$patch" || fail "can't apply what the command changed, see $patch"
if [[ $1 == *gates.sh ]]; then
  # The host may shorten the commit to another length.
  mkdir -p "$BASE/$version/gates"
  rsync -a --exclude='/*/tmp' "$HOST:esmetrics-ref/$version/gates/${commit:0:7}*" "$BASE/$version/gates/" || echo "on_test_host.sh: there are no logs of the gates" >&2
fi
exit $rc
