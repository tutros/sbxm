# Working with sbxm: workflow and use cases

This is the map. `README.md` is the reference for every command and flag (`sbxm <command> --help` shows the options);
this file shows how the commands fit together and when to use which. `sbxm` has one use on top of a one-time
setup, a sandbox for a project;
comparisons and GitHub issues are `lathe`'s.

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
   `[notify]` and `specs_dir` go there, not in sbxm's file. Then `lathe doctor`. [lathe's `config.toml`](https://github.com/tutros/lathe/blob/main/docs/reference.md#lathes-configtoml)
   has the old and new place of each key.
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

- `sbxm new` and `open` are refused (`this PC runs no local sandboxes: sandbox_slots = 0 in <path>`). `list`, `stop`
  and `rm` keep working.
- `template build`, `template ls` and `template rm` are refused whatever the slot count, with another message:
  templates are not on `sbx` 0.55 yet (#752).
- `doctor` checks each profile's `secrets.services` against the cloud's global secrets.
- `lathe`'s tasks run in the cloud there: see [*Running tasks in Docker Cloud
  Sandboxes*](https://github.com/tutros/lathe/blob/main/docs/reference.md#running-tasks-in-docker-cloud-sandboxes).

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
`lathe` is built from [`tutros/lathe`](https://github.com/tutros/lathe) and also runs tasks and comparisons (`lathe task`,
`lathe run`, `lathe status`; the `sbxm` commands of those names only say they moved).

A profile opts in with `[template]` (README, *Templates*). From then on every sandbox of that profile — `new`, `open`,
every `lathe task` sandbox, `lathe run`'s contestants and judge — starts from the template and gets only
`[template].allow`. When the template is stale or missing, a `strict` profile refuses and names the command to run.
One case needs no command (decision 290): when `main`'s lock files changed since a strict warm template was built, the
first `lathe task` sandbox that needs it rebuilds it from a clean checkout of `main`'s tip and goes on (about 4.5 min
per harness), and a second task needing it meanwhile waits for that build. A task whose own branch changes the lock
files stops instead, with a "Needs a decision" hand-back (decision 291): add the crate to `main` in a small PR of its
own, merge it, then resume the task. A non-strict profile warns and installs as before. `sbxm doctor` lists the templates and warns about stale ones, missing images and templates
over 14 days old (the agent inside is frozen at the version it was saved with; rebuild to update it).

## Comparisons, and GitHub issues to pull requests

Both are [`lathe`](https://github.com/tutros/lathe), the software factory, which uses sbxm as its library: see its
[workflow guide](https://github.com/tutros/lathe/blob/main/docs/workflow.md).

## How a change to sbxm itself goes

1. Plan with the `sdlc-planning` skill: numbered decisions in `sdlc/decisions/` (a new decision is a new file), spikes for unknowns.
2. File the work as issues; run `lathe task start` and `lathe task review`, then `lathe task finish`.
3. The independent review: for a PR `lathe task finish` opened, the in-task review it posted is that review (decision
   187); run `lathe task review --pr N` after any later commit on the PR, and on a PR made some other way. Fix what it
   finds, with a test first.
4. A low-risk PR (the reviewer's level and the path-rule floor) whose latest review covered its head commit with
   0 must-fix is merged by GitHub's auto-merge, armed with `gh pr merge <N> --auto --merge --match-head-commit <sha>`
   for that reviewed commit; before any later push, disarm it (`gh pr merge <N> --disable-auto`) and review the new
   head before arming it again (decisions 266, 280). `lathe task loop` also arms a medium-risk PR it opened once its
   two-hour veto window ends or you label it `go` (never while labelled `hold`), for a trial of 10 such merges
   recorded on the open `medium-trial` issue (decision 316, issue 550); the user merges a high-risk PR, and a
   medium one outside the trial. Never push to `main`; every change, docs included, goes through a PR.
5. `lathe task rm` the finished task, which also gives back the disk its sandbox used.

Work in a sandbox needs no approval of single commands; work an agent session does on the host asks for each one.
So keep the host side thin: fix review findings with `lathe task resume --rounds N` instead of by hand, and run docs and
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
`lathe task status` (decision 192 (b), taken while it appended its output to the `run.log` of each task it shows; since
issue 576 it only reads, and `lathe status` shows the same tasks).

## Practical notes

- **Which config and which binary.** `lathe task` commands only see the tasks of the config dir they were started with
  (`SBXM_CONFIG_DIR`), and `lathe` reads its own settings from `LATHE_CONFIG_DIR`, which must be set when
  `SBXM_CONFIG_DIR` is. If you run long jobs, use a recorded build of `lathe` (commit, `--locked`, hash) rather than
  whatever is on `PATH`, so a result can be traced to the code that produced it.
- **Disk.** `base_dir` only decides where the *workspace* lives. Each sandbox's own disk (about 20 GB for `/`, plus a
  Docker volume) lives in `sbx`'s state folder on the system drive, and `sbx` has no setting to move it. A debug build
  of a large dependency tree (fastembed, ONNX Runtime) can fill it: `/tmp/target` reached 17 GB. Keep over 10 GB free
  before starting a sandbox, run one sandbox at a time unless over 25 GB is free, and delete `$HOME/target` in a
  sandbox you keep. Deleting files inside a sandbox does not return space to the host; removing the sandbox does.
  sbxm checks this for you: `doctor` reports that drive's free space, and `new`, `open` (when it creates or rebuilds),
  `template build`, `lathe run`, `lathe task start`, `task review`, `task run` and `task resume` refuse before writing anything when it is under
  `min_free_disk` in `config.toml` (default `"10g"`; `"0"` switches the check off), naming the drive and its free
  space; `--ignore-disk` lets one command through. A `lathe task run` list (decision 193) checks again before every task,
  not only the first, since a task's own sandbox can fill the drive the next one needs; a failure there stops the
  rest of the list. The check before `lathe task run`'s review waits up to 60 s (every 5 s) for the space the worker's
  removed sandbox used to come back before refusing (issue 389). A cloud task skips the check (its sandboxes don't use that drive). The folder is `%LOCALAPPDATA%\DockerSandboxes` on Windows, or
  `sandbox_state_dir` in `config.toml` on any platform; on macOS and Linux without that key nothing is checked (a full
  drive makes `sbx` answer `try: sbx login`, which looks like a login problem).
  A junction from `sbx`'s `state` folder to a bigger drive was tried (2026-10-03, `sbx` 0.46.0) and does not work for the
  `claude` agent: sandbox creation fails with `policybind: resolve policy source`. A plain `shell` sandbox worked, so a
  quick test with it is not enough. See gap G19 in `sdlc/evals-workflow-notes.md`.
- **Gates that fit the disk.** `CARGO_PROFILE_DEV_DEBUG=0` in the `[gates]` commands of `lathe.toml` drops debug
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
  host: `cargo fmt --check`, clippy, and the tests the change touches (`cargo test --test main <file>::`, plus the unit
  tests of a changed module). The full `cargo test` takes about 12 minutes on Windows; run it when the change is
  Windows-specific (paths, file locks, process handling), when it makes a command fail where it used to succeed (then
  grep every test that calls the command first), or when no sandbox gate will run on the result. The PR review's
  sandbox gates run the full suite on Linux in either case.
- **Reading logs on Windows.** Files written by `lathe` are UTF-8 without a BOM. Windows PowerShell 5.1 reads them as
  ANSI (`✓` shows as `âœ“`); use `Get-Content -Encoding utf8` or PowerShell 7.
