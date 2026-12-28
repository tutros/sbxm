# Working with sbxm: workflow and use cases

This is the map. `README.md` is the reference for every command and flag (`sbxm <command> --help` shows the options);
this file shows how the commands fit together and when to use which. `sbxm` has three uses on top of a one-time setup.

## Setup (once)

sbxm needs `sbx` 0.55.2 or newer (the one minimum, templates and cloud included; a newer one than sbxm was tested
with only warns) and a running Docker Desktop, which builds sbxm's kits on your machine, even for cloud sandboxes.

1. `sbxm config init` writes `config.toml` and a `default` profile (refuses to overwrite).
2. Set `base_dir` in `config.toml` to a folder that is **not on `C:`**: on the Windows host this was built on, `sbx` fails
   to mount a workspace on `C:` (decision 56).
3. `sbxm doctor`: every line should start with `ok`. A `skip` line says what to set for a check to run (on macOS and
   Linux, `sandbox_state_dir` for the sandbox drive), and a `warn` line is a problem that doesn't fail `doctor` yet
   (the sandbox drive under `min_free_disk`). `doctor` also creates the `sbxm` buildx builder when it's missing.
4. For `lathe`: `lathe config init` writes its own `config.toml` in `~/.config/lathe`, or in `LATHE_CONFIG_DIR`, which
   you set too when `SBXM_CONFIG_DIR` is set (refuses to overwrite). `cloud_slots`, `placement`, `[review_slots]`,
   `[notify]` and `specs_dir` go there, not in sbxm's file. Then `lathe doctor`. README, *lathe's `config.toml`*, has
   the old and new place of each key.
5. Store the provider secrets in `sbx` (`sbx secret ls`): `anthropic` for Claude, `openai` for Codex (also the default
   reviewer for a Claude worker), `google` for Antigravity. For `lathe task`, run `gh auth setup-git` once.
   For interactive Antigravity you can sign in inside the sandbox instead: `antigravity_auth = "login"` in
   `config.toml` (see "Antigravity, interactive" below); `lathe run` and `lathe task` still need `google`, and
   login mode refuses while `google` is stored globally, since `sbx` would inject it into the sandbox anyway.
6. `just deploy-profiles` copies the repo's `profiles/*` into the folder `sbxm config profiles-dir` reports. It replaces
   whole profiles, so deploy from an up-to-date `main`: a profile change that is still on an open PR is lost if you
   deploy from another branch.

### Kits and the cloud

sbxm compiles a profile into v3 `sbx` kits, one common kit plus one per harness. Their images are built locally, so
sbxm uses its own `sbxm` buildx builder, named to every `sbx` call with `BUILDX_BUILDER`. A cloud create passes the
profile's whole allow list, plus the harness's provider hosts, as `--allow-network`, under the account's deny-all
(`sbx --cloud policy init deny-all`); `lathe doctor` checks that when `cloud_slots` is set in lathe's config. A cloud sandbox's `--ttl`
is at most 24 hours. README, *Kits and the cloud*, has the details.

### A PC that runs cloud only

`[resources] sandbox_slots = 0` in `config.toml` means this PC runs no local sandboxes:

- New tasks (`task start`, `task run`, `task fix --pr N`, and `task review --pr N` of a PR with no task yet) run in
  the cloud whatever `[sandbox] location` says, and `--local` is refused.
- An existing task keeps the location its record says. A cloud one goes on as before. A local one stays local, so
  `task gates`, `task review` (`--pr` too) and `task resume` of it are refused, with two exceptions: `task gates
  --dry-run` still prints the commands, and `task resume --pr N` of a ready fix that only needs its push still pushes.
- `sbxm new`, `open`, `run` and `task ready-check --judge` are refused (`this PC runs no local sandboxes:
  sandbox_slots = 0 in <path>`). `list`, `stop`, `rm` and `task rm` keep working.
- `template build`, `template ls` and `template rm` are refused whatever the slot count, with another message:
  templates are not on `sbx` 0.55 yet (#752).
- `task loop` refuses to start without `cloud_slots`, and skips `run-local` issues (`lathe status` says why).
- `doctor` checks each profile's `secrets.services` against the cloud's global secrets.

README, *The sandbox slots*, has every detail.

## Use case 1: a sandbox for a project

```
sbxm new demo --harness claude [--profile p] [--seed dir]
sbxm open demo --harness claude      # attach; starts or creates the sandbox
sbxm list                            # status, config current/changed, orphans
sbxm stop demo --harness claude
sbxm rm demo --harness claude        # keeps the workspace; --purge deletes it (asks first)
```

The config has three layers: global `config.toml`, then a profile, then the project's `sandbox.toml`. A hash of the
merged result is recorded with the sandbox. If the config changed, `open` refuses until you run `open --rebuild`.
`sbxm config show` previews exactly what would be built, and `sbxm doctor` checks the setup.

### Antigravity, interactive

Not available on `sbx` 0.55 yet: #753

```
# config.toml: antigravity_auth = "login"
sbxm open demo --harness antigravity    # creates it without the `google` secret and attaches
                                        # first time: sign in to Google inside agy
sbxm open demo --harness antigravity    # later: the same sandbox, still signed in
```

With `antigravity_auth = "login"` the sign-in lives inside the sandbox, and `agy` refreshes its own token: sbxm stores
none (decision 281). It lasts as long as the sandbox, across `open`, `stop` and `open`; a fresh `new` or an
`open --rebuild` makes a new sandbox and needs a fresh sign-in. With the default `"api-key"`, `new`/`open` need the
`google` secret and `agy` uses it as an API key instead. `lathe run` and `lathe task` always need `google`: their
sandboxes are throwaway and unattended, so nobody can sign in to them. The `mcp-gateway` workaround of issue 287 runs
only before headless runs; an interactive attach starts `agy` as the kit leaves it.

### Faster sandboxes from a template (optional, per profile)

Not available on `sbx` 0.55 yet: #752

```
lathe template build sbxm-dev --warm .  # once, and again when it goes stale
sbxm new demo --profile sbxm-dev        # nothing is installed (about 7 s instead of 68 s in spike S11)
lathe template ls                       # tag, size, age, users
lathe template rm sbxm-dev              # refused while a sandbox or task uses it
```

`sbxm template build|ls|rm` do the same without `--warm`, but `sbxm` reads no task record: `ls` doesn't count the
tasks, and while there is any task `rm` refuses and `build` keeps the previous template (README, *Templates*).
`cargo install --path lathe` installs `lathe`, which also runs tasks and comparisons (`lathe task`, `lathe run`,
`lathe status`; the `sbxm` commands of those names only say they moved).

A profile opts in with `[template]` (README, *Templates*). From then on every sandbox of that profile — `new`, `open`,
every `lathe task` sandbox, `lathe run`'s contestants and judge — starts from the template and gets only
`[template].allow`. When the template is stale or missing, a `strict` profile refuses and names the command to run.
One case needs no command (decision 290): when `main`'s lock files changed since a strict warm template was built, the
first `lathe task` sandbox that needs it rebuilds it from a clean checkout of `main`'s tip and goes on (about 4.5 min
per harness), and a second task needing it meanwhile waits for that build. A task whose own branch changes the lock
files stops instead, with a "Needs a decision" hand-back (decision 291): add the crate to `main` in a small PR of its
own, merge it, then resume the task. A non-strict profile warns and installs as before. `sbxm doctor` lists the templates and warns about stale ones, missing images and templates
over 14 days old (the agent inside is frozen at the version it was saved with; rebuild to update it).

