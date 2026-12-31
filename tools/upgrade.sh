#!/bin/bash
# Keeps this repository equal to VictoriaMetrics without supervision: Claude Code ports what is new on a branch of its own, and tools/gates.sh
# decides whether the port is complete. `master` follows the upstream branches, and every release gets its tags. Nothing is pushed. See
# docs/UPGRADING.md.
#
# Usage: upgrade.sh [target]            port the oldest release without a tag here, or else the head of upstream's master; a target selects a release
#                                       or `master`. Continues an unfinished port
#        upgrade.sh --accept [version]  make a finished port official: moves `master`, creates the tags, removes the worktree
#        upgrade.sh --status            the state of all the ports
#        upgrade.sh --install-cron      look for something new every night; --remove-cron undoes it
#
# With --and-accept, a port which passes the gates is accepted right away, also from cron. --auto is for cron: it leaves ports alone which failed
# the gates, wait for --accept, or were interrupted 3 times.
#
# With ESMETRICS_TEST_HOST, set in ~/esmetrics-ref/env.sh, everything which compiles or tests runs on that host, see tools/on_test_host.sh. The commits,
# branches and tags are made here only.
#
# CLAUDE_ARGS adds options to the calls of claude, such as "--model opus --max-budget-usd 200". ROUNDS (3) limits how often Claude works on
# a port, the first time included.
set -euo pipefail

main() {
  cd "$(dirname "$0")/.."
  [[ -f $HOME/esmetrics-ref/env.sh ]] && . "$HOME/esmetrics-ref/env.sh"
  local command=upgrade target= and_accept= auto= arg
  BASE=$(realpath -m "${ESMETRICS_REF:-$HOME/esmetrics-ref}")
  export ESMETRICS_REF=$BASE
  REPO=$PWD DIR=$BASE/upgrades
  mkdir -p "$DIR"
  for arg in "$@"; do
    case $arg in
      --and-accept) and_accept=1 ;;
      --auto) auto=1 ;;
      --accept | --status | --install-cron | --remove-cron) command=${arg#--} ;;
      -*) echo "unknown option: $arg" >&2; return 2 ;;
      *) target=$arg ;;
    esac
  done
  case $command in
    status) show_status ;;
    install-cron) install_cron "17 1 * * * ESMETRICS_REF=$BASE $REPO/tools/upgrade.sh --auto${and_accept:+ --and-accept} >> $DIR/cron.log 2>&1 # esmetrics-upgrade" ;;
    remove-cron) install_cron ;;
    accept) lock; accept "${target:-$(unfinished)}" ;;
    upgrade) lock; upgrade ;;
  esac
}

lock() {
  exec 9> "$DIR/lock"
  flock -n 9 || { echo "another upgrade is running" >&2; return 1; }
}

