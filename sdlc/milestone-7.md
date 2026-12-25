# Milestone 7: split the software factory out as `lathe`

Decisions [345], [352] (2) and [375]-[381]; spike S21 (`sdlc/spikes/S21.md`). Planned 2026-12-24.

## 1. Goal

The factory (`sbxm task`, `sbxm run`, `sbxm status`) runs from a `lathe` binary in its own public repo, `tutros/lathe`, with sbxm as its sandbox library, and behaves as it does today. sbxm keeps the sandbox commands, on its own and knowing nothing about lathe beyond a "moved to lathe" message.

Deferred: lathe's sandbox-provider trait and the `harness` crate, the first lathe work after this milestone [376]; the database and the multi-repo loop [379]; machines and placement [352]; tidier command names (#798).

## 2. Plan-level choices to confirm before slice 1

- **P1. Where the `lathe` crate sits here.** → Recommendation: sbxm stays the root package and lathe is a member in `lathe/`. sbxm's files don't move, and lifting lathe out removes one folder. The other option: both under `crates/`, tidier for a repo that stays a workspace, which this one doesn't.
- **P2. The slices that create the workspace must edit `Cargo.toml` and `Cargo.lock`,** which a worker may not do [291]. → Recommendation: the issues of slices 2 and 3 allow it by name, for workspace members and for moving existing dependencies between the two crates only; a crate not in today's `Cargo.lock` still stops the worker. The other option: a session makes the `Cargo.toml` edits first, as their own PRs.
- **P3. The way back after the renames.** The pinned binary reads `sbxm-task.toml` and posts `sbxm/review`. → Recommendation: sbxm keeps `sbxm-task.toml` next to `lathe.toml` until [381]'s checks pass; going back then means only switching the required check back. The other option: rename at once and restore the file from git if needed.

## 3. Structure

- **sbxm (root):** `src/backend/`, `kit.rs`, `config.rs`, `harness.rs`, `headless.rs`, `slot.rs`, `template.rs`, `disk.rs`, `git.rs`, `shared/`, and the commands `new open list stop rm config doctor template`.
- **lathe (`lathe/`, later the root of `tutros/lathe`):** `src/task/`, `src/run/`, `src/eval/`, `src/github/`, `src/status/`, `title.rs`, `notify.rs`, the commands `task_*`, `run*` and `status`, the prompts, and a `doctor` that calls sbxm's.
- **The direction:** lathe depends on sbxm, by path here and by git `rev` in its own repo [376]; sbxm never names lathe's code. Until slice 3 that is `tests/main/task_boundary.rs`, widened; from slice 3 on Cargo refuses the cycle.
- **What must become public or move** (from reading the code at 4db2dae): lathe uses `git.rs` (crate-private today), `rm::remove_sandbox`, `new::require_secrets`, the warm steps in `template_build.rs` and `doctor::older`. Staying files that still name moving code: `screen.rs`, `slot.rs`, `template.rs`, `shared/gates.rs`, `shared/process.rs`, `commands/mod.rs`, `doctor.rs`, `template_build.rs`, `template_ls.rs`, `template_rm.rs`.

## 4. Interfaces

