# AGENTS.md

This file provides guidance to coding agents (Claude Code reads it through `CLAUDE.md`) when working with code in this repository.

## Status

Milestones 1 to 5 are merged to `main` (M1 sandbox lifecycle; M2a comparisons and M2b `sbxm task`; M3 prebuilt templates; M4 cloud sandboxes; M5 the loop runs local and cloud tasks at once). The goals, the current state and the build plan in flight live in one place, `docs/project.md`; the backlog and the work in flight are in issue #405. `README.md` is the user-facing documentation: keep it in step with behavior changes.
- `sdlc/decisions/`: numbered design decisions, one file each (`NNNN-<slug>.md`, decision 303); `sdlc/decisions.md` keeps the rounds, open research spikes and spike results. **Read them before designing anything**, and add new decisions instead of silently departing from them: a new decision is a new file in `sdlc/decisions/`, with the next free number (one above the highest file, or the one its issue reserved).

Where each kind of fact lives (plans, specs, reviews, spikes): the `sbxm-context` skill.

## Workflow

The repo is `tutros/sbxm` on GitHub (public since 2026-09-27, `MIT OR Apache-2.0`; `origin`, branch `main`). Code review findings are GitHub issues there (decision 79); close them from fix commits with `Fixes #n`. Every change, docs and planning files included, goes to a branch and a PR after an initial code review, and the independent reviewer runs on the PR before the user merges: for a PR `sbxm task finish` opened, that is the in-task review it posts while the PR's head is the reviewed commit, and `sbxm task review --pr N` for any later commit and every other PR; never push to `main` (decisions 86, 187). A low-risk PR (the reviewer's level and the path-rule floor) whose latest review covered its head commit with 0 must-fix is merged by GitHub's auto-merge without the user, armed with `--match-head-commit` set to that commit and disarmed before any later push (decisions 266, 280; medium and high risk stay the user's; a break found after an auto-merge pauses it until the user decides). To fix an open PR with a worker, follow `docs/workflow.md`, "Fix an open PR (or a task's branch) with a worker". A PR made in the session, not by a worker, first goes
through the self-review in `sdlc-implementation` ("Before reporting a change done"), and a commit pushed after a PR's
last review gets a narrow re-review or is named in the PR as unreviewed (decisions 251, 289).