# The port which isn't accepted yet. There is only one at a time, since the next one starts from it.
unfinished() {
  local file
  for file in "$DIR"/*.status; do
    [[ ! -e $file ]] || grep -q '^accepted' "$file" || { basename "$file" .status; return; }
  done
}

# Uses the options of `main`.
upgrade() {
  local tool version
  # The host for the tests has the other tools.
  local tools=(python3 git claude)
  [[ -n ${ESMETRICS_TEST_HOST:-} ]] && tools+=(ssh rsync) || tools+=(cargo go docker)
  for tool in "${tools[@]}"; do
    command -v "$tool" > /dev/null || { echo "$tool isn't in PATH; set it in ~/esmetrics-ref/env.sh" >&2; return 1; }
  done
  version=$(unfinished)
  STATUS=$DIR/$version.status
  if [[ -n $version ]]; then
    [[ -z $target || $target == "$version" ]] || { echo "finish $version first, or delete $STATUS to give it up" >&2; return 1; }
    if grep -q '^ready' "$STATUS"; then
      [[ -z $and_accept ]] || { accept "$version"; return; }
      echo "$version waits for \`upgrade.sh --accept\`"
      return
    fi
    if [[ -n $auto ]] && { grep -q '^gates failed' "$STATUS" || [[ $(wc -l < "$DIR/$version.tries") -ge 3 ]]; }; then
      echo "$version needs your attention: $(<"$STATUS")"
      return
    fi
  else
    # shellcheck disable=SC2086
    TARGET=$(tools/upstream.py next $target)
    [[ -n $TARGET ]] || { echo "nothing new"; return; }
    version=${TARGET%% *}
    STATUS=$DIR/$version.status
  fi
  # Without a login nothing was tried.
  claude -p "Reply with ok." < /dev/null > /dev/null || { echo "claude doesn't work; is the login valid?" >&2; return 1; }

  [[ -z ${TARGET:-} ]] || echo "$TARGET" > "$DIR/$version.target"
  date -Is >> "$DIR/$version.tries"
  echo "running since $(date -Is)" > "$STATUS"
  # Replaced by the result; stays if a command fails or the script is interrupted.
  RESULT="stopped by an error or a signal, see the output; run upgrade.sh to continue"
  trap 'echo "$RESULT, $(date -Is)" > "$STATUS"; cat "$STATUS"' EXIT
  trap 'exit 130' INT TERM HUP
  no_publishing
  port "$version" "upgrade/$version" "$DIR/$version"
  [[ $RESULT == ready* ]] || return 1
  if [[ -n $and_accept ]]; then
    accept "$version"
    trap - EXIT
  fi
}

accept() {
  local version=$1 status=$DIR/$1.status
  [[ -n $version && -e $status ]] || { echo "there is no port to accept" >&2; return 1; }
  # The gates passed for the commit in the state, so the branch must still be there.
  if grep -q '^ready' "$status" || [[ ${RESULT:-} == ready* ]]; then
    cd "$REPO"
    local tested previous had=
    previous=$(git show master:UPSTREAM | head -1)
    [[ $previous != v* || ! -d $BASE/$previous ]] || had=1
    tested=$(grep -oE ' at [0-9a-f]+' <<< "${RESULT:-$(<"$status")}" | cut -d' ' -f3)
    [[ $(git rev-parse "$tested") == "$(git rev-parse "upgrade/$version")" ]] || { echo "upgrade/$version changed after the gates; run upgrade.sh again" >&2; return 1; }
    tools/upstream.py accept "upgrade/$version"
    if [[ -n ${ESMETRICS_TEST_HOST:-} ]]; then
      # `accept` removed the reference directory of the previous version here if nothing needs it any more.
      { (cd "$DIR/$version" && "$REPO/tools/on_test_host.sh" --clean) &&
        { [[ -z $had || -d $BASE/$previous ]] || ssh -n "$ESMETRICS_TEST_HOST" "rm -rf ~/esmetrics-ref/$previous"; }; } ||
        echo "couldn't clean up on $ESMETRICS_TEST_HOST" >&2
    fi
    git worktree remove --force "$DIR/$version"
    git branch -q -D "upgrade/$version"
    echo "accepted at $tested, $(date -Is)" > "$status"
  else
    echo "$version isn't ready: $(<"$status")" >&2
    return 1
  fi
}

port() {
  local version=$1 branch=$2 tree=$3 remote= round rc single cluster start nothing_to_port= task="The port was started, see docs/upgrades/$1.md."
  [[ -z ${ESMETRICS_TEST_HOST:-} ]] || remote="Run everything which compiles, tests or compares through $REPO/tools/on_test_host.sh, such as \`$REPO/tools/on_test_host.sh cargo test --workspace\`, never on this computer."
  read -r _ single cluster start < "$DIR/$version.target"
  if [[ ! -d $tree ]]; then
    git worktree prune
    if git rev-parse -q --verify "refs/heads/$branch" > /dev/null; then
      git worktree add -q "$tree" "$branch"
    else
      git worktree add -q -b "$branch" "$tree" "$start"
    fi
  fi
  cd "$tree"
  on_branch "$branch"
  if ! git cat-file -e "HEAD:docs/upgrades/$version.md" 2> /dev/null; then
    set_aside "a start which failed"
    # The tree of an older version may not have this script.
    "$REPO/tools/on_test_host.sh" tools/upstream.py begin "$version" --single "$single" --cluster "$cluster"
    # Claude reads the sources of both versions here.
    "$REPO/tools/on_test_host.sh" --sources "$version" "$(git show HEAD:UPSTREAM | head -1)"
    commit_all "chore: start the upgrade to $version"
    ! tools/upstream.py open > /dev/null || nothing_to_port=1
  fi

  for ((round = 1; round <= ${ROUNDS:-3}; round++)); do
    if [[ $round == 1 && -n $nothing_to_port ]]; then
      echo "$(date -Is) no program changed, so there is nothing to port"
    else
      echo "$(date -Is) round $round: claude, output in $tree.round-$round.log"
      ask_claude "/upgrade-upstream $version unattended. $task $remote" > "$tree.round-$round.log" 2>&1
    fi
    on_branch "$branch"
    commit_all "wip: changes left by round $round of the upgrade to $version"
    echo "$(date -Is) round $round: gates"
    rc=0
    "$REPO/tools/on_test_host.sh" tools/gates.sh || rc=$?
    [[ $rc -le 1 ]] || return "$rc"
    if [[ $rc == 0 ]]; then
      RESULT="ready: branch $branch at $(git rev-parse --short HEAD)"
      return
    fi
    task="These gates failed: $(cat "$(tools/upstream.py home)/gates/$(git rev-parse HEAD | head -c 7)"*/summary.txt)"
    set_aside "files which the gates regenerated in round $round"
  done
  RESULT="gates failed: branch $branch at $(git rev-parse --short HEAD)"
}

