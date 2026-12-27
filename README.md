# sbxm

`sbxm` creates and manages per-project Docker Sandboxes (`sbx`) from one
shared, versioned config. Each project gets a folder on your machine, and each coding agent (Claude Code, Codex,
Pi or Antigravity) gets its own sandbox for it, built with your network allowlist, environment, secrets, instructions
and setup steps.

sbxm enforces nothing itself: `sbx` does the isolation, the deny-by-default egress proxy and secret injection. sbxm
turns your config into v3 `sbx` kits, passes them to `sbx create`, and remembers what each sandbox was built from, so it
can tell you when the config has changed since.

For how the commands fit together (sandboxes, comparisons, working on GitHub issues), with use cases, see
[`docs/workflow.md`](docs/workflow.md). This file is the reference.

## Requirements

- [Docker Desktop](https://www.docker.com/products/docker-desktop/), running, with `sbx` **0.55.2 or newer**, logged in
  (`sbx login`). 0.55.2 is the one minimum, for every command, and also the newest version sbxm was tested with:
  `sbxm doctor` fails an older `sbx` and warns about a newer one. `sbx` builds sbxm's kits on your machine, even for a
  cloud sandbox (see *Kits and the cloud*).
- The secrets your agents need, stored in `sbx` (sbxm only names them): for example `sbx secret set anthropic`.
- [Rust](https://rustup.rs/) to build sbxm. [`just`](https://github.com/casey/just) is optional, for the recipes in
  the `justfile`.
- A base folder for projects that `sbx` can mount. Not under `%TEMP%` or `AppData`. On the machine sbxm was built on,
  workspaces on `C:` failed to mount, so projects live on another drive.

sbxm is developed on Windows 10 with PowerShell; paths are handled portably, but other platforms are untested.

## Install

```
cargo install --path .
```

and `cargo install --path lathe`, or both with `just install`. Without installing, run it from this folder as `cargo run -- <command>` (the `justfile` recipes do
that).

The first installs `sbxm`, the sandboxes; the second installs `lathe`, the software factory's binary: `lathe task`,
`lathe run` and `lathe status`, and `lathe template`, which warms a template and removes one while there are tasks (see
*Templates*). Run `lathe` without installing it with `cargo run -p lathe -- <command>`. `sbxm task`, `sbxm run` and
`sbxm status` moved to `lathe`: each prints where it went and exits 1.

## Quick start

1. Write a starter config and a `default` profile:
   ```
   sbxm config init
   ```
   This creates `~/.config/sbxm/config.toml` and `~/.config/sbxm/profiles/default/profile.toml`
   (`%USERPROFILE%\.config\sbxm` on Windows; set `SBXM_CONFIG_DIR` to use another folder). It never overwrites.
2. Open `config.toml` and set `base_dir` to the folder your projects should live in, e.g. `'E:\sbxm-projects'`.
   Create that folder.
3. Check everything:
   ```
   sbxm doctor
   ```
   Every line should start with `ok`. Each `FAIL` line says what's wrong and how to fix it.
4. Create a project and its Claude Code sandbox, then attach to it:
   ```
   sbxm new demo
   sbxm open demo --harness claude
   ```
   The workspace is `<base_dir>\demo`, mounted read-write into the sandbox.
5. To use `lathe` too, give it its own config file (see *lathe's `config.toml`*):
   ```
   lathe config init
   lathe doctor
   ```

## Commands

What a command prints is best-effort (issue 667): if its screen goes away (a closed pipe, a closed console), the command carries on and its records (`task.json`, `outcome.json`, `run.log`, the loop's logs) are the same as in a normal run.

| Command | What it does |
|---|---|
| `sbxm config init` | Writes a starter `config.toml` and `default` profile. Refuses to overwrite either. |
| `lathe config init` | Writes a starter for lathe's own `config.toml`, every setting commented out, creates its folder and prints `Wrote <path>` (see *lathe's `config.toml`*). Refuses to overwrite. It doesn't need sbxm's config. |
| `sbxm new <project> [--harness h] [--profile p] [--seed dir]` | Creates `<base_dir>/<project>` if missing (or reuses it), builds the kits from the profile and the project's `sandbox.toml`, checks them with `sbx kit validate`, and creates the sandbox. Doesn't attach. Refuses a harness that already has a sandbox for the project, before writing anything; open that one with `sbxm open <project> --harness h` (or `--rebuild` it). `--seed` copies a folder into a *new* project. |
| `sbxm open <project> --harness h [--rebuild]` | Attaches to the sandbox, starting it if it's stopped and creating it if it's missing. Refuses if the config changed since the sandbox was built; `--rebuild` recreates it. |
| `sbxm list [--json]` | Lists sbxm's sandboxes with project, harness, status and whether their config is `current` or `changed`. Flags orphans (a sandbox sbxm has no record of, or a record without a sandbox) and says how to fix each. |
| `sbxm stop <project> --harness h` | Stops the sandbox. |
| `sbxm rm <project> --harness h` | Removes the sandbox and sbxm's record of it. The workspace is kept. |
| `sbxm rm <project> --purge [--yes]` | Removes **every** sandbox of the project, then deletes the workspace and its metadata, after you confirm the exact paths. Without a terminal it needs `--yes`. Can't be combined with `--harness`. |
| `lathe run init [path]` | Writes a starter run-config for a comparison (default `./run.toml`): two contestants (Claude and Codex) live, an Antigravity one commented out, and commented examples for checks, a rubric and a judge. The file is valid as written. Refuses to overwrite. |
| `lathe run <config> [--no-wait]` | Runs a comparison: checks the run-config and that every needed secret is stored in `sbx` (each contestant's provider, the judge's, and the profiles' `secrets.services`), builds and validates the kits, then gives each (contestant, repeat) pair its own throwaway sandbox. A contestant can set its own `profile`; otherwise `[run].profile` (or your `default_profile`) applies, and the judge uses the run's. Contestants of a repeat run in parallel; repeats run one after another. Each sandbox is removed afterwards, even after an error; the workspaces stay under `<base_dir>/runs/<run-id>/<contestant>/<repeat>/`. Prints the run ID and one line per pair, naming the contestant as `<harness> (<model>)` (completed, timed out or failed). Everything still prints and saves the same way whether or not a pair errored; only at the very end, if any pair's line says `error` (sbxm couldn't run the contestant at all: seeding, sandbox creation or the exec itself, as opposed to one that ran and timed out or whose harness failed), the run fails: `Error: <n> of <m> contestant runs ended in error` on stderr and exit code 1, like any failing command (decision 181). With `task.seed`, each contestant gets its own copy of the seed as a fresh git repo with one baseline commit (the seed's history and remotes are dropped); without it, an empty plain folder. Each pair's diff (everything the contestant changed or added, even if it committed) is captured before its sandbox is removed. Each pair's results are saved the moment it finishes under `<base_dir>\.sbxm\runs\<run-id>\<contestant>\<repeat>\` (`answer.md`, `diff.patch`, `transcript.jsonl`, `result.json`), next to `run.json` (the run's identity: config hashes, profile, `sbx` version, times, and for each (profile, harness) pair the exact template tag its sandboxes were created from, or `null` when they were built with the install steps) and a copy of the run-config; `run.json` gets `completed_at` only once everything is saved. `run.log` in the same folder is a copy of what the run printed, screen output and warnings alike (decision 170): the lines printed before the folder existed, then every later one, and a failed run's final error worded as on screen, each stamped with the time and the part of the run it came from (`preflight`, `pairs`, `judge`, `cosine`, `jev` or `results`), under the same header line as a task's `run.log` (the command line, the `sbxm` executable and its SHA-256, the commit if the build knows it, the process id); values that look like API keys or tokens are masked, and it does not hold the `sbx` child process's own output. If it can't be written, the run goes on and prints one `warning: cannot write <path>: <cause>`; if a later write succeeds, the log still starts with its header and the lines printed before the folder existed (lines printed while it could not be written are not kept). Any `[[eval.checks]]` run inside each contestant's sandbox after its agent finishes (and after its diff is taken), as `sh -c <command>` with a time limit enforced inside the sandbox; exit code 0 passes. The verdicts are saved in `evals.json` next to the pair's other files and summarised on the pair's line (`; checks 2/3 passed`). With `[eval.judge]` and a rubric, an LLM judge then scores the contestants: after all pairs are done, once per repeat, in its own throwaway sandbox, it sees each contestant's answer and diff under an anonymous label (A, B, ...) and scores every rubric criterion (`pass_fail` or a `scale` of levels). A judge from the same provider as a contestant is allowed, with a warning. Verdicts are saved in each pair's `evals.json` and per repeat in `judge/<repeat>/judge.json` (the label mapping); a judge that fails is warned about and doesn't fail the run. The contestants are then ranked: each criterion is 0 to 1, a contestant's score is the weighted mean over the criteria the judge scored (criteria it skipped are listed, never counted as 0), repeats are averaged, equal scores share a rank, and executable checks are shown alongside without changing the score. The ranking is printed before the last line, `Results: <folder>`. With `[eval.cosine]`, once every pair of a repeat is done, each contestant's non-empty text answer is compared with every other's using a local sentence-embedding model (`fastembed`, `all-MiniLM-L6-v2`), one repeat at a time, never across repeats. The model's five files (`model.onnx`, about 90 MB, plus `tokenizer.json`, `config.json`, `special_tokens_map.json`, `tokenizer_config.json`) must already sit in `model_dir` (default `<config dir>/models/all-minilm-l6-v2`): fetch them by hand from `https://huggingface.co/Qdrant/all-MiniLM-L6-v2-onnx/resolve/main/`, since `fastembed`'s own downloader uses bundled roots and fails behind a TLS-intercepting proxy. A missing file is refused before anything is written, naming the file, the folder and that URL. The similarity (-1 to 1, 1 meaning near-identical wording) is saved per pair in `evals.json` and printed, two decimals, as one line per repeat after the ranking, with a `no comparable answers` line instead for a repeat whose saved cosine data has no numeric pair to show (every participant errored, was skipped, or only one answered); it's a measure of agreement between contestants, not of quality, so it's shown alongside the ranking and never changes it. A missing or empty answer is skipped, not an error; a model that fails to load, or that loads but fails while embedding, is one warning for the whole run and an `error` entry per pair instead of failing the run. With `[eval.jev]`, Jev (TypeSafe's System One model) also scores every contestant on the same rubric, after the judge and cosine, one candidate per request (see *The Jev evaluator* under *Configuration*); its results go to each pair's `evals.json` under `jev`, `run.json` records the models that answered as `jev_models`, and its ranking is printed after the judge's, never blended with it; the answers to any `[[eval.jev.questions]]` follow it, one line per contestant, and never change a ranking. Takes the machine's sandbox slot first when `sandbox_slots` is set, one for all its contestants, judge and Jev sandboxes, waiting for a free one; `--no-wait` refuses instead, naming its holder (see *The sandbox slots*). |
| `lathe run show <run-id> [--diff]` | Prints a saved run from its files: when it started and completed, the profile and `sbx` version, and for each contestant and repeat the status, the answer, a summary of the diff (files changed, lines added and removed) each executable check's verdict and the judge's scores, with the anonymous label each contestant was judged under. `--diff` also prints every full patch. With a judge it also prints the ranking, recomputed from the saved files (edit `run-config.toml` in the run folder to try other weights); with `[eval.cosine]` it also prints the same similarity lines `lathe run` printed, read straight from the saved `evals.json` files without loading the model. With `[eval.jev]` it also prints Jev's ranking after the judge's (or alone, without a judge), headed with the model(s) that answered, then the same raw-question lines `lathe run` printed, and each pair's Jev scores with their confidence, or why Jev couldn't score it. A run that is still going or was interrupted shows what has been saved so far. Only reads files; the id must look like `2026-09-30-a1b2c3`. |
| `lathe run review <run-id> [--submit \| --restart]` | Scores a saved, completed run yourself, on its rubric (CLI only; one reviewer). The plain command writes `review/` in the run's folder (`<base>/.sbxm/runs/<run-id>/review/`) and prints it: `task.md`, and per repeat a `repeat-<n>/` with each contestant's `answer.md` and `diff.patch` (or `no-output.md` when it left neither) under blind labels A, B, ... shuffled with their own seed, never the judge's, and a `scores.toml` listing every criterion per label with an empty value and its allowed values in comments. Nothing in the folder names a contestant, harness or model. Fill in `true`/`false` or a level; a value left `""` is unscored, never 0. `--submit` checks every `scores.toml` first (a scale value outside its levels, a pass_fail that isn't `true`/`false`, an unknown label or criterion, or a file with nothing scored is an error naming the file and line, and nothing is saved), then saves each pair's scores in its `evals.json` under `human`, lists the blank criteria, reveals the labels and prints the human ranking with the real names. A second `--submit` replaces the saved scores and says so. A run with no rubric, or not completed, is refused. A second plain `run review` refuses while the folder exists; `--restart` deletes it (asking first, showing its path; it needs a terminal) and lays the run out again. `lathe run` and `run show` print the human ranking after the judge's and Jev's once scores are saved. |
| `lathe task init [path]` | Writes a starter `sbxm-task.toml` (the worker, reviewer, sandbox profile and gates for `lathe task`) in the repo's root. Valid as written for a Rust repo. Refuses to overwrite. |
| `lathe task states` | Prints the task state machine's transition table (from, event, to, action), generated from `lathe/src/task/machine.rs`'s `TABLE` so the table and the code can't drift apart (checked against `sdlc/specs/task-state-machine.md` section 5.2 by a test). Reads nothing and calls no backend. |
| `lathe task start (--issue N... \| --workers N \| --spec FILE) [flags]` | Hands GitHub issues to worker agents. For each chosen issue it makes a task: its own sandbox (`sbxm-task-issue-<n>-<harness>`), a clone of the repo on branch `issue-<n>`, and a headless worker that follows the issue and commits. `--workers N` picks up to N open issues (`must-fix` before `should-fix`; it skips questions, issues whose `**Depends on:**` issues are still open, issues that already have a task and issues `**Related:**` to one that does); `--issue N` starts exactly the issues named (one that is blocked by an open issue is still refused). An issue whose body starts with `PR: #m` (a review finding, see `task file-findings`) belongs to that PR: when PR m is open and a branch of this repo, its task starts from the PR's branch head (fetched into the task's own repo) instead of the base branch, in a fresh sandbox, the worker's prompt says which PR it is and that the branch already has commits, and `task.json` records `continues`: the PR, its branch and the commit it started from (`base`); a closed or merged PR, or one from a fork, is refused before anything is written. The tasks run in parallel and one failing doesn't stop the others. The worker has no GitHub access: the issue text is copied into its clone. When it stops, its commits are collected into a bare repo that only sbxm and your git touch (`<base_dir>\.sbxm\tasks\<id>\repo.git`) through a verified `git bundle`: the bundle must be a plain file under 500 MB, only the task branch is fetched, and no git command ever runs inside the agent's folder. Also saved there: `issue.md`, `result.md` (what the worker wrote), the transcript and `task.json`. The moment an issue's `task.json` is first written, before its sandbox is made, the start takes `ready-for-worker` off the issue, as `task loop` does, so it leaves the loop's queue (issue 623; a start the loop runs leaves that to the loop, a start refused before any write keeps the label, a later failure doesn't put it back, and a removal that fails is a warning, never the task's failure). Flags override `sbxm-task.toml`: `--worker-harness`, `--worker-model`, `--time-limit`, `--profile`, `--base`, `--repo`. `--restart` (with `--issue`) first discards an existing task of that issue, showing what and asking like `task rm` (`--yes` skips the question), after checking that the issue is still open, the task isn't running and every other input is valid. The discard is undoable (decision 185): the old task is set aside (its sandboxes removed, its folders moved to `<base_dir>\.sbxm\tasks-replaced\<id>\`) rather than deleted outright, and deleted for good only once the new task's preparation (folder, kits and sandbox) is complete, even if the worker or its gates then fail; anything that goes wrong before that point puts the old task back and the error says so. Several issues in one `--restart` are settled the same way, each on its own: the command exits non-zero if any of them was put back, naming per issue what happened. A later `--restart` of an issue whose old task is still set aside from an unsettled earlier attempt refuses before the prompt, naming the folder and how to resolve it (move it back by hand, or delete it); no command addresses `tasks-replaced/` directly. The only other thing that can stay there is an empty remnant: when the old task was put back but its emptied folder couldn't be deleted (a folder in it held open, say), the command says so and names the folder, and the next `--restart` of that issue deletes the remnant and goes on. A remnant counts only while it holds nothing but empty folders (no file and no link at any depth, and no link on the way to it); if deleting it fails again, the refusal names it as an empty folder that is safe to delete. **A new task whose preparation fails keeps its log** (issue 682): the rollback removes its sandbox and its folders as before, but first copies its text records (`issue.md`, `run.log`, with the `sbx create` lines in it, and `task.json`, whichever exist) as `task rm` does, to `<base_dir>\.sbxm\task-archive\<id>-failed-<yyyyMMdd-HHmmss>\` (UTC; `-2`, `-3`, ... after it if that folder exists, so nothing is overwritten), and the error names that folder. A preparation that fails before any record is written archives nothing; an archive that can't be made is one warning, and the error is the same. A failed `--restart` archives nothing either: its old task is put back instead. After the worker (unless it failed) the task's gates run (see `task gates`); then `task review` and `task finish` (or `task run` for start and review in one go). Exits non-zero if any task or its gates failed. When a gate ran and failed, the next step it prints is still `lathe task review --issue N` (or `--spec FILE`): the review runs the gates again and gives a failure to a fix round, with the gate's own output (decision 180); `task start` itself never runs a fix round. A gate that could not run at all (the sandbox `exec` failed, the host couldn't start the command, or the host tier's clean checkout couldn't be made) is never named that way: its line says so and why, and `task review` isn't printed as the next step, since the review would have nothing to react to (issue 186). **`--spec FILE` instead starts a task from a file** (a PRD or spec, not a GitHub issue): the task id is `spec-<name>-<hash>` (the file's sanitized name plus 6 hex digits of a hash of its canonical path, so two files named alike never collide), the file is copied in as `source.md` in place of `issue.md`, and the worker's prompt points at that instead. No GitHub call is made anywhere in this path (but with `[finish] sink = "pr"`: the start then refuses, before any sandbox, when `gh` can't reach the repo, when the spec's `Fixes:` line is malformed (`Fixes: 435`, `Fixes #435`, trailing text) or appears twice, or when one of its numbers isn't an open issue of the repo (a closed issue, a PR, a number that doesn't exist), naming it; a spec with no `Fixes:` line gets a warning that its PR closes no issue; `task run --spec` checks the same), so an omitted `--base` is read from this checkout's `origin/HEAD`; if `--repo` names a repo other than the checkout's origin (or the checkout has no `origin/HEAD`), pass `--base <branch>`. It otherwise runs the worker and gates exactly like an issue task; continue it with `lathe task review --spec FILE`. `lathe task finish --spec FILE` then delivers it through `[finish] sink` (see `task finish`); `--restart`, `--workers` and continuing an open PR don't apply to it. Takes the machine's sandbox slot first when `sandbox_slots` is set (a cloud task a cloud slot when `cloud_slots` is set), waiting for a free one; `--no-wait` refuses instead, naming its holder (see *The sandbox slots*). |
| `lathe task review (--issue N \| --pr N \| --spec FILE) [--repo owner/name] [--base b] [--reviewer-harness h] [--reviewer-model m] [--reviewer-time-limit 45m] [--time-limit 2h] [--profile p] [--force]` | Has a task's change reviewed by an independent agent, then lets the worker fix what it found, as many times as `[worker] fix_rounds` in `sbxm-task.toml` allows (default 3). Checks first, before anything is created: the task is ready for review, and the reviewer's provider secret (and the profile's) are stored. The gates run first unless they passed since the last change (a failure feeds a fix round too, counted against the same budget, with the gate's own output in the fix prompt instead of a review; once the budget is used with a gate still failing, the review stops there, exit 1). In an issue or spec review, a gate that could not run at all (the sandbox `exec` failed, the host couldn't start the command, or the host tier's clean checkout couldn't be made) never gets a fix round, whatever budget is left: the review stops there at once, with a message saying it could not run and why, naming `gates.log` (issue 186). `--pr` has no fix rounds, and reports such a gate as it reports any failed gate. The reviewer runs in its own sandbox over its own clone of the task branch (made from the host-owned repo, so it sees exactly the collected commits and can't touch the worker's folder), told to follow the repo's `sdlc-code-review` skill, to change nothing and to write `.sbxm-task/review.md` whose first line is `Must-fix findings: <count>` and whose next line (one blank line between the two is fine, but nothing else — a `Risk:`-looking line further down is never read as this one) is a risk assessment, `Risk: low|medium|high` plus a `## Risk` section of reasons (decision 176): low is docs, tests or a contained change with tests; medium is a behavior change in one area, or a failed/unresolved finding; high is security-sensitive or cross-cutting code, a change with no test, or must-fix findings left. sbxm raises that level to a floor from path rules (never lowers it): language-neutral defaults (CI/workflow files, dependency manifests and lockfiles, files named like secrets) plus `[risk]` in `sbxm-task.toml`; a missing or unparseable `Risk:` line is recorded as `unknown` (never silently `low`) with a warning. The review also has a `## Not run` section (issue 545): the checks neither the reviewer nor CI runs that the change adds or touches or the task asks for, one bullet each, `- <check>: <why it couldn't run>`, or the single bullet `- none`; the list is recorded in `task.json`, and a review without the section, or with no bullet in it, is recorded as unknown with a warning. `task loop` arms auto-merge only on `- none`. The level and reasons are recorded in `task.json` and shown at the top of the PR description `task finish` opens (see below) and, for `--pr N` below, the posted review comment; this is information only and changes nothing else sbxm does. Codex runs with high reasoning effort. The review is saved under the reviewer's name (`Reviewer: codex (model)`) as `review-<round>.md` and `review.md`; a review without that first line, or whose count differs from the `### <id> - <title>` findings it lists under `## Must fix`, is kept for reading but not used (the task fails at that round; run `task review` again). The first review (and any after the budget is spent and must-fix findings remain) covers every commit on the branch; if it counts must-fix findings and a round is still in the budget, the worker gets a fix round in its own sandbox (the review and a fix prompt are put in its folder, with the task's `issue.md` or `source.md` written again from the task folder, so a source updated since the start reaches the worker as it reaches the reviewer; its new commits are collected like the first time), the gates run again, and the next review is scoped only to the commits made since the last one. Once a review like that finds nothing, one more review of every commit runs to confirm before the task is `ready`. From round 2 on, the reviewer sees every earlier round's review, not only the one right before (so a narrow round that misses nothing new can't hide an older finding that is still open), and is asked to mark each finding `Repeat of: <id>` (naming the earlier finding it repeats, in the same file — either side may list more than one, line numbers aside) or `new`; the task's first must-fix finding that validly repeats one gets one more fix round, the gates and the next review, as a new finding would, if the budget has a round left (it counts against `fix_rounds`; with none left the task stops `rounds-exhausted`), and the progress line says the repeat was tolerated once; the task records that in `task.json` (`repeat_tolerated`), so a second validated repeat stops it at once (`stopped` = `repeat-finding`), even with rounds left in the budget, because fixing it clearly isn't working (issue 647) — a claim naming a different file, or an id no earlier round has a must-fix finding for, counts as new instead and never stops it by itself, with a warning so the wrong claim isn't silently dropped. The reviewer's sandbox and clone are removed after each round, also after an error. The task ends `ready`; must-fix findings left once the round budget runs out are reported, not an error, and the task's `stopped` field is set to `rounds-exhausted` (or `repeat-finding`, above); `task status` shows it, and `task resume --rounds N` gives it more fix rounds. A reviewer like the worker's harness warns (less independent). For an issue's task nothing is pushed or posted. **`--pr N` instead reviews an open pull request from a branch of this repo** (a fork's PR is refused, as is a closed or merged one, before anything is created): the PR's head is fetched into the host-owned repo (with git's object check on), the PR's description and the issues it closes are the reviewer's context, and the gates run on a clean checkout: the sandbox tier inside the reviewer's own sandbox (a PR has no worker), the host tier as usual. The reviewer runs, with no fix round (a PR task's `fix_rounds` is always 0), and a valid review is posted as a comment on the PR (`@mentions` are neutralised and a very long review is cut with a note; the whole text is `review.md` in the task folder). Nothing is posted if the gates fail or the review is invalid; if only the posting fails, the review stays saved and the error gives the `gh pr comment` command to post it by hand. **Each posted review also gets an `sbxm/review` commit status on the commit it covered** (issue 317), so a ruleset that requires that check lets GitHub merge only a commit a review covered: `success` when it found 0 must-fix (at any risk level, and with open questions too), `failure` otherwise, described as `<n> must-fix, <q> question(s), risk <level> -- see the sbxm review comment` (cut to GitHub's 140 characters). A later commit has no status until it is reviewed. It is posted after the comment and only when the comment was, and only when the review's `Scope:` line ends at the commit being certified (a full sha, or an abbreviation of at least 7 digits), written as `<base sha>..<head sha>` on its own. sbxm writes that line itself in every review it saves or posts, from the base and head commits it gave the reviewer, in place of any `Scope:` line the reviewer wrote (issue 565), so a reviewer's typo there costs no re-review; a review saved for another commit, a range that goes on past the head's digits (such as `<base>..<head>^1`), or no `Scope:` range, gets no status. A status not posted is a warning saying why, naming the commit and the `task review --pr N --force` command that posts it again, and the command still succeeds. A PR task that exists is retried when its review failed, as before. **A PR task left stuck is moved on by `--pr N` itself, with no `task rm` first** (decision 282, issue 379), keeping its folder: from a preparation that failed, or gates or a review whose `lathe` process is gone (a crash, Ctrl-C), it reads the PR and fetches its head again (making `repo.git` again if the failed preparation never did), removes the reviewer sandbox and clone the interrupted run left, then runs the gates and the reviewer as the next round, every earlier `review-<n>.md` kept; a review that completed but was never recorded `ready` runs the reviewer again. While the process that recorded the gates or the review is still running, it is refused. **a `ready` task is reviewed again instead of refused, once its head has changed** (decision 190, gap G34): `--pr N` fetches the PR's current head and, when it is still the commit the task's last review covered and that review's `sbxm/review` status is on it (or can't be read, which the refusal says), refuses before anything is written, with `already reviewed at <commit>` and a hint naming `--force`; `--force` reviews that head again anyway. Once it proceeds (a changed head, or `--force`), the gates run again (the commits are new), the earlier round's `review-<n>.md` stays in the task folder (never overwritten), the reviewer gets every earlier round as context the same way a re-reviewed issue task's reviewer does, and `review.md` opens with a "Status of earlier findings" section naming every earlier finding (must-fix, should-fix and question alike) fixed (with the commit), still open, or deferred to a GitHub issue — `lathe task rm --pr N` is no longer needed first. **A PR whose head the in-task review already covered isn't reviewed again** (decision 187): when an issue task on this machine opened PR N with `task finish` and the review recorded in its `task.json` covered the commit that is the PR's head now and its `sbxm/review` status is on that commit (or can't be read, which the refusal says; with none, the head is reviewed again with no flag, issue 586), `--pr N` refuses before anything is written, with `already reviewed at <commit>` and a hint naming `--force`, which reviews it as before. Any later commit on the PR (a hand fix, a rebase) is reviewed without `--force`. Only the local task folders decide, compared with the PR's head: a comment on GitHub that looks like a review changes nothing, and with no task folder recording the PR (after `task rm --issue N`, or on another machine) the PR is reviewed as before. A task that continued an open PR doesn't count, since its review covered only its own commits. `--repo` and `--base` apply to PRs (defaults: this checkout's origin, the repo's default branch). **`--spec FILE` instead continues a spec task** (started with `task start --spec FILE`): the same gates, review and fix-round loop as an issue's, with `review.md` its only output (no PR to comment on, no GitHub call made); the printed "ready" line suggests `lathe task finish --spec FILE` as the next step, which delivers it through `[finish] sink` (see `task finish`). Takes the machine's sandbox slot first when `sandbox_slots` is set (a cloud task a cloud slot when `cloud_slots` is set), waiting for a free one; `--no-wait` refuses instead, naming its holder (see *The sandbox slots*). |
| `lathe task fix --pr N [--repo owner/name] [--base b] [--check-run RUN_ID] [--cloud \| --local] [--ignore-disk] [--no-wait]` | Fixes the must-fix findings of an open PR's latest sbxm review in a sandbox, and pushes the result onto the PR's own branch. The review it works from is the latest PR comment that both carries sbxm's review header (as `task review --pr` and `task finish` post it) and was posted by the user `gh` is logged in as; any other comment is ignored and never read into a prompt. Its `Scope:` range must end at the PR's current head commit. A review with no must-fix findings is enough when GitHub reports the PR conflicting with its base or behind it (then the merge is all the worker does); any other PR with 0 must-fix is refused before anything is made. The worker gets that review's **must-fix findings only** (should-fix findings stay for `task file-findings`), on the PR's branch at that head. **It first merges the base** (decision 292): `git merge origin/<base>` in its sandbox, every conflict resolved by keeping both sides whole (a README row both sides edited gets both edits), never a rebase; a conflict that needs a judgement about behavior is handed back instead. A worker whose branch doesn't then contain the base's tip (as the task fetched it) pushes nothing. Then the gates (a resolution that breaks a test fails them and gets a fix round), the in-task review, which covers the merge commit narrowly (only how its conflicts were resolved, not the base's own commits), and its fix rounds follow as for any task. The task's id is `fix-<N>-<first 12 hex digits of the head>`, so a fix of a later head is a new task. The result is pushed as a fast-forward from the head the task started at, never a force or a rebase, and the in-task review is posted on the PR as the review of the new head, so a later `task fix --pr N` can work from it (a review with must-fix findings left is pushed and posted too), followed by the `sbxm/review` commit status on that head (a failed status post is a warning naming `task review --pr N --force`, never a failed fix). Refused before anything is written, each saying what it found and the command that helps: a closed or merged PR, a PR from a fork (`task review --pr N` still works on it), no sbxm review by you (`task review --pr N` first), a review of an older head (review the new head first), a review with no must-fix findings, a review cut to fit a GitHub comment or whose `Must-fix findings: <n>` count isn't the number of must-fix findings read (so the worker never gets only part of them), and a fix of the same head that was started before (its folders stay; see `task status`, then continue it with `task resume --pr N` or remove it with `task rm --pr N`). If the PR's branch moved while the task ran, nothing is pushed: the result stays in the task's `repo.git` under the PR's branch name, and the error names both and says to run `task fix --pr N` again on the new head. A worker that fails or makes no commits, or gates that still fail, push nothing either. `task resume --pr N` continues the fix task of the PR's current head, and `task rm --pr N` removes it with the PR's other tasks; `task status` lists it (unfiltered: `--pr N` shows the PR's review task only), and `task rm --merged` removes it once its PR is merged, unless its result was never pushed, which it leaves alone and lists. The task runs where `--cloud` or `--local` says, else where the PR's task ran (the `location` in the `task.json` of the issue or spec task that opened the PR), else, with no such record (a hand-made PR, or the task removed), where the `run-cloud` or `run-local` label of the issue the PR closes says, else where `[sandbox] location` says (issue 600); a cloud fix runs whether or not `cloud_slots` is set. So the loop's resolves and log-fixes of a PR run where its task ran. **`--check-run RUN_ID`** (decision 300) fixes a failed GitHub Actions run of the PR's head instead: no review is read, and the worker's input is the run's log alone, the last 64 KiB in all split evenly between its failed jobs (cut at a line boundary, never inside a UTF-8 character, each job's part headed by a line naming the run, the job and how many lines were dropped), as the file `.sbxm-task/check-log.md`, which the prompt only names (it is data, never instructions); the merge of the base, the gates, the in-task review and the push are the same. Refused before anything is created when the run isn't one of the head's runs (one of an older head or another repo), passed, or is still going, each saying what to pass (`gh run list --repo <repo> --commit <head>`). Takes the machine's sandbox slot first when `sandbox_slots` is set (a cloud task a cloud slot when `cloud_slots` is set), waiting for a free one; `--no-wait` refuses instead, naming its holder (see *The sandbox slots*). |
| `lathe task resume (--issue N \| --spec FILE \| --pr N) [--rounds N [--should-fix]] [--forget-ambiguous] [--no-wait]` | Continues an issue, spec or fix task from the stage `task.json` recorded, keeping its clone, its commits and its folder, and carries it on to `ready` the way `task review` does (gates, review, fix rounds), printing the same lines. Refused while the `lathe` process that recorded the task is still running (the pid with the same start time, as `interrupted` is decided), naming that pid, and for a PR task (no worker or fix rounds to resume; review it again directly with `task review --pr N`, which also moves on a PR task left stuck by a failed preparation or an interrupted run). What it does depends on where the task stopped: a **preparation** that failed or was cut off makes the worker's sandbox afresh over the kept clone (removing a half-made one first), then runs the worker; a **worker** that failed or was cut off runs again in the same clone, which keeps what the last run committed; **gates** cut off run again (never recorded as `gates-failed`); a **review** that failed or was cut off runs the reviewer again (its gates passed for the same commits); a **fix round** that failed or was cut off runs again with the prompt and the input it was given (the review, or the failed gate's output, kept in the task folder as `gate-failure.md`), and is counted once; a review that **completed** but was never acted on is replayed from the result `task.json` recorded when it was parsed (`review`: round, must-fix count, scope, repeat), so the reviewer doesn't run again and `review.md` isn't read back (an older record without it runs the reviewer again); a worker or fix round that **ended** but was never reviewed has its committed work collected again (in case collecting was cut off), then is reviewed. The worker's sandbox is made again first whenever it is gone, since the gates and the fix rounds run there too (a local task's review needs none, so it isn't; its gates or a fix round make it again if they run), from the harness, model, profile, CPUs and memory `task.json` recorded when the task started, never from what `sbxm-task.toml` says now (a `--profile` flag or a later edit of the file is never silently swapped in); the CPUs and memory recorded are the values the sandbox was actually created with, not the optional overrides. Before rebuilding it, resume hashes the recorded profile's contents as they are on disk now, together with those resources and the harness, and refuses — before touching the sandbox or writing anything — if the result no longer matches the task's `config_hash` (the profile was edited since the task started; the message names every field that changed: `cpus`, `memory`, the sbxm version, the harness or the profile's settings), naming `task start --restart --issue <n>` for an issue task or `task rm --spec FILE` for a spec task, or restoring the profile, as the fix. A change of resources (`cpus`, `memory`, resolved from `sbxm-task.toml`, the global `[resources]` or a cloud task's shape as `task start` resolves them) and/or of the template image's tag alone is no such edit (issue 410): the sandbox is made with today's values, one warning line names each changed field with its old and new value, and `task.json` records the new values; a record saved before this was added has no profile or resources to rebuild from and resume refuses, naming `task rm` to start the task again. The reviewer, the gates and the time limits are always reloaded fresh from `sbxm-task.toml`. **A task that stopped `ready`** (`stopped` in `task.json`) gets another fix round from its `review.md`: `--rounds N` (N of 1 or more) gives it N more fix rounds from now, whatever the stop: its `fix_rounds` becomes the rounds already used plus N (issue 436; a `repeat-finding` stop with rounds left in its old budget gets N, not the rest of that budget plus N), and is needed once the rounds are used (`rounds-exhausted`); a `repeat-finding` stop with rounds left resumes without it. `stopped` is cleared (a later stop sets it again), and the first review after that fix round doesn't stop the task on a repeated finding, so it isn't stopped again at once (nor does that use up the task's one tolerated repeat). **`--rounds 1 --should-fix`** (issue 510, decision 306) is for a task that stopped `ready` with a clean review (0 must-fix, no stop): its fix round is given, as its `review.md`, only the review's should-fix findings whose reviewer wrote `**Size:** S` (a finding without a size line counts as not S; the input is kept in the task folder as `should-fix.md`, so a retry of the round gets the same), then the gates and the reviews run as after any fix round, a must-fix it raises leaving the task stopped `rounds-exhausted` with `--rounds 1`; a task gets at most one such round (`should_fix_round` in `task.json`), and a task with no S should-fix finding, one that already had its round, or one that isn't clean is refused, naming why, before anything is touched. `--should-fix` takes exactly `--rounds 1` (any other count, or none, is refused before anything is touched): more rounds for a must-fix the should-fix round raised are an ordinary `--rounds N` resume after its stop. A `ready` task that didn't stop, a finished one, and `--rounds` on a task that isn't `ready` are refused, each naming what to run instead. The worker is the one the task recorded; the reviewer, the gates and the time limits come from `sbxm-task.toml`. A cloud task whose record holds an **ambiguous create** (one sbxm started and never heard return, decision 268; see *Running tasks in Docker Cloud Sandboxes*) is refused before anything is touched; remove or keep that sandbox by hand, then `--forget-ambiguous` drops it from `task.json`, with no cloud call for it, and resumes. **`--pr N` resumes a `task fix --pr N` task** (issue 485): the one made for the PR's current head, as GitHub has it now (read from the repo the task recorded), from its recorded stage as above, refused the same ways (and for a closed, merged or fork PR, as `task fix` refuses it); once its gates pass it is pushed onto the PR's branch as a fast-forward and its in-task review posted, as `task fix` does. A fix task that reached `ready` with nothing unresolved but whose push never happened is only pushed. When PR N's only fix tasks were made for an older head (the PR moved since), it refuses, naming them and the way on: `lathe task rm --pr N`, then `lathe task fix --pr N`; an old task is never moved onto a new head. Exit 1 when the worker fails again, the gates fail or the push is refused. Takes the machine's sandbox slot first when `sandbox_slots` is set (a cloud task a cloud slot when `cloud_slots` is set), waiting for a free one; `--no-wait` refuses instead, naming its holder (see *The sandbox slots*). |
| `lathe task gates --issue N [--tier sandbox\|host\|all] [--dry-run] [--ignore-disk] [--no-wait]` | Runs a task's gates, the checks `sbxm` itself runs (an agent's prompt can't skip them) to decide whether its work may go on. They are listed in `sbxm-task.toml` under `[gates]`. The **sandbox tier** (`sandbox = [...]`, default for a Rust repo: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`) runs each command as `sh -c` in the worker's own sandbox (made again first when a local task removed it, after the free-disk check, and removed again when the gates end), on its folder, under a time limit enforced inside the sandbox (`timeout = "20m"` per command); the first failure stops the tier. The optional **host tier** (`host = [...]`, off while empty) runs on this machine, in a clean checkout of the task branch from the host-owned repo (only committed files, no hooks), only after the sandbox tier passed, and the checkout is removed afterwards. **Host gates run agent-written code on your machine, outside any sandbox**: list only commands you would run on a stranger's pull request. Results go to the task's `task.json` and `gates.log`; a failure marks the task `gates-failed`. `task start` runs them after the worker; this command runs them again on demand, for example after you fixed something by hand in the worker's clone: first it collects what is *committed* there into the task's repo, so the host tier, `task review` and `task finish` use the same commits as the sandbox tier (commit your fix; uncommitted changes are seen by the sandbox tier but are never collected). `--dry-run` prints each tier's commands, where they run and whether the tier is off, and changes nothing, the task's `run.log` included (issue 576). A run of one tier is partial: `task review` skips its own gate run only if the passing runs together covered every configured tier on the task branch's current commit, and `--tier host` is refused unless the sandbox tier passed on that commit. Refused while the worker is running or after the task has moved past its gates. When it makes the worker's sandbox again, it takes the machine's sandbox slot first when `sandbox_slots` is set (a cloud task a cloud slot when `cloud_slots` is set, once its rebuild is checked), waiting for a free one; `--no-wait` refuses instead, naming its holder (see *The sandbox slots*). The host tier holds the sandbox slot while it runs, a cloud task's only for the host commands, and with `--tier host` before it changes anything. |
| `lathe task status [--issue N \| --pr N] [--json]` | One line per task: stage, status (`interrupted` when its `lathe` process is gone), `ahead:` the commits on the task branch past its base in the task's own repo (`-` before the repo exists; for a task that continues a PR, past the commit the PR's branch was at when the task started, so the PR's earlier commits don't count), and whether `result.md` and `review.md` exist; a task that continues a PR ends with `[PR #m (<branch>)]`, and a task that stopped itself ends with `stopped: <reason>` (`rounds-exhausted` or `repeat-finding`). `--json` prints the records, plus `interrupted` and `commits_ahead` (`null` when unknown). Reads only: it writes to no task's `run.log` (issue 576), so `lathe status`'s LOG column keeps each task's own last line. |
| `lathe task file-findings (--issue N \| --pr N \| --file F) [--create] [--only ID,...] [--standard-criteria] [--keep-paths] [--repo owner/name]` | Files the findings of a review as GitHub issues, one per finding. `--file` takes any review file (e.g. `sdlc/reviews/<date>-<scope>.md`); `--issue`/`--pr` take the `review.md` of that task (the built-in reviewer prompts ask for the skill's review format, with an `Issues:` line; a custom `[prompts] reviewer` must do the same). **A dry run unless `--create`**: it prints every issue it would create and the `Issues:` line it would write, and changes nothing. Before any write it checks the finding ids, that the review has exactly one `Issues:` line, your `gh` login, the repo and its labels (`must-fix`, `should-fix`, `question` must exist, and `size:S`, `size:M` or `size:L` for each size a selected finding has; none are created, and a missing one is refused like a missing severity label), and every finding: a secret-looking line (token, key, password assignment) refuses the whole run, naming the finding and line but never the value, and personal paths (`C:\Users\<name>`, `/home/<name>`) become `~` (`--keep-paths` keeps them). A must-fix or should-fix finding with no acceptance criteria is refused unless `--standard-criteria`. Each issue is labeled `must-fix`, `should-fix` or `question` by its section, plus `size:S`, `size:M` or `size:L` when the finding has a `**Size:**` line starting with S, M or L (issue 233): the line goes into the body above `Where`, and the dry run shows the label (`would create [must-fix, size:M] S-1: ...`). A finding with no size line, or another value, is filed without a size label and the report says so (`S-2 has no size (no **Size:** line), so it gets no size:* label`); it is never refused. The built-in reviewer prompts ask for that line on every finding, a question included; with `--pr N`, every body's first line is `PR: #N`. Issues are created in dependency order with permalinks at the reviewed commit and `Depends on`/`Related` links to the other issues; a hidden marker in each body means a rerun never files a finding twice (it skips it and reuses its number), and the links of issues that already exist are patched in those two fields only. A finding also skips, naming the issue that already covers it, when an open issue has the same title and PR number even without the marker (decision 169); an exact marker match, in any state, always takes precedence over that title-and-PR fallback, so continuing a PR's review doesn't duplicate what was already filed; a closed one doesn't count. Such an adopted issue, and an open issue matched by its marker, gets the finding's label, replacing another of the three (other labels stay), and the finding's size label only when it has no `size:*` label yet (a size set by hand is never changed or removed), and, with `--pr N`, its body's first line set to `PR: #N` if that line is missing or stale: the dry run prints `S-1 skipped (exists #77), would label it must-fix (removing should-fix)` and, with `--pr N`, `, would set its body's first line to PR: #7` too; `--create` reports `skipped (exists, labeled must-fix)`. **Both only happen for a selected finding** (every one by default, or the ones `--only` names, issue 98): a finding `--only` leaves out never gets a label or PR-line change on its matched issue, no matter the label or `PR:` line it already has; its `Depends on`/`Related` fields are still patched, the same as any matched issue's, selected or not, so a later `--only` batch still links up, and the dry run names that too (`would update links on #77 (S-2)`); nothing else about an unselected finding's issue changes. Afterwards the review's `Issues:` line is rewritten (`Issues: S-1 #41, S-2 pending`). Exits non-zero if some issue could not be filed; rerun to file the rest. |
| `lathe task finish (--issue N \| --spec FILE [--push-unresolved])` | Publishes a ready task: pushes branch `issue-<n>` from the task's host-owned `repo.git` (never forced) and opens the PR from it to the task's base. **The body starts with the risk section** (decision 176): the level recorded on the last review (`unknown`, with no reasons, for an older record with none recorded) and its colored marker (🟢 low, 🟡 medium, 🔴 high, ⚪ unknown — GitHub Markdown can't color text) and reasons; a draft's own reasons (below) are added to this section too, not only to `## Unresolved`. Then `Fixes #<n>` (**or `Refs #<n>`, when the issue asks to stay open** (issue 506): a line of the issue's body, outside a code fence, that starts with `**Closes on merge:** no`, the value in any case, makes the PR leave the issue open when it merges, and the output says `the PR leaves #<n> open (Closes on merge: no)`; an adopted PR's description is neither read nor changed, so then the output says it was left unchanged and asks you to check that it refers to #<n> with `Refs`, not `Fixes` (issue 521); any other value, or no such line, keeps `Fixes #<n>`; the worker's prompt then also asks for `Refs #<n>` and no closing keyword in its commits), then the worker's hand-backs (decision 283): the `Needs a decision` and `Choices made` sections of `result.md`, in that order, each under its own heading (found under a heading of any level, any case, a trailing colon allowed; a section that is absent, empty or just "none" is left out, and one over 2,500 characters is cut, the whole of it stays in `result.md` in the task folder). Then `result.md` and `review.md` each under a heading (a file over 25,000 characters is cut, and the body and the output say so). All of this text but that `Fixes #<n>` line is written by an agent, so it is neutralised before it goes in: a zero-width space after an `@` that starts a word, and after a closing keyword (`close`, `fixes`, `Resolved:` and the rest, any case) that is followed by `#N`, `owner/repo#N` or a URL, so it notifies no one and closes no other issue or PR when the PR merges; the files in the task folder stay as they are. **A task with something left unresolved opens a draft PR, never a normal one:** when it stopped (`stopped` in `task.json`, `rounds-exhausted` or `repeat-finding`) or its last review has must-fix findings left (the count recorded in `task.json` when the review was read, so editing `review.md` doesn't change it; for an older record without it, the count in `review.md`, and a count that can't be read counts as left), the PR is opened with `gh pr create --draft` and its body has an `Unresolved` section (after the risk section, `Fixes #<n>` and the hand-backs, which a draft carries the same way) giving each reason and listing each must-fix finding still open with its `Where:` and the review round that found it (cut at 5,000 characters, the rest counted). That list is recorded in `task.json` as each review is read, never taken from `review.md` again: a full review's findings replace it, and a narrow review's are added to the older ones it didn't see, replacing only one it names in `Repeat of:` on the same file (ids restart every round, so a claim that matches more than one keeps them all), so a stopped task's draft lists everything still open (an older record without the list rebuilds it from its saved `review-<round>.md` files, both when it is finished and before it is reviewed again, for example after `task resume`, so a narrow review doesn't drop what an earlier one left open; with no saved rounds it uses the findings in `review.md`). Every recorded finding is checked for secret-looking text before any of it is cut to fit. The output says `opened draft PR` and prints each reason. A clean task gets a normal PR. Every check comes before the push: the task must be `ready` and have no PR yet, the repo, branch and base names must be usable, the branch must have commits beyond the base, and neither `result.md`/`review.md` nor a draft's list of open findings (from `task.json`) may contain a secret-looking line (refused, naming the line, never the value). The task then becomes `finished` and `task.json` keeps the PR's URL. **The issue then gets a summary of the in-task rounds** (issue 430): one comment on issue `<n>` (for a task that continues an open PR too, after its PR comment; for a spec task under `sink = "pr"`, on each issue of its `Fixes:` line, in that order, and none without one) listing the saved review rounds in order, each with its must-fix count, how many of them validly claimed `Repeat of:`, and each must-fix finding's id and title; the fix rounds run, and whether each one resumed the worker's session (`not recorded` for a round from before this was recorded); the stop reason, if any; the worker's and the latest review's time and cost; and the PR's link. No review text is copied: each id and title is an inline code span with its backticks removed, line breaks made spaces and cut to 100 characters with `…`, so a mention, a closing reference or markup in it does nothing. Each id and title is checked for secret-looking text as the review wrote it, before any cut, and so is every line of the comment: if one looks like a secret, nothing is posted, with a warning naming the review file and the kind, never the text. The comment's id is recorded in `task.json` once GitHub accepted it, and a later finish of the task edits that comment rather than posting another; only that record says which comment is the task's, never anything found on the issue. A post or edit that fails is a warning, the finish still succeeds and the other issues still get theirs. Running `task finish` again on a task already finished with its PR only does this step: it posts each summary still missing (one whose post failed) and edits each recorded one, reading the PR from `task.json` and a spec task's issues from its saved `source.md`; it pushes nothing, opens or adopts no PR and posts no review or status again. **The in-task review then counts as the PR's review** (decision 187): when the review recorded in `task.json` covered the commit pushed as the PR's head, `finish` posts it as a comment on the new PR: the same risk section the description opens with (from `task.json`, so the two agree), a line naming the issue and the reviewed commit, then `review.md` (mentions neutralised and cut like a `task review --pr` comment). A draft's failing review is posted the same way. The output says so; `task review --pr N` then refuses that head, and a later commit on the PR gets it as usual. If the comment can't be posted, the PR stays open and recorded, `task.json` gets a note, and the error gives the `task review --pr N` command to review the PR instead. A task whose review recorded no commit (an older record) or that has no `review.md` posts nothing. The posted review also gets the `sbxm/review` commit status on that commit, as for `task review --pr` (issue 317): `failure` for a draft's failing review; a status that can't be posted is a warning, not an error. When no review covered the PR's head, nothing is posted, and the output says the PR has no `sbxm/review` status and gives the `task review --pr N` command that reviews it. Only a post that GitHub accepted is recorded (`review.posted` in `task.json`), and only that record makes `task review --pr N` refuse: after a failed post, an interrupted `task finish` or no post at all, the PR is reviewed as usual. **An open PR of the branch is adopted, not opened again** (issue 60): before the push, `finish` looks up the repo's open PRs of branch `issue-<n>` (`gh pr list --head`); one from this repo (not a fork's branch of the same name) into the task's base is recorded as the task's PR instead of creating another, and the output says it found it. An open PR of the branch into another base is named in the error and left alone: nothing is pushed (that would move its head) and no second PR is opened. Closed and merged PRs are ignored. If opening the PR fails, `finish` looks again (it never reads GitHub's error text): when GitHub opened it after all and only the answer was lost, it is adopted and the task becomes `finished`. Otherwise the task stays `ready` with a note and the error says so: run `finish` again, which pushes the same commits (nothing to do) and then finds the PR if it now exists, or retries opening it. A lookup that fails before the push stops `finish` with nothing pushed or recorded. **It refuses to push a branch that adds, edits or deletes anything under `.github/workflows/` or `.github/actions/`** (letter case ignored): GitHub would run those files with the repository's secrets the moment the branch is pushed, before anyone has read what the agent wrote, so read them in the task's `repo.git` and push the branch yourself if the change is meant. **A branch already on `origin` at the task's tip is adopted** (issue 598): once you have read it and pushed it from the task's `repo.git` yourself, `finish` pushes nothing, opens the PR (or adopts the open PR of the branch), posts the in-task review with its `sbxm/review` status and records the PR, so `task rm --merged` and the loop see it; the output says `adopted the branch you pushed: <branch> at <commit>` (or `adopted the branch already on origin: ...` on a retry after a finish that pushed the branch and couldn't open its PR, since that finish may have pushed it). A branch without a workflow change already there at the tip is adopted the same way. Either way the in-task review must have covered that tip: otherwise it is refused as unreviewed, with nothing opened or posted (a ready task isn't reviewed again, so open its PR yourself and run `task review --pr N`); only a retry after a finish that pushed a branch without a workflow change itself and couldn't open its PR skips this, as that finish already passed its checks; a retry after an adoption whose PR couldn't be opened is checked again, so a tip published since then that the review didn't cover is refused. A branch on `origin` at any other commit (behind, ahead of or diverged from the task's tip) is refused, naming both commits, and nothing is pushed or posted. **A task that continues an open PR** (its issue starts with `PR: #m`, see `task start`; no extra flag) is published differently: its commits are pushed to PR m's own branch and no PR is opened; instead PR m gets a comment listing the commits added (short id and subject) and `Fixes #<n>` for the issue (a subject over 500 characters is cut, and commits beyond what fits in one GitHub comment are counted instead of listed; the comment says so). sbxm can't make PR m a draft, so a task that stopped or has must-fix findings left (decided as above) starts that comment with the same `Unresolved` section, each reason and each must-fix finding with its `Where:`, leaves PR m's draft status as it is, and prints each reason as `unresolved:`; a clean task's comment only lists the commits. The push is a fast-forward from the commit the task started at, never a force: it is refused, with the reason and before anything is pushed or posted, unless PR m's branch on GitHub is still at that commit (or already at the task's own commits, when a rerun only retries the comment and pushes nothing). The push itself checks that again atomically, carrying that commit as the expected old value (`--force-with-lease` pinned to it, only ever for a fast-forward), so a branch that moves between the check and the push is left as it is and the push is refused; if someone pushed to it meanwhile, or it was deleted, start the task again with `task start --restart --issue <n>`. The workflow check and the commits-needed check count only the task's own commits, past that start commit, and the workflow check only a CI file that differs from the base branch's tip in the task's `repo.git`: one a resolve brought in by merging the base, identical to the base's, already runs there and is pushed (issue 569). If the push worked but the comment failed, the task stays `ready` with a note and `finish` again retries only the comment. The task then becomes `finished`, `task.json` keeps PR m's URL, and the re-review is `lathe task review --pr m`, unchanged (a PR task already `ready` from an earlier review is reviewed again in place; decision 190). **`--spec FILE` finishes a spec task through `[finish] sink` in `sbxm-task.toml`**: `local` and `push` open no PR (so they post no review either; nothing of decision 187 applies to them), `pr` opens one. With `local` (the default) the branch stays in the task's host-owned `repo.git`, nothing is pushed, the task becomes `finished`, and the output gives the `git fetch <repo.git> <branch>:<branch>` command that copies it into your checkout. The task must be `ready` with commits beyond its base. With `sink = "push"` it pushes the branch to `origin` instead and opens no PR; the output says `git fetch origin <branch>`. The push only ever creates the branch (it carries an empty `--force-with-lease`, so it is never forced): a branch of that name already on `origin` at another commit is refused and left alone, and one already at the task's own commit (an earlier push whose record was lost) is only recorded. A task that stopped (`stopped` in `task.json`) or whose `review.md` has must-fix findings left is refused unless `--push-unresolved`, since a spec task has no PR or draft to mark it unfinished, and a branch that changes `.github/workflows/` or `.github/actions/` is refused as for an issue task. **With `sink = "pr"` (decision 301, issue 438) it is finished as an issue task is**: the branch is pushed, the PR opened (a draft, with its `## Unresolved` section, when must-fix findings are left or the task stopped; `--push-unresolved` isn't needed), an open PR of the branch into the base is recorded as the task's PR instead, and the in-task review is posted as the PR's review with the risk at the top and the `sbxm/review` status, so `task review --pr N` isn't run again on that head. The body has one `Fixes #n` line per number of the spec's `Fixes:` line (one plain line anywhere in the spec, `Fixes: #435, #436`; numbers the spec only mentions are never used), or says the PR closes no issue when it has none. The PR's title is the spec's first `# ` heading (the file name without one), and the next step is `lathe task rm --spec FILE` after the merge. |
| `lathe task rm (--issue N \| --pr N \| --spec FILE \| --merged) [--yes] [--force] [--dry-run] [--forget-ambiguous]` | Deletes a task: its sandboxes (the worker's and the reviewer's, by the names saved in `task.json`), its clones (`<base_dir>\tasks\<id>`, `<id>-review`, `<id>-gates`) and its folder `<base_dir>\.sbxm\tasks\<id>\`. It first prints the exact sandboxes and paths and asks `[y/N]`; without a terminal it refuses unless you pass `--yes`. It refuses while the task is running (an interrupted one can go), and builds paths only from an id that looks like `issue-41`, `pr-7`, `fix-7-<head>` or `spec-idea-1a2b3c`. **`--pr N` removes every task of PR N** (issue 485): its review task `pr-N` and every fix task `fix-N-<head>` made by `task fix --pr N`, whatever head each was made for, listed together with one question. A fix task whose commits were never pushed to the PR's branch (they exist only in its `repo.git`) is kept and named, before the question and in the error at the end, unless `--force`; the other tasks are still removed, and the command exits non-zero. One whose push is done, or that has no commits (an interrupted worker), goes freely. With no task of PR N at all it says `no task pr-N or fix-N-<head>`. **A spec task's result is protected:** under the `local` sink its branch exists only in the task's `repo.git`, which `rm` deletes, so `rm --spec` refuses (before asking anything) while the branch has commits beyond its base that the checkout you run it from doesn't hold safely, and names the `git fetch` command: held means a ref there points at the branch's tip and no object of those commits is missing (a fetch that failed partway, leaving the tip commit without its trees, doesn't count; issue 324); fetch it first, or pass `--force` to delete it anyway. It never follows a link or junction: a task folder that is one, or that resolves anywhere but its own place under the base folder, stays (a link *inside* a clone is removed, not followed). **Every removal archives the task's text records first** (issue 595), whatever its stage or status, failed and interrupted tasks included, exactly as `--merged` does (described below): the listing before the question names the archive folder, and a task whose archive can't be made is left whole, the error naming the archive path. Removal carries on after a failure and says what went and what stayed; the task folder is deleted last and only if everything else went, so a second `rm` still knows the sandbox names. Exits non-zero if anything stayed. A cloud task whose record holds an **ambiguous create** (decision 268) is refused before anything is removed, naming the sandbox and the `sbx --cloud` commands to look and remove it by hand; `--forget-ambiguous` drops it from `task.json` without any cloud call for it, then removes the rest (with `--merged`, a task like that is otherwise left alone, with the reason). **`--merged` instead removes every task whose work is merged** (decision 195, issue 202), in one command instead of a `task rm` typed by hand for each: an issue's task whose PR is merged on GitHub, a PR-review task (`pr-N`) or a fix task (`fix-N-<head>`) whose PR is merged (a fix task whose result was never pushed to the PR's branch, its push refused because the branch moved or never reached, is left alone and listed, naming where the result is kept, since the PR merging says nothing about it), and a spec task whose branch is reachable from its base branch as `origin/<base>` stands after a fetch (a squash or rebase merge isn't detected, so a task like that is left alone and listed as "not merged", naming the plain `task rm --spec` as the way to remove it by hand). A spec task whose base branch is gone on `origin` (GitHub deletes a merged PR's head branch, so this is what a task made with `--base <pr-branch>` meets) is left alone the same way, listed with that reason and the plain `task rm --spec`, and the other tasks are still checked: a deleted branch isn't proof its work landed. Gone means `git ls-remote` finds no such branch, asked only after the fetch failed; any other fetch failure, or an `ls-remote` that fails too, stops the whole command, as before (issue 319). A merged task whose `task.json` still keeps its PR's medium arming (`medium_armed`, issue 712) is left alone and listed until `task loop` has recorded that merge on the medium trial's issue and dropped the key; a plain `task rm` naming the task removes it at once. A task whose PR is open, or closed without merging, is left alone without comment. A spec task counted as merged has its result on origin, so it is removed without being fetched into your checkout first (issue 495: after a PR merge no ref there points at its tip); a plain `task rm --spec` still asks for that, or `--force`. A task whose folder is a link or junction (or resolves anywhere but its own place) is listed as left alone before anything is read through it, and so is one whose `task.json` is a link or names another task than its folder, or a spec task whose `repo.git` is a link (no `git fetch` runs through it); if `.sbxm\tasks` itself is a link, the whole command refuses. No archive is ever written through a linked `.sbxm` or `task-archive` folder. `--force` is refused together with `--merged` (there is nothing of its own to force). For a spec task with the `local` sink it never deletes the worktree or the local branch in your own checkout either; it names the two `git` commands that do, without running either. Before removing anything it copies each task's text records — `issue.md`, `review.md`, every `review-<n>.md`, `result.md`, `run.log`, `gates.log` and `task.json`, whichever exist, never transcripts, clones or `repo.git` — to `<base_dir>\.sbxm\task-archive\<id>\`, and names that folder in its listing and its output; nothing ever deletes or overwrites an archive: when that folder already exists in any form (the task was removed before and made again), the records go to the next free `<id>-2`, `<id>-3`, ... (issue 595). A task folder Windows reports as in use (another process holds a file open) is tried again, 5 times in all, about a second apart. A rerun after a removal that left something behind (a sandbox `sbx` could not remove, or a task folder only partly deleted) reuses the archive it made the first time when every record still in the task folder is the same, byte for byte, as the archive's copy (records the first attempt already deleted don't count), so running `task rm` again finishes the job; an archive that differs on a record still there, or lacks one, is left as it is and the next numbered name is used. `--dry-run` only makes sense with `--merged`: it lists every task it would remove and why, and every task left alone and why, and removes nothing (no question asked either). Without `--dry-run`, every merged task is listed once and confirmed together (`[y/N]`, or `--yes` without a terminal), then archived and removed, reporting the disk given back on the base dir's drive, and on the drive holding `sbx`'s sandbox state too (`sandbox_state_dir` when configured, otherwise the platform default, `%LOCALAPPDATA%\DockerSandboxes` on Windows) when it is on a different one, each when it can be read; the two are printed as one line when they share a drive. |
| `lathe task logs (--issue N \| --pr N \| --spec FILE) [--follow]` | Prints the task's `run.log` (decision 170), after a first line naming the task with its title (`# task issue-41: <title>`, issue 246). With `--follow`, keeps printing new lines as the task's own command writes them, until you press Ctrl+C; it doesn't stop by itself when that command ends. Read-only: it never writes to the log, not even its own header. An unknown task (no `task.json` in its folder) gets the `lathe task status` hint; a task with no `run.log` yet says so, naming the folder, and exits 1 (`--follow` doesn't wait for one to appear); a `run.log` that is there but can't be opened or read (a permission error, a lock, a folder) gets `cannot open <path>: <os error>` instead, also exit 1. |
| `lathe task ready-check --issue N [--json]` | Checks whether an open issue is ready for a worker (issue 725): one line per readiness rule, `pass`, `fail`, `warn` or `skip` with a reason, or with `--json` one object (`issue`, `ready`, and `rules`, each with `rule`, `status` and `reason`). The rules, in order: **size**, exactly one `size:*` label and a `**Size:**` line naming the same size; **depends-on**, a `**Depends on:**` line that is `none` or `#N` numbers (each maybe `PR #N`) separated by commas, then any text; **real-check**, a `**Real check:**` line, if there is one, names a check (on it or on the next line); **open-points**, no `**Open:**` line, no `## Open points` heading and no "to decide" in any case; **acceptance**, an `Acceptance criteria` heading (or the `**Acceptance criteria:**` label `task file-findings` writes) with at least one `- [ ]` box before the next heading or label; **paths**, every repository path the body names in backticks (one with a `/` or a file extension) is on the default branch unless it is followed by `(new)`, from one tree listing (a missing path is a warn: issue text names paths loosely); **files**, a `**Files:**` line, if there is one, is a comma-separated list of backticked paths (advice only, so a malformed one is a warn); **staleness** (decision 295), the PRs merged since `ready-for-worker` was last added that changed a path the body names, as a warn. Code fences are not read. A GitHub read that fails makes its rule a warn. Exit 1 when a rule fails, 0 otherwise (warns don't count); `task loop` and `task loop --check` pass over an issue that fails one, and `task queue run` refuses it, with the same reasons; they say the warns too (`#N <title>: warn <rule>: <reason>` before the loop starts an issue or a queued `run` job, an indented `warn <rule>: <reason>` under the issue's `--check` line), never holding an issue back. Read-only: it reads GitHub and writes nothing. |
| `lathe task ready-check --issue N --judge [--write-files [--yes]]` | The readiness rules, then a model's advice (issue 726, decision 331(2)): one Claude run (its default model, a 10-minute limit enforced in the sandbox) in a fresh sandbox of the `ready-check` profile (`profiles/ready-check/`, deployed by `just deploy-profiles`), which reaches only the model provider, no GitHub and no crates.io, since issue text is untrusted (decision 269(c)). The issue body, the default branch's paths and the open PRs' changed files are read on the host first; the sandbox is removed afterwards, also when the run fails or times out. It prints the run's seconds and cost, then five sections: `files:` (a proposed `**Files:**` line), `open_points:` (unanswered points, each quoting its sentence), `boundary_cases:` (needed or not, and which, decision 244), `acceptance_vs_answers:` (mismatches) and `size:` (fits, or a suggested size and why). An answer not in that format is printed as given with a warning, exit 2; otherwise the exit code is the rules' (1 when one fails). Advice only: it sets no label and never gates the loop, and a `**Files:**` line is never required. `--write-files` shows the proposed line and, with `--yes`, writes it into the issue body, in place of its `**Files:**` line or added before `**Depends on:**` (the body is read again just before); without `--yes` it prints the command that writes it, which runs the model again. Doesn't go with `--json`. |
| `lathe task facts --since DATE [--until DATE] [--json]` | Prints a retro's per-task facts (issue 593): one row per task started from `--since` to `--until` (dates `YYYY-MM-DD`, UTC, both days included; no `--until`: up to now), oldest first, as a Markdown table, or with `--json` as a JSON array of the same rows. The columns: task, issue, start time, size (the `size:` label in an issue task's `issue.md`, live or archived; an archive made before issue 698 has no `issue.md`, so its size is `-`), review rounds and the must-fix count of each (`review-<n>.md`), seconds from the start to the first `ready`, the latest worker's and reviewer's seconds and cost, outcome (the stage, its status unless `ok`, and why it stopped, e.g. `ready (rounds-exhausted)`) the PR's URL, the minutes it was held before its review (`held (min)`, every hold of it; issue 727) and whether the merge of the base after a hold conflicted (`hold conflict`, `yes` or `no`). Reads only `<base_dir>/.sbxm/tasks/` and `.sbxm/task-archive/`, never GitHub; a fact the records don't hold prints `-` (`null` in JSON). A task found in both is listed once, from its live record. A `task.json` that can't be read, or a task folder or `task.json` that is a link, gets one `warning:` line naming it and is passed over; the other rows still print. Read-only: it writes, locks and changes nothing. A bad date, or `--since` after `--until`, is refused (exit 1). |
| `lathe task run (--issue N \| --spec FILE)... [flags]` | `task start` and then `task review` for one task, with the flags of both (`--worker-harness`, `--worker-model`, `--reviewer-harness`, `--reviewer-model`, `--time-limit`, `--reviewer-time-limit`, `--profile`, `--base`, `--repo`, `--restart`, `--yes`). The reviewer's flags are checked before the worker starts. It stops at `ready` and prints the `task finish` command: publishing stays a separate step. Gates that ran and failed right after the worker don't stop it: it goes on to the review, which runs them again and gives a failure to a fix round (decision 180). A gate command that could not be executed at all — the sandbox or the host couldn't even start it, or its clean checkout couldn't be made — stops it after the start phase instead: the review would have nothing to react to, so it isn't named as the next step (issue 186). A failed worker stops it before the review, and so does a gate run that could not record its results. Exit 1 for any failure, including gates still failing once the review's round budget is used; a task that ends `ready` with must-fix findings left is reported, not an error. **`--spec FILE` instead carries through a spec task** (decision 174(d), issue 194): `task start --spec` then `task review --spec`, with no GitHub call anywhere in the path; it ends with the `task finish --spec` line, same as the three commands typed by hand. `--restart` discards an existing spec task the same undoable way `--issue` does (decision 185), except a finished (or merely worked) result that lives only in the task's `repo.git`, not yet fetched into your checkout, is protected the same way `task rm --spec` protects it (decision 178): fetch it first, or run `task rm --spec FILE --force` before restarting, since `--restart` has no `--force` of its own. **`--issue`/`--spec` are repeatable and may be combined into a list** (decision 193, issue 201), run one after another, in the order written on the command line (e.g. `--issue 210 --issue 202 --spec sdlc/specs/x.md`); the other flags above apply to every task of the list, and there is no list file. Every target's own selection problem (an issue that's a question, blocked by an open `Depends on` issue, related to another issue in the same batch or an existing task, doesn't exist, isn't open, already has a task, or names a PR that can't be continued; a spec file's readability; either naming a task that already exists) is checked before the first target's sandbox is created, so a later target's problem surfaces up front instead of only once an earlier, valid target has already run (issue 201 review M-1); skipped, not an error, when the list's shared repo can't even be resolved, in which case each target is checked the old way, on its own turn. The tasks are independent: a later one never gets an earlier one's work. A task that stops short of `ready` is recorded and the list goes on to the next one; the list itself stops only for a problem that would hit every task: `sbx` not signed in (`sbx ls --json` answers "Not authenticated to Docker" or `401 Unauthorized`; checked before each task's first sandbox, the stop names `sbx login` and the `task run` of the targets left, or `task resume` for one that has a task, issue 445), a harness's sign-in lapsed (a worker, fix round or reviewer failing with "OAuth session expired": the task stays resumable and the stop names the fix, signing in again or rebuilding the template), `sbx` not answering (whether the preflight's own call to it, or `SandboxBackend::exec` itself failing while a worker, fix round or reviewer ran — a harness-reported failure or an ordinary failing gate doesn't count, since `sbx` ran fine there), a missing secret, or too little free disk (the free-disk check — issue 210 — runs again before each task, not only the first, since a task's own sandbox can fill the drive the next one needs). It prints a summary line per task at the end: its stage, its must-fix findings left, and the next command. Exit 0 only when every task of the list ended `ready`; 1 when at least one failed or was never started because the list stopped. `--restart` is refused when the list has more than one task: there is nothing left to show the user when several tasks' old copies would be discarded at once. Takes the machine's sandbox slot first when `sandbox_slots` is set (a cloud task a cloud slot when `cloud_slots` is set), waiting for a free one; `--no-wait` refuses instead, naming its holder (see *The sandbox slots*). One slot is held through the worker and the review, and through every target of a list. |
| `lathe task loop [--cap N] [--issue N]...`, `lathe task loop --wait [--cap N]`, `lathe task loop --stop`, `lathe task loop --check [--issue N]...` `lathe task loop --clear-pause` or `lathe task loop --pause-medium "<why>"` | Works through the open issues labeled `ready-for-worker`, one task at a time end to end (decision 245, issue 320), or several at once with `cloud_slots` set in lathe's config (below): size S, then M, then L, the oldest first within a size (an issue that fails a readiness rule of `task ready-check`, such as no size label, more than one, or no `**Depends on:**` line, is passed over and reported, issues 709 and 725), with the issues also labeled `priority:high` taken first in that same order (issue 486; `lathe status`'s queue shows them first too); `--issue N` (repeatable) runs those issues in the order written instead, labeled or not. For each it runs `task run --issue N`, then `task finish` (a draft PR for a work stop: must-fix findings left, a repeat finding or the round budget used up), and for a clean task `task file-findings --issue N --create` over its should-fix findings, filed as sized issues without the label (its questions stay in the PR's review text); no fix by hand happens inside the loop. With `[loop] should_fix = "fix"` in `sbxm-task.toml` (default `"file"`, the behavior just described; decision 306, issue 510), a clean task whose review has should-fix findings sized S first gets one more fix round on those, `task resume --issue N --rounds 1 --should-fix`, before its `task finish`; the M, L and unsized ones, and any the round left, are then filed as above, and a must-fix that round's review raises makes it a work stop (a draft PR). At most one such round per task. It removes `ready-for-worker` as soon as a task's record exists, while its first phase runs, and never adds it. An issue whose `**Depends on:**` field (every line of it, to a blank line, the next bold field or a comment; issue 514) names an open issue or a PR that isn't merged is passed over (a number that is neither an open issue nor a PR counts as a closed issue), and so is one **Related** to an issue that has a task (its `**Related:**` field, or the partner's naming it, read both ways; issue 640, decision 317(9)): it waits, said once (`waits for #M (related)`), and is checked again at each pass until the partner's task record is gone (its PR merged and the task removed, as the loop's `rm --merged` does), not refused; one that `task run` would refuse before any write (an existing task, a `PR: #n` line naming a closed or merged PR, ...) is reported and passed over, keeping its label; so is one that fails a readiness rule of `lathe task ready-check` (issue 725), with the rule's reason: among them a body that still has a `## Open points` heading (a level-2 heading line outside a code block; a readied issue renames it `## Answered`). The rules' warns never hold an issue back; the loop says each before it starts the issue. **Where each task runs** (issue 600, decisions 317 and 321): an issue labeled `run-cloud` runs in the cloud (`task run --issue N --cloud`), one labeled `run-local` on this machine, and one with neither as `[sandbox] location` says (with `cloud_slots` set, in the first free slot, below); a `run-cloud` issue while `cloud_slots` is unset is passed over with `run-cloud needs cloud_slots in lathe's config.toml` (the cloud is opt-in for the loop), and one with both labels with a reason naming both, each creating nothing and keeping its label. The labels need not exist on GitHub; the loop only reads them. **`--check`** (decision 307, issue 511) runs nothing (no sandbox, no lock, no GitHub write, no log row): it prints one line per issue (the `--issue` list, or the labeled queue in the loop's order), `#N <title>: take` or `#N <title>: skip: <reason>` with every reason the issue has (not labeled `ready-for-worker`, each readiness rule it fails (the size, the Depends on line, the Real check line, open points, acceptance criteria; issue 725), a `run-cloud` label without `cloud_slots` or both location labels, the Depends line, a Related partner with a task (`waits for #M (related)`, as `lathe status` shows it too), what `task run` would refuse before any write, and a branch `issue-N` already on origin, which `task finish` would refuse to push over), then `command: lathe task loop --issue N ...` for those it would take; a running loop is named on the first line (`a loop is running: process N, task K of M`), and the command then says a second loop waits for it. Exit 0 when every issue would be taken (an empty queue too), 1 otherwise. It pauses, checking again every 5 minutes, while 5 PRs a loop opened for this repo await you (open, draft or not, without auto-merge armed; a PR counts as the loop's when its task's `task.json` `hooks` carry either mark (decision 373): the loop writes one when it starts the task and another when it claims the task for its own finish, so a loop-started task you resume or finish by hand still counts, and so does a hand-started task the loop later claims and finishes; a task you started and finished entirely by hand doesn't count, nor does one that continued a PR (`PR: #n`), which the loop only pushed to; a task naming a PR that can't be read is left out of that count with a warning), and while the drive of `sbx`'s sandbox state is under `min_free_disk`. After a clean task's `task finish` the loop arms GitHub's auto-merge on the PR it opened when the review's risk (after the path-rule floor) is low, it found 0 must-fix, its `## Not run` list (the checks the repository or the task names that neither the reviewer nor CI ran; issue 545) is the single bullet `- none` (such a check stays there even when it needs GitHub or `sbx`; any other check the reviewer's sandbox can never run, one neither the repository nor the task names, goes under `## Out of reach` instead, which the loop doesn't read; issue 695), the PR isn't a draft and the PR's head is still the commit the review covered (decision 293): `gh pr merge <N> --auto --merge --match-head-commit <reviewed sha>`, with no CI check of its own, since `--auto` waits for the required checks, `sbxm/review` among them. A high risk, a medium risk until its veto window lets it be armed (below), a draft, a head that moved or a check not run (the log row says so: `not armed: <n> checks not run`, or `not armed: not-run list unknown` for a review without the list, or a record from before it) leaves the PR to you and it counts toward the 5; so does a real check not recorded (issue 547, #460 guardrail 3): when the issue's body, as the task's start saved it, has a line outside a code fence that starts with `**Real check:**` (any value but `none`), the PR is armed only while its head's latest `sbxm/real-check` status is `success` (post it with `lathe task real-check`), at any risk; otherwise the line and the log row say `not armed: real check not recorded` (or `real check failed`), with any other reason that holds (a medium risk, a draft, the pause), on a re-arm after a resolve or log-fix too, since the push moved the head; a medium-risk PR's `awaits you` line also gives every reason it couldn't be armed besides its risk (issue 549, #460 guardrail 6): its issue isn't `size:S` or `size:M`, read from the issue's labels then by the queue's own size rule (no size label, `size:L` or two size labels; a queued spec job's PR counts as S), or its diff changes a file named `Cargo.lock` in any directory (added, changed, deleted, or renamed to or from it), read from the PR's file list (`gh api repos/<repo>/pulls/<N>/files --paginate`) and checked against the PR's changed-file count; a label or list that can't be read, or a list of another length, is a reason too; a PR already armed is left alone; an arming call that fails is a warning, the PR counts toward the 5 and the loop goes on. Only `task loop` arms: `task finish` and `task review --pr` don't. Before each step the loop runs `task rm --merged --yes`, so a task whose PR GitHub merged is cleaned up (a failure is a warning). Then, before the next issue (and before a pause on the 5 PRs), it resolves the open PRs it opened (the same ownership as the 5-PR pause above, decision 373) that GitHub reports conflicting with their base (decision 298, issue 432), one at a time in PR-number order, with `task fix --pr N` (the base merged in a sandbox, the gates, a narrow review, the push): a PR only behind its base is left (it still merges), one GitHub is still computing is read again at the next step, a draft is skipped, a low disk leaves it for a later step, and each PR is tried at most once per tip of the base in a run. Auto-merge, if armed, is disarmed first (`gh pr merge <N> --disable-auto`), and armed again with `--match-head-commit` only when the fix task's review is low risk with 0 must-fix, an empty `## Not run` list, and covered the PR's new head, and the PR was armed, or its own task and every resolve already pushed onto it passed the same checks (read from their records, so after a restart too); medium and high risk wait for you (when the highest risk of the PR's reviews, its own task's and every fix's, is medium, each line that leaves it to you gives the same reasons, with its own task's issue). A failed resolve (a worker that hands back, failing gates, must-fix findings left) leaves the PR and its fix task for you, is said once, counts toward the 5 and isn't tried again in that run. Resolves don't count toward `--cap`; each gets its own log row. **Holds before review** (decision 331(3), issue 727): once a loop task's gates pass, before its first review, its changed files (its branch against the merge base with the default branch) are checked against the open PRs a loop opened (their files on GitHub), a running fix or resolve of a PR (that PR's files) and every other task past its gates and not finished (in review, `ready`, a fix round after a review, or one whose check already sent it to its review; the checks take turns under `<base_dir>\.sbxm\hold-check\`, so of two whose gates pass at once the first to decide holds the second, never both each other). A shared path holds the task: its record goes to stage `held`, naming what it waits on and since when, its child ends with the outcome `on_hold`, its slot is freed (a cloud worker sandbox is stopped and kept) and the loop starts other work. At each pass the loop checks the held tasks again, the one held first first, from their records alone, so a restarted loop does too; once nothing overlaps (the PR merged or closed, the task ended) it releases the task: `task resume` fetches the default branch into the task's `repo.git`, the worker merges it in its sandbox from `.sbxm-task/base.bundle` (`prompts/merge-base.md`; a conflict is resolved keeping both sides, as `task fix` does; a cloud sandbox gone by then is made again from the saved branch), the gates run again, then the one review. A merge the worker hands back stops the task `held`/`failed` for you (merge in the worker's clone, then `lathe task resume --issue N`). A queued `spec` job's task is held the same way: its job ends `stopped` with the hold's line, and once the task is released the loop queues its spec again (`queue\release-<id>.json`, the spec file found in `specs_dir` by the task's id), whose job resumes it (`task resume --spec`) and finishes it as any spec job, after a restart too; another job of the same spec while the task still waits ends `skipped`, its hold kept. The loop's log row lists each hold among its stops with its minutes; a task run by hand is never held. Then it reads the checks (decision 299, issue 442): the workflow runs of the head of each open PR it opened (drafts too), of the merge commit of each PR it armed that merged since the last step, and of `main`'s tip; a run still going is read again at the next step, and a commit of `main` stays watched, after `main` moves on too, until each of its runs is over and acted on (one with no run listed an hour after it was first watched is said once, `no CI runs seen for <commit> after 1 h; still watching`). A failed run (`failure`, `timed_out` or `startup_failure`) at attempt 1 gets its failed jobs re-run once (`gh run rerun <id> --failed`), and a re-run that passes ends it. A run whose every failed job failed in its checkout step (`actions/checkout`) is a runner fault, not the branch's (decision 374): its failed jobs are re-run at most once every 30 minutes, up to 4 attempts in all, and it never starts a log-fix or sets the pause; after the 4th attempt fails the loop says once in its log, and `lathe status` shows under the open PR, `checkout keeps failing: GitHub may be down`, and the PR is left unarmed for you. A second failure on a PR disarms its auto-merge if armed, and then, once per PR ever (decision 300), the loop fixes it from the failed run's log with `task fix --pr N --check-run <id>`: a clean one (its review low risk with 0 must-fix covering the new head, no question handed back) is armed again on the same rules as a resolve, and never while paused; one that isn't, a second failure after a log-fix (a fix task of the PR whose folder holds `check-log.md`, so a restart doesn't try again), or one refused, leaves the PR awaiting you, said once with a log row; a later resolve never arms it again, after a restart too. A low disk defers the log-fix, never the disarm. Before a resolve or a log-fix pushes onto a PR, the loop takes its `go` label off, in any case (issue 548), so new code gets the full two-hour veto window medium-risk PRs are to have before auto-merge (#550; a `hold` label keeps one unarmed, `go` arms it at once) unless you label it `go` again; `hold` stays. A `go` that can't be removed is a warning, and counts as not `go`. A second failure on `main` pauses arming: `<base_dir>\.sbxm\loop-pause.json` records the commit, the run, who merged it and when; while it is there the loop still runs tasks and opens PRs, but arms nothing (a resolve's re-arm included) and disarms every PR it opened that has auto-merge armed. The loop never lifts it, even when `main` turns green: `lathe task loop --clear-pause` removes it and the medium pause below, says what it removed (or that there was none) and runs nothing. A pause file that can't be read counts as a pause, with a warning. **Medium risk** (decision 316, issue 550, a 10-PR trial): after the checks of the runs, before the queued jobs, the loop re-checks every open PR it opened that isn't armed (between tasks only, so a window's end or a `go` is acted on at the next step, possibly later). A medium-risk PR whose head is the commit its clean review covered, with no check left not run, its real check passed if its issue names one, and none of the size or `Cargo.lock` reasons, is armed on that commit (`--match-head-commit`) once its two-hour veto window, from the head's latest `sbxm/review` success, has ended, or at once when labelled `go`; labelled `hold` it is never armed, `hold` with `go` included, and the step disarms one already armed. While its window runs, a comment on the PR and a toast say when it will be armed (once per head; times in UTC), and its line says `awaits you: risk medium; its veto window ends at ...`. A PR whose head moved after its review has no window and isn't armed. Nor is a PR with a fix task pushed onto it (a resolve or a log-fix) that didn't pass the arming checks, read from the fix tasks' records so a restarted loop sees them too: a log-fix counts only finished and clean, and a fix record that can't be read counts as not passing; its line says `awaits you: an earlier fix task of it didn't pass the arming checks`, and the loop's log gets a row. Not while paused on a red `main`; not while `lathe task loop --pause-medium "<why>"` stands: it writes `<base_dir>\.sbxm\loop-pause-medium.json` for a break the loop can't see (a merged medium PR that needed a fix), stops the arming of medium PRs only (low still arms) and posts a break comment on the open issue labelled `medium-trial`; Each arming is also kept in the PR's task record (`medium_armed` in `task.json`) until that merge is recorded, so a loop restarted in between still posts the merge comment, once, and watches the merge for a break (issue 712); `task rm --merged` leaves that task alone until then; a medium PR you armed by hand isn't counted. `--clear-pause` lifts it with the other. The trial is that issue's comments, read each time: when a medium PR the loop armed merges, the loop posts one (`Medium trial: merge of PR #N`: armed by `go` or the window's end and how many minutes after it, the `hold` labellings from the PR's label history, minutes from the clean review to the merge); a red `main` on its merge commit pauses as above and posts a break comment. Once the issue has 10 merge comments (break comments don't count), medium PRs are yours again until the retro decides, said in their line, log row and toast. With no open `medium-trial` issue nothing is posted, the loop warns once and arms all the same. The same step arms a PR of any risk held only for its real check once `sbxm/real-check` = `success` is on its head (#547), under every other rule; a head the loop armed and you disarmed isn't armed again by it in that run, nor a head whose checks failed twice. The loop marks a task (`claim`) and gives up its own claim before a `task resume` (`release`) holding the task's lock (issue 58), and lets go of it before the command it runs takes its own; when a command run by hand holds that lock, the loop writes nothing and skips that task's `task finish` or `task resume`, with one line naming the holder, and tries the task again after its next task, without counting it toward `--cap` or as a failure (issue 409), going on from what its record says then: a task the other command finished or removed is left to it (no claim, no row, not counted as the loop's PR or as parked), a ready one goes to its `task finish`, any other to its `task resume`; one it never got back to is named at the end with the command that continues it. Each issue task's `task run` (and its `task resume`, a should-fix round's too) runs as a child of the loop's own executable, in the loop's folder, with its `SBXM_CONFIG_DIR` and with `LATHE_CONFIG_DIR` naming the folder the loop read (issue 612, decision 321): its output goes to the task's `run.log` only (what it prints, `sbx create`'s own lines included, also goes to `<base_dir>\.sbxm\loop-logs\children\<task>.log`, masked as `run.log` is, with a masked header line per child; its stdout and stderr are null, never the loop's window or pipe, so a child of a killed loop writes on and ends with its true outcome; issue 667), the loop's window shows one line per event (`[issue-N local] task run started`, `[issue-N local] task run ended: ready`), and the loop decides from the `outcome.json` the child writes in the task's folder as it ends (`{"end": "<kind>", "provider": ..., "detail": ...}`, kinds `ready`, `failed`, `usage_limit`, `signed_out`, `environment`, `missing_secret`, `stopped`, `held`, `refused`, `on_hold` (held before its review, issue 727); every `task run`, `task resume`, `task fix` and `task review` writes it, by hand too, its detail masked as `run.log` masks secret-looking values) and from the task's record. A child refused before its task has a folder writes its outcome to `<base_dir>\.sbxm\loop-outcomes\<id>.json` instead, which the loop removes once read; a child that ends without any outcome (killed, crashed), even before its task has a record, counts as interrupted and is run again once, and one whose outcome doesn't parse as a failure, quoting it. **Several at once** (issue 615, decisions 317 and 321): with `cloud_slots` set, the loop keeps up to `sandbox_slots` (one when unset) local and `cloud_slots` cloud children running, each a task end to end, and acts on each child's end as it comes (its finish, one at a time, its row in finish order); with `cloud_slots` unset it runs one task at a time as before. `run-local` and `run-cloud` pin an issue, and an issue whose place is full keeps its place while the first issue after it that fits a free slot starts. With `placement = "cloud-first"` (issue 648; the default since decision 326, issue 735; any value other than `"cloud-first"` and `"local-first"` is a config error naming the two) a free cloud slot takes the largest queued issue that may run there (not labeled `run-local`): L, then M, then S, then unsized, the oldest first within a size; only when no cloud slot is free does the free local slot take the first issue in the queue's order that may run locally (not labeled `run-cloud`). `placement = "local-first"` is the off switch: the next issue goes to the first free slot, local first, then the cloud. Resolves, log-fixes and queued jobs are routed as before, and with `cloud_slots` unset the setting is ignored. `lathe status` shows `placement: cloud-first` in its Loop section then. A child that waits out a usage limit holds back only what would use that provider (issue 640, decision 317(10)), the provider being its `outcome.json`'s `provider`: a new task waits while its worker's or its reviewer's provider is held (`no new task on <provider> starts while #N waits out its usage limit`), a `review` job while its reviewer's is, and a `fix`, `run` or `spec` job, a resolve or a log-fix while either is; the others go on, and a limit whose provider is unknown (`null`, or a name sbxm doesn't know) holds every new task and job. A waiting task or job keeps its place and starts at the first pass after the limit clears (the limited child's next phase starts). No new task starts while the PRs awaiting you plus the running children reach 5 (a queued `run` or `spec` job's children count, as they can open a PR, and such a job waits in the queue by the same count; a `fix`, `review`, `template`, resolve or log-fix child doesn't). Its conflict resolves, log-fixes and queued jobs run as children too (issue 633): `task fix`, `task review`, `task run --spec` (then its should-fix round, then its finish in the loop) and `template build` each as a child process holding its slot (a template build is local), a `run` job's issue as a task child; only `rm-merged` runs in the loop's process. Each pass starts them before any new issue, so one waiting for its slot takes it first, while issues for the other place may start; the jobs after a waiting one in the same place wait too, so each place runs its jobs oldest first. One child per task: an issue a queued `run` started is never picked again as new work, a `run` job of an issue already running waits for it, and so does a second `spec` job of the same file; a job child that ends without an outcome is reported `interrupted` and not run again. One child per PR at a time: a job on a PR that already has a job, a resolve or a log-fix running waits, keeping its place, while the jobs after it that fit start, and runs once the first ends, against the PR's new head (a resolve no longer needed is dropped). The re-arming, log row and result file of each runs in the loop as its child ends. A child that fails or crashes is resumed once in the slot it had. A first Ctrl-C or `--stop` starts nothing new and lets the running children end; a second Ctrl-C stops them all. `lathe status` lists every running child with its stage and slot (`task: issue-3 (title) at working, local`). A task that stops short of `ready` is resumed once with `task resume` and parked (left as it is) on a second failure; a harness's usage limit (its output says "usage limit") is waited out instead: `[loop] usage_wait` (default 30m) before each `task resume`, and the loop stops once the waits in a row reach `usage_wait_total` (default 5h). It stops on an empty queue, printing a read-only report (the labeled issues it passed over and why, then the almost-ready ones, sized but not labeled, with the questions in each body), after `--cap N` tasks, after two parked tasks in a row, at the usage waits' total, on a missing secret, and on a lapsed sign-in, `sbx`'s or a harness's (issue 445): its log row's outcome ends `sign-in`, and its last line names `sbx login` (or the harness's fix), then `lathe task resume --issue N` for the stopped task when it has one (its label is gone), then `lathe task loop` for the rest. After those checks, before the next issue and before a pause on the 5 PRs, it runs every job queued in `<base_dir>\.sbxm\queue\` (decision 309, issue 525; see *Queue a job*). It reads `queue\` again after each job, so a job queued while it runs them also runs before the next issue; a stop request (Ctrl-C or `--stop`) between two jobs stops there, and the jobs not yet started stay queued. One row per task (issue, size, its slot (`local` or `cloud`; issue 615), start, ready and time to ready, worker and reviewer seconds, rounds and must-fix findings, outcome, stops by cause and duration, idle time before it, from the previous task's ready) is appended to the loop's own file `<base_dir>\.sbxm\loop-logs\<date>-<HHMMSS>-loop.md` (named by the loop's start in UTC, rows numbered from 1; never in the checkout; a loop that starts in the same second as an earlier loop's file waits for the next free second, up to 5), an issue already there being skipped; a row that can't be written is a warning and the loop goes on. When the loop stops, its whole log is posted as a comment on the open issue labeled `loop-log` (the lowest-numbered one; with none, the loop creates `Loop logs since <date>`), headed by the loop's start, its stop reason and the local file's path, and split between rows into `(part i of n)` comments past 65,000 characters (decision 305). A post that fails is one warning naming the local file and leaves the exit code as it was; a loop that ran no task, or a second Ctrl-C, posts nothing. A posted log gets a marker next to it (`<date>-<HHMMSS>-loop.posted`), and at its start, before any work, a loop posts every earlier log of its own repository with rows and no marker, oldest first, one comment each, to the same issue, headed `Posted late by the loop started <time>: the loop that wrote it ended without its stop (Ctrl-C, a crash or a restart).`, then marks it (issue 594); an earlier log without rows is only marked, and one the comments of a `loop-log` issue (open or closed) already name by its file, as a loop from before the markers posted it at its stop, gets only the rows none of them has (a split post that stopped after some parts is completed under the same late heading, `..., the rows its earlier post left out`), or is only marked when every row is there. Every log names its repository in its header (`Repository: owner/name`) and loops of every repository share the folder: a log naming another repository is left alone for that repository's loop, and one naming none (written before issue 602) or a malformed one is never posted anywhere: it is marked, and one warning names every such log. A log that can't be read or posted is one warning naming it, stays unmarked for the next loop to try again, and the later ones are still posted; when the `loop-log` issues (listed by their label in any state, up to 1,000 of them) or their comments can't be read, that is one warning and no earlier log is posted or marked. A second `task loop` is refused while one runs (`<base_dir>\.sbxm\task-loop.lock`; a lock left by a loop that is gone is taken over). Ctrl-C asks the loop to stop after the current task (it says so; the disk pause and the usage wait see it within 5 minutes), and a second Ctrl-C stops it at once (exit 130), with the task's child process. The task's `task run` or `task resume` runs as a child `sbxm` (issue 612) in a process group of its own, so a first Ctrl-C doesn't reach it: it finishes its phase, and while it waits for the machine's sandbox slot it sees the stop through the loop's stop file, which the press writes. **`--wait`** (decision 310, issue 527) keeps it running on an empty queue: it says so once and checks again every 5 minutes for a job file or a labelled issue, until a stop request (refused with `--issue`; an issue refused before any write stays skipped until the loop starts again). **Retro alert** (decision 330(4), issue 714): at each idle wait, at most once an hour, the loop reads the newest `sdlc/retros/*-retro.md` on the default branch and counts the PRs merged since the end date of its `Window: <start> to <end>` line (from the day after, in UTC); at 10 or more, or with no retro record or no `Window:` line it can read, a retro is due. The first time it sees one due it comments once on the open `loop-log` issue (`Retro due: N PRs merged since <end>.`, not again after a restart) and shows a toast, then one toast a day (keys `retro-due-<end>-<date>` in `notified.json`) until a newer retro record is on the default branch; `lathe status` shows `retro due: N PRs since <end>` under the loop's lines meanwhile. A read (or the comment) that fails is one warning and one line in the loop's log file, a table row whose `#` is `-` (no task row, so it doesn't number the rows or make the log posted), and the check waits for the next hour; the loop goes on. At the same idle waits, at most once an hour, it queues an **improvement review** (decision 330(2) and (3), issue 715) once 20 PRs merged since the date of the newest `sdlc/reviews/<date>-improvement-<slug>.md` on the default branch (from the day after, UTC; none at all is due): it takes the area of `sdlc/reviews/areas.md` whose newest review is oldest (one never reviewed first, in table order), writes `<specs_dir>/improvement-<slug>-<date>.md` (never over a file) from the embedded `prompts/improvement-review.md` (the area's paths, at most 10 findings, no must-fix, and a seventh kind, workflow friction, with the run data embedded: `lathe task facts` and this repository's loop-log rows since that review, at most 30 KB, the newest kept) and queues it as a spec job, as `task queue spec` does. No second one is queued while one is queued or running, or while its PR is open. When the review it asked for lands on the default branch it shows one toast, `Improvement review <slug> merged: sort its N findings`; you sort them in a session. An `areas.md` that is missing, empty or has a row without paths, or no `specs_dir`, is one line in the loop's log a run and queues nothing; a failed read waits for the next hour. **`--stop`** asks the running loop to stop as a first Ctrl-C does, by writing `<base_dir>\.sbxm\task-loop.stop` next to its lock: it stops after the current task, or within 5 minutes while it waits or is paused (within 5 seconds while its next task waits for a sandbox slot, creating nothing), removes the request and exits 0; with no loop running it says so and writes nothing, and a request left from before is removed at the next loop's start, not obeyed. A loop that takes over the lock of a loop whose process is gone first resumes, once, each issue task of this repo that loop was running (not finished, interrupted as `task status` says, recorded in its process), marking it in its `task.json`'s `hooks` (`task_loop_resumed`: the cut-off process while the resume is owed, so a loop that stops or fails before it leaves it to the next loop; `true` once taken): a second failure parks it, and one cut off again after that resume is parked with a log row; a task run by hand is left alone. A child of that loop still running (its recorded process alive, the same process by its start time) is **adopted** (issue 643): the new loop names it in its lock, `lathe status` lists it as the loop's running child, it holds its slot and counts toward the 5-PR pause, and a task that would start in its slot waits for it (with `cloud_slots` unset, the next task waits for it); when it ends the loop reads its `outcome.json` and finishes it as its own (PR, arming, a log row with the task's own start time, toast), and one that ends with no outcome is resumed once under the rule above. A child of that loop that ended before the new loop started, with an `outcome.json` that loop never acted on (no row for its issue in a log that loop wrote; a log that can't be read is a warning and counts as having none), is adopted the same way and acted on at once (issue 657): one that ended `ready` is finished (PR, arming, a log row with its own start time, toast), any other outcome is handled as the loop handles it from its own child; one that ended without an outcome stays under the rule above, and so does one whose record is at `ready` while its outcome says `failed` (issue 667: before its fix, a child failed on the dead loop's closed output pipe after its work was done), whose one resume finishes it; a task the dead loop had parked, or one finished by hand, is left alone. `--stop` or a first Ctrl-C lets it end as any running child (it sees the stop file while it waits for a slot), and a second Ctrl-C ends it with them (only while its pid still has its recorded start time, so a reused pid is never ended); a loop that takes over the lock of a loop that had adopted children adopts them in turn. The new lock names the dead loop (`took_over`, with any loops that loop had taken over and not yet marked) from the take-over until the cut-off tasks are marked and the adopted children named (issue 710): a loop that fails or is killed before then leaves its lock in place, and the next loop takes over all of them, however many loops failed in a row. Exit 3 when it stops on something that needs you (a lapsed sign-in, a missing secret, two parked tasks in a row, the usage waits' total), 1 on any other error, 0 on a stop request or an empty queue. **Toasts** (decision 311, issue 530): the loop shows a Windows toast only when you have something to do: a PR it opened or continued awaits your merge (risk high after the path rules, risk medium when something other than its running veto window keeps it unarmed (the toast names it: `labelled hold`, a pause, the trial's 10 merges...), a draft, a low risk its review's `## Not run` list keeps unarmed: `PR #N awaits your merge (checks not run)`, with the count and the first check, or that the list is unknown; issue 555, shown while paused too; or a low-risk PR held for its real check: `PR #N awaits your merge (real check)`, the body naming the check and `next: run it, then lathe task real-check --pr N --pass "..."`), a queued job ends `failed`, `stopped`, `refused` or `interrupted`, it stops on something that needs you (exit 3), `main`'s second failure pauses arming, or a task it ran hands a question back (a reviewer's question finding, or the worker's "Needs a decision"). A PR's risk is the highest of its reviews: its own task's and every resolve's or log-fix's pushed onto it, so a later low-risk fix doesn't clear an earlier medium or high risk (decisions 298, 300); a draft's state is read from the review that covered its head. The title names the event and its target (`PR #526 awaits your merge (medium)`), the body the reason and the next step; a click opens the PR or issue (the failed run for `main`), else the loop's log file. Each event is shown once, ever: its key (a PR with its head commit, so a new push may show again; a job file; a stop; a commit of `main`; a task's question) goes into `<base_dir>\.sbxm\notified.json`, read again after a restart (an unreadable one is a warning and read as empty). A toast that fails to show is one warning and the loop goes on; off Windows the loop writes one `notification:` line instead. `[notify] toasts = false` in lathe's `config.toml` turns them off on that machine. Each task takes the machine's sandbox slot through its own commands (see *The sandbox slots*), never the loop for its whole run, so a command started by hand runs between two of its tasks. |
| `lathe task queue (run --issue N \| review --pr N \| fix --pr N [--check-run ID] \| rm-merged \| spec --file NAME \| template <profile> [--harness h] [--warm])` | Adds one job to the loop's queue (issue 529, decision 309) after the checks the loop makes when it takes it, refusing at once with the reason and writing nothing; a job of the same kind and target already queued or running is refused, naming its file. Prints the path of the file it wrote. See *Queue a job*. |
| `lathe task real-check --pr N (--pass \| --fail) "<note>"` | Records the result of an issue's real check (issue 547, decision 273) on its PR: posts the commit status `sbxm/real-check`, `success` for `--pass` or `failure` for `--fail`, on the PR's current head commit, the note as its description. Refuses an empty note, a note over GitHub's 140 characters, and a closed or merged PR, before posting anything. `task loop` arms a PR whose issue has a `**Real check:**` line only while its head's latest `sbxm/real-check` is `success`, so a later push (a fix round, a resolve) needs the check run and posted again. It isn't a required check of the repository: you can still merge by hand. |
| `sbxm config show [project] [--profile p] [--harness h] [--kits]` | Prints the merged config exactly as it's hashed, the hash, and with `--kits` the generated kits. For a project whose sandbox came from a template, the template variant (its `[template].allow`, no install steps); with `--profile`, the install variant. Creates nothing. |
| `sbxm config profiles-dir` | Prints the folder profiles are read from (`profiles_dir`, else `<config dir>/profiles`), for scripts such as `just deploy-profiles`. Loads only `config.toml`, so it fails like any command on an invalid or missing one. |
| `sbxm template build <profile> [--harness h] [--ignore-disk] [--no-wait]`, `lathe template build <profile> [--harness h] [--warm <repo>] [--ignore-disk] [--no-wait]` | Not available on `sbx` 0.55 yet: #752. Builds the profile's template for one harness (`claude` by default; `codex` and `pi` too, others are refused): creates a build sandbox `sbxm-template-<profile>-<harness>` with the profile's install steps and its `[network]` allow list, runs the warm-up when `--warm` is given (`lathe` only: `sbxm template build --warm` is refused, naming the `lathe` command), stops it, saves it with `sbx template save` under a fresh tag (`sbxm-<profile>-<harness>:<hash12>-<UTC time>`), and removes the build sandbox and its workspace, also after a failure. Prints the tag and writes the record `<base_dir>\.sbxm\templates\<profile>-<harness>.json`. The previous template of the same profile and harness is then removed, unless a sandbox or task still records it (the build says so and it stays until a later build). `sbxm` reads no task record, so it also keeps the previous template while `<base_dir>\.sbxm\tasks` holds anything or can't be read, naming `lathe template build`, which removes it later. Refused before anything is written for a profile without `[template]`, an `sbx` older than 0.55.2, a drive under `min_free_disk`, or a second build of the same profile and harness while the first is still running; leftovers of an interrupted build are removed first. `--warm <repo>` copies the repo in like a seed and runs its `[warm] commands` from its `sbxm-task.toml` (with its `lock_files`), or for a repo with a `Cargo.toml` and no `[warm]`, `cargo fetch`, `cargo clippy --all-targets` and `cargo test --no-run` (all `--locked`, built into `$HOME/target`) with `Cargo.lock` as the lock file. Each warm-up step is printed on stderr before it runs; a step's own output is shown only when it fails. A failing step saves nothing. Only caches outside the repo (`~`, `/tmp`) end up in the template. Takes the machine's sandbox slot first when `sandbox_slots` is set, waiting for a free one; `--no-wait` refuses instead, naming its holder (see *The sandbox slots*). |
| `sbxm template ls`, `lathe template ls` | Not available on `sbx` 0.55 yet: #752. One line per template record: profile, harness, tag, cold or warm, size, age, and how many use it; flags a record whose image is gone from `sbx`. `lathe` counts the sandboxes and tasks; `sbxm` counts the sandboxes only and says so in a line after the list. |
| `sbxm template rm <profile> [--harness h]`, `lathe template rm <profile> [--harness h]` | Not available on `sbx` 0.55 yet: #752. Removes the template's images (its tag and any earlier tags kept for a user) and its record. Refused while any sandbox (`state.json`) records one of them, naming each; remove those first. `lathe` also refuses while a task (`task.json`) records one, naming it. `sbxm` reads no task record, so it refuses while `<base_dir>\.sbxm\tasks` holds anything or can't be read, naming the `lathe template rm` command. Refused while a build of the same profile and harness is running. |
| `sbxm doctor`, `lathe doctor` | Checks `sbx` (on `PATH`, at least 0.55.2 with a `warn` for a newer one than sbxm was tested with, daemon answering, signed in: a `FAIL` naming `sbx login` when not, issue 445), Docker's engine and the `sbxm` buildx builder (created when missing, the one thing `doctor` changes; see *Kits and the cloud*), the running cloud sandboxes (a stopped one never expires: a `warn` naming the `sbx --cloud rm` command), the config, every profile, every project with each of its sandboxes (secrets stored, kits valid), the base dir (exists, writable, not a temp folder, at least 10 GiB free), the free space of the drive `sbx` keeps its sandboxes on (see *The sandbox drive*), and the templates: one line each with size and age, the total (the count and summed `sbx` sizes of every recorded image `sbx` still lists, previous ones a rebuild kept because they are in use included; only the recorded sizes of the current images when `sbx template ls` fails), and a `warn` line for an image gone from `sbx`, a stale template (the profile's install steps or build allow list changed), a profile that no longer has `[template]`, or a template over 14 days old (its agent is frozen at the version it was saved with). Each line starts with `ok`, `skip` (a check that couldn't run, with how to make it run), `warn` (a problem that doesn't fail `doctor`) or `FAIL`. Exits non-zero if anything fails. `lathe doctor` runs the same checks and then its own: lathe's config file (`ok   config <path>`, or a `FAIL` with the reason and the fix), the cloud account's network policy (deny-all, checked only when `cloud_slots` is set there, else a `skip` line naming the file; left out when the file doesn't load, and when sbxm's config doesn't load lathe's lines are left out too) and, last, the warning about `/tmp` in the gates of a cloud repo. `sbxm doctor` says nothing about the account's network policy. |
| `lathe status [--watch] [--interval secs]` | The Tasks dashboard (decision 171): one row per task — id, title (issue 246: on a terminal it takes the space left after the other columns and is cut with `…`, and with fewer than 10 columns left it is dropped; never cut off a terminal; no column when no task has a title), stage, status (`interrupted` when its `lathe` process is gone, decided the same way `task status` decides it; `parked`, issue 671, for a task the loop took to `ready` and claimed for `task finish` (`hooks.task_loop`) that has no PR and whose lock no live command holds, such as one the workflow-file guard refused: a line after the table says `<id> is parked; next: <command>` with the command `task run` would name for it (for a task whose commits change CI files, which `task finish` refuses to push, first `read <files> in <repo.git>; if the change is meant, push the branch yourself (git -C <repo.git> push origin <branch>), then` the finish, which adopts the branch at its reviewed tip), `(in <checkout>)` when the record names its checkout, and the block that says where to run the frame's commands names that checkout and `SBXM_CONFIG_DIR`), time (`45s`, `12m`, `1h05m`, `3d02h`; issue 484): for a task still going, the time in its current stage (since the last stage stamp in `task.json`), growing; for a task that has ended (`finished`, or stopped at `ready` with must-fix findings left or a repeat finding), its total run time, from its first `prepared` stamp to the stamp of the stage it ended in, the same at every redraw (`-` when an older `task.json` lacks either stamp); for a `failed` task, from its first `prepared` stamp to the `ended_at` its failure recorded in `task.json` (issue 492; `-` for an older failed task without one, never a growing number; a task left `running` by a process that is gone, shown `interrupted`, records no end and keeps its time in stage), commits ahead of base, must-fix findings left (from the last review `task.json` recorded), the PR link in full, where the task runs (WHERE, issue 671: `local`, or `cloud` with its cloud sandbox in brackets while it has one, `cloud (<sandbox>)`; `-` for an older `task.json` without a location), and the last `run.log` line that isn't a header, without its timestamp. A missing value shows `-`. A task held before its review (issue 727) gets a line after the table naming what it waits on: `issue-9 held: waits on #12 (PR, awaits your merge)` or `waits on issue-8 (in review)`. On a terminal the last column (the log line) is cut to the terminal's width, counted in display columns (a wide character such as `界` or `😀` takes two), with `…`; on a terminal too narrow for the other columns their spacing shrinks first (to one space, then none), and a nonempty log line always keeps at least its `…`. A pipe or a file never cuts it. `--watch` redraws every `--interval` seconds (whole seconds, minimum 1; an error without `--watch`; default 2) until Ctrl+C, measured from the start of a draw (issue 577: the local and cloud `sbx` listings run in parallel, and each section is written as its read returns, the Tasks table first); the first draw clears the screen and later ones overwrite it in place (cursor home, each line ended by erase-to-end-of-line, erase-to-end-of-screen after the last), so there is no flicker; on a pipe or a file it always prints once and exits, `--watch` or not. The Tasks section reads only `task.json`, each task's `repo.git` (for the commits ahead) and `run.log`, and never calls `sbx` (a missing sandbox shows in the Sandboxes section); `status` as a whole changes nothing but lists the sandboxes through `sbx` (local and cloud) on every draw. Rows are in the same order `lathe task status` lists them. Then a Loop section (decision 294, issue 376): `Loop: not running` with no lock (`<base_dir>\.sbxm\task-loop.lock`), or naming the stale lock when its process is gone (the pid and start-time check of `run.log`), with `last seen <time>`, the latest write of the lock or of that loop's log in `<base_dir>\.sbxm\loop-logs\` (issue 671), and a `left:` line for each task it left: a child of it still running (`still running (process <pid>)`) and a task at `ready` whose `outcome.json` says its last command didn't end well (`its last command failed (<first line>)`), each with its stage and where it runs; a task is the dead loop's as `task loop` decides it when it takes the lock over (the loop its child recorded, else its process, or a child it had adopted); for a running loop waiting on an empty queue (`--wait`), when it next looks for work, `idle: next check for work in 4m (at <time>)`, or `idle: next check for work now` at or past that time (issue 671: the loop writes into its lock when it began each 5-minute wait and clears it when it wakes, so a loop at work shows no such line); for a running loop whose last retro check found a retro due, `retro due: N PRs since <end>` (issue 714, from the line the loop writes into its lock; see `task loop`'s retro alert); for a running loop, the task it is on and its stage (the issue task still running whose recorded process is the loop's, so work and review show; the marker `hooks.task_loop` only means the loop finished a task, decision 294), the tasks it finished since it started (records marked in `hooks.task_loop`, including those its merged-task cleanup has already moved to `<base_dir>\.sbxm\task-archive\`; a link there is never followed), the PRs awaiting you out of the 5 that pause it (the same rule as the loop), then `open task PRs: N` with every open PR a task record names, whoever finished it (issue 671), one per line with its title, the highest risk of its review history, as the loop ranks it (decision 298(3): the tasks that opened it, the issue or spec tasks that continued it and finished, and its finished fixes; `unknown risk` without any review), `draft` for a draft, and `auto-merge armed` or `not armed: awaits your merge`, so a medium or high risk PR waiting for your merge shows (the line is left out when there is none, and is `open task PRs: unreadable (<first line of the error>)` when GitHub can't say), and the queue of labeled issues in the order the loop takes them (`queue: empty`, or the first 10 on a terminal and `… N more`; a pipe shows them all), leaving out, and out of its count, an issue that has a task record in this base dir at any stage, which the task table shows already (issue 688). An issue the loop would pass over ends its line with `— blocked: <reason>`, the reason `lathe task loop --check` gives after `skip: ` (issue 536: not labeled, no size, open points, the Depends line, what `task run` would refuse before any write, a branch `issue-N` on origin; several joined with `; also: `), or `blocked: unknown (<first line of the error>)` when that check fails; the count line adds `(N blocked)` when any is, counting the ones past the first 10 too. A loop started with `--issue` writes its list in order, and its `--cap`, into its lock (issue 477), and after each issue what became of it (done, parked, skipped, or held and to be tried again) and the tasks counted toward `--cap` (issue 493; the lock is replaced whole each time, so it is never read half-written). For it the section shows that list instead of the labeled queue: the task line ends `, task N of M` (N counts the tasks counted toward `--cap` so far, the running one included; M is the tasks it runs from the list: those counted, the running one, the held ones and the pending ones, so skipped and not-run issues aren't counted), reads `task: #n, task N of M` while the issue the loop is on has no task record yet, or `task: none running, K of M run`; then `parked:` (a listed issue the loop parked, with or without a task record) and `skipped:` (refused, waiting on a dependency or taken by hand), each only when there is one; `held:` for an issue whose task's lock a command run by hand held, tried again after the running task; `pending:` with the issues still to run in order, each with its title and, as in the queue, `(N blocked)` and `— blocked: <reason>` from `--check`'s verdict, or `pending: none`; and `not run (--cap N):` for the ones past the cap, a held one included. A lock with the list but no outcomes (one the binary of issue 477 wrote) is read from the task records instead: parked is a listed task the loop's process left short of finished, and skipped is a listed issue before the furthest one reached with no such task. A lock without the list (a loop over the labeled queue, or one an older binary wrote) shows as before. Nothing is written and `sbx` is not called; the queue, its issues' checks and the PR count are one GitHub read, at most once a minute (kept between `--watch` redraws), read from this checkout's origin whether or not a loop runs (the running task and the tasks done need a live lock); if it fails the section says `queue: unreadable (<first line of the error>)` and the rest still shows. A pause on a red `main` (decision 299) shows as a `paused:` line naming the commit, the run, who merged it and since when, whether or not a loop runs. The loop's job queue (issue 528) shows whether or not a loop runs, read from its files alone: a `job:` line for a job in `<base_dir>\.sbxm\queue\running\`, its kind and target and since when (the file's modified time), or `(interrupted: the next loop reports it)` with no loop running; then `jobs:` with the queued jobs in the order the loop takes them (`run #524`, `review #465`, `fix #465`, `fix #465 (check run 42452742075)`, `rm-merged`, `spec <file>` such as `spec retro-2026-11-08.md`, `template <profile>` with ` --harness codex` or ` --harness pi` and ` --warm` when set, such as `template sbxm-dev --harness codex --warm`; a `*.json` file that isn't a job shows as `<file name> (not a job: will be refused)`), the first 10 on a terminal and `… N more`, all on a pipe, or `jobs: none`, or `jobs: unreadable (<first line of the error>)` when the queue folder can't be read (then no `job:` line shows). Results in `queue\done\` aren't shown, and jobs don't count in `task N of M`. When `sandbox_slots` is set, one line before the disk footer names who holds the sandbox slots: `sandbox slots: <held> of <N> held by <command> (task <id>, process <pid>, since <time>)`, and how many commands wait. When `cloud_slots` is set, a second line names the cloud slots' holders the same way: `cloud slots: <held> of <N> held ...`. |

`--harness` defaults to `claude` for `new` and `config show`; `open`, `stop` and `rm` (without `--purge`) require it, so they never act on the wrong sandbox by default (issue #33). `sbxm <command> --help` shows every option.

Every command that can create a sandbox (`new`, `open` when it creates or rebuilds one, `run`, `template build`, and
`task start`, `task review`, `task run` and `task resume`, and `task gates` when a local task's worker sandbox was
removed) first checks the free space of the drive `sbx` keeps its sandboxes on and
refuses, before writing anything, when it is under `min_free_disk`, naming the drive, the free space and the flag
that overrides it: `--ignore-disk` lets that one command through. See *The sandbox drive*. A task whose sandboxes
run in the cloud skips this check, since they don't use that drive (`--ignore-disk` is still accepted); see
*Running tasks in Docker Cloud Sandboxes*.

### The `justfile`

`just` lists the recipes. Recipes run sbxm through `cargo run`, so they always use the current code, and the
`justfile` uses PowerShell 7 (`pwsh`) as its shell on every platform.

**Setting up**

| Recipe | What it does |
|---|---|
| `just deploy-profiles` | Copies the repo's `profiles/*` into the `profiles_dir` sbxm reads, asking `sbxm config profiles-dir` (so an invalid or missing `config.toml` stops it before anything is written). Each repo profile replaces its copy there; profiles that exist only in `profiles_dir` are left alone. It prints `new`, `updated` or `unchanged` per profile. Run it after `git pull` changes a profile; sandboxes built from the old one show config drift until you rebuild them. |
| `just init` | Writes a starter config and `default` profile (refuses to overwrite). |
| `just doctor` | Checks `sbx`, the config, every profile and project, and the base dir. |
| `just install` | Installs `sbxm` and `lathe` on your PATH from this checkout. |

**Using sbxm** (harness defaults to `claude`, as in the recipes' arguments)

| Recipe | What it does |
|---|---|
| `just new <project> [harness] [profile]` | Creates a project and its sandbox, e.g. `just new demo codex`. |
| `just seed <project> <dir> [harness]` | Creates a project from a seed folder. |
| `just open <project> [harness]` | Attaches to the sandbox, creating it if needed. |
| `just rebuild <project> [harness]` | Recreates the sandbox from the current config (session history is lost; the workspace is kept). |
| `just stop <project> [harness]` | Stops the sandbox. |
| `just rm <project> [harness]` | Removes the sandbox and state; the workspace is kept. |
| `just purge <project>` | Removes every sandbox of the project and deletes its workspace (asks first). |
| `just list` | Lists sandboxes with status, config drift and orphans. |
| `just show [project] [harness]` | Prints the merged config, its hash and the kits, without creating anything. |
| `just demo [project]` | Creates one project with a sandbox for every harness, stopping each right after it is created (one running sandbox at a time), then lists them. |

**Running tasks** (these run the recorded build in `SBXM_TASK_BIN`, or the `lathe` on PATH without it; see `docs/workflow.md`)

| Recipe | What it does |
|---|---|
| `just task-loop [flags]` | Runs `lathe task loop` from this checkout; extra flags pass through. |
| `just status [flags]` | Shows every task at once (`lathe status`), e.g. `just status --watch`. |
| `just logs [flags]` | Prints one task's `run.log` (`lathe task logs`), e.g. `just logs --issue 574` (also `--pr N`, `--spec FILE`). |
| `just queue <args>` | Queues a job for the loop (`lathe task queue`), e.g. `just queue run --issue 594` or `just queue spec --file NAME`. |
| `just loop-register` | Registers the scheduled task `sbxm task loop`, which runs the loop at logon (`scripts/loop-trigger.ps1 -Register`). |
| `just loop-start` | Starts the registered loop now, outside any terminal. |
| `just loop-stop` | Stops the loop (`lathe task loop --stop`): after its current task, or within 5 minutes while it waits. |
| `just templates [profile]` | Not available on `sbx` 0.55 yet: #752. Rebuilds both warm templates of a profile (default `sbxm-dev`) from this checkout, claude then codex, one at a time, with `lathe` (or `SBXM_TASK_BIN`). |

**Developing sbxm**

| Recipe | What it does |
|---|---|
| `just build` | Builds the debug binary. |
| `just test` | Runs the Rust tests of `sbxm` and `lathe` (`cargo test --workspace`; no Docker needed). |
| `just script-test` | Runs the Pester tests for the scripts in `scripts/` (needs Pester 5). |
| `just check` | Everything that must pass before a commit: `cargo fmt --all --check`, clippy and the tests of both crates (`--workspace`), and `just script-test`. |
| `just real-test [base_dir]` | Runs the tests against the real `sbx` (needs `sbx login` and a base dir not on `C:`). |
| `just real-test-serial [base_dir]` | Runs the real `sbx` tests on one thread, for slow machines where the parallel run clashes. |
| `just real-test-cloud [base_dir]` | Runs the tests against the real Docker Cloud Sandboxes. Costs money; needs `sbx` logged in to the cloud (see `tests/real_sbx_cloud.rs` and `lathe/tests/real_sbx_cloud.rs`). |

## Projects, sandboxes and where things live

- **Project names** use lowercase letters, digits and `-`, at most 40 characters, and can't be `default` or a
  reserved Windows name such as `con` or `com1`. `new` and `open` also refuse names that start with `run-`,
  `task-`, `ready-` or `template-`: sbxm uses `sbxm-run-`, `sbxm-task-`, `sbxm-ready-` and `sbxm-template-` for
  its own sandboxes (comparisons, task workers, the readiness judge, template builds), and `list` leaves those out.
- **Workspace:** `<base_dir>/<project>`, shared by all of the project's sandboxes.
- **Sandboxes** are named `sbxm-<project>-<harness>`, so a project can have one per harness side by side.
- **sbxm's metadata** lives in `<base_dir>/.sbxm/<project>/`: `state.json` (which sandbox was built from which
  profile and config hash), the generated kits, and your optional `sandbox.toml`. This folder is never mounted, so an
  agent can't read or change its own config.

### Kits and the cloud

- **Kits are v3** (`schemaVersion "3"`): one common kit from the profile and one per harness, pinned to that agent.
- **Kit images build on your machine**, for cloud sandboxes too, so Docker Desktop must be running. Docker's default
  `docker` driver can't export them, so sbxm has its own `sbxm` buildx builder (`docker-container` driver) and names
  it to every `sbx` call with `BUILDX_BUILDER`; Docker's default builder stays as it is. `sbxm doctor` creates the
  builder when it's missing.
- **The cloud account must be deny-all.** A cloud create passes the profile's whole `network.allow` list, plus the
  harness's provider hosts, to `sbx` as `--allow-network` (port 443 unless a host names one). Under deny-all the kit's
  own allow list isn't applied, so this is how the hosts get there; its deny list still applies. Set the account with `sbx --cloud policy init
  deny-all` (it applies to every cloud sandbox of the account). `lathe doctor` fails on any other mode; it checks only
  when `cloud_slots` is set in lathe's config, and otherwise prints a `skip` line.
- **A cloud sandbox's TTL is at most 24 hours**, the longest `sbx` takes (see *Running tasks in Docker Cloud
  Sandboxes*).
- **Reference instructions** (`instructions.reference`) aren't delivered to the agent by `sbx` 0.55; sbxm warns.
  Mandatory instructions are.

## Harnesses

Not available on `sbx` 0.55 yet (Pi and Antigravity): #753

| `--harness` | Agent | Mandatory instructions file | Notes |
|---|---|---|---|
| `claude` (default) | Claude Code | `~/.claude/CLAUDE.md` | Supports `harness.claude.home_files` and `harness.claude.managed_settings`. The signed-in account's claude.ai connectors (Gmail and the like) are off in every Claude sandbox (`ENABLE_CLAUDEAI_MCP_SERVERS=false`): they would reach the account's connected services through Anthropic's MCP proxy, past the egress allow list. MCP servers you register in `sbx` are not affected (issue 381). |
| `codex` | Codex | `~/.codex/AGENTS.md` | |
| `antigravity` | Antigravity (`agy`) | `~/.gemini/AGENTS.md` | Uses the Antigravity kit from Docker Hub, pinned to a fixed tag. With a `google` secret stored (`sbx secret set -g google`), `agy` uses it as a Gemini API key and needs no sign-in (decision 137); `sbxm new`/`open` refuse to create a sandbox without it unless `antigravity_auth = "login"` (see below). Before every headless run (`lathe run`, `lathe task`), sbxm removes `sbx`'s `mcp-gateway` entry from `~/.gemini/config/mcp_config.json`, since `agy` waits on that server and hangs until the timeout; other MCP servers stay (issue 287). A headless run with no model set (an `lathe task` worker or reviewer without `--worker-model`/`--reviewer-model` or a `model` in `sbxm-task.toml`, or an `lathe run` contestant or judge whose run-config entry leaves out `model`) passes `--model gemini-3.8-flash-medium`, so `agy` never picks its own; `task.json`, the saved review, `run.json`, `result.json`, `judge.json`, `evals.json` and the output of `lathe task`, `lathe run` and `run show` name the model that ran, for example `antigravity (gemini-3.8-flash-medium)` (issue 314). Claude and Codex have no default: their run-config entries still need `model`. Interactive `new`/`open` are unchanged: switch there with `/model`. `sbx`'s skills store isn't known to serve it: sbxm warns unless `skills.store = "off"`. |
| `pi` | Pi | `~/.pi/agent/AGENTS.md` | Uses the Pi kit from Docker Hub, pinned to a fixed tag. See below. `sbx`'s skills store doesn't serve Pi either: sbxm warns unless `skills.store = "off"`. |

Settings a harness can't use are never dropped silently: `sbxm new`/`open` print a `warning:` line for each, e.g.
`harness.claude.managed_settings` on a Codex sandbox.

**No `gemini` harness:** Gemini CLI is deprecated upstream, and `sbx`'s `gemini` agent can't reach Google from a
sandbox here, so sbxm no longer offers it (decision 275); use `antigravity` for Google models. `--harness gemini` is
refused as an invalid value. A `gemini` sandbox left from an older sbxm still shows in `sbxm list` (config
`unknown`); remove it with `sbxm rm <project> --purge`, or `sbx rm sbxm-<project>-gemini` for just that sandbox.

Not available on `sbx` 0.55 yet: #753

**Antigravity, interactive:** with `antigravity_auth = "login"` in `config.toml`, `sbxm new`/`open --harness
antigravity` (and `open --rebuild`) create the sandbox without the `google` secret, and you sign in inside it once
(decision 281, issue 384): `sbxm open <project> --harness antigravity` attaches, and `agy` asks for its Google sign-in;
it keeps and refreshes the token itself, and sbxm stores none. The login lives in the sandbox, so it persists across
`open`, `stop` and `open` again, but a fresh `new`, or `open --rebuild`, starts a new sandbox that needs a fresh
sign-in. Login mode refuses while a `google` secret is stored globally (`new`, `open` and `open --rebuild` alike,
before anything is created or attached): the Antigravity kit makes `sbx` inject that secret into every sandbox, so the
sandbox would get the key anyway. Remove it with `sbx secret rm google`, or switch back to `"api-key"`.
With the default `"api-key"`, creating or reopening an interactive Antigravity sandbox needs the `google` secret, which `agy` uses
as its API key. Headless Antigravity (`lathe run` contestants and judges, `lathe task` workers and reviewers) always
needs the `google` secret, in both modes: nobody can sign in to a throwaway sandbox. `sbx`'s `mcp-gateway` entry is
removed only before a headless run (issue 287), not before an interactive attach.

Not available on `sbx` 0.55 yet: #753

**Pi, first time:** the Pi kit asks `sbx` for your `anthropic` credential, and `sbx` wants your approval once. Run
your first `sbxm new … --harness pi` in a terminal and approve when asked (`This kit wants to use these credentials:
… [A]pprove all · [R]eview each · [N]o`). `sbx` saves the approval (on Windows in `%APPDATA%\sbx\credentials.yaml`).
Without it, the sandbox starts but every model call fails with `401`.

Not available on `sbx` 0.55 yet: #753

**Pi and reference instructions:** Pi reads instruction files from every parent folder, so `instructions.reference`
is always in Pi's context instead of on demand; sbxm warns about it.

## Configuration

Three layers, merged in order: the global `config.toml`, a named **profile**, and an optional per-project
`sandbox.toml`. Unknown keys are errors in all three, so a typo never silently falls back to a default.

### `config.toml`

```toml
base_dir = 'E:\sbxm-projects'                          # where projects live
profiles_dir = 'C:\Users\you\.config\sbxm\profiles'    # default: <config dir>/profiles; keep it in git
default_profile = "default"                            # used when --profile isn't given
min_free_disk = "10g"                                  # default; "0" switches the sandbox-drive check off
# sandbox_state_dir = 'C:\Users\you\AppData\Local\DockerSandboxes'  # where sbx keeps its sandboxes
antigravity_auth = "api-key"                           # default; "login" signs in inside interactive Antigravity sandboxes

[resources]            # per sandbox; sbx would otherwise take all CPUs and 16 GiB
cpus = 4
memory = "8g"
# sandbox_slots = 1    # commands creating a local sandbox at once on this machine; unset: no limit
```

There's no `default_harness` setting: use `--harness`.

`min_sbx_version`, which an older `sbxm config init` wrote, is ignored: `sbxm doctor` warns about it, and `config
init` no longer writes it. Remove the line.

`antigravity_auth` is account-level, so it isn't part of the config hash: switching it never makes an existing
sandbox count as changed. See *Antigravity, interactive* above.

### lathe's `config.toml`

The settings only `lathe` uses are in a file of its own (decision 387), `config.toml` in `~/.config/lathe`
(`%USERPROFILE%\.config\lathe` on Windows), or in the folder `LATHE_CONFIG_DIR` names. With `SBXM_CONFIG_DIR` set,
set `LATHE_CONFIG_DIR` too: `lathe` refuses otherwise, so a test setup never reads your real settings. Write the file
with `lathe config init`; an empty one is valid, and an unknown key is an error.

```toml
# specs_dir = 'H:\sbxm-e2e\specs'      # the spec files a queued spec job names (see *Queue a job*)
# cloud_slots = 2                      # commands creating a cloud sandbox at once on this machine; unset: no limit
# placement = "local-first"            # with cloud_slots set: first free slot, local first; unset: "cloud-first", the largest issue to a free cloud slot

# [review_slots]                       # reviews at once per provider on this machine; these are the defaults (see *The review slots*)
# openai = 1
# google = 1
# anthropic = 3

# [notify]                             # the loop's toasts (decision 311); on when unset
# toasts = false                       # no toast and no notified.json on this machine
```

A `lathe` command that reads sbxm's config needs both files and stops at once, before it writes or creates anything,
when either is missing or invalid. `config init`, `task init`, `task states`, `run init`, `task real-check`,
`task ready-check` without `--judge`, `task file-findings --file` and `--help` need neither. `base_dir`,
`profiles_dir`, `[resources] cpus`, `memory` and `sandbox_slots` stay in sbxm's `config.toml`.

**Moving your settings.** `sbxm` (and so `lathe`) now refuses these in its own `config.toml`, whatever their value,
naming every one it finds. Run `lathe config init`, move each to lathe's file and delete it from sbxm's:

| In sbxm's `config.toml` | In lathe's `config.toml` |
|---|---|
| `specs_dir` | `specs_dir` |
| `[notify]` | `[notify]` |
| `[resources] cloud_slots` | `cloud_slots` |
| `[resources] placement` | `placement` |
| `[resources.review_slots]` | `[review_slots]` |

#### The sandbox drive

Each sandbox's disk lives in the folder `sbx` keeps its state in, not in `base_dir`, and it never shrinks: deleting
files inside a sandbox frees nothing on the host until the sandbox is removed. A full drive makes `sbx` answer
`try: sbx login`, which looks like a login problem. So `sbxm doctor` reports that drive's free space, and the commands
that create a sandbox refuse when it is low:

- **Threshold:** `min_free_disk`, a size with a unit (`k`, `m`, `g` or `t`, powers of 1024: `"10g"` is 10 GiB),
  10 GiB when unset. `"0"` switches the check off, in `doctor` and in every command. `--ignore-disk` skips it for one
  command.
- **Which folder:** `sandbox_state_dir` if set, on any platform. Otherwise, on Windows, `%LOCALAPPDATA%\DockerSandboxes`
  (the only location verified; tried 2026-10-03 on `sbx` 0.46.0, it couldn't be moved and wasn't reported). On macOS and Linux sbxm doesn't
  guess: without the key the check is skipped, and `doctor` says so in a `skip` line naming the key.
- **When it can't be checked:** if the folder doesn't exist or its free space can't be read, `doctor` warns and the
  other commands go ahead.
- `doctor` only warns about a low drive (a `warn` line, not a failure): the commands refuse on it themselves.
- **Before `task run`'s review:** the space the worker's just-removed sandbox used can take a moment to come back,
  so a drive under `min_free_disk` there is read again every 5 s for up to 60 s, with one line
  `waiting for disk space: <free> free on <drive>, need <min_free_disk>`, before the review is refused (issue 389).
  Every other check refuses at once.

#### The sandbox slots

`[resources] sandbox_slots = N` (N of 1 or more) lets at most N sbxm commands that create a local sandbox run on this
machine at once (decision 304); unset, there is no limit and nothing is written. It isn't part of any config hash.

`sandbox_slots = 0` means this PC runs no local sandboxes (decision 353):

- New tasks (`task start`, `task run`, `task fix --pr N`, and `task review --pr N` of a PR with no task yet) run in
  the cloud, whatever `[sandbox] location` says, and `--local` is refused. An implicit cloud run needs no
  `cloud_slots`.
- An existing task keeps the location its record says. A cloud one goes on as before. A local one stays local, so
  `task gates`, `task review` (`--pr` too) and `task resume` of it are refused, with two exceptions: `task gates
  --dry-run` still prints the commands, and `task resume --pr N` of a ready fix that only needs its push still pushes.
- `new`, `open`, `run` (comparisons) and `task ready-check --judge` are refused. `list`, `stop`, `rm` and `task rm`
  keep working, to find and remove old local sandboxes.
- `template build`, `template ls` and `template rm` are refused whatever the slot count, with another message:
  templates are not on `sbx` 0.55 yet (#752).
- `task loop` needs `cloud_slots` and refuses to start without it (decision 354). It skips `run-local` issues, and
  `lathe status` says why.
- A cloud task's host-tier gates run without a slot.
- `doctor` checks each profile's `secrets.services` against the cloud's global secrets instead of the local ones.

- **What holds a slot:** the whole command, from right after its free-space check until it ends, however it ends:
  `task run` (its worker and its review, every target of a list), `task start` (all its workers), `task review`
  (`--pr` too), `task fix --pr`, `task resume`, `task gates` when it makes the worker's sandbox again, `lathe run`
  (its contestants, judge and Jev) and `template build`. A cloud sandbox takes a cloud slot instead (below), and
  `new` and `open` take none.
  A task's **host-tier gates** (`[gates] host`) take it too while they run, since they build on this machine
  (decision 317(5)): a local task's command holds it already, and a cloud task's takes it for the host commands only
  (waiting for a local worker if need be) and gives it back as soon as they end, passed or not. `task gates` with
  `--tier host` takes it before it changes anything (a cloud task's after its cloud slot, never before). No slot at all while `host` is empty or the tier isn't run.
  `task loop` takes it per task, so a command started by hand runs between two of its tasks. A command that already
  holds the slot never waits on itself.
- **Where:** `slot-<k>.json` files in the per-user local data folder, `%LOCALAPPDATA%\sbxm\slots\` on Windows
  (`~/.local/share/sbxm/slots/` on Linux, `~/Library/Application Support/sbxm/slots/` on macOS), shared by every
  base dir and config dir of the user. Each names its holder: process, command line, task and since when.
- **Waiting:** with no free slot, the command waits in line, looking again every 5 s, and prints once (and again when
  the holder changes) `waiting for a sandbox slot: held by <command> (task <id>, process <pid>, since <time>)`.
  Waiting commands start in the order they arrived. `--no-wait` refuses instead (exit 1, naming the holder, creating
  nothing). Ctrl-C while waiting stops the command having created nothing. In `lathe task loop`, a task's wait also
  sees the loop's stop request (`task loop --stop` or a first Ctrl-C): it leaves the line, or gives back the slot it
  just took, creates nothing, keeps the issue's `ready-for-worker` label, and the loop ends `stopped on request`.
- **A gone holder:** a slot whose process is gone (or whose pid now belongs to another process) is taken over at once,
  with one line naming the dead holder.

`cloud_slots = N` in lathe's config (N of 1 or more) does the same for the commands that create a cloud sandbox (issue 599):
`task run`, `task start`, `task review`, `task fix --pr` and `task resume` of a cloud task, and `task gates` when it
makes a cloud task's gone worker sandbox again. Its slots are a pool of their own, in a `cloud-slots` folder next to
`slots` (`%LOCALAPPDATA%\sbxm\cloud-slots\` on Windows), so a cloud command and a local one never wait on each other,
and a cloud command never takes a sandbox slot as well, except for its host-tier gates (above). The slot is taken once the command's inputs are all checked (a
bad flag, base or PR is refused without waiting), and a `task resume --pr N` that only pushes takes none. Everything
else is as above: one slot for the whole command (a cloud `task run`'s worker and reviewer count once), waiting in
line with `waiting for a cloud slot: ...`, `--no-wait`, a loop's stop request, and a gone holder taken over. Unset,
there is no limit and nothing is written; `cloud_slots = 0` is a config error. The count is this machine's: another
machine on the same Docker account isn't counted.

#### The review slots

`[review_slots]` in lathe's config limits how many reviews run on this machine at once per provider (issue 757), so two
tasks reviewing in parallel don't use up one subscription's usage limit (two cloud tasks' codex reviews did, on
2026-12-12):

```toml
[review_slots]   # these are the defaults when the table or a key is unset
openai = 1                 # codex reviewers (a basic pro subscription)
google = 1                 # antigravity reviewers
anthropic = 3              # claude (and pi) reviewers (a large subscription)
```

A change of subscription, credits or budget is an edit of the number. `0`, a negative number, a number above 4294967295 and
any other key are refused when the config is read, naming the key. Not part of any config hash.

- **What counts:** a reviewer run, against the provider of its reviewer harness (claude and pi: `anthropic`, codex:
  `openai`, antigravity: `google`): an issue or spec task's review and every fix round's review (`task run`, `task
  resume`, `task fix --pr`, `task loop`) and `task review --pr N`, all at the start of the reviewer's run. Workers,
  fix-round workers, `task ready-check --judge` and `lathe run`'s judge take none; they stay limited by `sandbox_slots`
  and `cloud_slots`.
- **Waiting:** a review that finds its provider's slots full waits in line like a sandbox slot does (one pool per
  provider, in `review-slots-<provider>` folders next to `slots`), printing `waiting for a review slot: held by ...`,
  with a gone holder taken over, Ctrl-C and a loop's stop request giving up its place: only a review that has to wait
  stops (a stop lets a running task finish, so a review with a free slot runs), and the task is left saved, to be
  continued with `task resume` (the message names the command). This holds for every command `task loop` runs, in its
  own process or as a child. The slot is given back as soon as the reviewer's run ends, whatever it found.
  `--no-wait`, where a command has it, refuses instead, naming the setting, the holder and the command that goes on
  with the task. The count is this machine's: reviews on another machine aren't counted.
- **`lathe status`** shows `review slots: openai 1 of 1, google 0 of 1, anthropic 0 of 3`, and after it
  `; waiting: <task> (<provider>)` for each review waiting for a slot.

### Profiles: `<profiles_dir>/<name>/profile.toml`

Pick one with `--profile <name>` (1–40 lowercase letters, digits and `-`, starting with a letter or digit). Every key
is optional.

```toml
description = "Strict profile"          # for you; not part of the config hash

[network]                               # egress is deny-by-default
allow = ["github.com", "*.githubusercontent.com", "registry.npmjs.org"]
deny = []

[env]                                   # set inside the sandbox
RUST_LOG = "info"

[secrets]                               # must be stored in `sbx` (global service secrets)
services = ["anthropic", "github"]

[instructions]                          # paths relative to this profile's folder
mandatory = "instructions/mandatory.md" # always loaded, in each harness's own file (table above)
reference = "instructions/reference.md" # background material; sbx 0.55 doesn't deliver it (#748)

[[setup.install]]                       # run once when the sandbox is created
command = "apt-get install -y ripgrep"
user = "0"                              # root when unset
description = "install ripgrep"

[skills]
store = "readonly"                      # sbx's shared skills store: "readonly" (default) or "off"

[harness.claude]                        # Claude Code only
home_files = "claude-home"              # folder copied into the sandbox's home directory
managed_settings = "managed-settings.json"
```

Rules sbxm checks when a profile loads (before anything is created):

- Env names are shell identifiers and can't start with `SBXM_` (sbxm sets `SBXM_CONFIG_HASH` and `SBXM_PROFILE` in
  every sandbox). Env values can't contain `${{`.
- Every file or folder path must be relative and stay inside the profile's folder, and must exist. No symlink or
  junction may sit on the way to it, whether the file itself or a folder above it: `instructions.mandatory`,
  `instructions.reference`, `home_files` and `managed_settings` are all checked, and the same applies when these
  keys are set in a project's `sandbox.toml`.
- `instructions.mandatory`, `instructions.reference` and every file under `home_files` must be UTF-8 text and
  can't contain `${{`: kits carry them as text, and `sbx` reads `${{ ... }}` as a kit expression, with no escape
  (decision 365). A home file's name can't contain it either.
- `instructions.reference` doesn't reach the agent on `sbx` 0.55 (#748): sbxm warns when it is set. Put what the
  agent must know in `instructions.mandatory`.
- `skills.store = "readwrite"` is refused: an agent could plant skills that every other sandbox then loads.
- `home_files` must name a subfolder of the profile's (or project's) folder; it can't resolve to that folder
  itself (e.g. `"."` or `""`).
- `home_files` may not contain links anywhere in its tree (in addition to the check above on the way to the
  folder itself), `.claude/settings.json` (the Claude kit replaces it; use `managed_settings`), or
  `.claude/CLAUDE.md` while `instructions.mandatory` is set.
- `managed_settings` must hold a JSON object in Claude Code's settings format, e.g. hooks or permission rules. It's
  written to `/etc/claude-code/managed-settings.json`, which takes precedence over settings the agent can edit. It's
  a strong default, not a lock: the agent has passwordless `sudo` in the Claude image.

### Per-project overrides: `<base_dir>/.sbxm/<project>/sandbox.toml`

Same keys as a profile; paths are relative to that folder. Merged over the profile:

- lists are **appended** (`network.allow`, `network.deny`, `secrets.services`, `setup.install`),
- maps are merged per key, the project winning (`env`),
- single values replace the profile's when set (`skills.store`, instruction files, `home_files`,
  `managed_settings`).

A project can add to what its profile allows, never remove from it.

### Templates: `[template]` in a profile

Not available on `sbx` 0.55 yet: #752

A profile can opt in to prebuilt templates: its sandboxes then start from a saved image that already holds what the
install steps would install, in seconds, instead of running them on every create.

```toml
[template]
strict = true      # default false
allow = []         # required: the hosts a sandbox created from the template may reach
```

- **Which binary:** `sbxm template build|ls|rm` and `lathe template build|ls|rm` do the same, except that only `lathe`
  reads tasks: it warms a template (`--warm`), counts the tasks that use one, and removes one while there are tasks
  (see *Commands*). Without any task, `sbxm` does all but the warming.
- **Build it** with `sbxm template build <profile> [--harness h]`, or warm with
  `lathe template build <profile> [--harness h] --warm <repo>` (see *Commands*). The profile's
  `setup.install` steps and its `[network]` lists are used only while building. A sandbox created from the template
  runs none of the install steps and gets `[template].allow` instead of `network.allow` (plus what its harness's own
  kit allows). Env, instructions, home files and managed settings are applied at every create, so changing them needs
  no rebuild.
- **Every command that creates a sandbox uses it:** `new`, `open` (when it creates or rebuilds), each `lathe task`
  sandbox (worker, reviewer, fix rounds, a resumed worker) and `lathe run`'s contestants and judge. `state.json` and
  `task.json` record the tag a sandbox was created from.
- **When the template can't be used** (none built, its image gone, `sbx` older than 0.55.2, or stale: the profile's
  install steps, build allow list or harness kit changed since the build, or, for a warm template, the workspace's
  lock files differ from the ones it was warmed with), a **strict** profile refuses to create the sandbox, naming the
  `template build` command that fixes it (`lathe`'s when the fix is to warm it again); a non-strict one prints one warning and creates the sandbox with the
  install steps as before. For a task, the lock files are read at the commit its sandbox checks out, from the task's
  own `repo.git` (a PR review: the PR's head). `lathe run` decides once per profile and harness, before anything is
  written.
- **A strict task's template follows `main` by itself (decision 290):** when the lock files of the task's base branch
  (`main`) differ from the ones a strict profile's warm template was warmed with, the task's sandbox is not refused:
  sbxm fetches the base's tip from `origin` into the task's own `repo.git`, runs a warm `template build` from a
  clean checkout of it, and goes on, printing `... rebuilt it from main's tip <commit> (decision 290): <tag>`. It happens at the
  first task sandbox (worker, remade worker or reviewer) that needs the template; a second task needing the same
  rebuild waits for the first build's lock and then uses its template. A line-ending-only difference rebuilds nothing.
  A failed rebuild stops the task, naming `sbxm template build <profile> --warm <a clean checkout of main>`. A template
  is never warmed from a worker's or a PR's own code.
- **A branch that changes the lock files stops, and the crate is handed back (decision 291):** a worker never adds,
  removes or bumps a crate; its prompt says to hand the crate back under "Needs a decision", naming the crate, its
  version and why it's needed. When a task's branch (a worker's commits, or a PR's head) still changes the lock files
  of a strict profile's warm template, the task stops before its gates and before any reviewer sandbox, with
  `... differ from main's: this branch's own commits change them ... Needs a decision: ...` (an issue or spec task's
  message ends with the `task resume` command). The user approves every new crate: it goes onto `main` in a small PR
  of its own, the next task's rebuild picks it up, and the parked task is resumed: lock files that are now the very
  bytes `main` has no longer count as the branch's change. A change is a difference from where the branch left its
  base, so a PR that never touched the lock but is behind a newer `main` lock isn't stopped: `task fix --pr N`
  starts its worker from `main`'s template and the worker merges the base. Any other sandbox of such a branch (its
  reviewer, or a worker sandbox `task resume` makes again) is refused, since a template rebuild wouldn't last: the
  message names `lathe task fix --pr N` for a task with a PR, else `lathe task run --restart --issue N` (or
  `--spec <file>`), never `template build` (issue 424). A lock file that is deleted or over the
  size limit counts as a change. A template rebuild started by a command honors that command's `--ignore-disk`.
- **Not in a project's `sandbox.toml`:** `[template]` there is refused, and a project that adds `setup.install`,
  `network.allow` or `network.deny` can't use the profile's template (strict: refused; otherwise the warning and the
  install steps).
- **Harnesses:** `claude`, `codex` and `pi`. With `antigravity`, a strict profile is refused ("templates are not supported for
  this harness yet") and a non-strict one warns and uses the install steps. A strict `codex` sandbox is created with `--deny-network` for each host the built-in `codex`
  kit adds (GitHub, npm, Ubuntu, Docker) that isn't in `[template].allow`, and is removed again if `sbx` reports the
  kit allowing anything else, or if sbxm can't read its network rules. A `*.<domain>` entry in `[template].allow`
  covers every host under the domain but not the domain itself (`*.github.com` doesn't allow `github.com`). A strict
  `pi` sandbox is created the same way with `--deny-network registry.npmjs.org` unless `[template].allow` names that
  host, and is checked the same way after its creation; it keeps `api.anthropic.com` and `platform.claude.com` (Pi
  refreshes its OAuth token there).
- **Disk:** a template takes 1 to 3 GB on the drive of `sbx`'s state. A build replaces the previous one unless that
  one is in use (for `sbxm`, or can't be told, see *Commands*); `rm`, `task rm` and `task rm --merged` never remove a template; `template rm` does. `doctor` lists
  them all with their total size, kept previous images included. "In use" means recorded in a project's `state.json`
  or a task's `task.json`; a running `lathe run` isn't counted, so don't remove or rebuild a template while a
  comparison run uses it (its later repeats would fail to create).
- **Rebuild an ageing template:** a template is a snapshot of a sandbox at build time, and it can stop working as it
  ages even though nothing in the profile changed. On 2026-10-27 every Claude worker made from a 5-day-old
  `sbxm-dev` template failed to sign in ("OAuth session expired and could not be refreshed") while a plain
  `sbx create claude` sandbox signed in fine; `sbxm template build <profile> --harness <h>` fixed it. If sandboxes
  from a template fail in a way a plain sandbox doesn't, rebuild the template first (see *Troubleshooting*).

### The Jev evaluator: `[eval.jev]` in a run-config

Not available on `sbx` 0.55 yet: #754

Jev, TypeSafe's System One model, is a second evaluator next to the LLM judge. It answers the same rubric with
probabilities instead of a verdict, one contestant at a time (decision 241).

```toml
[eval.jev]
token_command = '/opt/tools/jev-token'   # an absolute path to a helper that prints the token
# token_ref = "op://vault/jev/token"     # or a secret manager reference (op://... or an ARN); exactly one of the two
# model = "jev-1.13.0"                   # default "jev-latest"; pin a version for a fixed comparison series

[[eval.jev.questions]]                   # optional raw questions, shown next to the ranking and never ranked
id = "approach"
kind = "choice"                          # "noul" (yes/no), "choice" or "score"
question = "Which approach did the contestant take?"
options = { refactor = "Restructured the existing code", rewrite = "Replaced it" }  # choice only: 2 to 255, id = description
# levels = ["none", "partial", "full"]   # score only: 2 to 10, worst to best
```

- **sbxm never reads or stores the token, and the sandbox only sees a placeholder.** Where the token itself lives (a
  file your helper reads, a secret manager) is up to your `token_command` or `token_ref`. For each repeat, sbxm asks
  `sbx` for a custom secret scoped to that repeat's evaluator sandbox (`sbx secret set-custom --sandbox
  sbxm-run-<id>-jev-<repeat> --host api.typesafe.ai --env JEV_API_KEY --placeholder sbxm-jev-<id>-<repeat> --command
  <token_command>`), creates the sandbox (a plain shell whose only egress is `api.typesafe.ai`), runs one fixed `curl`
  per call there, then removes the sandbox and the secret, even after an error. `sbx` runs your helper on the host and
  its proxy puts the token into the `Authorization` header to `api.typesafe.ai` only. The helper must sit outside every
  workspace and the temp dir (`sbx` checks it). Store the token behind `--command` or `--ref`, **never with
  `--value`**: `sbx secret ls` shows 12 characters of a `--value` secret.
- **Before anything is written,** `lathe run` refuses an `sbx` older than 0.55.2 (custom secrets are experimental in
  `sbx`), a `token_command` that doesn't exist, and a global custom secret for `JEV_API_KEY` on `api.typesafe.ai`
  (it would make the evaluator's sandbox fail to start; the message names the `sbx secret rm` command). It needs a
  rubric.
- **What Jev sees:** the task, the contestant's final answer and its diff, never the transcript. Each request stays
  under an estimate of 28,000 tokens; a diff that doesn't fit is split per file into several requests, and a single
  file too big for one is cut (`"truncated": true`); an answer so close to the limit that a split's longer heading
  doesn't fit gets one request with the diff cut to what fits instead (also `"truncated": true`). A task or answer too big on its own gets no call and an error
  naming it.
- **What the numbers mean:** a `pass_fail` criterion is Jev's probability that it is satisfied (0 to 1, so it can sit
  between the judge's 0 and 1); a `scale` criterion is Jev's expected level mapped to 0 to 1, with its `confidence`
  recorded and shown but not used in scoring. Chunks of a split diff are averaged by size. Answers vary slightly from
  call to call; use `[run] repeat` to average them out. Each pair's `jev` entry names the model that answered
  (`jev-latest` is answered by a fixed version such as `jev-1.13.0`).
- **The judge's ranking leads.** Jev's ranking (same weights and rules) is printed after it, under its own heading,
  and never blended into one number: disagreement between them is information. Jev becomes the headline only after a
  calibration against your own verdicts.
- **Raw questions** (`[[eval.jev.questions]]`) are asked in the same call as the rubric, for every contestant, and
  never change a ranking. `options` go only with a `choice` and `levels` only with a `score`; question ids are unique
  and can't be a rubric criterion's id. They count toward the 28,000-token estimate like the rubric's (every option's
  description too); one too big on its own gets no call and an error naming it. `run` and `run show` print one line
  per contestant (and repeat) after Jev's ranking, for example `approach: refactor (0.72); tests: yes (0.95); depth:
  partial (1.18 on 0-2, confidence 0.73)`: a choice's pick with its probability, a yes/no's likelier answer with its
  probability, a score's nearest level with its value. Each pair's `jev` entry keeps them under `questions` (a
  choice's whole distribution as `probabilities`, never printed) and lists any Jev left unanswered under
  `unanswered`. Chunks of a split diff are averaged by size; a choice picks the most probable option of the averaged
  distribution.
- **When Jev fails** (token rejected, rate limited after three retries at 2, 4 and 8 seconds, an error answer, a
  timeout), that pair's entry is an `error` and a warning; the run and the judge's scores are unaffected. An error
  keeps only Jev's error type and short message, never the response body, which can echo the whole request.

## Config changes, drift and `--rebuild`

Every sandbox records a hash of what it was built from: harness, profile name, the merged profile and project
settings, the *contents* of referenced files, resources and sbxm's version. A setting that doesn't reach a harness
(e.g. Claude-only settings for a Codex sandbox) isn't part of that harness's hash.

- `sbxm list` shows `changed` when the current config no longer matches, with the command to fix it.
- `sbxm open` refuses a changed sandbox instead of attaching to something built from an old config.
- `sbxm open <project> --harness h --rebuild` recreates it. The workspace is kept, but the agent's **session history in that
  sandbox is lost**. The old sandbox is removed only after the new kits validate.
- `sbxm config show <project> --harness <h>` prints exactly what's hashed, so you can see what changed.
- A sandbox created from a template is compared with the template variant of its config (runtime settings and
  `[template]`), one created with the install steps with the install variant; building or removing a template later
  is never drift. When a non-strict sandbox was created with the install steps and its template is ready now, `open`
  prints a hint naming `open --rebuild`. If it can't tell (an unreadable template record, or `sbx` not answering), it
  warns once with the reason and attaches to the existing sandbox anyway.

## Security model

- Egress is deny-by-default and enforced by `sbx`'s proxy; only `network.allow` hosts (plus what the agent's kit
  needs) are reachable (in the cloud, under an account-wide deny-all; see *Kits and the cloud*). `sbx policy log <sandbox>` shows what was allowed and blocked. Claude's claude.ai account
  connectors, which would get past it through Anthropic's MCP proxy, are off in every Claude sandbox (see *Harnesses*).
- Config only *names* secrets. Values stay in `sbx`, which injects them at the proxy.
- sbxm's metadata sits outside the mounted workspace, so an agent can't widen its own next sandbox.
- sbxm never changes `sbx`'s settings, secrets, skills store or policies. When one of them blocks something, sbxm
  tells you the command to run.
  The one secret it creates is the Jev evaluator's, scoped to its own throwaway sandbox and removed with it.
  The one policy change it makes is in a strict profile's cloud sandbox: a `policy deny` per host outside the
  runtime list, scoped to that one sandbox (see *Running tasks in Docker Cloud Sandboxes*).
- Deleting files needs `rm --purge` plus a confirmation showing the exact paths; links and junctions are refused.

## Checking on a sandbox

**Which sandboxes exist and are they running?**

| Command | Shows |
|---|---|
| `sbxm list` | sbxm's sandboxes with status, config drift and orphans (`--json` for scripts). |
| `sbx ls` | Every sandbox `sbx` knows about, with agent, `running`/`stopped` and workspace. A sandbox that has gone from this list is finished and removed. |
| `lathe task status` | Tasks: stage and status (`interrupted` if `sbxm` died), commits ahead of base, `result.md` and `review.md`, and the recorded risk level (`unknown` with none recorded). |
| `lathe status [--watch]` | A live dashboard over every task: the same stage/status/ahead as `task status`, plus the time (in the current stage, or the total run time of a task that has ended or failed), must-fix findings left, the PR link, where the task runs (`local` or `cloud (<sandbox>)`) and the last `run.log` line. `--watch` redraws every 2 seconds on a terminal; a pipe or a file always gets one printout. Below them, a Comparison runs section (decision 171, issue 91): one row per folder in `<base>/.sbxm/runs/` with the run id, the contestants, pairs saved of total (the `result.json` files against `run.json`'s contestants times repeats), time running (start to `completed_at` for a finished run), `completed_at`, the last `run.log` line, and a `sandbox gone` flag for a running wave's unsaved pair whose sandbox `sbx ls` no longer lists (`sandbox unknown` if that call fails). A folder that can't be read as a run is a `malformed:` row; no runs says so. Between the running cloud sandboxes and the runs, a Sandboxes section (issue 92): every local sandbox `sbx ls --json` lists (`SANDBOX`, `OWNER`, `STATE`, `AGE`). The owner is `project <name>` when a project's `state.json` names the sandbox, else `task <id>` for a `sbxm-task-<id>-…` name whose task folder has a `task.json`, else `run <id>` for a `sbxm-run-<id>-<contestant>-<repeat>`, `sbxm-run-<id>-judge-<repeat>` or `sbxm-run-<id>-jev-<repeat>` name whose run folder exists, else `orphan` (any other name, an `sbxm-` one included). The age is now minus the sandbox's `created_at`, `-` when `sbx` doesn't report one. No local sandboxes says so, and a list that can't be read is one line; `status` still exits 0. The comparison runs read the same list, so a frame asks `sbx ls` once. Last, a disk footer: the free space on the drive of `base_dir` and on the drive of `sbx`'s sandbox state (`sandbox_state_dir`, else `%LOCALAPPDATA%\DockerSandboxes` on Windows; the same drives decision 194 checks), one line when both are on the same drive, with `warning, … is under min_free_disk …` when a drive has less than `min_free_disk` free (the verdict comes before the path, so a narrow terminal cuts the path, not the warning) (exactly `min_free_disk` doesn't warn; `"0"` never warns). A drive whose free space can't be read is a note on its line, and a platform where sbxm doesn't know the state folder (anything but Windows, without `sandbox_state_dir`) says so. |

Sandbox names are `sbxm-<project>-<harness>`. A task's are `sbxm-task-issue-<n>-<harness>` for its worker and
`sbxm-task-<id>-review-<harness>` for a reviewer (`<id>` is `issue-<n>` or `pr-<n>`). No sandbox name sbxm makes
is longer than 63 characters (issue 556): a longer one (a long spec task's, say) keeps its start and its role
(`-claude`, `-review-codex`) and shortens the id to its leading part, its own hash or number (a spec id's `-0b24b8`)
and a 6-digit hash of the whole id (12 digits for an id with no hash of its own), and `task.json` records the name
used. When `sbx create` fails, the error carries what `sbx` said on stderr (masked, its last 2000 bytes), and so does `run.log`
when the task's folder outlives the failure (a new task's first create that fails takes its folder with it).

**What is it doing right now?**

- `sbx exec <sandbox> bash -c 'ps aux'` runs a command inside it (this starts a stopped sandbox). Attach to the agent
  with `sbx run --name <sandbox>`.
- `sbx policy log <sandbox>` lists the hosts the sandbox reached and the ones the proxy blocked. A host under
  *Blocked requests* needs adding to `network.allow` (see *Troubleshooting*).
- Inside the sandbox, `/var/log/sbx-kit-startup.log` has the kit's startup commands. The profile's `setup.install`
  steps run when the sandbox is created and print as `✓`/`✗` lines; the `sbxm-dev` profile's take about two and a half
  minutes (mostly `just`, which is compiled).
- `sbxm config show <project> --harness <h> --kits` prints exactly what was applied, and `sbxm config profiles-dir`
  prints the folder profiles are read from.

**A task: which file changes when**

A task's files are in `<base_dir>\.sbxm\tasks\<id>\` (`<id>` is `issue-<n>`, `pr-<n>`, `spec-<name>-<hash>` for a
spec task or `fix-<PR>-<hash>` for a fix task, as `lathe task status` names them); a local task's code clone is
`<base_dir>\tasks\<id>\` (see [Working on issues with `lathe task`](#working-on-issues-with-sbxm-task)), and a cloud
task's is in its cloud sandbox. `lathe task status` shows the stage; `lathe status --watch` (or `just status --watch`)
shows every task at once, and `lathe task logs --issue N` (or `just logs --issue N`) prints one task's `run.log`.
Follow a file live with `Get-Content <file> -Tail 20 -Wait`.

| File | Written while | Meaning |
|---|---|---|
| `task.json` | every stage change | The record: stage, status, gate results, sandbox names, notes. It exists from the start of `task start`, before the sandbox is ready. |
| `run.log` | every `lathe task` command that names or starts the task, except the read-only ones (`task status`, `task logs`, `task gates --dry-run`; issue 576) | A copy of what the command printed (screen output and warnings), each line stamped with the time and the task's stage (`-` before it has one), under a header per invocation: the command line, the `sbxm` executable and its SHA-256, the commit if the build knows it, and the process id. A command that fails still gets its header and its final error, worded exactly as shown on screen, even if nothing else was printed first (`task start`/`task run --restart`'s cancellation refusal counts as this final error too). An interactive confirmation's own question (the `[y/N]` prompt) is not copied, since it is asked straight on the terminal, outside the command's normal output. It holds the output of each `sbx create` and `sbx rm` of the task's own sandboxes (the image pull and sandbox setup lines, issue 114), line by line as it comes, and only in that task's log, so tasks running at once never mix their lines; the screen shows the same plain lines, without `sbx`'s live display (spinners, redraws). A `sbx rm`'s stderr stays off the screen and so out of the log; its error says it. `task rm` (with `--merged` too) logs its removals there as well, so a removal that fails leaves its lines in the task's kept log. A command with no task log (`sbxm new`, `sbxm rm`, `lathe run`) shows these lines on the screen only. Values that look like API keys or tokens (`sk-…`, `ghp_…`, `github_pat_…`, `AIza…`) are masked in it. Each line is written the moment it is printed, stamped then (issue 538), so `task logs` follows a running task: a line when each phase starts, as it starts (`<id>: worker started (<harness>, <model>)`, `<id>: gates started`, `<id>: review round <n> started (<harness>, <model>)`, `<id>: fix round <n> started`), next to the lines each phase prints when it ends; each review round's line ends with the path of that round's findings file (`<id>: review round 1 by codex (default model): 2 must-fix finding(s) — <base_dir>\.sbxm\tasks\<id>\review-1.md`). `task rm` deletes it with the task. A `run.log` an earlier invocation already started still gets a fresh header on this invocation's first write to it, so a second invocation's lines are never left trailing after someone else's header. Writing to it is best-effort: if `run.log` cannot be appended to (for example, the folder became read-only), the command still runs and prints normally, but prints one `warning: cannot write <path>: <cause>` line to the screen the first time that happens, not once per line. If the log cannot be opened in the first place (a broken global config, an unreadable `sbxm` executable), the command still runs and prints its own error normally, but also prints one `warning: cannot open the task log …` line naming the cause, so the missing provenance isn't silently dropped. A command with no task to log into (`task init`, `file-findings --file`) stays silent; there is nothing to warn about. |
| `gates.log` | the gates run | Each gate command with its exit code and the end of its output (the last 8 KiB, secret-looking values masked as in `run.log`). A gate stopped at its time limit keeps what it printed before it, under its `timed out` line, or says `(no output before the timeout)` (issue 471). A failure here marks the task `gates-failed` and stops it. |
| `transcripts\` | each agent run ends | The worker's, fix round's and reviewer's session transcripts, copied out before a sandbox is removed. |
| `result.md` | the worker ends | What the worker wrote about its change (copied from its clone). |
| `review-<round>.md`, `review.md` | a review ends | The reviewer's findings; `review.md` is the latest. Each saved file starts with a `Reviewer: <harness> (<model>)` line sbxm adds, then the reviewer's own text, which starts with `Must-fix findings: <n>` then `Risk: low\|medium\|high`. |

A review normally takes 6 to 12 minutes after its sandbox has started. The command's own output says which stage it is
in (gates, `review round 1`).

**Cleaning up.** Each sandbox that builds the project keeps its own `target\`, which is 3 to 4 GB. `sbxm rm <project>
--purge` removes every sandbox of a project and its workspace (asks first); `lathe task rm --issue <n>` does it
for a task. Check `sbx ls` for stopped leftovers.

## Troubleshooting

- **Start with `sbxm doctor`.** Each failure says what's wrong and how to fix it.
- **Where and with what to run a hint's command** (issue 574): an error or hint that names a command (at a line's
  start, after `next: `, or in backticks) names it by the full path of the executable that printed it, quoted for this
  platform's shell (`& 'H:\sbxm-e2e\lathe-a4571ff.exe' task resume --issue 468` in PowerShell on Windows,
  `'/path/to/lathe' task resume --issue 468` in sh elsewhere), and the first one is followed at once by the lines to run
  first: `cd` into the directory the command ran in (`cd -LiteralPath` in PowerShell; for a `task` command, the repo
  root whose `sbxm-task.toml` it read) and, when `SBXM_CONFIG_DIR` is set, the line that sets it as it was (`lathe` adds one for `LATHE_CONFIG_DIR` when that is set; a relative value, when the `cd` goes to another directory
  than the command ran in, as the absolute folder it meant there, so the lines load the same config; issue 589); `lathe
  status --watch` repeats them in every frame with a hint. Only local output does this (the screen and `run.log`, whose
  `next:` lines `lathe status` then shows as written); what sbxm posts to GitHub and the loop's toasts keep the bare
  `sbxm`, and so does `--json` output. Stored content is shown as stored: `run show` and `lathe run` print the
  contestants' answers and patches unchanged, `task logs` prints a `run.log` as it was written, and `lathe status` its
  titles and LOG column. A `task` command run where there is no `sbxm-task.toml` says so, and names the
  directory a task was started from when its `task.json` records one.
- **`sbx` says `try: sbx login` although you are logged in:** the drive `sbx` keeps its sandboxes on may be full.
  `sbxm doctor` shows its free space; remove sandboxes you no longer need (`sbxm rm`, `lathe task rm`).
- **`sbx create` fails with `failed to run sandbox container`:** check the workspace isn't on a drive `sbx` can't
  mount (on the development machine, anything on `C:`), or under `%TEMP%`/`AppData`.
- **A host is blocked:** add it to `network.allow`, then `sbxm open <project> --harness h --rebuild`.
- **`secret '…' (secrets.services) is not stored in sbx`:** `sbx secret set <service>`, or `sbx setup` to import it
  from your environment.
- **Pi answers `401`:** approve the credential binding (see *Harnesses*).
- **`sandbox … exists but sbxm has no state for it`:** it wasn't created by sbxm here; remove it with `sbx rm` (this
  deletes its session history) and run `sbxm open` again.
- **A profile change isn't taking effect:** sbxm reads the copy in `profiles_dir`, not the one in the repo. Run
  `just deploy-profiles` (it refuses to write if `config.toml` is invalid), then rebuild the sandbox.
- **`git` fails with `Permission denied` on Windows (`.git/config`, `.git/objects/…`):** antivirus or the file indexer
  briefly holds a file git just created. It passes by itself, so run the command again.
- **A worker fails at once with "OAuth session expired and could not be refreshed"** (`lathe task` reports it as
  "claude reported an error: OAuth session expired…", the first 300 characters of its transcript's `result`): first refresh the stored login (`sbx setup`
  for Claude). Then test a plain sandbox: `sbx create --name auth-check claude <empty dir>`, `sbx exec auth-check
  claude -p pong`, `sbx rm auth-check -f`. If the plain one answers and the task's still fails, the profile's
  template has aged: run `sbxm template build <profile> --harness <h>` (about 15 minutes warm), then start the task
  again. A fresh task is needed, not `task resume`: resume reuses the sandbox that can't sign in.
- **`sbx exec`/`sbx run` print `context deadline exceeded` after the sandbox was created:** the sandbox exists; only
  the attach step timed out in a non-interactive shell. Check `sbx ls`.

## Development

`just check` runs formatting, lints, the Rust tests and the script (Pester) tests, with no Docker needed;
`just real-test` runs the tests against the real `sbx`. The repo is a Cargo workspace: `lathe/` builds a second
binary, `lathe`, the software factory (`task`, `run`, `status`, and `template` with the task check), which uses
`sbxm` as its library and reads `sbxm`'s config (milestone 7, in progress). See [The `justfile`](#the-justfile) for every recipe. Design decisions are numbered, one file each, in `sdlc/decisions/`, the current milestone plan is named in `docs/project.md`, and
`AGENTS.md` describes the code layout and workflow for coding agents.

### Working on issues with `lathe task`

`lathe task` hands GitHub issues to worker agents, one sbxm sandbox per issue, checks and reviews their work, and
opens the PR. The host picks the issues, so no two workers get the same one: it skips questions, issues whose
**Depends on** issues are still open, and issues **Related** to one that already has a task. The sandbox has no
GitHub access; the agent commits locally and writes `.sbxm-task/result.md`, and `lathe` collects the commits through
a verified `git bundle` into its own repo (`<base_dir>\.sbxm\tasks\<id>\repo.git`), onto a separate ref for the
agent's own commits; before gates, review or finish see them, `lathe` rewrites every one of those commits onto the
delivered branch with any closing reference or mention neutralised, rebuilding them unsigned; a commit over 1 MiB
(header plus message) is refused instead, so ask the agent for a shorter message. Only `lathe` pushes.
The table in [Commands](#commands) lists every `task` command and flag.

A worker never reviews its own change. `task review` first runs the **gates** (`cargo fmt --check`, clippy and
`cargo test` in the worker's sandbox by default, plus any host commands you list), then a fresh reviewer in its own
sandbox, on its own clone so it can't change the branch, writes `review.md`. The reviewer's harness differs from the
worker's by default (Codex when the worker is Claude), so it doesn't share the worker's blind spots. If the review
has must-fix findings, the worker gets a round to fix them and the gates run again, as many times as `[worker]
fix_rounds` allows (default 3; a gate failure spends a round too). Each round after the first reviews only the
commits made since the last one, told which findings the previous round raised and asked to mark each finding as
repeating one of them or new; once one of those finds nothing, one more review of every commit confirms it before
the task is `ready`. If the same must-fix finding, in the same file, keeps coming back after a fix round, the task
stops at once instead of spending the rest of the round budget on it. Whatever is still open once it stops goes into
the PR description, and `task finish` opens that PR as a draft (the task's `stopped` field says why, `rounds-exhausted`
or `repeat-finding`; a task left with must-fix findings is a draft too); nothing is filed as
an issue unless you run `task file-findings`. To keep going instead, `task resume --issue <n> --rounds 1` gives a
stopped task one more fix round (a `repeat-finding` stop with rounds left needs no `--rounds`).

A fix round is a fresh agent session by default. With `[fix] resume = true` in `sbxm-task.toml`, a Claude worker's
fix rounds continue its own session instead (`claude -p --resume <session>`, decision 285), given the same fix
prompt: after each run of the worker, while its sandbox is still there, the session's file is copied out of
`~/.claude/projects/` into the task's folder as `worker-session.jsonl` (the session's id goes in `task.json`), so it
survives the sandbox's removal, and before a fix round it is put back under the clone's own project folder. A
session that can't be kept or resumed (none found, empty, over 64 MiB, or unknown to the CLI, which says `No
conversation found`) makes that round run fresh as before, with a line saying why (in `run.log` too); it never fails
the task. Other harnesses always run fresh. `task rm --merged` doesn't archive the session file.

A worker's sandbox holds a lot of disk (a Rust build is 15-20 GiB), so a local task removes it as soon as the phase
that uses it ends: after the worker and its gates, and after each fix round and its gates, whatever the outcome,
and always before a reviewer's sandbox is created. `task.json`'s `sandboxes` list records each one's `removed_at`.
The clone stays in the task's workspace, so its files can still be read; uncommitted changes in it are named in one
line before the removal. A removal that fails is a warning, not a task failure. The next phase that needs the
sandbox (the gates before a review, a fix round, `task gates`, `task resume`) makes it again from the recorded
profile, and that phase removes it again when it ends. A cloud task keeps its worker sandbox through the automatic
run, as before.

Every change to sbxm goes through a PR, including ones not made by workers, and gets the same review:
`task review --pr <n>` fetches the PR's head, runs the gates in the reviewer's sandbox, and posts the review as a
comment on the PR. There's no fix round; the author fixes the findings and runs it again, in place: the earlier
round's review stays in the task folder, the gates run again for the new commits, and the reviewer gets every
earlier round as context, opening its comment with the status of each earlier finding (fixed, still open, or
deferred to an issue). An unchanged head refuses, naming the commit and the `--force` command to review it again
anyway. A PR review that failed or was cut off (a failed preparation, a crash during the gates or the review) is
recovered the same way: run `task review --pr <n>` again, no `task rm` needed; it fetches the head again, removes
what the interrupted run left and runs the gates and the reviewer as the next round. PRs from forks are refused, because the code would run on your machine. A PR that `task finish` opened
already has its review: the in-task review, posted as a comment naming the reviewed commit, so `task review --pr`
refuses that head (`--force` reviews it anyway) and only a later commit needs it.
Either way the reviewed commit gets an `sbxm/review` commit status (`success` with 0 must-fix,
`failure` otherwise), which a ruleset can require, so GitHub merges only a commit a review covered.

One-time setup:
- `just deploy-profiles` copies `profiles/sbxm-dev` into your `profiles_dir` (again after the profile changes). It
  installs Rust and a C toolchain with `pkg-config` and the OpenSSL headers (`openssl-sys` needs them), allows
  crates.io and `cdn.pyke.io` (the ONNX Runtime download of the `fastembed` build), and needs the `anthropic` secret;
  a Codex reviewer also needs `openai` (`sbx secret ls`). It also installs PowerShell, Pester and `just`, pinned to the
  host's versions (decision 302), so a sandbox can run `just script-test`. On `sbx` 0.55 there are no templates, so
  every sandbox runs these install steps when it is created, which takes several minutes (decision 369). This repo's
  `sbxm-task.toml` has a gate that runs the script tests on every task, whatever the change touches (issue 455). A worker should not install software itself: what a build needs belongs in the
  profile's `setup.install`, or a clean sandbox (such as a PR review's) fails where the worker's passed.
- `lathe task init` writes `sbxm-task.toml` in the repo's root: the worker, reviewer, profile, gates and time limits.
- `[risk]` in `sbxm-task.toml` adds to the risk assessment's built-in path-rule floor (decision 176(d)): `medium =
  [...]` and `high = [...]` list patterns (matched case-insensitively against a changed path); `replace = true`
  drops the built-in defaults instead of adding to them. Put this repo's own sensitive paths (e.g. `src/git.rs`,
  `.sbxm-task/`) at `high` here.
- `gh auth status` must show you logged in, and git must be able to clone and push without a prompt: run
  `gh auth setup-git` once. `sbxm` never lets a credential prompt hang; it fails and names that command.
- A `gh` call that only reads (issue and PR lists and views, checks, statuses) and fails with a network error (a TLS
  handshake timeout, a connection reset, an HTTP 502, 503 or 504...) is tried again up to 3 times, after 5, 15 and
  45 s, each retry a warning line; then it fails, saying it was a network error (issue 639). An auth error fails at
  once, and a write (a push, a PR, a comment, a label, a status, a merge) is never tried again.

```powershell
lathe task start --workers 2     # pick up to 2 issues, one sandbox each, wait for the workers
lathe task status                # stage, status, commits ahead of base, result and review present
lathe task review --issue 1      # gates, independent review, fix rounds up to the budget
lathe task finish --issue 1      # push issue-1 and open a PR with "Fixes #1", the result and the review
                                # (an issue of an open PR: push to that PR's branch and comment on it)
lathe task rm --issue 1          # after merging: the sandboxes, clones and record (asks first)
lathe task review --pr 12        # review any open PR of this repo and comment the result on it
                                # (refused for a head the in-task review covered; --force overrides)
lathe task fix --pr 12           # merge main into PR 12 and fix the must-fix findings of your latest review
                                # in a sandbox, then push onto its branch (a fast-forward), post the new review
lathe task fix --pr 12 --check-run 123456   # the same from failed run 123456's log instead of a review
lathe task run --issue 1         # start and review in one go, stopping before finish
lathe task run --spec idea.md    # the same, for a spec task; no GitHub call anywhere
lathe task run --issue 210 --issue 202 --spec sdlc/specs/x.md   # a list, run one after another
lathe task loop --cap 5          # the ready-for-worker queue, task after task, each to its PR
lathe task resume --issue 1      # continue a failed or interrupted task where it stopped
lathe task resume --issue 1 --rounds 2   # two more fix rounds for a task that stopped ready
lathe task resume --issue 1 --rounds 1 --should-fix   # one round on a clean task's S-sized should-fix findings
```

Workers run for up to 2 hours and reviewers for 45 minutes by default (`--time-limit`, `--reviewer-time-limit` or
`sbxm-task.toml`). Each task keeps `task.json` (its stage, status, gate results, the sandbox names, and for an issue
task the fix round used so far, the round budget and why it stopped if it did), `gates.log`, `issue.md`, `result.md`,
`review-<round>.md` (`review.md` is the latest), `outcome.json` (how its last `task run`, `resume`, `fix` or `review` ended) and the transcripts under `<base_dir>\.sbxm\tasks\<id>\`; the clones
are `<base_dir>\tasks\<id>`, `<id>-review` and `<id>-gates`. A task killed halfway shows as `interrupted` in
`task status`; `task resume --issue <n>` continues it from that stage, keeping its clone and commits (it also
retries a stage that failed), and `task start --restart --issue <n>` (after the same confirmation as `task rm`)
starts it over instead.

One command changes a task at a time (issue 58): `task start`, `run`, `gates`, `review`, `fix`, `resume`, `finish`
and `rm` (with `--restart` and `--merged`) hold the task's lock, `<base_dir>\.sbxm\tasks\<id>\lock.json`, from before
they read `task.json` until their last write. A second one on the same task stops at once, changing nothing: `task
issue-1 is in use by another sbxm command (process 4242, started 2026-11-02T10:00:00Z); wait for it to finish, then
run this command again` (`task rm --merged` lists such a task as left alone with that reason). A lock whose process
is gone (killed, or its pid reused by another process) is taken over by the next command. `task status`, `task
logs` and `lathe status` only read, so they never take the lock and are never blocked by it.

Every task, issue and PR sbxm names comes with a short title (issue 246): the issue's or PR's title from GitHub, saved
in `task.json` when the task is prepared, or for a spec task its first `# ` heading (the file name without one), the
same as its PR's title. `lathe status` (its Tasks, Sandboxes and Loop sections), `task status`, the `task run` list
summary, the `task rm --merged` listing, `task logs` and `task loop`'s lines and log rows show it as `#41: <title>`
heading a line or cell, or `PR #9 (<title>)` inside a sentence; a `next:` hint ends with it as a shell comment
(`next: lathe task finish --issue 41  # #41: <title>`), so the line still runs when copied whole. None of them calls
GitHub for it. A PR task reviewed again (`task review --pr N`) takes the PR's current title from the read it already
makes; a failed read keeps the stored one. A PR `task loop` names is titled from the task record that opened it, and
shows its number alone once that record is gone, as does a record without a title.

Sandbox setup takes about 1 minute per sandbox (apt 44 s, rustup 13 s, measured 2026-10-11). `base_dir` only moves the
workspace: each sandbox's own disk lives in the folder `sbx` keeps its state in, on the system drive, and `sbx` has no
setting to move it (a junction to a bigger drive was tried and failed for the `claude` agent; see [`docs/workflow.md`](docs/workflow.md)).
Budget about 7 GB for a fresh sandbox and much more once a large build runs in it: the disk image
is up to 20 GB for `/` plus a 10 GB Docker volume, and the debug builds of the gates (`check`, `clippy`, `test`
share one target folder) reached 17 GB for a crate that pulls in `fastembed`. A full disk shows up as a gate that
fails with exit 101 and no failing test, so keep over 10 GB free before starting a sandbox and run one at a time
unless 25 GB or more is free. `CARGO_PROFILE_DEV_DEBUG=0` in the `[gates]` commands drops debug info and should
shrink the builds (its effect on this repo's builds was not measured).
Deleting files inside a sandbox does not return space to the host; removing the sandbox (`task rm`) does.
`sbxm doctor` checks the free space of both the base dir and the drive `sbx` keeps its sandboxes on, and the commands
that create a sandbox refuse under `min_free_disk` (see *The sandbox drive*).

#### Running tasks in Docker Cloud Sandboxes

A repo can run its `lathe task` sandboxes, workers and reviewers, in Docker Cloud Sandboxes (`sbx --cloud`) instead
of on this machine (milestone 4, decisions 252-265). `lathe run`, `new` and `open` always run here.

```toml
# sbxm-task.toml
[sandbox]
profile = "sbxm-dev"
location = "cloud"   # or "local", the default when the key is absent
```

Any other value is an error naming the file (`` `remote`, expected `local` or `cloud` ``). `--cloud` or `--local`
overrides the key for one command, and only the commands that start a task take them: `task start`, `task run` (for
every task of a list) and `task review --pr N`. The task records its location in `task.json` (`"location":
"cloud"`; a record without it is local), and every later command (`task review --issue/--spec`, `task resume`, `task
gates`, `task finish`, `task rm`, `task status`) uses the recorded location, whatever the key says by then. sbxm
never falls back to a local sandbox by itself.

What changes in the cloud:
- **No mount.** Each sandbox is created by `sbx --cloud create` with the profile's two kits, the allow list as
  `--allow-network` (see *Kits and the cloud*), a `--ttl` of at most 24 hours and `--on-timeout delete`. The task branch goes in as a `git bundle` made from the task's `repo.git`, copied in with
  `sbx --cloud cp` and cloned under `$HOME/work/<id>` (the path is recorded in `task.json`); the prompt files go in
  the same way. `result.md`, `review.md` and the bundle of the agent's commits come out by `cp` into a fresh host
  staging folder, each checked to be one regular file under its size cap before it is read, and the bundle is
  verified before it is fetched, as locally. Host-tier gates are unchanged. Build under `$HOME` in your gates, never
  `/tmp` (see [`docs/workflow.md`](docs/workflow.md)).
- **No templates.** Not available on `sbx` 0.55 yet: #752

  A profile with `[template]` is built from its kits in the cloud, with one line saying cloud
  templates aren't used.
- **A strict profile.** Not available on `sbx` 0.55 yet: #752

  A strict profile (`strict = true`) is created with its build allow list so its install steps run; then, before
  any agent runs, sbxm denies in that one sandbox (`sbx --cloud policy deny network --sandbox <name> <host>`) every
  allowed host outside the runtime list: the harness's provider hosts (for `claude` `api.anthropic.com`,
  `claude.ai` and `console.anthropic.com`; for `codex` its OpenAI hosts) plus `[template].allow`. The denied hosts go
  to the task's `run.log` (`strict cloud sandbox <name>: sbxm denied <hosts>`). It then reads `sbx --cloud policy ls`
  again: a host still allowed outside the runtime list, or a list it can't read, removes the sandbox (then its scoped
  secrets) and refuses, naming the host. This holds for worker, reviewer and fix-round sandboxes alike. A strict
  profile with a harness other than `claude` or `codex` is refused before anything is created.
- **A strict sandbox is warmed up before the deny (issue 560).** Not available on `sbx` 0.55 yet: #752

  A cloud sandbox has no warm template, so its
  caches are empty. Before denying, while the build hosts are still allowed, sbxm checks the clone out at the task's
  base commit, detached, and runs the same warm-up as `lathe template build --warm`: the repo's `[warm]` commands, else,
  for a base with a `Cargo.toml`, `cargo fetch --locked`, `cargo clippy --all-targets --locked` and `cargo test
  --no-run --locked` in `CARGO_PROFILE_DEV_DEBUG=0 CARGO_TARGET_DIR=$HOME/target`. A repo with neither gets no warm-up.
  Only after the deny and its check is the task's branch checked out and the agent started, so only the base is built
  while the build hosts are allowed; a branch that changes `Cargo.lock` can't fetch its new crates, as locally. A fix
  round in the kept worker sandbox isn't warmed again. A step that fails, or a warm-up past 20 minutes (enforced
  inside the sandbox), fails the task before any agent runs: the sandbox is removed, then its scoped secrets, and the
  error names the step (or says `warm-up timed out after 20m`) with the last 40 lines of its output, which go to
  `run.log`. A task whose first start fails this way keeps its folder, `prepared/failed`. There is no automatic
  retry: `task resume` makes the sandbox afresh.
- **Secrets.** The provider logins stay global in the cloud: `sbx secret set anthropic --oauth --cloud` and `sbx
  secret set openai --oauth --cloud`. Their values never enter a sandbox. No other secret has a value source in the
  cloud yet, so a profile whose `secrets.services` names anything else is refused for a cloud task.
- **A billable shape.** A cloud sandbox comes in five shapes only, picked by `--cpus` and `--memory`: micro (1 CPU,
  2 GiB), small (2, 4 GiB), medium (4, 8 GiB), large (8, 16 GiB) and xl (16, 32 GiB). `[sandbox] cloud_shape =
  "large"` in `sbxm-task.toml` sizes every cloud sandbox of a task, worker, reviewer and fix rounds, whatever
  `[resources]` and `[sandbox] cpus / memory` say (those keep sizing local sandboxes). The name is matched in any
  case (`Large` is large); any other value, or an empty one, is an error when the file loads, naming the five. Without
  the key, the local CPUs and memory (`[sandbox] cpus / memory`, else the global `[resources]`) are used when they are
  exactly one of the five (`8192m` and `8g` are both medium); otherwise the task is refused before anything is
  written or created: `8 CPUs / 4g isn't a cloud shape; set [sandbox] cloud_shape in sbxm-task.toml to micro, small,
  medium, large or xl`. `task.json` records the CPUs and memory the worker's sandbox was created with, so `task
  resume` and a fix round make it again with those, not with what the key says by then.
- **No free-disk check.** The `min_free_disk` check of the sandbox drive is skipped for a cloud task.
- **`task start --workers N`** works as it does locally.

**Before anything is written**, a cloud command (`task start`, `task run`, `task review`, `task resume`, and `task
gates` when it has to make the worker sandbox again) checks the harness and profile of each cloud sandbox it may
create in this order, and refuses at the first failure, naming the fix and ending with "or run it here with
`--local`":

| Refused when | The message names |
|---|---|
| `sbx` is older than 0.55.2 | the version found and 0.55.2: upgrade `sbx` |
| the cloud doesn't answer `sbx --cloud ls --json` (not logged in, for example) | `sbx login` |
| the harness's provider login can't be stored in the cloud (only `anthropic` and `openai` can, so a `pi` or `antigravity` harness is refused) | a `claude` or `codex` harness |
| a profile secret with no cloud value source: any `secrets.services` entry other than `anthropic` or `openai` | the secret and the profile: take it out of the profile |
| a provider login the task needs is missing in the cloud: the harness's own, or any provider the profile names (a `codex` worker whose profile names `anthropic` needs both) | `sbx secret set <provider> --oauth --cloud` |

`task run` checks the reviewer's sandbox too before the worker starts, and a review that may still run a fix round
also checks
what making the worker sandbox again would need (its recorded profile, a committer identity in git's `user.name` and
`user.email`, its TTL). A failure of the cloud in the middle of a task (`sbx --cloud` not answering, an `exec`
stream error without `timeout -v`'s lines) stops the task the way `sbx` not answering does locally, and `task resume`
continues it in the cloud. A stream error after `timeout -v`'s lines is a timeout, as locally.

**Lifetimes.** Every cloud sandbox has a TTL, rounded up to whole minutes and capped at 24 hours, the longest `sbx`
takes (the create line then says so; the task's own time limits still apply):
- the worker sandbox: `[worker] time_limit` + every `[gates] sandbox` command's timeout + `fix_rounds` x
  (`[reviewer] time_limit` + `[worker] time_limit` + every sandbox gate's timeout) + 30 minutes (14h45m with the
  defaults and three gates), where `fix_rounds` is the task's own budget: the config's at its start, or after a
  `task resume --rounds N` the rounds already used plus N (a `--rounds` whose TTL doesn't add up is refused before anything changes), never what
  `sbxm-task.toml` says later. It lives through the task's automatic run (worker, sandbox gates, review rounds, fix
  rounds) and is removed when the task stops, `ready` or stopped for any reason, so nothing is billed while the task
  waits for you. The one exception is a task the loop holds before its review: its worker sandbox is only stopped,
  and kept until the task is released;
- a reviewer sandbox: `[reviewer] time_limit` + 30 minutes (1h15m by default), one per review round, removed after it.

A removal that `sbx` answers with "temporarily unavailable" is retried after 5, 10 and 20 seconds; a sandbox already
gone counts as removed, and one that still can't be removed is a warning naming `sbx --cloud rm <name> -f`.
`task.json` keeps a `sandboxes` list, one entry per cloud sandbox (`name`, `role` `worker`/`reviewer`/`fix`,
`location`, `created_at`, `ttl_s`, `removed_at`, null while it exists or when its removal failed), saved once its
create has returned, and `run.log` a line at each create (`cloud sandbox <name> created (<role>, TTL <ttl>)`) and
each removal (`cloud sandbox <name> removed`). **sbxm never deletes what it can't prove it made (decision 268):** a
cloud sandbox is the task's own only when its create returned success and its entry was saved. Before any cloud
create (the worker at the start, each reviewer, a worker made again) sbxm checks `sbx --cloud ls` and refuses a name
already there, before any secret is scoped to it (`cloud sandbox <name> already exists and isn't one this task
made; remove it with sbx --cloud rm <name> -f if it is nobody's`), so its secret values never go to a name another
caller holds; a worker sandbox still listed after the task removed its own is refused the same way instead of being
reused. That check is not ownership: names are deterministic (`sbxm-task-<id>-<harness>`), and another caller can
make the name between the check and the create. So `task.json` records the create as started (`creating`) before its
secrets are set and the create asked for, and clears it once the create returns. A `lathe` killed in between leaves
an **ambiguous create**: sbxm can't tell whether the cloud made that sandbox for this task or someone else made one
of the same name. Every recovery and removal path (`task resume`, `task finish`, `task rm`, `--restart`, `task rm
--merged`) then leaves that sandbox and every secret scoped to its name alone, and refuses to delete or archive the
task (`task finish` publishes and warns), naming the sandbox and the commands: look with `sbx --cloud ls` and `sbx
--cloud secret ls`, and if it is the task's, remove it with `sbx --cloud rm <name> -f` and each secret with `sbx
--cloud secret rm <service> --sandbox <name> -f`. Then tell sbxm it's handled: `task rm ... --forget-ambiguous` (or
`task rm --merged --forget-ambiguous`) drops it from `task.json` without any cloud call for it, before anything is
removed or archived, then removes the rest; if that removal stops part way, a plain `task rm` finishes it. `task resume ... --forget-ambiguous` drops it and resumes (a sandbox of that name still there is then refused like
any other name the task didn't find free). `task gates`, `task review` and a fix round refuse before using its sandbox
too, with no cloud call. A PR task can't be resumed: run `task rm --pr N --forget-ambiguous`, then `task review --pr
N`. The TTL deletes an ambiguous sandbox only while it runs: a
stopped one never expires and stays until you remove it (see **Cost** below for finding it). A create that
returned an error takes back the secrets it set and stops the task, so nothing of that name is removed later. Add up
the entries for a task's sandbox hours: `task rm --merged` archives them with `task.json` and `run.log`, a plain
`task rm` deletes them with the folder.

The other commands of a cloud task:
- `task review --issue/--spec`: a reviewer sandbox per round in the cloud; a fix round runs in the task's worker
  sandbox, made again from a bundle of the branch if it is gone.
- `task review --pr N --cloud`: the PR's head goes in as a bundle from `repo.git`.
- `task resume`: always in the cloud. The preflight runs again first; a worker sandbox that is gone (its TTL ran
  out, a failure) is made again from the recorded profile and a bundle of the branch.
- `task gates --issue N`: runs the sandbox tier in the worker sandbox at the recorded clone; a sandbox that is gone
  is made again first and removed when the gates end.
- `task finish`: host-side only (`repo.git`, GitHub); afterwards it removes any cloud sandbox the record still holds
  open (one whose removal at the task's stop failed), retried, and the secrets scoped to it.
- `task rm` and `task rm --merged`: remove each cloud sandbox the record still holds open (`sbx --cloud rm`, retried)
  and the secrets scoped to it, then the clones and the folder. While a cloud sandbox may still be running, the
  task's folder stays: its record is the only trace of that sandbox.
- `task status` shows each task's `location:` (`local` for a record without one); `lathe status` adds a table of
  the running cloud sandboxes named `sbxm-` (`CLOUD SANDBOX`, `STATUS`, `SHAPE`, `LEFT`); `sbxm doctor` lists each
  one with its time left. When the cloud can't be read, `status` prints one line instead and still exits 0, and
  `doctor` warns instead of failing. `doctor` also warns when the
  current repo is a cloud repo (its `sbxm-task.toml` says `location = "cloud"`) whose `[gates] sandbox` commands name
  `/tmp`.

**Cost.** Cloud sandboxes are billed by Docker. Every one has a TTL with `--on-timeout delete` and is removed when
the task stops, but a removal can fail and a TTL can be long, so check `lathe status` or `sbxm doctor` for running
ones (or `sbx --cloud ls`), and read your bill. There is no budget limit in sbxm. The TTL deletes a running
sandbox; a stopped one (as a held task's) never expires and stays until the task is released or removed. `sbxm
doctor` lists the stopped `sbxm-` cloud sandboxes with the `sbx --cloud rm <name>` command that removes each. Before
removing an ambiguous one by hand, check that it is this task's (decision 268, above).

[`docs/workflow.md`](docs/workflow.md) shows how the commands fit together, with the use cases and these practical
notes in one place.

### Queue a job

`lathe task loop` also runs job files queued in `<base_dir>\.sbxm\queue\` (decision 309, issue 525), so a long
command runs without your terminal. Queue one with `lathe task queue` (issue 529) rather than writing the file by hand:

```
lathe task queue run --issue 521
lathe task queue review --pr 465
lathe task queue fix --pr 465 [--check-run 42452742075]
lathe task queue rm-merged
lathe task queue spec --file retro-2026-11-08.md
lathe task queue template sbxm-dev [--harness claude|codex|pi] [--warm]
```

The `template` job: not available on `sbx` 0.55 yet: #752.

It makes the checks the loop makes when it takes the job (below) and refuses at once with the reason, writing
nothing; it also refuses a job of the same kind and target already waiting in `queue\` or running in
`queue\running\`, naming that file (a `fix` with another `--check-run`, or a `template` with or without `--warm`, is
the same target; two `rm-merged` are the same). Otherwise it writes `<UTC time>-<kind>-<target>.json`, for example
`20261109T191500Z-run-524.json`, `...-rm-merged.json`, `...-spec-<file stem>.json` or
`...-template-<profile>-<harness>.json`, as `.json.tmp` renamed to `.json`, and prints its path; a name taken in the
same second waits for the next one (up to 5). Two `task queue` commands at once take turns (a lock in
`<base_dir>\.sbxm\queue-lock\`), so the same job is never queued twice and no file is overwritten. The loop checks
the job again when it takes it. There is no list (that
is `lathe status`) and no remove (delete the file). One job per `*.json` file, in one of six shapes and nothing else:

```json
{"kind": "review", "pr": 465}
{"kind": "fix", "pr": 465, "check_run": 42452742075}
{"kind": "run", "issue": 521}
{"kind": "rm-merged"}
{"kind": "spec", "file": "retro-2026-11-08.md"}
{"kind": "template", "profile": "sbxm-dev", "harness": "claude", "warm": true}
```

`review` runs `task review --pr N --force`, so it reviews the PR's head even when that commit is already reviewed
(issue 649; a closed, merged or fork PR is still refused as such), and `fix` runs `task fix --pr N` (with `check_run`, `--check-run ID`), both only
for a PR sbxm opened (a task record of the repo, live or archived, names it as its PR); a merged or closed PR is
skipped. `run` takes an issue as the loop takes one it picked (`task run`, finish, auto-merge, findings filed),
refused for any reason `task loop --check` would give. `rm-merged` runs `task rm --merged --yes`. `spec` (issue 524)
runs `task run --spec <specs_dir>\<file>`: `file` is a plain file name in the folder that `specs_dir` in lathe's `config.toml`
names; a name with `/` or `\`, `..`, a colon (a drive letter), a control character, an empty name, a file that doesn't
exist there, or no `specs_dir` set is refused. A task that ends ready with 0 must-fix (and no work stop) goes on as
the loop's issues do: its should-fix round with `[loop] should_fix = "fix"`, then `task finish --spec` through the
checkout's `[finish] sink`, and with the `pr` sink auto-merge armed on the same rules; its PR counts toward the 5
awaiting you. One that stops short of ready, or ready with must-fix left, is not finished: `stopped`, with `next`
naming the command that continues it. `template` (issue 524) runs `template build <profile> --harness <harness>`
(`harness` `claude`, `codex` or `pi`, default `claude`), with `"warm": true` `--warm` the loop's own checkout (default
no warm-up; a warm job builds only under `lathe task loop`); a profile without a `[template]` table, or a missing one, is refused. No repo path, `--ignore-disk` or
`--no-wait` can be queued: a low disk fails the build as the command does, and the job waits for the sandbox slot. Its
result's `reason` names the new tag. Any other shape (bad JSON, an unknown kind, a missing or extra field, a wrong
type, a 0 PR, issue or check-run number) is refused and runs nothing; a file not ending in `.json` (write
`x.json.tmp`, then rename it) is left alone. Before each new issue the loop runs every queued job, oldest first by
modified time (ties by name); with nothing queued and no ready issue
it stops as before, or with `--wait` checks again every 5 minutes. A taken job moves to `queue\running\`; its end writes `queue\done\<job>.json` (`<job>-2.json` when
that name is taken) with the job as read, `outcome` (`done`, `failed`, `stopped`, `refused`, `skipped` or
`interrupted`), `reason`, `started_at`, `ended_at`, `task`, `url` and `next`, and the loop's log gets a row (`job
review #465`). A job left in `running\` by a loop that stopped is never run again: the next loop reports it
`interrupted`, naming the task it started and the command that continues it. To run it again, write a new job file. `lathe status` shows the queued jobs on its `jobs:` line and
the running one on its `job:` line (issue 528), reading the files only.

### The loop at logon

`scripts/loop-trigger.ps1` (decision 310, issue 527) runs `lathe task loop --wait` at your logon, so no terminal hosts
it. Register it once (it replaces an earlier registration):

```powershell
./scripts/loop-trigger.ps1 -Register -Checkout H:\sbxm-e2e\loop-checkout -Sbxm H:\sbxm-e2e\sbxm.ps1
```

The Task Scheduler job `sbxm task loop` runs at the logon of the current user, only while you are logged on (Docker
Desktop and `sbx` run in your session), one instance at a time, with no time limit. Each start refuses a loop checkout
with local changes (`git status --porcelain`), saying why and overwriting nothing; otherwise it runs `git fetch` and
`git checkout --detach origin/main` there, waits up to 10 minutes for `sbx ls` to succeed (every 30 seconds), and runs
the loop through the wrapper given (`-Sbxm`), never a build. It waits for the loop's own process only, so a loop that
dies is restarted on time even while its task processes still run (issue 676). The loop's output is not in a window:
each start writes `<UTC yyyyMMdd-HHmmss>-loop.out.log` and `...-loop.err.log` in `-LogDir` (default
`H:\sbxm-e2e\loop-trigger-logs`, created if missing) and prints both paths. After an exit other than 0 or 3 it starts
the loop again 10 minutes later, at most 3 times in an hour; `sbx ls` still failing counts as such an exit. Exit 0
(`lathe task loop --stop`) or 3 (a stop that needs you), or a 4th failure within the hour, leaves it down until the next
logon or a start by hand (`./scripts/loop-trigger.ps1`). A loop started by hand meanwhile is refused by the loop lock.
Remove the job with `./scripts/loop-trigger.ps1 -Unregister` (it says so when none is registered); a loop running then
keeps running until `--stop`.

### Filing review findings as issues

Reviews run in sandboxes without GitHub access, so their findings sit in `sdlc/reviews/<date>-<scope>.md` marked
`Issues: pending`. `lathe task file-findings` files one issue per finding, from a host where `gh` works. It is a dry
run unless you pass `--create`, so read the dry run first: it prints every issue body, and path and secret scrubbing
is heuristic (personal paths become `~`; a secret-looking line refuses the finding).

```powershell
lathe task file-findings --file sdlc/reviews/2026-09-30-milestone-2a.md                      # dry run
lathe task file-findings --file sdlc/reviews/2026-09-30-milestone-2a.md --create             # file the issues
lathe task file-findings --file sdlc/reviews/2026-09-30-milestone-2a.md --create --only M2A-1 # just these ids
lathe task file-findings --pr 12 --create                                                    # a task's own review.md
```

`--standard-criteria` files a finding that has no acceptance criteria with only the standard ones, `--keep-paths`
keeps personal paths as they are, and `--repo <owner/name>` overrides the repo taken from `origin`. A rerun never
duplicates issues (a hidden marker in each body); it also fills in the `#n` links of issues filed earlier.
Afterwards the review's `Issues:` line is rewritten to `Issues: <id> #<n>, ...`. Decision 134 has the details; the
review format is described in the `sdlc-code-review` skill.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your
option.