Each SDLC phase has a project skill in `.claude/skills/`; follow it for that phase:
- `sdlc-planning`: interview rounds, numbered decisions, spikes, milestone plan.
- `sdlc-implementation`: vertical slices, TDD (red first), smallest change per step, commit after every green step (`cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`). A milestone is built as one batch on one branch (rule 8): a short report per slice, a background review of each risky slice while the next is built (decision 162), one full review at the end.
- `sdlc-code-review`: review a milestone at its end (the normal review), a worktree before its PR, or a slice when asked or risky; findings need evidence, fixes go back through TDD.
- `sdlc-issue-flow`: one issue from open to merged and cleaned up, stage by stage (decision 279, an experiment); the checklist an orchestrator follows.
- `sdlc-retro`: look back over the work since the last retro (numbers per task, patterns with at least two instances, last retro's experiments) and propose at most three process changes as experiments for the user to decide; records in `sdlc/retros/` (decision 196).

## Working rules

- **No open questions go to a worker (user rule, 2026-10-11, issue #206).** Before `sbxm task start` or `task run`, answer every "to decide when building" point of the issue or spec with the user, one at a time with a recommendation, and write the answers into the issue or spec. A worker in a sandbox can't ask, so an open point becomes a guess that the review then argues about. Ask one more question there (decision 244): does the change have a limit, a size, or an identity (path, drive, ref) that decides behavior? If yes, the issue lists the boundary cases (at the limit, one over, one under, the largest input) and the worker writes those tests first.
- **Check external facts first, and run the real check early (decision 273, an experiment).** Before a worker starts on an issue that depends on an external tool's behavior a spike recorded, re-run the spike's key check by hand: self-updating tools change within days (`agy` and the cloud image did, #330 and #337). After the worker, before the review rounds, run the issue's real test (an ignored test or a by-hand smoke) and give its result to the review.
- **Promised work goes to GitHub at once (decision 278, an experiment).** A follow-up you promise the user and don't do in the same turn becomes a checkbox under `## Follow-ups` in its open home issue, or else an issue labelled `follow-up` with a size. An agent's memory holds only pointers and facts local to one machine.
- **Every issue gets a size, twice (user rule, 2026-10-13).** When an issue is created, by hand or from a review finding, give it a `size:S`, `size:M` or `size:L` label and a `**Size:**` line with the reason; the table is in the `sdlc-code-review` skill (section 8, "Size"). When its open points are answered under the rule above, confirm or change the size in the issue and on the label: the scope is only fixed then.

## Commands

```
cargo run -- --help                          # run the CLI
cargo run -p lathe -- --help                 # run lathe
cargo test --workspace                       # every test of both crates
cargo test --test main cli::help_prints_usage   # a single test (`tests/main/cli.rs`)
cargo test --test main task_finish::         # one test file's tests
$env:SBXM_REAL_BASE_DIR='H:\sbxm-it'; cargo test --test real_sbx -- --ignored   # real sbx; needs `sbx login`, dir not on C: (decision 56)
just script-test                             # Pester 5 tests for scripts/deploy-profiles.ps1 (decision 136)
just deploy-profiles                         # copy profiles/* into the profiles_dir sbxm reads
```

The `justfile` wraps these (`just check`, `just real-test`) plus representative sbxm commands (`just` lists them).

## Code layout

A Cargo workspace (milestone 7) of two crates, edition 2024: `sbxm`, the root package, and `lathe/`, the software factory's binary (`task`, `run`, `status`), which calls sbxm's library. Plain `cargo test` or `cargo clippy` skips `lathe/`: add `--workspace`. `sbxm` is lib + bin: everything lives in the lib; `src/main.rs` parses args (`src/cli.rs`, clap derive) and passes `SbxBackend` to the commands; `src/factory/` holds the clap types and handling of the factory's commands, shared with `lathe`, and `src/entry.rs` the process wrapper both binaries share. One file per subcommand in `src/commands/`. All `sbx` calls go through the `SandboxBackend` trait (`src/backend/`; `FakeBackend` in tests, `SbxBackend` shells out); all `gh` calls through `GitHubBackend` (`src/github/`, `FakeGitHub`). The areas: `src/task/` (`sbxm task`: config, `task.json`, pipeline phases, review, finish, resume, lock, cloud lifetimes), `src/run/` and `src/eval/` (`sbxm run` comparisons, judge, Jev, cosine), `src/template.rs` (prebuilt templates), `src/slot.rs` (the machine-wide sandbox slots, decision 304), `src/kit.rs` (the only module that knows the kit format), `src/config.rs`, `src/harness.rs`, `src/headless.rs`, `src/status/`, `src/shared/` (what the sandbox side and the software factory both use). The factory is `src/task/`, `src/run/`, `src/eval/`, `src/github/`, `src/status/`, `src/factory/`, `src/title.rs`, `src/notify.rs` and the `task_*`, `run*` and `status` commands: the dependency runs one way, factory -> sandbox, so no other file under `src/` names a factory module (the wiring in `main.rs`, `cli.rs`, `lib.rs` and the `pub mod` lines of `commands/mod.rs` aside; issues 539 and 800, checked by `tests/main/task_boundary.rs`). Search the code and read a module's `//!` doc comment where it has one (many say what the module owns and which decisions it follows), rather than a map here (the long map was removed by decision 287, an experiment). Tests: one file per command in `tests/main/`, each a module of the one test binary `tests/main/main.rs` (issue 473: a test's name starts with its file's), helpers in `tests/common/`; the few files directly in `tests/` are binaries of their own: `tests/real_sbx.rs`, `tests/real_sbx_cloud.rs` and `tests/real_jev.rs` are ignored tests against the real `sbx`, and the others set state for their whole process (`tests/main/test_layout.rs` lists them). Never touch the real config.

On Windows, cargo can print `error finalizing incremental compilation session directory … Access is denied`. It's a harmless filesystem-lock warning, not a lint failure.

The Bash tool here turns every `\\` in a command into `\` before bash runs it: in heredocs, single quotes and scripts alike (a lone `\` is unaffected; the PowerShell tool keeps backslashes intact). A `PreToolUse` hook (`.claude/hooks/block-double-backslash.py`, registered in `.claude/settings.json`) blocks any Bash command containing `\\`. Write files that need backslashes (JSON fixtures, Windows paths, Rust `\n` escapes inside strings) with the Write/Edit tools, or use PowerShell. Exception: the Write/Edit tools decode a JSON-style unicode escape (backslash, `u`, four hex digits) into its character, so write those with PowerShell (`[char]92`) or build them in code (`char::from(92)`).

## Architectural constraints (from sdlc/decisions/)

- **sbxm enforces nothing itself:** `sbx` handles egress (deny-by-default proxy), secrets (proxy-injected placeholders) and isolation. sbxm compiles config into **v3 kits** (`schemaVersion "3"`: one common kit plus one per harness, pinned with `requires: ["<agent>"]`; `src/kit.rs`) and passes them to `sbx create --kit`. `sbx ls --json` doesn't expose kits or env, so sbxm keeps its own host-side state. See "Spike results" in `sdlc/decisions.md` for verified `sbx` behavior.
- **Mandatory instructions** go in each harness's always-loaded user-level file, written by the per-harness kit as a home file (`lifecycle@1` `files[]`, under `/home/agent`). Reference instructions go in the common kit's `agent-context@2`, which `sbx` only surfaces on demand (0.55 doesn't deliver it, decision 367), so it's for reference material only.
- **Timeouts must be enforced inside the sandbox** (`sbx exec … timeout --kill-after=… <limit> <cmd>`). Killing `sbx exec` on the host leaves the agent process running.
- **Base dir must not be on `C:`:** on this Windows machine `sbx` fails to mount any workspace on `C:` (not only `%TEMP%`/AppData; decision 56). Any other volume works; this machine's `base_dir` is on `I:` (an SSD, since 2026-11-05).
- **`SandboxBackend` trait:** all `sbx` interaction goes through it (shelling out to the `sbx` CLI). A `bollard` backend may be added later, and tests use a fake backend by default.
- **Harness adapters:** each harness (Claude Code, Codex, Pi, Antigravity) gets an adapter that owns its headless command, transcript/usage parsing, native config file names (`CLAUDE.md`, `AGENTS.md`, Antigravity's `.gemini/AGENTS.md`, hooks), and provider egress domains. If a configured feature is unsupported, warn loudly; never drop it silently.
- **Config:** TOML layered global (`~/.config/sbxm/config.toml`) → named profile → project `sandbox.toml`. Record a hash of the merged config with every sandbox and run. A changed hash on an existing sandbox requires `--rebuild`.
- **Security is a core goal:** egress is deny-by-default. Config only *names* secrets (values live in `sbx secrets`), and secret values must never reach results files. Seed directories are copied into a fresh git repo with a single baseline commit (no history or remotes). Project names are restricted to `[a-z0-9-]`, and reserved Windows names are rejected. `rm` deletes project directories only with `--purge` plus confirmation.
- **Evals:** rubric criteria are structured (`id`, `kind` = `pass_fail` | `scale` with levels, `weight`, `notes`) so Jev, the LLM judge and humans score the same criteria. Jev-specific questions are a separate extension point. Contestants are scored independently by default and ranked in code, with blind A/B/C labels for judges and humans.
- **Jev:** HTTP API only (no Rust SDK), called by a fixed `curl` command inside a restricted evaluator sandbox, never by a host HTTP client, so the token stays in `sbx`'s scoped secret (decision 241). 32k-token limit on state plus longest question, so it never receives transcripts, and large diffs are split per file. Docs: https://docs.typesafe.ai/llms.txt. The `typesafe@typesafe-ai` Claude Code plugin (skill `/typesafe:typesafe-ai`) is installed for reference.
- **Results:** plain files under `<base>/<project>/runs/<run-id>/<contestant>/` are the source of truth. `--repeat N` is part of the run model. Timed-out runs keep their partial output and are still evaluated.

## Environment Notes

- Primary platform is Windows (PowerShell) with Docker Desktop. Keep path handling cross-platform (`std::path`, no hard-coded separators).
- Sandbox names are `sbxm-<project>-<harness>`. sbxm metadata lives in `<base>/.sbxm/<project>/`, never inside the mounted workspace.
