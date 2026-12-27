# sbxm project context

This file is the one place for the project's goals and current state; `AGENTS.md` and the `sbxm-context` skill link here for them. The short code layout, commands, constraints and the always-on working rules stay in `AGENTS.md` (loaded every session), so they are linked below, not copied. Read the files your task touches; verify anything time-bound with `gh` before trusting it.

## Goals (user-confirmed 2026-10-05)

1. **Software factory:** launch sandboxes with a profile (kits) to produce or change code from a PRD/spec, a GitHub issue or a review. The task source is pluggable. Command: `lathe task`.
2. **Comparisons:** run 2-4 contestants (harness x model x profile) on the same task and evaluate them. Command: `lathe run`.

Plus the lifecycle commands (`new`, `open`, `list`, `stop`, `rm`, `config`, `doctor`). What sbxm is and the constraints it follows: `README.md`, and `AGENTS.md`, "Architectural constraints".

## State (as of 2026-12-14)

- **Merged:** milestones 1 (sandbox lifecycle), 2a (`sbxm run` comparisons, with Jev slices 14a and 14b), 2b (`sbxm task`), 3 (prebuilt templates, PR #269), 4 (cloud sandboxes, PR #322) and 5 (the loop runs local and cloud tasks at once: `sandbox_slots`, `cloud_slots`, children, adoption on restart; `sdlc/milestone-5.md`, decisions 317 and 321; its manual end-to-end checklist passed 2026-11-16, recorded on #561). The history is in the milestone plans (`sdlc/milestone-*.md`), the decisions (`sdlc/decisions/`) and the retros (`sdlc/retros/`).
- **How work runs (paused since the move to `sbx` 0.54; the loop restarts after milestone 6 merges, the cloud-only point is settled and both PCs' switch-over checks pass [344]; this is how it ran before):** issues are readied with the user (open points answered, a size, boundary cases; decisions 244, 295) and labelled `ready-for-worker`. `sbxm task loop --wait` takes them one at a time (decision 245), one sandbox at a time (the machine-wide slot, decision 304), and drains a queue folder of job files between them: reviews, fixes, runs, cleanups, spec tasks and template builds (decision 309; `sbxm task queue` writes them). `scripts/loop-trigger.ps1` starts it, fetching `main` first, and restarts it after an error (decision 310). The loop resolves its PRs' conflicts (decision 298), re-runs and fixes failed checks (decisions 299, 300), fixes small should-fix findings in the same task (decision 306), and arms auto-merge for low-risk PRs (decisions 266, 280, 293); medium and high risk wait for the user. Medium-risk PRs auto-merge behind guardrails as a 10-PR trial (decision 316, #568). Cloud tasks on this repo are proven end to end (#350, 2026-11-11), and `[resources] cloud_slots` caps how many run at once (#605); the loop sends issues labelled `run-cloud` to the cloud (#613). `sbxm status` shows the queue, the queued jobs and why an issue is blocked. Its log goes under the base dir and is posted to the open `loop-log` issue (decision 305). A retro runs about every ten merged PRs (the last: `sdlc/retros/2026-11-11-retro.md`).
- **Roadmap, in order (the user's priority: smooth unattended loops first):** review and CI time (#471, #473, #395).
- **Direction set 2026-12-01 (decisions 344-352):** milestone 6 (`sbx` 0.54, now 0.55.2 [360]) is built by hand on this machine, cloud only here, local checks on the user's second PC [344]. After it, the software factory splits out as `lathe` (`tutros/lathe`, sbxm as its sandbox library) [345], with a Postgres database as its record [346] and many machines as peers [347]-[350]; single-machine mode stays the default [351]; the order is [352].
- **Milestone 6 round 3 and spike S19 part 2 (2026-12-07 and 2026-12-08, decisions 353-361):** milestone 6 now targets `sbx` 0.55.2 [360] (Docker refuses 0.54's cloud kit launches); cloud network allows go per sandbox as `--allow-network` under an account-wide deny-all [361]; `sandbox_slots = 0` means cloud only [353][354]; claude and codex only, templates out [357][358]. The plan: `sdlc/milestone-6.md`.
- **Milestone 6 (#740): sbxm on `sbx` 0.55.2.** It delivers v3 kits, cloud network allows passed as `--allow-network` under the account's deny-all, sbxm's own `sbxm` buildx builder, a 24-hour cap on cloud TTLs, and cloud-only PCs (`sandbox_slots = 0`). Deferred: templates and strict profiles (#752), Pi and Antigravity (#753), Jev (#754). Next: the switch-over checklist in `sdlc/milestone-6.md`, section 6.
- **Milestone 7, planned 2026-12-24 (decisions 375-383): split the factory out as `lathe`.** The plan: `sdlc/milestone-7.md`. First a workspace in this repo, then the extraction to `tutros/lathe`. Slices 1 and 2 are merged; slice 3 is split into 3a (`lathe template`, sbxm's refusal; #805) and 3b (the moves). 3b (#808) moves the factory and its tests to `lathe/`; next: slice 4.
- **Directions, not yet planned:** a model router fed by task records (#419), GitHub's merge queue and verified decision records (#540) (each with its trigger in #405 or its issue).
- **The live backlog and the work in flight:** issue #405. Gaps found while using `sbxm task`: `sdlc/evals-workflow-notes.md`.

## Where facts live

| Need | Read |
|---|---|
| Code layout, commands, constraints, working rules | `AGENTS.md` |
| Any design question | `sdlc/decisions/` (numbered, one file each; never depart silently: a new decision is a new file in `sdlc/decisions/`, numbered one above the highest file or as its issue reserved) and `sdlc/decisions.md` (the rounds and spikes) |
| `sbxm task` behavior | `sdlc/spec-m2b.md`, `sdlc/prd-m2b.md` |
| Templates milestone | `sdlc/milestone-3.md`, decisions 199-218 and 221, `sdlc/spikes/S11.md` |
| Task state machine | `sdlc/specs/task-state-machine.md`, `sdlc/spikes/state-table.md`, `lathe/src/task/machine.rs` |
| How the commands fit together | `docs/workflow.md`; `README.md` is user-facing, keep it in step with behavior |
| Past reviews, spikes | `sdlc/reviews/`, `sdlc/spikes/` |
| Open work | `gh issue list`, `gh pr list` (repo `tutros/sbxm`; review findings are issues) |

Phase skills: `sdlc-planning`, `sdlc-implementation` (TDD, commit per green step), `sdlc-code-review`, `sdlc-issue-flow`, `sdlc-retro`.

## Practical notes

- Build, test and lint commands, and the Bash `\\` quirk: `AGENTS.md`, "Commands" and its notes. The suite is slow and flaky under load on Windows; the gates inside a sandbox (Linux) are the reliable ones. A Windows `Permission denied` from `git` or a file lock is usually transient: retry after a few seconds.
- Run long jobs in the background so you are told when they end.

## Using sbxm on itself (the e2e setup)

- Use a release binary built from the commit being worked on, copied to a named file (`sbxm-<sha>.exe`) with its SHA-256 recorded, run with its own `SBXM_CONFIG_DIR` (and for `lathe`, its own `LATHE_CONFIG_DIR`, decision 387) and a base dir off `C:` (decision 56).
- `task run --issue N` = start + gates + review + up to `[worker] fix_rounds` fix rounds (default 3), then stops at `ready`. `task finish` (the user decides) pushes with the user's login. `--reviewer-harness`/`--reviewer-model` override the reviewer; the config is read once at start, so changing `sbxm-task.toml` mid-run has no effect (use `--restart` to start over). An issue with a `PR: #n` line for a merged PR is refused (decision 169).
- `task rm` shows what it deletes; clean up finished tasks, worktrees and build dirs only with the user's OK.
- antigravity (`agy`): model ids come from `agy models`. A headless run with no model set (`sbxm task` worker or reviewer, or an `sbxm run` contestant or judge without `model`) gets `gemini-3.8-flash-medium`, the user's choice of 2026-10-24 (`ANTIGRAVITY_DEFAULT_MODEL` in `src/harness.rs`, issue 314), and the task and run records and output name it; without it `agy` picked Gemini 4 Argon (Medium) itself and never said so. Interactive `new`/`open` leave the choice to `agy` (`/model`). Needs the `google` secret.
- Typical timing of one task with a fix round (28 min): about two thirds agent work, one third sandbox setup; the `setup.install` steps were about 2m40s per sandbox (mostly `cargo install just`, ~95 s) until decision 183 dropped `just`, PowerShell and Pester from the profile, which leaves about 57 s (apt 44 s, rustup 13 s; measured 2026-10-11 on a review sandbox and again in spike S11, where the whole `sbxm new` took 68 s); the reviewer's sandbox is set up again each round.

## Working rules the user gave beyond `AGENTS.md`

The always-on rules (every change through a branch and a PR, never push to `main`) are in `AGENTS.md`, "Workflow" and "Working rules". Also:
- Keep messages short; one decision at a time with a recommendation; say unprompted when things get complex or a request looks over- or underspecified.
- Don't pre-harden: log a gap with its trigger and fix it when hit.
- Severity: the user may downgrade edge-case must-fix findings to should-fix and log them as issues instead of running more review rounds.
- Forked subagents: tell them to stop after their deliverable and not start follow-ups; verify their claims against GitHub.
- Security tooling details (antivirus, TLS interception) stay local, never in repo docs, PRs or issues.
