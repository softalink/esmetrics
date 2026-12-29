#!/bin/bash
# Ports a new release of VictoriaMetrics without supervision: Claude Code does the port on a branch of its own, tools/gates.sh decides whether
# it is complete. The result is a branch for you to review and merge; nothing is merged or pushed. See docs/UPGRADING.md.
#
# Usage: upgrade.sh [version]        port this version, by default the newest release; continues an unfinished port
#        upgrade.sh --auto           the same for cron: only if the newest release has no result yet, and at most 3 times
#        upgrade.sh --status         the state of all the upgrades
#        upgrade.sh --install-cron   check every night; --remove-cron undoes it
#
# CLAUDE_ARGS adds options to the calls of claude, such as "--model opus --max-budget-usd 200". ROUNDS (3) limits how often Claude works on
# the port, the first time included. UPGRADE_REFS="--single REF --cluster REF" ports a snapshot, see tools/upstream.py.
set -euo pipefail

main() {
  cd "$(dirname "$0")/.."
  [[ -f $HOME/esmetrics-ref/env.sh ]] && . "$HOME/esmetrics-ref/env.sh"
  local repo=$PWD base
  base=$(realpath -m "${ESMETRICS_REF:-$HOME/esmetrics-ref}")
  export ESMETRICS_REF=$base
  mkdir -p "$base/upgrades"
  case ${1:-} in
    --status) show_status "$base/upgrades" ;;
    --install-cron) install_cron "17 1 * * * ESMETRICS_REF=$base $repo/tools/upgrade.sh --auto >> $base/upgrades/cron.log 2>&1 # esmetrics-upgrade" ;;
    --remove-cron) install_cron ;;
    *) upgrade "${1:-latest}" "$base/upgrades" ;;
  esac
}

upgrade() {
  local version=$1 dir=$2 tool
  for tool in cargo go python3 git claude; do
    command -v "$tool" > /dev/null || { echo "$tool isn't in PATH; set it in ~/esmetrics-ref/env.sh" >&2; return 1; }
  done
  git cat-file -e main:UPSTREAM 2> /dev/null || { echo "the branch main has no file UPSTREAM; merge this workflow first" >&2; return 1; }
  exec 9> "$dir/lock"
  flock -n 9 || { echo "another upgrade is running" >&2; return 1; }
  [[ $version != --auto && $version != latest ]] || version=$(tools/upstream.py latest)
  [[ $version =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "not a version: $version" >&2; return 2; }
  [[ $version != "$(git show main:UPSTREAM)" ]] || { echo "$version is already ported"; return; }

  STATUS=$dir/$version.status
  if [[ $1 == --auto && -e $STATUS ]] && { grep -qE '^(ready|gates failed)' "$STATUS" || [[ $(wc -l < "$dir/$version.tries") -ge 3 ]]; }; then
    echo "$version was already tried: $(<"$STATUS")"
    return
  fi
  # Without a login nothing was tried.
  claude -p "Reply with ok." < /dev/null > /dev/null || { echo "claude doesn't work; is the login valid?" >&2; return 1; }

  date -Is >> "$dir/$version.tries"
  echo "running since $(date -Is)" > "$STATUS"
  # Replaced by the result; stays if a command fails or the script is interrupted.
  RESULT="stopped by an error or a signal, see the output; run upgrade.sh $version to continue"
  trap 'echo "$RESULT, $(date -Is)" > "$STATUS"; cat "$STATUS"' EXIT
  trap 'exit 130' INT TERM HUP
  no_publishing
  port "$version" "upgrade/$version" "$dir/$version"
  [[ $RESULT == ready* ]]
}

port() {
  local version=$1 branch=$2 tree=$3 before round rc task="The port was started, see docs/upgrades/$1.md."
  before=$(git rev-parse main)
  if [[ ! -d $tree ]]; then
    git worktree prune
    if git rev-parse -q --verify "refs/heads/$branch" > /dev/null; then
      git worktree add -q "$tree" "$branch"
    else
      git worktree add -q -b "$branch" "$tree" main
    fi
  fi
  cd "$tree"
  on_branch "$branch"
  if ! git cat-file -e "HEAD:docs/upgrades/$version.md" 2> /dev/null; then
    set_aside "a start which failed"
    # shellcheck disable=SC2086
    tools/upstream.py begin "$version" ${UPGRADE_REFS:-}
    commit_all "chore: start the upgrade to $version"
  fi

  for ((round = 1; round <= ${ROUNDS:-3}; round++)); do
    echo "$(date -Is) round $round: claude, output in $tree.round-$round.log"
    ask_claude "/upgrade-upstream $version unattended. $task" > "$tree.round-$round.log" 2>&1
    on_branch "$branch"
    commit_all "wip: changes left by round $round of the upgrade to $version"
    echo "$(date -Is) round $round: gates"
    rc=0
    tools/gates.sh || rc=$?
    [[ $rc -le 1 ]] || return "$rc"
    [[ $(git rev-parse main) == "$before" ]] || echo "note: main changed meanwhile"
    if [[ $rc == 0 ]]; then
      RESULT="ready: branch $branch at $(git rev-parse --short HEAD)"
      return
    fi
    task="These gates failed: $(cat "$(tools/upstream.py home)/gates/$(git rev-parse --short HEAD)/summary.txt")"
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
  for file in "$1"/*.status; do
    [[ -e $file ]] || continue
    found=1
    echo "$(basename "$file" .status): $(<"$file")"
  done
  [[ -n $found ]] || echo "no upgrades yet"
}

install_cron() {
  local old
  old=$(crontab -l 2> /dev/null | grep -v '# esmetrics-upgrade$') || true
  printf '%s\n' ${old:+"$old"} ${1:+"$1"} | crontab -
  crontab -l
}

# The file may change while it runs, since bash reads a script piece by piece.
main "$@"; exit
