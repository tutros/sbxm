---
name: sbxm-context
description: Start-of-session pointer for the sbxm project - read docs/project.md for the goals, current state, build plan, where each kind of fact lives, and the working rules. Use at the start of any session on this repo, before planning, implementing or reviewing, or when you need to know where something is documented.
---

# sbxm project context

Read `docs/project.md`. It holds the goals, the current state and build plan, where each kind of fact lives, how sbxm is used on itself, and the working rules the user gave beyond `AGENTS.md`. Then follow the phase skill for your task: `sdlc-planning`, `sdlc-implementation` or `sdlc-code-review`.

The project facts live in that file, not here, so that agents without skills can read them too.

## Sources of truth

- `sdlc/idea.md`: original brief
- `sdlc/milestone-1.md`: milestone 1's implementation plan (crate layout, config schema, kit mapping, commands, build order) — done, kept for reference.
- `sdlc/milestone-2.md`: milestone 2's implementation plan (M2a comparisons, done; M2b issue-worker migration, slices 0–13).
- `sdlc/milestone-3.md`: milestone 3's plan, sandboxes from a prebuilt `sbx` template (issue #211, decisions 199-218 and 221); planned 2026-10-15, slices 0 and 0b done 2026-10-16 (decisions 217, 221).
- `sdlc/milestone-4.md`: milestone 4's plan, `sbxm task` sandboxes on Docker Cloud Sandboxes (issue #310, decisions 252-265); planned 2026-10-23, P-choices confirmed 2026-10-24 (decisions 262-265).
- `sdlc/milestone-5.md`: milestone 5's plan, the loop runs local and cloud tasks at once (issue #561, decisions 317 and 321); planned 2026-11-11.
- `sdlc/milestone-6.md`: milestone 6's plan, move sbxm to `sbx` 0.55.2 (issue #740, decisions 334-344, 353-362); planned 2026-12-08, built by hand on this PC, cloud only (decision 344).
- `sdlc/milestone-7.md`: milestone 7's plan, split the software factory out as `lathe` (decisions 375-383); planned 2026-12-24.
- `sdlc/prd-m2b.md` and `sdlc/spec-m2b.md`: M2b's requirements (what and why, success criteria S1–S9) and exact behavior (modules, `sbxm-task.toml`, `task.json`, commands, pipelines, gates, git trust boundary).
- `docs/workflow.md`: how the `sbxm` commands fit together: the setup, the sandbox use case, how a change to sbxm goes and practical notes (disk, profiles, templates, logs); comparisons and GitHub issues are in lathe's guide. `sdlc/evals-workflow-notes.md`: the log of gaps found while using `lathe task` (G1 onwards, the issue 63 run log and the next-session agenda); `sdlc/spikes/`: spike write-ups (S9 done, S11 done 2026-10-11: templates work, about 7 s per sandbox instead of 68 s, and an empty allow list for a task that leaves `Cargo.lock` alone; the feature is issue #211, S13 done: the flaky tests of #104 don't show in a Linux sandbox).
- `sdlc/reviews/`: code review records (`<date>-<scope>.md`), in the format the code-review skill defines; `sdlc/specs/`: task specs for work done in a separate session (`sdlc/specs/file-review-issues.md` was built as a PowerShell script, then ported to `sbxm task file-findings`; decisions 134 and 165); `sdlc/batches/`: unattended batch specs and their logs.
