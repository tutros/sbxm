# sbxm

`sbxm` creates and manages per-project Docker Sandboxes (`sbx`) from one
shared, versioned config. Each project gets a folder on your machine, and each coding agent (Claude Code, Codex,
Pi or Antigravity) gets its own sandbox for it, built with your network allowlist, environment, secrets, instructions
and setup steps.

sbxm enforces nothing itself: `sbx` does the isolation, the deny-by-default egress proxy and secret injection. sbxm
turns your config into v3 `sbx` kits, passes them to `sbx create`, and remembers what each sandbox was built from, so it
can tell you when the config has changed since.

For how the commands fit together (sandboxes here; comparisons and GitHub issues in
[lathe](https://github.com/tutros/lathe/blob/main/docs/workflow.md)), with use cases, see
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

Or run `just install`. Without installing, run it from this folder as `cargo run -- <command>` (the `justfile` recipes do
that).

This installs `sbxm`, the sandboxes. The software factory (`lathe task`, `lathe run` and `lathe status`) is its own
repo, [`tutros/lathe`](https://github.com/tutros/lathe). `sbxm task`, `sbxm run` and `sbxm status` moved to `lathe`:
each prints where it went and exits 1.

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

## Commands

What a command prints is best-effort (issue 667): if its screen goes away (a closed pipe, a closed console), the command carries on.

| Command | What it does |
|---|---|
| `sbxm config init` | Writes a starter `config.toml` and `default` profile. Refuses to overwrite either. |
| `sbxm new <project> [--harness h] [--profile p] [--seed dir]` | Creates `<base_dir>/<project>` if missing (or reuses it), builds the kits from the profile and the project's `sandbox.toml`, checks them with `sbx kit validate`, and creates the sandbox. Doesn't attach. Refuses a harness that already has a sandbox for the project, before writing anything; open that one with `sbxm open <project> --harness h` (or `--rebuild` it). `--seed` copies a folder into a *new* project. |
| `sbxm open <project> --harness h [--rebuild]` | Attaches to the sandbox, starting it if it's stopped and creating it if it's missing. Refuses if the config changed since the sandbox was built; `--rebuild` recreates it. |
| `sbxm list [--json]` | Lists sbxm's sandboxes with project, harness, status and whether their config is `current` or `changed`. Flags orphans (a sandbox sbxm has no record of, or a record without a sandbox) and says how to fix each. |
| `sbxm stop <project> --harness h` | Stops the sandbox. |
| `sbxm rm <project> --harness h` | Removes the sandbox and sbxm's record of it. The workspace is kept. |
| `sbxm rm <project> --purge [--yes]` | Removes **every** sandbox of the project, then deletes the workspace and its metadata, after you confirm the exact paths. Without a terminal it needs `--yes`. Can't be combined with `--harness`. |
| `sbxm config show [project] [--profile p] [--harness h] [--kits]` | Prints the merged config exactly as it's hashed, the hash, and with `--kits` the generated kits. For a project whose sandbox came from a template, the template variant (its `[template].allow`, no install steps); with `--profile`, the install variant. Creates nothing. |
| `sbxm config profiles-dir` | Prints the folder profiles are read from (`profiles_dir`, else `<config dir>/profiles`), for scripts such as `just deploy-profiles`. Loads only `config.toml`, so it fails like any command on an invalid or missing one. |
| `sbxm template build <profile> [--harness h] [--ignore-disk] [--no-wait]` | Not available on `sbx` 0.55 yet: #752. Builds the profile's template for one harness (`claude` by default; `codex` and `pi` too, others are refused): creates a build sandbox `sbxm-template-<profile>-<harness>` with the profile's install steps and its `[network]` allow list, stops it, saves it with `sbx template save` under a fresh tag (`sbxm-<profile>-<harness>:<hash12>-<UTC time>`), and removes the build sandbox and its workspace, also after a failure. Prints the tag and writes the record `<base_dir>\.sbxm\templates\<profile>-<harness>.json`. The previous template of the same profile and harness is then removed, unless a sandbox or task still records it (the build says so and it stays until a later build). `sbxm` reads no task record, so it also keeps the previous template while `<base_dir>\.sbxm\tasks` holds anything or can't be read, naming `lathe template build`, which removes it later. Refused before anything is written for a profile without `[template]`, an `sbx` older than 0.55.2, a drive under `min_free_disk`, or a second build of the same profile and harness while the first is still running; leftovers of an interrupted build are removed first. `--warm` is refused, naming the `lathe` command that warms a template (see [lathe's commands](https://github.com/tutros/lathe/blob/main/docs/reference.md#commands)). Takes the machine's sandbox slot first when `sandbox_slots` is set, waiting for a free one; `--no-wait` refuses instead, naming its holder (see *The sandbox slots*). |
| `sbxm template ls` | Not available on `sbx` 0.55 yet: #752. One line per template record: profile, harness, tag, cold or warm, size, age, and how many use it; flags a record whose image is gone from `sbx`. It counts the sandboxes only and says so in a line after the list. |
| `sbxm template rm <profile> [--harness h]` | Not available on `sbx` 0.55 yet: #752. Removes the template's images (its tag and any earlier tags kept for a user) and its record. Refused while any sandbox (`state.json`) records one of them, naming each; remove those first. `sbxm` reads no task record, so it refuses while `<base_dir>\.sbxm\tasks` holds anything or can't be read, naming the `lathe template rm` command. Refused while a build of the same profile and harness is running. |
| `sbxm doctor` | Checks `sbx` (on `PATH`, at least 0.55.2 with a `warn` for a newer one than sbxm was tested with, daemon answering, signed in: a `FAIL` naming `sbx login` when not, issue 445), Docker's engine and the `sbxm` buildx builder (created when missing, the one thing `doctor` changes; see *Kits and the cloud*), the running cloud sandboxes (a stopped one never expires: a `warn` naming the `sbx --cloud rm` command), the config, every profile, every project with each of its sandboxes (secrets stored, kits valid), the base dir (exists, writable, not a temp folder, at least 10 GiB free), the free space of the drive `sbx` keeps its sandboxes on (see *The sandbox drive*), and the templates: one line each with size and age, the total (the count and summed `sbx` sizes of every recorded image `sbx` still lists, previous ones a rebuild kept because they are in use included; only the recorded sizes of the current images when `sbx template ls` fails), and a `warn` line for an image gone from `sbx`, a stale template (the profile's install steps or build allow list changed), a profile that no longer has `[template]`, or a template over 14 days old (its agent is frozen at the version it was saved with). Each line starts with `ok`, `skip` (a check that couldn't run, with how to make it run), `warn` (a problem that doesn't fail `doctor`) or `FAIL`. Exits non-zero if anything fails. `sbxm doctor` says nothing about the account's network policy. |

`lathe`'s commands are in [its reference](https://github.com/tutros/lathe/blob/main/docs/reference.md#commands).

`--harness` defaults to `claude` for `new` and `config show`; `open`, `stop` and `rm` (without `--purge`) require it, so they never act on the wrong sandbox by default (issue #33). `sbxm <command> --help` shows every option.

Every command that can create a sandbox (`new`, `open` when it creates or rebuilds one, and `template build`) first
checks the free space of the drive `sbx` keeps its sandboxes on and
refuses, before writing anything, when it is under `min_free_disk`, naming the drive, the free space and the flag
that overrides it: `--ignore-disk` lets that one command through. See *The sandbox drive*.

### The `justfile`

`just` lists the recipes. Recipes run sbxm through `cargo run`, so they always use the current code, and the
`justfile` uses PowerShell 7 (`pwsh`) as its shell on every platform.

**Setting up**

| Recipe | What it does |
|---|---|
| `just deploy-profiles` | Copies the repo's `profiles/*` into the `profiles_dir` sbxm reads, asking `sbxm config profiles-dir` (so an invalid or missing `config.toml` stops it before anything is written). Each repo profile replaces its copy there; profiles that exist only in `profiles_dir` are left alone. It prints `new`, `updated` or `unchanged` per profile. Run it after `git pull` changes a profile; sandboxes built from the old one show config drift until you rebuild them. |
| `just init` | Writes a starter config and `default` profile (refuses to overwrite). |
| `just doctor` | Checks `sbx`, the config, every profile and project, and the base dir. |
| `just install` | Installs `sbxm` on your PATH from this checkout. |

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

**Developing sbxm**

| Recipe | What it does |
|---|---|
| `just build` | Builds the debug binary. |
| `just test` | Runs the Rust tests (`cargo test`; no Docker needed). |
| `just script-test` | Runs the Pester tests for the scripts in `scripts/` (needs Pester 5). |
| `just check` | Everything that must pass before a commit: `cargo fmt --all --check`, clippy and the tests, and `just script-test`. |
| `just real-test [base_dir]` | Runs the tests against the real `sbx` (needs `sbx login` and a base dir not on `C:`). |
| `just real-test-serial [base_dir]` | Runs the real `sbx` tests on one thread, for slow machines where the parallel run clashes. |
| `just real-test-cloud [base_dir]` | Captures what the real cloud says when logged out: run `sbx logout` and set `SBXM_REAL_CLOUD_LOGGED_OUT=1` yourself, else the test is skipped (see `tests/real_sbx_cloud.rs`). |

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
- **A cloud sandbox's TTL is at most 24 hours**, the longest `sbx` takes (see [*Running tasks in Docker Cloud
  Sandboxes*](https://github.com/tutros/lathe/blob/main/docs/reference.md#running-tasks-in-docker-cloud-sandboxes)).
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

The keys `specs_dir`, `[notify]`, `[resources] cloud_slots`, `[resources] placement` and `[resources.review_slots]`
moved to lathe's own file, and `sbxm` refuses them here, whatever their value, naming every one it finds (decision
387); see [lathe's `config.toml`](https://github.com/tutros/lathe/blob/main/docs/reference.md#lathes-configtoml).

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
  (see [lathe's commands](https://github.com/tutros/lathe/blob/main/docs/reference.md#commands)). Without any task, `sbxm` does all but the warming.
- **Build it** with `sbxm template build <profile> [--harness h]`, or warm with
  `lathe template build <profile> [--harness h] --warm <repo>` (see [lathe's commands](https://github.com/tutros/lathe/blob/main/docs/reference.md#commands)). The profile's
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
  from a template fail in a way a plain sandbox doesn't, rebuild the template first (see [*Troubleshooting* in lathe's reference](https://github.com/tutros/lathe/blob/main/docs/reference.md#troubleshooting)).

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
  runtime list, scoped to that one sandbox (see [*Running tasks in Docker Cloud Sandboxes*](https://github.com/tutros/lathe/blob/main/docs/reference.md#running-tasks-in-docker-cloud-sandboxes)).
- Deleting files needs `rm --purge` plus a confirmation showing the exact paths; links and junctions are refused.

## Checking on a sandbox

**Which sandboxes exist and are they running?**

| Command | Shows |
|---|---|
| `sbxm list` | sbxm's sandboxes with status, config drift and orphans (`--json` for scripts). |
| `sbx ls` | Every sandbox `sbx` knows about, with agent, `running`/`stopped` and workspace. A sandbox that has gone from this list is finished and removed. |

Sandbox names are `sbxm-<project>-<harness>`. No sandbox name sbxm makes
is longer than 63 characters (issue 556): a longer one (a long spec task's in `lathe`, say) keeps its start and its
role (`-claude`, `-review-codex`) and shortens the id to its leading part, its own hash or number (a spec id's
`-0b24b8`) and a 6-digit hash of the whole id (12 digits for an id with no hash of its own). When `sbx create`
fails, the error carries what `sbx` said on stderr (masked, its last 2000 bytes).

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

**Cleaning up.** Each sandbox that builds the project keeps its own `target\`, which is 3 to 4 GB. `sbxm rm <project>
--purge` removes every sandbox of a project and its workspace (asks first). Check `sbx ls` for stopped leftovers.
For a task's files, progress and cleanup, see [*Checking on a task*](https://github.com/tutros/lathe/blob/main/docs/reference.md#checking-on-a-task) in lathe's reference.

## Troubleshooting

- **Start with `sbxm doctor`.** Each failure says what's wrong and how to fix it.
- **Where and with what to run a hint's command** (issue 574): an error or hint that names a command (at a line's
  start, after `next: `, or in backticks) names it by the full path of the executable that printed it, quoted for this
  platform's shell (`& 'H:\sbxm-e2e\sbxm-a4571ff.exe' open demo --harness claude` in PowerShell on Windows,
  `'/path/to/sbxm' open demo --harness claude` in sh elsewhere), and the first one is followed at once by the lines to
  run first: `cd` into the directory the command ran in (`cd -LiteralPath` in PowerShell) and, when
  `SBXM_CONFIG_DIR` is set, the line that sets it as it was. Only the screen output does this; `--json` output keeps
  the bare `sbxm`.
- **`sbx` says `try: sbx login` although you are logged in:** the drive `sbx` keeps its sandboxes on may be full.
  `sbxm doctor` shows its free space; remove sandboxes you no longer need (`sbxm rm`).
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
- **`sbx exec`/`sbx run` print `context deadline exceeded` after the sandbox was created:** the sandbox exists; only
  the attach step timed out in a non-interactive shell. Check `sbx ls`.

## Development

`just check` runs formatting, lints, the Rust tests and the script (Pester) tests, with no Docker needed;
`just real-test` runs the tests against the real `sbx`. The repo is one crate. The software factory is its own repo,
[`tutros/lathe`](https://github.com/tutros/lathe), which uses this library as a git dependency pinned to a commit
(decision 376). See [The `justfile`](#the-justfile) for every recipe. Design decisions are numbered, one file each,
in `sdlc/decisions/`, the current milestone plan is named in `docs/project.md`, and
`AGENTS.md` describes the code layout and workflow for coding agents.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your
option.