## Use case 2: compare agents on one task

```
lathe run init run.toml               # starter run-config: Claude against Codex
lathe run run.toml                    # one throwaway sandbox per contestant and repeat
lathe run show <run-id> [--diff]      # read a saved run
lathe run review <run-id> [--submit]  # score it yourself under blind labels, then save the scores
```

Each contestant (harness, model, optional profile) gets a fresh copy of an optional seed folder. The answer, the diff
and the transcript are saved under `<base_dir>/.sbxm/runs/<run-id>/`. Evaluation is optional and combinable:
executable checks (`[[eval.checks]]`, exit 0 passes), an LLM judge with a rubric that sees blind labels (A, B, ...), and
cosine similarity between text answers (`[eval.cosine]`, which loads the model from local files named by `model_dir`;
decision 166). A ranking is computed in code from the judge's scores.

## Use case 3: GitHub issues to pull requests (`lathe task`)

```
lathe task init                         # writes sbxm-task.toml: worker, reviewer, profile, gates
lathe task ready-check --issue 63       # is the issue ready for a worker? one line per rule; exit 1 on a fail
lathe task ready-check --issue 63 --judge   # then a model's advice in a model-only sandbox, with its cost
lathe task start --issue 63             # worker in its own sandbox; commits collected; gates run
lathe task status                       # stage, status, commits ahead, result/review present
lathe status --watch                    # a live dashboard over every task (decision 171, part 4 of 6):
                                       # stage, status, time (in stage, or the total once ended), commits ahead, must-fix findings
                                       # left, PR link, last run.log line; redraws every 2s on a terminal
lathe task review --issue 63            # gates, independent review, fix rounds up to [worker] fix_rounds
lathe task finish --issue 63            # push the branch and open the PR ("Fixes #63"), and post the
                                       # in-task review on it as its review; for an issue of an open
                                       # PR: push to that PR's branch and comment on the PR
lathe task review --pr 69               # independent review of any PR of this repo, posted as a comment
                                       # (refused for a head the in-task review covered; --force)
lathe task file-findings --pr 69        # dry run; add --create to file the findings as issues
lathe task rm --issue 63                # after the merge: sandboxes, clones and record (asks first)
lathe task rm --merged --dry-run        # list every task whose PR (or spec branch) is merged
lathe task rm --merged                  # ...then remove them all in one go, archiving first
lathe task run --issue 63               # start and review in one go; stops before finish
lathe task run --spec idea.md           # the same for a spec task; no GitHub call anywhere
lathe task run --issue 210 --issue 202 --spec sdlc/specs/x.md   # a list, one after another
```

- **Ready for a worker (issue 725):** `lathe task ready-check --issue N` checks an issue against the readiness rules
  before you label it `ready-for-worker`, and the loop checks them again before it starts the issue. They fail an
  issue without exactly one `size:*` label and a `**Size:**` line naming the same size, without a `**Depends on:**`
  line (`none`, or `#N` numbers then any text), with an empty `**Real check:**` line, with something left open (an
  `**Open:**` line, a `## Open points` heading, or "to decide" anywhere), or without an `Acceptance criteria` heading (or
  `**Acceptance criteria:**` label) holding a `- [ ]` box. They warn, never fail, on a backticked path the body names that isn't on the default branch
  (mark one the change adds with `(new)`), on a `**Files:**` line that isn't a comma-separated list of backticked
  paths, and on the PRs merged since the label was added that changed a path the body names (decision 295: re-check
  the issue against them). `task loop` and `task loop --check` pass over an issue that fails a rule with the rule's
  reason, and say its warns without holding it back; `--json` gives the verdicts as one object.
- **A model's advice (issue 726, decision 331(2)):** `lathe task ready-check --issue N --judge` runs the rules, then
  one model call on what code can't judge: points left open in the prose (each quoted), whether the issue needs
  boundary cases (decision 244) and which, the acceptance list against the answers, a proposed `**Files:**` line, and
  whether the size fits. The issue body, the default branch's paths and the open PRs' changed files are read on the
  host and given to Claude (its default model) in a fresh sandbox of the `ready-check` profile, which reaches only the
  model provider: no GitHub, no crates.io (decision 269(c), issue text is untrusted; deploy it with `just
  deploy-profiles`). The sandbox has a 10-minute limit and is removed afterwards, also when the run fails. It prints
  the run's seconds and cost, then the answer's five sections (`files:`, `open_points:`, `boundary_cases:`,
  `acceptance_vs_answers:`, `size:`); an answer not in that format is printed as given, with a warning, and exits 2.
  It is advice: it never sets a label and never gates the loop. `--write-files` then shows the proposed line and, with
  `--yes`, writes it into the issue body (in place of the old `**Files:**` line, or added before `**Depends on:**`);
  without `--yes` it prints the command to write it, which runs the model again. A `**Files:**` line is never required.
- **Stages:** `prepared`, `working`, `gating`, `reviewing`, `fixing`, `ready`, `finished`. A failed gate shows as
  `gates-failed`; a killed run shows as `interrupted` in `task status`, and `task resume --issue N` continues a
  failed or interrupted task from its stage, keeping its clone and commits.
- **Trust boundary:** the worker has no GitHub access and the host never runs git inside an agent's folder. Commits are
  collected through a verified `git bundle` into a host-owned repo, onto a separate ref for the agent's own,
  unrewritten commits; before gates, review or finish see them, `lathe` rewrites every one of those commits onto the
  delivered branch with any closing reference or mention neutralised, rebuilding them unsigned; a commit over 1 MiB
  (header plus message) is refused instead (decision 198). Only `lathe` pushes.
