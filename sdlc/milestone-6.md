# Milestone 6: move sbxm to `sbx` 0.55.2

Issue #740. Decisions [334]-[344] and [353]-[367] ([364]-[367]: slice 3's kit format choices). Planned 2026-12-08. Slices 1-4 built by hand in sessions on this PC, cloud only [344](3); slices 5-7 as cloud tasks into the milestone branch, 5 and 6 at once [363]; local checks on the second PC [344](2).

## 1. Goal

sbxm works with `sbx` 0.55.2 and nothing older [360]: its parsers read 0.55's output, its kits are `schemaVersion "3"` [356] built through its own buildx builder [355], cloud sandboxes take their network allows per sandbox [361] and a TTL of at most 24 hours [340], and the unattended calls pass `--no-input` [342]. claude and codex run on the cloud as worker and reviewer [358]. A PC with `sandbox_slots = 0` runs cloud only [353], [354]. In: everything the loop needs to run cloud tasks again on this PC, and local sandboxes from kits on the second PC. Deferred: templates [357], Pi, Antigravity and Jev [358] (each a follow-up issue with a trigger), and the other new `sbx` features [342].

## 2. Plan-level choices

P1-P5 confirmed 2026-12-08, P6-P9 on 2026-12-09 (PR 747's review), all recorded as decision 362.

- **P1. Where the provider hosts come from.** Under deny-all, a cloud sandbox reaches its provider only through `--allow-network` [361]; the profiles don't list provider hosts today (the kit used to). → **Confirmed 2026-12-08 (the user chose A):** each harness adapter in `src/harness.rs` owns its provider hosts (the project's adapter rule), added to the profile's `network.allow` on every cloud create. The lists exist already for strict cloud profiles: `CODEX_PROVIDER_HOSTS` and `CLAUDE_PROVIDER_HOSTS` in `src/template.rs` move into the adapter. codex's list has six hosts; S19 part 2 passed five as flags, and the sixth, `releases.openai.com`, came from the codex agent kit's own allows, so all six are tested. claude's three are checked in slice 4 before it is done.
- **P2. A worker TTL over 24 hours.** `worker_ttl` (time limits + fix rounds + 30 min) can exceed `sbx`'s 24h cap. → **Confirmed 2026-12-08 (the user chose A):** cap at 24h and write one line in the task log saying so; the task's own time limits still apply. Refusing such a task was the other option.
- **P3. A stopped cloud sandbox never expires** (`ttl_paused: true`, no `expires_at`, S19 part 2). Tasks remove their own cloud sandboxes [263], and the TTL with `--on-timeout delete` is the backstop; the one place sbxm stops one instead is a task held before its review (issue #727, `stop_or_keep_cloud_worker` in `src/task/pipeline.rs`), which relied on the TTL to delete it. → **Confirmed 2026-12-08 (the user chose A):** a held task still stops and keeps its worker sandbox; `sbxm status` shows a stopped cloud sandbox as "stopped, never expires", `doctor` lists sbxm's stopped cloud sandboxes with the `rm` command, and the held task's record says its sandbox won't expire; sbxm removes nothing on its own. Removing the held task's sandbox and recreating it on release (as `task resume` does) was the other option, not chosen.
- **P4. Which `sbx` calls get `BUILDX_BUILDER`.** → **Confirmed 2026-12-08 (the user chose A):** every call `SbxBackend` makes (one place, no per-command rule); only kit builds read it.
- **P5. Fixtures.** → **Confirmed 2026-12-08 (the user chose A):** the 0.55.2 captures from S19 part 2 replace the 0.46 fixtures in `src/backend/fixtures/`, scrubbed (ids, account names, timestamps kept only where parsed); no 0.46 fixture is kept [334]. **Amended 2026-12-09:** four cloud errors S19 didn't capture (not logged in, `cp` symlink refused, create shape refused, create skills refused) are captured by hand on 0.55.2 in the slice that uses them; the two `exec` stream-error fixtures, which can't be triggered on demand, stay marked "0.46, unverified on 0.55", and a follow-up issue recaptures them when one is seen.
- **P6. The config's `min_sbx_version`.** `config init` writes `min_sbx_version = "0.43.0"` into every config, so a floor that only replaced its default would still accept 0.43. → **Confirmed 2026-12-09 (the user chose A):** the key goes; `SBX_MIN` is the only floor. `config init` (`src/commands/config_init.rs`) stops writing it; a config that still has it parses (the key stays as a deprecated, ignored field, since the config refuses unknown keys) and `doctor` warns that it is ignored. Refusing a config with the key was the other option, not chosen: every existing config would break.
- **P7. Strict cloud profiles.** `check_strict_cloud` and `hold_strict_cloud` (`src/template.rs`) deny, per sandbox, every host outside the provider list; on 0.55 that list also holds the agent kit's hosts, and a per-sandbox deny under governance is untested. → **Confirmed 2026-12-09 (the user chose A):** a profile with `[template].strict = true` is refused in M6 with a clear message naming the templates follow-up issue; strict cloud comes back with templates [357], whose issue checks the per-sandbox deny under deny-all. Keeping it, with a slice 4 check, was the other option, not chosen.
- **P8. `doctor`'s deny-all check.** → **Confirmed 2026-12-09 (the user chose A):** `doctor` reads `sbx --cloud policy ls --json` and fails unless the account mode is `deny-all`, only when `cloud_slots > 0`; otherwise it prints one line saying the check was skipped (the second PC may have no cloud login).
- **P9. The kit's runtime allow list.** → **Confirmed 2026-12-09 (the user chose A):** `src/kit.rs` keeps writing the runtime allow list into the common kit: a cloud sandbox ignores it under deny-all (S19 part 2), where the `--allow-network` flags carry the list, and the second PC's local sandboxes may still read it [361].

## 3. Structure (dependency order)

- `src/backend/sbx.rs`, `src/backend/mod.rs`: the 0.55 shapes (`ls` and `template ls` bare arrays; `ttl_paused`; optional `flavor`; the `http` key of `policy ls`; local `secret ls`'s new object), `create` args (`--allow-network`, `--no-input`, TTL cap), `BUILDX_BUILDER` on every call.
- `src/kit.rs`: `schemaVersion "3"`, the `# syntax=docker/sandbox-kit:3` first line, `requires: ["<agent>"]` [356]; still the only module that knows the format; the runtime allow list still written (P9).
- `src/harness.rs`: provider hosts, moved from `src/template.rs` (P1); Pi and Antigravity refused on this `sbx` [358].
- `src/config.rs`, `src/commands/config_init.rs`: `min_sbx_version` deprecated and ignored, no longer written (P6).
- `src/config.rs`, `src/slot.rs`, `src/commands/task_loop.rs`: `sandbox_slots = 0` accepted and routed [353], the loop's refusal [354].
- `src/commands/doctor.rs`: the single version floor and tested-up-to [343], the ignored `min_sbx_version` (P6), the `sbxm` builder, Docker Desktop, stopped cloud sandboxes (P3), the account's deny-all (P8).
- `src/status/`: a stopped cloud sandbox shown as "stopped, never expires" (P3).
- `src/template.rs`, `src/eval/jev.rs`: refused with a clear message [357], [358]; strict profiles refused on cloud tasks too (`check_strict_cloud`, P7).
- `src/task/lifetime.rs`: the 24h cap (P2).
- Docs: `README.md`, `docs/workflow.md`, `AGENTS.md` (v3 kits, 0.55.2, cloud only here).

## 4. Interfaces

- **Version:** one constant `SBX_MIN = SBX_TESTED = "0.55.2"` replaces `config.min_sbx_version` (P6), `template::MIN_SBX_VERSION`, `CLOUD_MIN_SBX_VERSION` and Jev's floor; older is refused, newer is a `doctor` warning [343]. The fake backend reports 0.55.2.
- **Cloud create:** `sbx --cloud create --name N --cpus C -m M --ttl min(T, 24h) --on-timeout delete --no-input --kit common --kit harness-<agent> --allow-network <host>:443 ... <agent>`; allows = profile `network.allow` + the harness's provider hosts (P1), deduplicated, each with `:443` unless it names a port. Deny rules stay in the kit, where S19 part 2 saw them applied [361]; no `--deny-network` flag.
- **Local create** (second PC): `--no-input` added; network rules as today until checked there [361].
- **`sandbox_slots = 0`** [353]: tasks, reviews and fixes without `--local` go to the cloud; `--local` is refused; `new`, `run` and `template build` are refused ("this PC runs no local sandboxes: sandbox_slots = 0 in <path>"); the loop skips `run-local` issues and says so in `sbxm status`; with `cloud_slots` unset the loop refuses to start [354].
- **Refusals:** template commands, strict profiles (P7), Pi, Antigravity and `eval.jev`: "not on sbx 0.55 yet; follow-up #N" [357], [358].
- **`doctor`:** `sbx` version against floor and tested-up-to; the `sbxm` buildx builder (`docker-container` driver), created when missing; Docker Desktop reachable (needed for kit builds, even for the cloud [355]); stopped sbxm cloud sandboxes (P3); the ignored `min_sbx_version` (P6); the account's deny-all when `cloud_slots > 0` (P8).

## 4b. Failure modes and trust boundaries

- Docker Desktop stopped: the kit build fails before any create; sbxm names `doctor` and Docker Desktop, never retries.
- The `sbxm` builder deleted between runs (or `doctor` never run): with `BUILDX_BUILDER=sbxm` set, buildx fails with `no builder "sbxm" found` (checked with `docker buildx` 2026-12-10; slice 4 captures how `sbx create` reports it); sbxm matches that text and points to `sbxm doctor`, which creates the builder (the user chose this 2026-12-10, over create making the builder itself).
- A provider host missing from P1's list: the agent hangs on "waiting for network" until the worker's time limit; slice 4's real check for each harness is the guard, and the time limit kills it inside the sandbox as today.
- A later `sbx` stops honouring `BUILDX_BUILDER`: the same OCI exporter error; fallback is the containerd image store [355].
- The account policy flips back to allow-all (as the 0.55 migration did): sandboxes still work, but egress is no longer deny-by-default. `doctor` reads `sbx --cloud policy ls --json` and fails unless the account mode is `deny-all`, when `cloud_slots > 0` (P8).
- `--on-timeout delete` refused or limited on 0.55.2 (the 25h error names "on-timeout stop", and no capture uses `delete`): a TTL'd sandbox would stop instead of going, and never expire (P3). Slice 4's done check covers it.
- A TTL over 24h refused by `sbx` after the create summary prints: nothing is left behind (S19 part 2); P2's cap means sbxm never sends one.
- A new `sbx` prompt on an unattended create: `--no-input` makes it fail at once with the command to run [342].
- Old sandboxes from 0.46: removed on the switch-over day [339], [344](5); sbxm doesn't detect them.
- Per platform: this PC tests the cloud only; every local path (create, `open`'s `run --name`, local network rules) is checked on the second PC.

## 5. Work order (vertical slices on one branch, merged once [338])

1. **Version floor and tested-up-to** (S): one constant, `doctor`'s warning, fake backend 0.55.2, `min_sbx_version` ignored with a warning and no longer written (P6). Done: tests for older, equal, newer, and a config with `min_sbx_version = "0.43.0"` still refusing 0.54.
2. **0.55 output shapes** (M): parsers and fixtures (P5 as amended) for `ls`, `--cloud ls` (`ttl_paused`), `template ls` (no `flavor`), `policy ls` (`http`), `secret ls`; `status` and `doctor` show a stopped cloud sandbox, and a held task says its sandbox won't expire (P3); `tests/real_sbx.rs` reads the bare array. Done: every captured file parses in a test.
3. **v3 kits and the builder** (M, risky: separate review): `src/kit.rs` v3 (install steps' env [364], text-only files [365], both network phases [366], reference instructions warn [367]), `BUILDX_BUILDER` (P4), `doctor` creates the builder and checks Docker Desktop. Done: `kit validate --json` on the generated kits is valid in a real check, and a cloud sandbox created by hand from sbxm's generated v3 kits starts, runs `echo` and is removed (no provider access needed before slice 4).
4. **Cloud create on 0.55** (M, risky: separate review): `--allow-network` with provider hosts (P1) and the profile's whole allow list, which the kit's install steps need too (slice 3's real check: under deny-all the kit's install-phase allow is not applied, and `--allow-network` makes it reachable), `--no-input`, the 24h cap (P2), `doctor`'s deny-all check (P8), the four uncaptured cloud errors captured (P5 as amended), and a missing `sbxm` builder mapped to "run `sbxm doctor`" (section 4b). Done: `real_sbx_cloud` passes here; a claude worker and a codex reviewer each answer in a real cloud task; `--ttl 24h --on-timeout delete` is accepted, and a sandbox with a short TTL is really gone after it (`sbx --cloud ls`).
5. **Cloud-only PC** (M): `sandbox_slots = 0` [353], the loop's refusal [354], the refusals of local-only commands, and `doctor`'s local secret check (on this PC `sbxm-dev` fails it: its `anthropic` login is in the cloud only). Done: tests for each command, and `sbxm status` with the loop on a `run-local` issue.
6. **Refusals for what's deferred** (S): templates and strict profiles (P7), Pi, Antigravity, Jev; the three follow-up issues filed first so the messages name them. Done: a test per refusal.
7. **Docs** (S): `README.md`, `docs/workflow.md`, `AGENTS.md`'s architecture lines (v3 kits, 0.55.2), the S19 write-up (#740's follow-up). Done: the docs review finds no stale 0.46/v2 claim.

From slice 5 on, each slice is an `sbxm task run --base milestone-6` cloud task from a binary built from the branch, finished as a PR into `milestone-6` [363]; slices 5 and 6 run at once, and slice 7 waits for both. Then one full review of the branch, the user merges, then the switch-over day.

## 6. Manual end-to-end checklist (switch-over day [344](5))

On this PC:
1. `sbxm doctor`: 0.55.2, builder `sbxm`, Docker Desktop up, account deny-all.
2. Remove every old sbxm sandbox (cloud) after saving unpushed work.
3. `real_sbx_cloud` passes.
4. One small issue end to end with `sbxm task run --cloud`: worker, gates, review, PR.

On the second PC (the user), after it moves to 0.55.2 [360]:
5. `real_sbx` passes (local create from kits, `exec`, `open`'s `run --name`, local network rules [361]).
6. One local task end to end.

Then, here:
7. Rebuild the loop binary from `main`, set `sandbox_slots = 0` and `cloud_slots`, restart the loop; the first cloud task reaches a PR.

A failure is fixed forward, never by a downgrade [344](5).

## 7. Out of scope, and risks

- Out of scope: templates and strict profiles [357] (P7); Pi, Antigravity, Jev [358]; `sbx df`, `run --rm`, `sbx port`, the new settings [342]; local sandboxes on this PC (they fail on every `sbx` from 0.51, [344]).
- Risk: claude's provider hosts are untested under deny-all; mitigation: slice 4 doesn't finish without a real claude answer.
- Risk: `sbx` releases weekly and changes server-side behavior (the governance change broke 0.54 within days); mitigation: the tested-up-to warning [343], and S19's checklist re-run before each upgrade.
- Risk: the local path is built without a local test here; mitigation: the second PC's checks before the loop restarts [344](5), and fakes built from the shapes S19 captured.
- Risk: a long by-hand build with no worker; mitigation: TDD per slice, separate-agent reviews of slices 3 and 4, one full review at the end [344](3).
