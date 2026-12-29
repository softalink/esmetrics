# Following the releases of VictoriaMetrics

VictoriaMetrics publishes a release about every two weeks. An upgrade ports the difference between two releases: scripts prepare the work and check the
result, Claude Code (or you) does the port in between.

| Step | Tool | Result |
|---|---|---|
| Find | `tools/upstream.py latest` | the newest release which has all the needed files. Pre-releases and the older lines (LTS) don't count |
| Fetch | `tools/upstream.py fetch [version]` | `~/esmetrics-ref/<version>`: both Go trees, ported modules, official programs with verified checksums |
| Start | `tools/upstream.py begin <version>` | the new version in `UPSTREAM` and the programs, the new web interface, the new list of Go tests, and `docs/upgrades/<version>.md` |
| Port | the skill `/upgrade-upstream` | a decision for every item of this list: ported, or a reason why there is nothing to do |
| Check | `tools/gates.sh` | the port is complete if all the gates pass |
| Merge | you | |

`UPSTREAM` is the only place which defines the version. The tools take the Go side from the reference directory of this version, so `main` and the branch of an
upgrade can be checked side by side.

## By hand

In a session of Claude Code in this repository:

```
/upgrade-upstream            # the newest release
/upgrade-upstream v1.160.0
```

It works on the branch `upgrade/<version>`. You can also do any of the steps yourself; `tools/upstream.py open` shows what is left.

## Automatically

On a host with Go, Rust, Python, a login of Claude Code, about 20 GB of free space, and a clone of this repository (`cargo` and the others must be in `PATH`; cron has a short
one, so set it in `~/esmetrics-ref/env.sh`, which the scripts read):

```bash
tools/upgrade.sh                  # port the newest release now, without questions; also continues an unfinished port
tools/upgrade.sh --install-cron   # do this every night at 01:17 if there is a new release
tools/upgrade.sh --status
```

- It works in a worktree, `~/esmetrics-ref/upgrades/<version>`, on the branch `upgrade/<version>` of this clone. Claude ports, the gates check, and Claude gets the failed gates back
  up to two times. The gates run outside of Claude's session, so its own report doesn't count.
- **It never merges or pushes**, and Claude runs without access to Git remotes and GitHub. This prevents mistakes; it is no sandbox against hostile code.
- The state is `ready` or `gates failed` at the end. `ready` means that the gates pass, not that nothing was missed. Before you merge, review the `[-]` items of the list, the entry in
  `docs/STATUS.md`, and what changed in the checks themselves: `git diff main...upgrade/<version> -- tools docs/tests/exclusions.tsv`.
- After `gates failed`, cron leaves the release alone. If something else stopped the upgrade, such as the network or a usage limit, it continues in the next nights, with at most 3 tries. Run
  `tools/upgrade.sh <version>` to continue at any time.
- The login must last: use `claude setup-token` for unattended jobs, and store the token as `CLAUDE_CODE_OAUTH_TOKEN` in `env.sh` (`export`, and `chmod 600` the file). Without a
  valid login nothing starts, and `~/esmetrics-ref/upgrades/cron.log` says so.
- A port takes hours of Claude's time, and there is no limit by default: the rehearsal with a single upstream commit took over 5 hours, including benchmarks. `CLAUDE_ARGS="--model ... --max-budget-usd ..."` sets limits; in the crontab, put it in front of the command.

## After the merge

- Remove the worktree: `git worktree remove ~/esmetrics-ref/upgrades/<version>`. The reference directory of the old version isn't needed any more, but its successor's upgrade
  needs the one of the version in `UPSTREAM`; `begin` downloads it again if it is missing.
- The benchmarks in README name the version they were measured with. They aren't a gate, since they take hours on an idle machine. If hot paths changed, compare at least one run per side, better three,
  alternating, and see `bench/README.md` for the rules:

  ```bash
  bench/run.py --name go-1 --binary "$(tools/upstream.py home)/release/victoria-metrics-prod"
  bench/run.py --name rust-1 --binary target/release/victoria-metrics
  bench/compare.py go-1 rust-1
  ```

  `bench/crash_loss.py` and `bench/orphan_samples.py` check what `kill -9` loses, if the flushing changed.

## Rehearsal

The tools accept any upstream commits, which shows problems before a release. Use a version number which will never exist:

```bash
UPGRADE_REFS="--single master --cluster cluster" tools/upgrade.sh v1.159.99
```

The official programs are built from the sources then. Never merge this branch or base the real upgrade on it, since its version has no tag. Start the real upgrade from `main`; you can
cherry-pick the commits of the port, without the first one, and decide the items of the new list again. For another rehearsal, first remove the branch, its worktree and `~/esmetrics-ref/v1.159.99`.