on_branch() {
  [[ $(git symbolic-ref -q HEAD) == "refs/heads/$1" ]] || { echo "$PWD isn't on the branch $1" >&2; return 1; }
}

commit_all() {
  git add -A
  git diff --cached --quiet || git commit -q -m "$1"
}

# Cleans the working tree without losing anything: the changes stay in `git stash list`.
set_aside() {
  [[ -z $(git status --porcelain) ]] || git stash push -q --include-untracked -m "upgrade.sh: $1"
}

# Nothing which runs from now on has access to Git remotes over SSH, may push, or uses the login of gh. This prevents mistakes; it is no sandbox.
no_publishing() {
  unset SSH_AUTH_SOCK GH_TOKEN GITHUB_TOKEN
  export GH_CONFIG_DIR=/nonexistent GIT_SSH_COMMAND=false GIT_TERMINAL_PROMPT=0
  export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=url.disabled:.pushInsteadOf GIT_CONFIG_VALUE_0=
}

# The classifier of the mode "auto" checks the commands, since the texts of upstream aren't trusted.
ask_claude() {
  # shellcheck disable=SC2086
  timeout --foreground -k 1m 24h claude -p "$1" --permission-mode auto --permission-prompts none \
    --disallowedTools "Bash(git push:*)" "Bash(gh:*)" "Bash(ssh:*)" --output-format text ${CLAUDE_ARGS:-} < /dev/null
}

show_status() {
  local file found=
  for file in "$DIR"/*.status; do
    [[ -e $file ]] || continue
    found=1
    echo "$(basename "$file" .status): $(<"$file")"
  done
  [[ -n $found ]] || echo "no ports yet"
}

install_cron() {
  local old
  old=$(crontab -l 2> /dev/null | grep -v '# esmetrics-upgrade$') || true
  printf '%s\n' ${old:+"$old"} ${1:+"$1"} | crontab -
  crontab -l
}

# The file may change while it runs, since bash reads a script piece by piece.
main "$@"; exit