- **Commands** [377]: as today under `lathe`. `sbxm task`, `run` and `status`, with any arguments, print "moved to lathe: run `lathe ...`" and exit 1.
- **Config** [378]: `~/.config/lathe/config.toml` with `specs_dir`, `[notify]`, `cloud_slots`, `placement`, `review_slots`; the rest is read from sbxm's. sbxm refuses each moved key, naming the new file. lathe refuses unknown keys, as sbxm does.
- **Templates:** `template ls` and `template rm` read task records today to say which tasks use a template. sbxm can't after the split: they say that tasks aren't checked. Templates are refused on `sbx` 0.55 for now (#752), so nobody meets this yet; how lathe protects a template in use is settled in #752.
- **Names a repo's users see** [378]: `lathe.toml`, `lathe/review`, `lathe/real-check`, the review comment.
- **lathe's dev profile:** `sbxm-dev`'s hosts plus `github.com` [376].

## 4b. Failure modes and trust boundaries

- **`sbxm task` can't be built from `main` from slice 3 on.** The loop and every task of this milestone run the pinned binary `sbxm-95e2c1f` with its own config dir until lathe's binary passes slice 5.
- **A gate that tests only one crate.** With sbxm as the root package, `cargo test`, `cargo clippy` and `cargo nextest run` skip `lathe/` unless given `--workspace`. Slice 2 adds it to `sbxm-task.toml`, `just check` and CI, and proves it with the test count before and after.
- **A test lost in the move.** Slices 2 and 3 compare the list of test names before and after (`cargo nextest list`); a missing name fails the slice.
- **A changed config hash.** Taking keys out of sbxm's config could change the hash recorded with each sandbox and ask for `--rebuild`. Not checked yet: slice 4 tests it first, and keeps the hash if it would change.
- **`github.com` in lathe's sandboxes** [376]: a misled agent could download untrusted code or send data out with a login someone else planted. lathe gives its sandboxes no GitHub login, and the profile is used for lathe's repo only.
- **Closing words in old commits** (spike S21): lathe's first push could close an open sbxm issue. The check is repeated just before it.
- **The renamed required check:** while the branch rules and the binary disagree, PRs wait forever. Both change in one sitting with no task running.
- **The loop pointed at the wrong repo:** each repo has its own checkout, config dir and base dir [379].

## 5. Work order

Slices 1 to 4 are PRs to `main` through the normal task flow, one after the other; `main` can take each because every one keeps all tests passing [372]. Factory features are frozen from slice 1 to the switch-over [375].

1. **A one-way boundary** (M): the shared helpers move to the sandbox side, and `task_boundary.rs` covers every staying file and treats `run`, `eval`, `github` and `status` as factory code. Done: the widened test passes with no exceptions.
2. **The workspace and a `lathe` binary** (M): `lathe/` with a binary that runs `task`, `run` and `status` by calling the code still in sbxm's library; `--workspace` in every gate. Done: `lathe task states` prints what `sbxm task states` prints, and no test name is lost.
3. **The code moves** (L, mechanical, separate review): the factory's folders, commands, prompts and tests go to `lathe/`, and sbxm makes public what they need. Done: sbxm builds and tests without `lathe/`; no test name is lost; the review checks that the diff is moves and import paths only.
4. **lathe's config, `doctor` and the "moved" messages** (M). Done: a test for each moved key in each file, each old command, and the config hash.
5. **Real check, by hand:** a release `lathe` binary takes one small cloud task in this repo to a PR. Done: worker, gates, review and PR, as with the pinned binary.
6. **Extraction, by hand:** `tutros/lathe` with its history, sbxm's `Cargo.lock`, the git dependency, CI, branch rules, labels, its own task config and dev profile, README and decision log from 1001. Creating the public repo needs the user's OK at that point. Done: its CI is green, and the pinned binary takes one small lathe issue to a PR.
7. **The visible renames, and the loop's scheduled task** (S, partly by hand): both repos' configs and branch rules. Done: a PR in each repo gets `lathe/review` and can merge.
8. **Switch-over, by hand:** the issue transfer (list first), docs and skills [380], the checks of section 6, then `lathe/` deleted from sbxm.

## 6. Manual end-to-end checklist [381]

1. lathe's loop takes one cloud task in `tutros/sbxm` to a PR.
2. The loop is stopped, pointed at `tutros/lathe`, and takes one cloud task there to a PR.
3. On the second PC (the user): `real_sbx` passes and one `lathe run` comparison finishes with results.
4. CI is green on both `main` branches.
5. `sbxm new`, `open`, `list` and `rm` work with no lathe installed.

If 1 or 2 fails: back to the pinned binary and its config dir, and fix forward.

## 7. Out of scope, and risks

- Out of scope: everything in "Deferred" above; publishing either crate on crates.io; a documented library API for sbxm [376].
- Risk: slice 3's diff is too large to review line by line. Mitigation: it holds moves only, git shows them as renames, and the test names are compared.
- Risk: a change that spans both repos takes two PRs. Mitigation: sbxm first, then the pin moves in lathe's PR [376].
- Risk: comparisons can't be checked on the main PC. Mitigation: the second PC's check before the split counts as done [381].
