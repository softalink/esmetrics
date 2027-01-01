# Following VictoriaMetrics

This repository mirrors [VictoriaMetrics](https://github.com/VictoriaMetrics/VictoriaMetrics):

| Here | Port of |
|---|---|
| `master` | the upstream branches `master` (single-node, tools) and `cluster`, which are one tree here |
| tags `vX.Y.Z` and `vX.Y.Z-cluster`, at the same commit | the upstream tags with these names, since v1.159.0 |

Not mirrored: releases before v1.159.0, and the older lines with long-term support, whose sources aren't public.

The file `UPSTREAM` has the ported version and its two upstream commits. Between releases the version is the one of `git describe`: `v1.159.0-12-gdc941f10` is 12 commits after v1.159.0. Upstream's `master`
changes on most days, so ours is a port of the commit in `UPSTREAM`, and `tools/upstream.py next` shows whether there is something newer.

| Step | Tool | Result |
|---|---|---|
| Find | `tools/upstream.py next [target]` | the oldest release without a tag here, or else the head of upstream's `master`; and the commit to start from |
| Fetch | `tools/upstream.py fetch` | `~/esmetrics-ref/<version>`: both Go trees, ported modules, official programs with verified checksums, or built from the sources between releases |
| Start | `tools/upstream.py begin` | the new version in `UPSTREAM` and the programs, the web interface built from the new sources, the new list of Go tests, and `docs/upgrades/<version>.md` |
| Port | the skill `/upgrade-upstream` | a decision for every item of this list: ported, or a reason why there is nothing to do |
| Check | `tools/gates.sh` | the port is complete if all the gates pass |
| Accept | `tools/upstream.py accept` | `master` moves to the port, and a release gets its tags |

The tools take the Go side from the reference directory of the version in `UPSTREAM`, so `master`, tags and the branch of a port can be checked side by side.

**Names.** The programs, and texts about them or the product, have the names of EsMetrics, so new or changed texts from upstream need the renames: `vmagent` -> `esmagent`, "VictoriaMetrics" -> "EsMetrics",
and so on. `PROGRAMS` in `bench/osproc.py` and `NAMES` and `KEPT` in `tools/compare_help.py` have the full list, and the gate `help` fails if the description of a flag deviates from it. Names on which existing setups depend stay:
flags and their defaults, metrics and labels, HTTP APIs, protocols, files, and the version constant of each program, from which `buildinfo.rs` makes the shown one. README lists them under "Coming from VictoriaMetrics".

Crates and modules have our names, too. Those of a program or its API are named like the program: `app/vmauth` is the crate and module `esmauth`, `lib/vmselectapi` is `esselectapi`, and the web interface is `esmui`. Libraries have the
prefix `esm-`: `lib/storage` is `esm-storage`. `CRATES` and `MODULES` in `tools/test_manifest.py` have the full mapping. Modules named after a format or command of VictoriaMetrics (`vmimport`, `vm_native`, `vm_access`) keep its name.
In the entries of `docs/STATUS.md` before 2026-12-31 and in `docs/PLAN-FULL-RELEASE.md` the crates have the old names, such as `vm-storage` and `vmauth`.

**Order.** Releases are ported one after the other, and each port starts from the nearest finished one before it. Usually this is `master`, which then moves along. If upstream publishes a tag after `master` passed
it, or a point release of an older version, the port starts from an older commit and gets only its tags, as upstream does it. A new tag without its release files stops the ports for up to 7 days, so
that `master` doesn't pass it.

**Web interface.** Never copy upstream's prebuilt files (`app/vmselect/vmui`): they have its names and logo. `begin` calls `tools/build_esmui.sh`, which builds ours from the new sources with
`tools/esmui/rebrand.patch`, in a container. If the patch doesn't apply any more, `begin` leaves an open item, and [tools/esmui/README.md](../tools/esmui/README.md) tells how to adapt it. The gate `web-interface` builds
it again and fails if the result differs from the files in the repository.

## By hand

In a session of Claude Code in this repository:

```
/upgrade-upstream            # what is next
/upgrade-upstream v1.160.0
/upgrade-upstream master     # upstream's head, even if a release is missing here
```

It works on the branch `upgrade/<version>`. You can also do any of the steps yourself; `tools/upstream.py open` shows what is left.

## Automatically

On a host with Go, Rust, Python, Docker, a login of Claude Code, about 20 GB of free space, and a clone of this repository (`cargo` and the others must be in `PATH`; cron has a short
one, so set it in `~/esmetrics-ref/env.sh`, which the scripts read):

```bash
tools/upgrade.sh                  # port what is next now, without questions; also continues an unfinished port
tools/upgrade.sh --accept         # move master to the finished port, and create the tags
tools/upgrade.sh --status
tools/upgrade.sh --install-cron                # port every night at 01:17; you accept
tools/upgrade.sh --install-cron --and-accept   # the same, but accept what passes the gates
```

**With another host for builds and tests**, set `export ESMETRICS_TEST_HOST=<ssh host>` in `~/esmetrics-ref/env.sh` here. The computer with this repository then needs only Git, Python, rsync, SSH access with a key, and the
login of Claude Code; the host needs the rest. Claude, the commits and the tags stay here. `tools/on_test_host.sh <command>` copies the working tree to `~/esmetrics-test` on the host, runs the command there, and applies what
it changed here. The copy is no place to work in: it is replaced every time, and deleted when the port is accepted.

- It works in a worktree, `~/esmetrics-ref/upgrades/<version>`, on the branch `upgrade/<version>` of this clone. Claude ports, the gates check, and Claude gets the failed gates back
  up to two times. The gates run outside of Claude's session, so its own report doesn't count. If no program changed upstream, only the gates run.
- **It never pushes**, and Claude runs without access to Git remotes and GitHub. This prevents mistakes; it is no sandbox against hostile code.
- There is one port at a time, since the next one starts from it. While a port is `ready` and not accepted, or `gates failed`, nothing new starts. To give a port up, delete its `.status` file in
  `~/esmetrics-ref/upgrades`, the worktree and the branch.
- `ready` means that the gates pass, not that nothing was missed. Before you accept, review the `[-]` items of the list, the entry in `docs/STATUS.md`, and what changed in the checks themselves:
  `git diff master...upgrade/<version> -- tools docs/tests/exclusions.tsv`. With `--and-accept` nobody does this before `master` moves and the tags are created.
- If something else stopped a port, such as the network or a usage limit, cron continues it in the next nights, with at most 3 tries. Run `tools/upgrade.sh` to continue at any time.
- The login must last: use `claude setup-token` for unattended jobs, and store the token as `CLAUDE_CODE_OAUTH_TOKEN` in `env.sh` (`export`, and `chmod 600` the file). Without a
  valid login nothing starts, and `~/esmetrics-ref/upgrades/cron.log` says so.
- A port takes hours of Claude's time, and there is no limit by default: the first one, with a single functional commit, took over 5 hours, including benchmarks.
  `CLAUDE_ARGS="--model ... --max-budget-usd ..."` sets limits; in the crontab, put it in front of the command.

## Code scanning

- **CodeQL** runs for every push to `master` and once a week. Its badge in README is green only if no alert is open: the job "No open alerts" fails otherwise. Fix an alert, or dismiss it on GitHub under
  *Security > Code scanning* with a reason, and run the workflow again. Tests aren't scanned, see `.github/codeql/config.yml`. GitHub shows the alerts only to people with write access.
- **SonarQube Cloud** runs for every push to `master` too. It needs the secret `SONAR_TOKEN` and the variable `SONARQUBE` with the value `on`, and the automatic analysis must be off in the project there. The workflow fails
  if the quality gate does, which judges new code only; the badges for vulnerabilities and bugs count everything. Everybody can see the results at `https://sonarcloud.io/summary/overall?id=softalink_esmetrics`. Fix a finding, or, if it
  is no problem, add its rule and file with the reason to `sonar-project.properties`. Tests and test data aren't scanned.

## Afterwards

- **Publish** by pushing `master` and the new tags `vX.Y.Z` and `vX.Y.Z-cluster`. The tag without `-cluster` starts `.github/workflows/release.yml`, which builds the programs for Linux and
  Windows and creates the release on GitHub. Push the two tags of one release at a time: GitHub starts nothing if more than three tags are pushed at once, and
  `gh workflow run release.yml -f tag=vX.Y.Z` starts it by hand. A tag made after `master` passed
  its version isn't an ancestor of `master`, so check that a clone has the current tags before a port: `git fetch --tags --force`. The gates don't run on GitHub, where only the format, clippy and the Rust tests are checked, since they need the Go programs.
- The gates run on Linux only. Check on a Windows host that the port still builds and passes its tests there: `tools/windows.sh <ssh host> check` and `test`.
- Accepting removes the worktree, and the reference directory of the version which `master` had, unless it was a release. Those of releases stay; delete them if you want, `fetch` creates them again.
- README names no version, so that it stays valid: `UPSTREAM` has the ported one, and `bench/README.md` the one which the benchmarks were measured with. The benchmarks aren't a gate, since they take hours on an idle machine. If hot paths changed, compare at least one run per side, better three,
  alternating, and see `bench/README.md` for the rules:

  ```bash
  bench/run.py --name go-1 --binary "$(tools/upstream.py home)/release/victoria-metrics-prod"
  bench/run.py --name rust-1 --binary target/release/esmetrics
  bench/compare.py go-1 rust-1
  ```

  `bench/crash_loss.py` and `bench/orphan_samples.py` check what `kill -9` loses, if the flushing changed.
