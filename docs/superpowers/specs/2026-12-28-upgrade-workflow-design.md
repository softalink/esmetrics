# Design: following upstream releases

**Goal.** Bring this port to a new release of VictoriaMetrics, on request or without supervision, with the same standard as the first port: every Go test ported, equal responses and formats.
The user asked for both modes and not to be asked in between, so the decisions below are Claude's.

**Approaches.**
1. *Scripts for the preparation and the checks, a Claude skill for the port, a driver for cron.* Chosen: what can be decided by a program is, and the existing comparison tools are the judge.
2. *Only a prompt for an agent.* Less code, but what an agent overlooks stays unnoticed, for example a changed test whose old port still passes.
3. *GitHub Actions.* This repository has no GitHub remote, and the checks need the reference programs and data of agent-2.

**Decisions.**
- One reference directory per version, chosen by the file `UPSTREAM`. An environment variable or a directory which is replaced would allow comparing with the wrong version.
- The list of work comes from the source diff of all the packages the programs consist of, in both trees, plus dependencies, changed tests (by hash) and the changelog. A gate fails while an item is undecided.
- Releases are detected by their files, since tags appear days earlier and older lines get releases on the same day.
- The automatic mode never merges or pushes, and tries every release once. The driver runs the gates itself.
- Benchmarks aren't a gate: they take hours and need an idle machine.

**Not included:** other notifications than the state file, enterprise features, upgrades to older lines.