- **Independence:** a worker never reviews its own change; the reviewer's harness differs from the worker's by default.
- **Limits to know:**
  - A `ready` task cannot be reviewed again with `task review --issue`; one that stopped (`stopped` in `task.json`)
    gets N more fix rounds from now with `task resume --issue N --rounds N` (its budget becomes the rounds used
    plus N, whatever the stop), and otherwise the only redo is
    `task start --restart`.
  - `task review --pr` has no fix round (a PR task's `fix_rounds` is always 0): the author fixes the findings and
    runs `task review --pr N` again, which reviews the new head in place, keeping the earlier rounds (decision 190;
    an unchanged head with its `sbxm/review` status is refused unless `--force`; issue 586).
  - **A stuck PR task recovers with `task review --pr N` itself (decision 282, issue 379):** after a failed
    preparation, or gates or a review whose `lathe` process is gone, it keeps the task folder, fetches the PR's head
    again (making `repo.git` again if needed), removes the reviewer sandbox and clone the interrupted run left, and
    runs the gates and the reviewer as the next round, every earlier `review-<n>.md` kept. A review that completed
    but was never recorded `ready` runs the reviewer again. No `task rm --pr N` first; while the process that
    recorded the gates or the review still runs, it is refused.
  - **A posted review sets the `sbxm/review` commit status (issue 317)** on the commit it covered: `success` with 0
    must-fix at any risk (an open question too, shown in the description), `failure` otherwise. Both `task review
    --pr N` and `task finish` post it, after the review comment; a later commit has none until it is reviewed, so
    with `sbxm/review` among the ruleset's required checks GitHub merges only a reviewed commit. sbxm writes every
    review's `Scope:` line itself, from the base and head commits it gave the reviewer, in place of any the reviewer
    wrote (issue 565), so a typo there costs no re-review. The status goes on only when that line ends at the commit
    being certified, as a range of two shas on its own (`<sha>..<sha>^1` is refused): a review saved for another
    commit posts nothing. A status not posted (another, unreadable or no scope, or a `gh` error) is a warning naming
    the `task review --pr N --force` command that posts it again.
  - **The in-task review counts as the PR's review (decision 187):** `task finish --issue N` posts the review
    recorded in `task.json` on the PR it opens (risk section first, the same one the description opens with, then a
    line naming the reviewed commit), a draft's failing review included, when that review covered the PR's head.
    `task review --pr N` then refuses that head before anything is written (`already reviewed at <commit>`;
    `--force` reviews it anyway), but only when the review's `sbxm/review` status is on it: a head with none is
    reviewed again with no flag, and a status that can't be read is refused and says so (issue 586); a queued
    `review` job passes `--force`, so it reviews that head too (issue 649); a later commit on the PR (a hand fix, a rebase) is reviewed as usual. Only the
    issue task's own `task.json` on this machine decides, never a comment on GitHub; with no task folder recording
    the PR, the review runs as before. A task that continued an open PR and spec tasks (which open no PR) are
    unchanged.
  - `[fix] resume = true` (off by default; this repo sets it for the decision 285 trial) makes a Claude worker's fix
    rounds continue its own session, kept in the task's folder as `worker-session.jsonl`, instead of a fresh one;
    when it can't (no session kept, over 64 MiB, unknown to the CLI), the round runs fresh and says why.
  - `[worker] fix_rounds` (default 3) bounds the review-fix-review loop; a gate that ran and failed spends a round too
    (one that could not run at all stops the task without spending any). Rounds
    after the first review only the commits made since the last one, and one more review of everything confirms a
    clean one before the task is `ready`. If the budget runs out with findings still open, the task is still
    `ready`, with `stopped` set to `rounds-exhausted` in `task.json`. A must-fix finding that validly repeats an
    earlier one (`Repeat of:`) is tolerated once per task with one more fix round while the budget has one (issue
    647); the second such repeat stops the task with `stopped` set to `repeat-finding`, rounds left or not. Either
    way the task is `ready`, and `task finish` opens its PR as a draft whose
    body lists the reason and the must-fix findings left (issue 120); a clean task gets a normal PR. A task that
    continues an open PR puts the same list in its comment on that PR instead (it can't make the PR a draft).
  - **The worker's hand-backs are on the PR (decision 283):** the PR description `task finish` opens, a draft's too,
    has the `Needs a decision` and `Choices made` sections of the worker's `result.md` right after the risk section
    and `Fixes #N`, in that order, so a choice the worker flagged is seen without reading the whole result. A
    section that is absent, empty or "none" is left out; one whose first line is "none" and goes on with a note
    hands no question back (no toast, no "handed a question back") and the PR shows its note as `None. Note: …`
    (issue 585), unless another section of that name asks a real question; one over 2,500 characters is cut (the whole of it
    stays in `result.md` in the task folder). The worker never stops to wait for an answer: it picks, flags the pick and goes on, and the user answers
    on the PR. The review comment is unchanged.
  - **An issue can stay open after its PR merges (issue 506):** a line `**Closes on merge:** no` in the issue body
    (at the start of a line, outside a code fence, the value in any case) makes `task finish` write `Refs #N`
    instead of `Fixes #N` and say "the PR leaves #N open (Closes on merge: no)"; the worker is told to write
    `Refs #N`, not a closing keyword, in its commits. Use it for a fix whose issue closes only later (a flake
    watched for two weeks, say). An existing PR that `task finish` adopts keeps its description as it is: the output
    says so and asks you to check that it refers to #N with `Refs`, not `Fixes` (issue 521).
  - **An issue can name a real check its PR needs (issue 547, decision 273):** a line `**Real check:** <what to
    run; what counts as a pass>` in the issue body (at the start of a line, outside a code fence; `none` in any case
    means none) keeps `task loop` from arming the PR, at any risk, until the PR's head has the status
    `sbxm/real-check` = `success`. Run the check, then `lathe task real-check --pr N --pass "<note>"` (or `--fail`);
    a later push moves the head, so run and post it again. Until the loop re-checks waiting PRs (#550), merge by hand
    after the check.
  - **The issue gets a summary of the in-task rounds (issue 430):** `task finish` posts one comment on the issue
    (on each issue of a spec task's `Fixes:` line under `sink = "pr"`): the review rounds with their must-fix counts,
    `Repeat of:` counts and finding ids and titles (inert code spans, never review text), the fix rounds and whether
    each resumed the worker's session, the stop reason, the worker's and latest review's time and cost, and the PR
    link. So the rounds outlive `task rm` and its local archive. A later finish edits the comment whose id
    `task.json` recorded; a failed post is a warning, and `task finish` run again on the finished task posts the
    missing summary and edits the others, pushing nothing and opening or reviewing no PR again.
  - `task start --spec FILE` makes a task from a file instead of a GitHub issue (id `spec-<name>-<hash>`,
    `source.md` in place of `issue.md`); `task review --spec FILE` continues it through the same gates/review/fix
    loop, and `task run --spec FILE` does both in one go, stopping before `finish` (with `--restart`, the spec is
    read again after you confirm: a valid edit at the same path is used, and a file that disappeared, became
    unusable or now names another task fails the start after the old task is gone; decision 184).
    `review.md` is its review (no PR, and no GitHub call but the `pr` sink's). `task finish --spec FILE` delivers it
    through `[finish] sink` in `sbxm-task.toml`: `local` (the default) keeps the branch in the task's `repo.git` and
    prints the `git fetch` command; `push` pushes it to `origin` as a new branch, no PR (refused while the task stopped
    or has must-fix findings left, unless `--push-unresolved`); `pr` (decision 301, this repo's setting) pushes it and
    opens the PR as for an issue task, a draft when something is unresolved, with the in-task review posted as the
    PR's review and the `sbxm/review` status, so no second `task review --pr N` runs on that head. The PR closes the
    issues of the spec's `Fixes:` line, one plain line anywhere in the spec: `Fixes: #435, #436`. Under `pr`,
    `task start --spec` and `task run --spec` refuse before any sandbox when `gh` can't reach the repo, when that
    line is malformed or there are two, or when a number on it isn't an open issue (closed, a PR, missing); with no
    such line the start warns and the PR says it closes no issue. A group of issues (decision 286) is one spec with
    one `Fixes:` line naming them all. `task rm --spec FILE` refuses to delete a result you haven't
    fetched into the checkout yet, unless `--force`.
  - **A list of tasks, one command (decision 193, issue 201):** `--issue`/`--spec` are repeatable and may be
    combined (`--issue 210 --issue 202 --spec sdlc/specs/x.md`), run in the order written; the other flags apply to
    every task of the list, and there is no list file. Every target's own selection problem is checked before the
    first target's sandbox is created (issue 201 review M-1, repeat of M-1): for an issue, the same rules an
    explicit `task start --issue A --issue B` already applies — a question, blocked by an open `Depends on` issue,
    related to another issue in the same batch or an existing task, doesn't exist, isn't open, already has a task,
    or names a PR that can't be continued; for a spec, a file that can't be read or already has a task. A later
    target's problem is refused up front this way instead of only once an earlier, valid target has already run;
    skipped, not an error, when the list's shared repo can't even be resolved (no `--repo` and no git origin), in
    which case each target is checked the old way, on its own turn. The tasks are independent: a later one never
    gets an earlier one's work. A task that stops short of `ready` (must-fix findings left, a failed worker, a gate
    that could not run) is recorded and the list goes on to the next one; the list itself stops only for a problem
    that would hit every task (`sbx` not reachable — the preflight's own call to it, or `SandboxBackend::exec`
    itself failing while a worker, fix round or reviewer ran, issue 201 review M-2, repeat of M-2 — a missing
    secret, or too little free disk — checked again before each task, not only the first, since a task's own
    sandbox can fill the drive the next one needs). It prints a
    summary line per task at the end (stage, must-fix findings left, the next command). Exit 0 only when every task
    of the list ended `ready`; 1 when at least one failed or was never started because the list stopped. `--restart`
    is refused with more than one task in the list: there is nothing left to show the user when several tasks' old
    copies would be discarded at once.
- **Continuing an open PR (decision 169):** a finding filed with `task file-findings --pr N` names its PR (`PR: #N`),
  so its task starts from the PR's branch head. `task finish` for that task pushes to the PR's branch (no new flag),
  opens no new PR and comments on the PR with the commits added and `Fixes #<issue>`. The push is a fast-forward
  only, never a force: it is refused, with the reason, if the PR's branch moved on GitHub since the task started (or
  was deleted); start the task again with `task start --restart --issue <n>`. If only the comment failed, the task
  stays `ready` and `finish` again retries just the comment. The task is then `finished`; the re-review is
  `task review --pr N` as before (reviewed again in place if the PR was reviewed already).
  - `task gates` is refused once a task is `ready`.
- **Cleanup in one command (decision 195, issue 202):** `task rm --merged` finds every task whose work is merged
  (an issue's task or a PR-review task whose PR merged on GitHub, a spec task whose branch is reachable from its
  base after a fetch, which puts its result on origin, so it needn't be fetched into your checkout first, issue
  495) and removes it after one confirmation, instead of a `task rm` typed by hand per task. A task
  whose PR is still open or was closed without merging is skipped without a word. Every other task left alone is
  named with the reason, `--yes` or not: a spec task's merge can't be told from "not yet merged" (a squash or rebase
  merge isn't detected), or its task folder, its `task.json` or a spec task's `repo.git` is a link, or its `task.json` names another task than its folder (never followed, nothing behind it read; a linked `.sbxm/tasks`
  refuses the whole command). For a spec task with
  the `local` sink, the worktree and the local branch in your own checkout are never deleted either; the dry run and
  the removal summary both name the two `git` commands that do, instead of running them. `--dry-run` only
  lists; it asks and removes nothing. Each task's text records (`issue.md`, `review.md`, every `review-<n>.md`, `result.md`,
  `run.log`, `gates.log`, `task.json`) are archived to `.sbxm/task-archive/<id>/` before its folder goes, as every `task rm` does (issue 595; a rerun after a failed or partial removal reuses the archive when every record still in the folder matches it; when `<id>` is taken by any other archive, the next free `<id>-2`, `<id>-3`, ... is used, so nothing is overwritten), and the output names the disk
  given back.

- **`task loop` arms auto-merge (decision 293, issue 375):** for the PR a loop task opens, the loop runs
  `gh pr merge <N> --auto --merge --match-head-commit <reviewed sha>` when the review's risk (after the path-rule
  floor) is low, it found 0 must-fix, its `## Not run` list is `- none`, the PR isn't a draft and the PR's head is
  still the reviewed commit; it checks no CI itself (GitHub's `--auto` waits for the required checks, `sbxm/review`
  included). Anything else, and an arming call that fails, leaves the PR to you, counted toward the cap of 5 (the log
  row says why for a head that moved, and for checks the review couldn't run: `not armed: <n> checks not run`, or
  `not armed: not-run list unknown` for a review without the list or a record from before it; issue 545). Only the loop arms: a PR made by `task finish` or by hand is armed by the session under decision 280.
  Before each step the loop also runs `task rm --merged --yes`, so a PR GitHub merged is cleaned up.

- **`task loop` resolves its conflicting PRs (decision 298, issue 432):** after the merged tasks are removed and
  before the next issue (a pause on the 5 PRs included), the loop reads each open PR it opened and runs
  `task fix --pr N` on the ones GitHub reports conflicting (`mergeable` `CONFLICTING` or `mergeStateStatus` `DIRTY`),
  one at a time in PR-number order. A PR only `BEHIND` is left (`main` has no branch protection, so it still merges);
  `UNKNOWN` is read again at the next step, as is every conflicting PR while the disk is low; a draft is skipped; each PR gets at most one resolve per tip of `main` in
  a run (kept in memory, so a restarted loop may try once more). Auto-merge is disarmed before the fix if armed, and
  armed again on the fix task's new head only when its review is low risk with 0 must-fix, an empty `## Not run`
  list, and covered that head, and
  the PR was armed, or its own task and every resolve already pushed onto it passed the same checks. A failed resolve (handed back, gates failing, must-fix
  left) leaves the PR and its fix task to you: said once, counted toward the cap, not tried again in that run.
  Resolves don't count toward `--cap`; each gets its own row in the loop's log.

- **`task loop` holds overlapping work before review (decision 331(3), issue 727):** once a loop task's gates pass,
  before its first review, its changed files (its branch against the merge base with the default branch) are checked
  against the open PRs a loop opened (their files on GitHub), a running fix or resolve of a PR (that PR's files), and
  every other task past its gates and not finished (in review, `ready`, a fix round after a review, or one whose check
  already sent it to its review; the checks take turns under `<base_dir>/.sbxm/hold-check/`, so of two whose gates
  pass at once the first to decide holds the second, never both each other). A shared path holds the task: its record goes to stage `held`, naming what it
  waits on and since when, its child ends (`outcome.json` says `on_hold`), its sandbox slot is freed, a cloud worker
  sandbox is stopped and kept, and the loop starts other work. At each pass the loop checks the held tasks again, the
  one held first first, from their records alone (a restarted loop does the same). Once nothing overlaps (the PR
  merged or closed, the task ended), the task is released: `task resume` fetches the default branch into its
  `repo.git`, the worker merges it in its sandbox from `.sbxm-task/base.bundle` (`prompts/merge-base.md`; a
  conflict resolved keeping both sides, as `task fix` does), the gates run again, then its one review; a cloud worker
  sandbox gone by then is made again from the saved branch, as `task resume` makes it. A merge the worker hands back
  stops the task `held`/`failed` for you: merge in the worker's clone, then `lathe task resume --issue N`. A task run
  by hand is never held (decision 296's check stays for it). A queued `spec` job's task is held the same way: its
  job ends `stopped` with the hold's line, and once released the loop queues its spec again
  (`queue/release-<id>.json`, the file found in `specs_dir` by the task's id), whose job resumes it (`task resume
  --spec`) and finishes it, after a restart too; another job of the same spec while the task still waits ends
  `skipped`, its hold kept. `lathe status` names a held task's waits under the table
  (`issue-9 held: waits on #12 (PR, awaits your merge)`), the loop's log row lists each hold among its stops with its
  minutes, and `task facts` has `held (min)` and `hold conflict` for the next retro.

- **`task loop` watches the checks (decision 299, issue 442):** on each pass, after the resolves and before the wait
  on 5 PRs, the loop reads the workflow runs of the head of each open PR it opened (drafts too), of the merge commit
  of each PR it armed that merged since the last pass, and of `main`'s tip. A run still going is left for the next
  pass; a commit of `main` stays watched, after `main` moves on too, until each of its runs is over and acted on
  (one with no run listed an hour after it was first watched is said once: `no CI runs seen for <commit> after 1 h;
  still watching`). A failed run at attempt 1 gets its failed jobs re-run once (`gh run rerun <id> --failed`); a re-run that
  passes ends it. A second failure (attempt 2 or later) on a PR disarms its auto-merge if armed, then the loop tries
  one log-fix (decision 300, issue 448): `task fix --pr N --check-run <id>`, from the failed run's log. A clean one
  is armed again on a resolve's rules, never while paused; one that isn't, a refused one, or a second failure after
  a log-fix leaves the PR awaiting you, said once with a row in the loop's log. One log-fix per PR, ever, counted
  from the task folders (a fix task of the PR whose folder holds `check-log.md`), so a restart doesn't try again. A second failure on `main` writes `<base_dir>\.sbxm\loop-pause.json`
  (the commit, the run, who merged it, when): while it is there the loop still runs tasks and opens PRs, but arms
  nothing, a resolve's re-arm included, and disarms every loop PR that has auto-merge armed. `lathe status` shows it in
  the Loop section. Only you lift it, after looking at `main`: `lathe task loop --clear-pause` (it says what it
  removed). A pause file that can't be read counts as a pause, with a warning.
- Medium-risk PRs (decision 316, issue 550): the loop re-checks its unarmed PRs between tasks and arms a clean
  medium one at its veto window's end (two hours from its head's `sbxm/review` success) or at once on a `go`
  label; `hold` keeps it unarmed and disarms it if armed. Each merge of one it armed gets a comment on the open
  `medium-trial` issue; at 10 the loop stops arming medium PRs until the retro decides. For a break the loop
  can't see (a merged medium PR that needed a fix): `lathe task loop --pause-medium "PR #N needed a fix"`, which
  stops medium arming only and posts a break comment; `--clear-pause` lifts it with the red-`main` pause.

### The same tasks in Docker Cloud Sandboxes (milestone 4)

```
lathe task run --spec idea.md --cloud   # this task's sandboxes in the cloud; the task remembers it
lathe task review --pr 69 --local       # this review here, whatever [sandbox] location says
lathe status                            # the tasks, the running cloud sandboxes and their time left, the local sandboxes
                                       # with their owner (task, run, project or orphan), state and age, the comparison runs,
                                       # the Loop (running or not, its task, the PRs awaiting you, the queue; decision 294),
                                       # then the free space of base_dir's drive and the sandbox state drive (issue 92)
```

`[sandbox] location = "cloud"` in `sbxm-task.toml` makes the cloud a repo's default (`"local"`, or no key, keeps
it here); `--cloud`/`--local` on `task start`, `task run`, `task review --pr N` and `task fix --pr N` override it
for that command. The loop runs an issue labeled `run-cloud` in the cloud (only while `cloud_slots` is set in lathe's
config; otherwise it skips the issue, saying `run-cloud needs cloud_slots in lathe's config.toml`) and one labeled `run-local` here;
an issue with neither runs as the key says, and one with both is skipped (issue 600). A `task fix --pr N` without a
flag runs where the PR's task ran, so the loop's resolves and log-fixes follow their task. With `cloud_slots` set the
loop runs several tasks at once (issue 615): up to `sandbox_slots` (one when unset) local and `cloud_slots` cloud
children. Unless a label pins it, `placement = "cloud-first"` (issue 648, the default since decision 326
and issue 735) sends the largest queued issue to a free cloud slot and the smallest to the free local slot;
`placement = "local-first"` is the off switch, each new issue in the first free slot, local first. An issue whose
place is full keeps its place while the next that fits starts, and either way an issue labeled `priority:high` goes
before the others (issue 486). `lathe status` lists each
running child with its slot, and the loop's log row names it (`Slot`). Unset `cloud_slots` to go back to one task
at a time.
Tasks on this repo run in the cloud (proven end to end on 2026-11-11, issue #350) with `cloud_shape = "large"` or
bigger; the cloud stays opt-in per command, `sbxm-task.toml` keeps the local default. Build output must go under
`$HOME` (the gates and sbxm's warm-up do since #575), because `/tmp` is a RAM-backed tmpfs of half the shape's memory.
`[sandbox] cloud_shape` (micro, small, medium, large or xl) sizes the cloud sandboxes; without it the local CPUs and
memory must be exactly one of those shapes, or a cloud task is refused before anything is made (issue 559).
After that, `task.json`'s `location` decides for every command of the task. The phases are the same as locally;
what differs is how the work gets in and out (bundles copied by `sbx --cloud cp`, a clone under `$HOME/work/<id>`),
how long each sandbox lives, and what is refused up front. README, *Running tasks in Docker Cloud Sandboxes*, has
every detail.

| Command | In the cloud |
|---|---|
| `task start`, `task run` | Location from the flag, else the key. The preflight below, then the worker sandbox (the profile's kits, a TTL, `--on-timeout delete`, the strict denies before the agent), bundle and prompt in, worker, sandbox gates, bundle out, verify, fetch, host gates. The worker sandbox goes when the task stops (one the loop holds before its review is stopped and kept). |
| `task review --issue/--spec` | The recorded location. A reviewer sandbox per round; a fix round in the worker sandbox, made again from a bundle of the branch if it is gone. |
| `task review --pr N` | Location as for `start`; the PR's head goes in as a bundle from `repo.git`. |
| `task fix --pr N` | The flag, else the location the PR's task recorded, else its closing issue's `run-cloud`/`run-local` label, else the key. |
| `task loop` | An issue's `run-cloud` label (with `cloud_slots` set) or `run-local` label; else, with `cloud_slots` set, the largest issue to a free cloud slot (`placement = "cloud-first"`, the default) or the first free slot, local first (`placement = "local-first"`); else the key. |
| `task resume` | Always in the cloud: the preflight again, then a gone worker sandbox made again from the recorded profile and a bundle of the branch. |
| `task gates` | In the recorded location; a gone worker sandbox is made again first, and removed when the gates end. |
| `task finish` | Host-side only; then removes any cloud sandbox of the task still open (one whose removal at the stop failed), retried. |
| `task rm`, `task rm --merged` | Remove the task's open cloud sandboxes (retried) and their scoped secrets, then the folder; a sandbox already gone counts as removed, and one that may still run keeps the folder. `--merged` archives `task.json` and `run.log`, with the lifetimes, first. An ambiguous create (below) is refused until `--forget-ambiguous`. |
| `task status`, `status` | `task status` shows the recorded location; `status` adds the running `sbxm-` cloud sandboxes, or one line when the cloud can't be read (still exit 0). |
| `doctor` | Lists the `sbxm-` cloud sandboxes, stopped ones with the command that removes them (a warning when the cloud can't be read), warns about `/tmp` in the gates of a cloud repo (the current folder's). |

**Refused before anything is written,** each message ending "or run it here with `--local`" (decision 261; not on a
cloud-only PC): `sbx` older than 0.55.2 (upgrade it); the cloud not answering `sbx --cloud ls` (`sbx login`); a harness whose provider
login the cloud can't store (only `claude` and `codex` run there); a profile secret other than the `anthropic` and
`openai` logins, which has no value source in the cloud yet (take it out of the profile); a provider login the task
needs missing in the cloud, the harness's own or one the profile names (`sbx secret set <provider> --oauth
--cloud`). sbxm never falls back to a local sandbox. The strict check can't be made up front: it reads the
sandbox's own policy, so it runs after `create` and before any agent, and removes the sandbox when it fails.

- **Build under `$HOME`, never `/tmp` (decision 257).** In a cloud sandbox `/tmp` is a tmpfs of half the memory,
  and a cargo target folder filled it (spike S14, Q5). There is one gate list for both locations, so change your
  own `sbxm-task.toml` (it isn't in this repo) to build under `$HOME`:
  ```toml
  [gates]
  sandbox = [
    "cargo fmt --check",
    "CARGO_TARGET_DIR=$HOME/target cargo clippy --all-targets -- -D warnings",   # was /tmp/target
    "CARGO_TARGET_DIR=$HOME/target cargo test",
  ]
  ```
  `lathe doctor`, run in a repo whose `sbxm-task.toml` says `location = "cloud"`, warns about each sandbox gate that
  still names `/tmp`.
- **How long a cloud sandbox lives (decisions 259, 263).** Each is created with `--ttl` (at most 24 hours, the longest `sbx`
  takes) and `--on-timeout delete`.
  The worker sandbox's TTL is the worker's time limit + every sandbox gate's timeout + `fix_rounds` x (the reviewer's
  time limit + the worker's + every sandbox gate's timeout) + 30 minutes (14h45m with the defaults and three gates),
  `fix_rounds` being the task's own budget (recorded at its start, or after a `task resume --rounds N` the rounds
  already used plus N):
  it lives through the task's automatic run, so fix rounds keep a warm build, and is removed when the task stops,
  `ready` or for any other reason, so nothing is billed while the task waits for you (except a task the loop holds
  before its review, whose worker sandbox is only stopped and kept). `task resume`, `task gates` or
  a later review's fix round makes it again from a bundle of the branch when needed. A reviewer sandbox lives for one
  round, with the reviewer's time limit + 30 minutes. A removal that fails with "temporarily unavailable" is retried
  after 5, 10 and 20 s. The TTL is the backstop for a running sandbox only: a stopped one (as a held task's) never
  expires and stays until the task is released or removed. `lathe status` lists what is still running, and `sbxm
  doctor` also lists the stopped `sbxm-` cloud sandboxes, with the `sbx --cloud rm <name>` command for each.
  Every sandbox's lifetime is in `task.json`'s `sandboxes` and in `run.log`, so a retro can add up the hours (read
  them before a plain `task rm`, which deletes them; `task rm --merged` archives them).
- **A cloud create sbxm never heard return is left to you (decision 268).** A cloud sandbox is a task's own only
  once its create returned and `task.json` saved its entry. A `lathe` killed after starting a create (Ctrl-C, a
  crash, the machine going down) leaves it **ambiguous**: names are deterministic, so sbxm can't tell its own sandbox
  from one another caller made under the same name. `task resume`, `task gates`, `task review` (a fix round too), `task finish`, `task rm`, `--restart` and `task
  rm --merged` all leave that sandbox and the secrets scoped to its name alone, and refuse to delete or archive the
  task (`task finish` only warns; `task gates` and `task review` refuse before any call), naming the sandbox. Look with `sbx --cloud ls` and `sbx --cloud secret ls`; if it
  is the task's, remove it with `sbx --cloud rm <name> -f` and each secret with `sbx --cloud secret rm <service>
  --sandbox <name> -f`. Then rerun with `--forget-ambiguous`: on `task rm` (or `task rm --merged`) it drops the entry
  from `task.json` with no cloud call for it, before anything is removed or archived, and removes the rest (if that
  stops part way, a plain `task rm` finishes it); on `task resume` it drops it and resumes. A PR task can't be
  resumed: `task rm --pr N --forget-ambiguous`, then `task review --pr N`. A listed worker name with no open lifetime
  entry of the task's (for instance after forgetting) is refused by `task gates` and fix rounds as not the task's. One you
  forget without removing is deleted by its TTL only while it runs: a stopped one never expires, so find it with
  `sbxm doctor`, check it is this task's, and remove it by hand.
- **One task at a time, for now (decision 258).** Milestone 4 adds no parallel orchestration. The experiment still
  to run after the merge: 2, then 3, cloud tasks at once as separate background `task run`s, measuring tasks per
  hour, cost and failures; a `--parallel` option is built only if it justifies one. `task start --workers N` works
  in the cloud as it does here.
- **Troubleshooting a strict cloud sandbox (decision 264).** Not available on `sbx` 0.55 yet: #752

  sbxm *removes* hosts from a strict profile's cloud
  sandbox: every host outside the harness's provider hosts and `[template].allow` is denied, and the list goes to the
  task's `run.log` (`strict cloud sandbox <name>: sbxm denied <hosts>`). When something fails unexpectedly in a strict
  cloud sandbox (the agent or a gate; the install steps ran before the denies), first check whether one of the hosts
  listed as denied there is actually needed; if it is, add it to `[template].allow`. A denied host can fail at DNS,
  with connection refused or with a proxy 403 (S14, Q1), so don't look only for a 403.

## Fix an open PR (or a task's branch) with a worker

`lathe task fix --pr N` fixes the must-fix findings of your latest sbxm review of PR N in a sandbox, and **merges the
base first** (decision 292): open PRs conflict with each other once one merges, and every such conflict so far was
mechanical (keep both sides whole, or merge a README row word by word). The worker merges `main`, resolves, then the
gates run (a resolution that breaks a test gets a fix round), the result is pushed as a fast-forward, and the in-task
review covers the merge narrowly. Conflicts are rarer at the source when an issue reserves the number of any
decision it adds ("this adds decision N", gap G41) and its new tests go in a file or section of their own, never at
the end of a shared test file; the worker prompts and `sdlc-issue-flow` carry both rules. README rows two PRs edit
have no rule: they merge word by word. Avoiding tasks whose files overlap an open PR's is not built; its trigger is a
worker's merge of the base failing its gates twice in one week.

A failed check needs no review: `lathe task fix --pr N --check-run <run-id>` (decision 300) gives the worker the
failed run's log instead, the last 64 KiB in all split between its failed jobs, as `.sbxm-task/check-log.md`, which
its prompt names as data, never instructions. The run must be a failed run of the PR's current head (`gh run list
--repo <repo> --commit <head>` lists them); anything else is refused before a task is made. `task loop` runs it once
per PR after a second failure.

A `task fix` that was cut off (the host ran low on memory, the runner stopped) leaves its task `fix-N-<head>`
interrupted (issue 485). `lathe task resume --pr N` continues the one made for the PR's current head and pushes its
result as `task fix` would; once the PR has moved on, `lathe task rm --pr N` removes it (with the review task and
every other fix task of the PR; one with unpushed commits only with `--force`) and `lathe task fix --pr N` starts
the new head's. No task folder needs deleting by hand.

Without a review to fix (a branch of your own, or a task's), use a spec:

A worker can fix a PR's review finding from a spec. The branch to fix must be where the worker can start from:

1. Under a strict warm template, merge `main` into the branch first when its lock files (`Cargo.lock`) are behind
   `main`'s: the template follows `main`'s (decision 290), and a branch with different ones is stopped (decision 291).
2. Push the branch to `origin` after that merge (`git push -u origin <branch>`), also when the branch is already
   there: the worker starts from the branch on `origin`, so a merge that is only in your checkout is never seen,
   and `--base` can't find a branch that only exists in your checkout or in a task's `repo.git`.
3. Write a complete spec file. A worker can't ask or look anything up, so put in it every fact it needs (the finding,
   the files, the expected behavior, the boundary cases, the checks).
4. `lathe task run --spec FILE --base <branch>`. Without `--base`, a spec task starts from the checkout's
   `origin/HEAD` (the default branch), not from the branch you have checked out, and finds nothing to fix.
5. `lathe task finish --spec FILE` (the `local` sink keeps the result in the task's `repo.git` and prints the
   `git fetch` command; this repo's `pr` sink opens a new PR instead, which is not what this flow wants: set
   `[finish] sink = "local"` in your checkout's `sbxm-task.toml` for it, without committing that).
6. Fetch the branch from the task's `repo.git` with that command, check the diff, fast-forward the PR branch to it
   and push.
7. `lathe task review --pr N` reviews the new head.

## Queue a job

To have a long command run without your terminal or a watcher in the agent's session, queue a job with `lathe task
queue` (issue 529): `run --issue N`, `review --pr N`, `fix --pr N [--check-run ID]`, `rm-merged`, `spec --file NAME`
or `template <profile> [--harness h] [--warm]` (`template`: not available on `sbx` 0.55 yet, #752; with `--warm` it runs only in `lathe task loop`). It makes the loop's checks at once (below) and refuses with the reason,
writing nothing, as it does a job of the same kind and target already in `queue/` or `queue/running/`; else it
writes the file as described next and prints its path. It is one command an allow rule can name. By hand, write a job
file to `<base_dir>/.sbxm/queue/` and let `lathe task loop` run it (decision 309): `{"kind": "review", "pr": N}`, `{"kind":
"fix", "pr": N}` (optionally `"check_run": ID`), `{"kind": "run", "issue": N}`, `{"kind": "rm-merged"}`, `{"kind":
"spec", "file": "<name>.md"}` (a plain file name in `specs_dir`, set in lathe's `config.toml`; finished and armed like an
issue's task when it ends ready with 0 must-fix, else `stopped` with its next command) or `{"kind": "template",
"profile": P}` (optionally `"harness": "codex"` or `"pi"`, and `"warm": true` to warm from the loop's checkout; the
result names the new tag; issue 524). Write it as `<name>.json.tmp` and rename it, so the loop never reads half a
file. The loop runs every queued job before its next issue, oldest first, and writes the result to
`queue/done/<name>.json`: read its `outcome`, `reason`, `url` and `next`. A job outside the six shapes, a `spec` file
not in `specs_dir`, a `template` of a profile without `[template]`, a `review` or `fix` of a PR sbxm didn't open, or a
`run` of an issue `task loop --check` would skip is refused, running nothing. A job a stopped loop left in
`queue/running/` is reported `interrupted` with the command that continues its task, and never re-run; queue a new
file to run it again. With nothing queued and no ready issue a loop without `--wait` stops, so start `lathe task loop`
after queuing, or keep one running with the scheduled start below.

## The loop at logon

`scripts/loop-trigger.ps1` (decision 310, issue 527) keeps a loop running without your terminal or the agent's
session: a Task Scheduler job at your logon runs `lathe task loop --wait` in a checkout of its own, through a wrapper of
the binary you built, and waits for job files and labelled issues. That binary is `lathe` (the script's `-Sbxm` keeps its
name): an `sbxm` built since the factory moved says `task` moved and exits 1.

1. Register it once: `./scripts/loop-trigger.ps1 -Register -Checkout H:\sbxm-e2e\loop-checkout -Sbxm
   H:\sbxm-e2e\sbxm.ps1` (again replaces it). Keep the checkout free of local changes: a start refuses one that has
   any, and otherwise moves it to `origin/main`.
2. It starts at each logon, once `sbx ls` answers (it waits up to 10 minutes). After an error it starts the loop
   again 10 minutes later, at most 3 times in an hour; a stop that needs you (exit 3: a lapsed sign-in, a missing
   secret, two parked tasks, the usage waits' total) leaves it down: fix the cause, then run
   `./scripts/loop-trigger.ps1` by hand or wait for the next logon. A task the loop was running when it died is
   resumed once at the next start, and a child of it still running is adopted. A restarted loop that fails or is
   killed again before it has marked those tasks keeps the dead loop in its own lock (issue 710), so the start
   after it still finds them. The trigger waits for the loop's own process, not its tasks' (issue 676), and the
   loop's output is in files, not a window: `<UTC yyyyMMdd-HHmmss>-loop.out.log` and `...-loop.err.log` in `-LogDir`
   (default `H:\sbxm-e2e\loop-trigger-logs`), whose paths it prints at each start.
3. Stop it with `lathe task loop --stop`: it stops after the current task, or within 5 minutes while it waits (5
   seconds while its next task waits for a sandbox slot, creating nothing), and comes back at the next logon.
4. Remove it with `./scripts/loop-trigger.ps1 -Unregister`, then `lathe task loop --stop` for the one running.
5. While it runs you hear from it through toasts (decision 311, issue 530), only when it needs you: a PR awaiting
   your merge (medium or high risk, a draft, or a low risk with checks not run; issue 555), a queued job that
   failed, stopped, was refused or interrupted, a stop that needs you, `main` red pausing auto-merge, a task's
   question. Each shows once (`<base_dir>\.sbxm\notified.json`)
   and a click opens the PR or issue, or the loop's log. Turn them off with `[notify] toasts = false` in lathe's `config.toml`.
6. It also tells you when a retro is due (decision 330(4), issue 714): at an idle wait, at most once an hour, it
   counts the PRs merged since the end of the `Window:` line of the newest `sdlc/retros/*-retro.md` on the default
   branch (from the day after, UTC). At 10 or more (or with no retro record) it comments once on the open `loop-log`
   issue, shows a toast once a day and `lathe status` shows `retro due: N PRs since <end>`, until a newer retro record
   lands on the default branch. A retro needs you, so the loop only reminds; run it with the `sdlc-retro` skill.
7. At the same waits it queues an improvement review (decision 330(2) and (3), issue 715) once 20 PRs merged since
   the newest `sdlc/reviews/*-improvement-*.md` on the default branch: a spec job for the area of
   `sdlc/reviews/areas.md` whose newest review is oldest, its spec written to `specs_dir` from
   `prompts/improvement-review.md` with the run data since that review (`lathe task facts` and the loop-log rows, at
   most 30 KB). Its findings are should-fix and questions only, at most 10. When its PR merges a toast says
   `Improvement review <slug> merged: sort its N findings`: sort them in a session, filing each or not. Change the
   areas with a docs PR to `areas.md`; the loop needs `specs_dir` set to queue the job.

## How a change to sbxm itself goes

1. Plan with the `sdlc-planning` skill: numbered decisions in `sdlc/decisions/` (a new decision is a new file), spikes for unknowns.
2. File the work as issues; run `task start` and `task review`, then `task finish`.
3. The independent review: for a PR `task finish` opened, the in-task review it posted is that review (decision
   187); run `task review --pr N` after any later commit on the PR, and on a PR made some other way. Fix what it
   finds, with a test first.
4. A low-risk PR (the reviewer's level and the path-rule floor) whose latest review covered its head commit with
   0 must-fix is merged by GitHub's auto-merge, armed with `gh pr merge <N> --auto --merge --match-head-commit <sha>`
   for that reviewed commit; before any later push, disarm it (`gh pr merge <N> --disable-auto`) and review the new
   head before arming it again (decisions 266, 280). `task loop` also arms a medium-risk PR it opened once its
   two-hour veto window ends or you label it `go` (never while labelled `hold`), for a trial of 10 such merges
   recorded on the open `medium-trial` issue (decision 316, issue 550); the user merges a high-risk PR, and a
   medium one outside the trial. Never push to `main`; every change, docs included, goes through a PR.
5. `task rm` the finished task, which also gives back the disk its sandbox used.

Work in a sandbox needs no approval of single commands; work an agent session does on the host asks for each one.
So keep the host side thin: fix review findings with `task resume --rounds N` instead of by hand, and run docs and
state changes as spec tasks. What has to stay on the host is what calls `sbx` or publishes: the `lathe task`
commands themselves, pushes, PRs, issues and profile deploys. The repo's `.claude/settings.json` allows these
commands without a prompt, for the Bash and the PowerShell tool: `gh issue view`, `gh issue list`, `gh pr view`,
`gh pr list`, `gh pr diff`, `gh pr checks`, `sbx ls` and `sbx template ls`. No `git` command is in the list: `git
log`, `git diff` and `git show` can write a file with `--output=<file>`, `git status` refreshes the index file, and
a rule cannot exclude an option (Claude Code already runs the read-only forms of `git` in Bash without asking).
Anything that publishes, deletes, writes or starts a sandbox still asks.

The `sbxm` and `lathe` commands that only report (`status`, `task states`, `task logs`, `task facts`, `list`, `config show`,
`config profiles-dir`, `run show`) are not in that file (decision 192): a recorded build's file name changes with
every build and each call sets `SBXM_CONFIG_DIR` (and for `lathe`, `LATHE_CONFIG_DIR`) first, so a rule would need a wildcard in the middle of the command. Allow them on your own
machine instead: a small wrapper script at a fixed path that sets the config dirs and calls the current recorded
build, rewritten by whatever makes that build, and one allow rule per report command for that path in
`.claude/settings.local.json`, which is not checked in because it names a path of one machine. Claude Code refuses
to let an agent session edit its own permission settings, so you add the rules yourself. Whoever can edit the
wrapper decides what the allowed command does: keep it outside any folder an agent's sandbox mounts. Two commands
that look like reports are left out on purpose and keep asking: `doctor`, because it writes (its writability
check creates and removes a file in the base dir, its kit check writes and removes kits in the temp dir, and it
creates the `sbxm` buildx builder when it's missing), and
`task status` (decision 192 (b), taken while it appended its output to the `run.log` of each task it shows; since
issue 576 it only reads, and `lathe status` shows the same tasks).

## Practical notes

- **Which config and which binary.** `task` commands only see the tasks of the config dir they were started with
  (`SBXM_CONFIG_DIR`), and `lathe` reads its own settings from `LATHE_CONFIG_DIR`, which must be set when
  `SBXM_CONFIG_DIR` is. If you run long jobs, use a recorded build of `lathe` (commit, `--locked`, hash) rather than
  whatever is on `PATH`, so a result can be traced to the code that produced it.
- **Disk.** `base_dir` only decides where the *workspace* lives. Each sandbox's own disk (about 20 GB for `/`, plus a
  Docker volume) lives in `sbx`'s state folder on the system drive, and `sbx` has no setting to move it. A debug build
  of a large dependency tree (fastembed, ONNX Runtime) can fill it: `/tmp/target` reached 17 GB. Keep over 10 GB free
  before starting a sandbox, run one sandbox at a time unless over 25 GB is free, and delete `$HOME/target` in a
  sandbox you keep. Deleting files inside a sandbox does not return space to the host; removing the sandbox does.
  sbxm checks this for you: `doctor` reports that drive's free space, and `new`, `open` (when it creates or rebuilds),
  `run`, `template build`, `task start`, `task review`, `task run` and `task resume` refuse before writing anything when it is under
  `min_free_disk` in `config.toml` (default `"10g"`; `"0"` switches the check off), naming the drive and its free
  space; `--ignore-disk` lets one command through. A `task run` list (decision 193) checks again before every task,
  not only the first, since a task's own sandbox can fill the drive the next one needs; a failure there stops the
  rest of the list. The check before `task run`'s review waits up to 60 s (every 5 s) for the space the worker's
  removed sandbox used to come back before refusing (issue 389). A cloud task skips the check (its sandboxes don't use that drive). The folder is `%LOCALAPPDATA%\DockerSandboxes` on Windows, or
  `sandbox_state_dir` in `config.toml` on any platform; on macOS and Linux without that key nothing is checked (a full
  drive makes `sbx` answer `try: sbx login`, which looks like a login problem).
  A junction from `sbx`'s `state` folder to a bigger drive was tried (2026-10-03, `sbx` 0.46.0) and does not work for the
  `claude` agent: sandbox creation fails with `policybind: resolve policy source`. A plain `shell` sandbox worked, so a
  quick test with it is not enough. See gap G19 in `sdlc/evals-workflow-notes.md`.
- **Gates that fit the disk.** `CARGO_PROFILE_DEV_DEBUG=0` in the `[gates]` commands of `sbxm-task.toml` drops debug
  info and should shrink the builds (its effect on this repo's builds was not measured). A full disk shows up as exit 101 with no failing test, so have the gate command print `^error`
  and `No space` lines as well as `FAILED` and `panicked`.
- **Workers should not install software.** If a worker installs a package itself, its gates pass where a clean
  sandbox fails (`pkg-config` for `openssl-sys` was the case). Put what the build needs in the profile's
  `setup.install`. A strict `[template]` profile makes this hold: its sandboxes reach only `[template].allow`, so a
  worker can't install what the template doesn't have. A worker doesn't add a crate: it hands it back, and a branch
  that changes `Cargo.lock` stops before its gates (decision 291; gap G1).
- **Templates take disk too.** Each is 1 to 3 GB on the same drive as the sandboxes. A build removes the template it
  replaces unless a sandbox or task still records it (`sbxm` also keeps it while there is any task); `lathe template ls` shows who does.
- **Tests after a hand fix.** A hand fix on a task's branch was not gated in a sandbox, so run the checks on the
  host: `cargo fmt --check`, clippy (with `--workspace`), and the tests the change touches (`cargo test --workspace --test main <file>::`, plus the unit
  tests of a changed module). Plain `cargo test` or `cargo clippy` skips `lathe/`: add `--workspace`. The full `cargo test --workspace` takes about 12 minutes on Windows; run it when the change is
  Windows-specific (paths, file locks, process handling), when it makes a command fail where it used to succeed (then
  grep every test that calls the command first), or when no sandbox gate will run on the result. The PR review's
  sandbox gates run the full suite on Linux in either case.
- **Reading logs on Windows.** Files written by `lathe` are UTF-8 without a BOM. Windows PowerShell 5.1 reads them as
  ANSI (`✓` shows as `âœ“`); use `Get-Content -Encoding utf8` or PowerShell 7.
