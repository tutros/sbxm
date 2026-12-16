# Improvement review: comparison runs and their evaluators (run-eval)

Scope: `de01d2d5` (main), `src/run/`, `src/eval/`
Issues: pending (the user sorts the findings)

## Should fix

### IMP-1 - Which harnesses a run accepts is decided twice, and a saved run's ranking re-applies the stricter copy, so its ranking can vanish without a word

**Where:** `src/run/config.rs:654-668` (`headless_harness`), `src/harness.rs:74-79` (`check_on_sbx`), `src/eval/score.rs:147`, `:211`, `:288`, `:358` (each `load*` calls `RunConfig::load` on the saved `run-config.toml`), `src/commands/run_show.rs:74-91`.
**What happens:** Decision 358 refuses Pi and Antigravity on `sbx` 0.55, and `Harness::check_on_sbx` does that by asking the backend (`deferred && !backend.runs_deferred_features()`), with the doc line "The names still parse, so old state files and configs keep loading". `headless_harness` is a second, different gate: it matches the name, accepts `Claude | Codex | Antigravity` and refuses `Pi` whatever the backend says (`Ok(Harness::Pi) => Err(not_on_sbx_yet(...))`). Its own doc comment says "Pi and Antigravity are refused", the code accepts Antigravity, and the hint says `use claude or codex`. Three statements of one rule, and they disagree. `score::load`, `load_jev`, `load_human` and `render_jev_questions` each re-parse the saved copy with that same `RunConfig::load`, so a run saved with `harness = "pi"` (accepted before 358) gives `Err` from every one of them. `run_show.rs:74-91` writes `if let Ok(Some(ranking)) = score::load(&meta)` four times, so the error is dropped and `sbxm run show` prints no ranking and no reason (its comment says "a damaged config copy only loses this block", but nothing tells the reader it did). `run_review.rs:80` fails the whole command on the same copy. The same holds for any later tightening of a validator (`CONTESTANT_MAX`, a new `deny_unknown_fields` key): old runs stop ranking. No test saves a run with Pi and shows it (`tests/main/run_config.rs:228-245` only tests the refusal at launch).
**Why it matters:** Kinds 1 and 3 (one fact, several places), and kind 7: issue 755 (the 358 refusals) took 6 review rounds (must-fix 3, 1, 0, 2, 0, 3), then `fix-758-34552fbe726b` took 3 more rounds (1, 0, 0) and `fix-758-16aa4e28f5df` one, and the commit `f3f57b20` ("Suggest only claude and codex...") shows the hint being corrected by hand in this function. The next change to which harness runs (issue 753's Pi follow-up) has to find all three places again.
**Fix:** Make `headless_harness` accept every name that parses and say nothing about the backend (Pi included), leaving the refusal to `check_on_sbx` in `preflight::check`, which already runs it for every contestant and the judge. Give the score loaders a loader for a saved copy that skips launch-time refusals (or read the rubric, weights and contestant count from a small typed record written next to it). In `run_show.rs`, print one line (`ranking unavailable: <error>`) instead of dropping the `Err`.
**Size:** M (three code places, the show command and a test that saves a Pi run; the behavior of `task` start/run, which also call `headless_harness`, has to be re-checked)
**Depends on:** none known (decision 358's follow-up issues 753 and 754 touch the same lines)
**Related:** IMP-2 (the loaders it changes), IMP-5 (`headless_harness` is one of the helpers `task` imports from `run`)
**Acceptance criteria:**
- [ ] A test saves a run whose copy names `harness = "pi"`, then `score::load` and `sbxm run show` give its ranking (fails before the fix with the "not on this sbx yet" error)
- [ ] A test that `run show` prints a visible line when the saved config copy can't be read
- [ ] One test that Pi and Antigravity in a run-config are refused by preflight on a backend with `runs_deferred_features() == false`, and accepted on one with `true`
- [ ] `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test` pass

### IMP-2 - `load`, `load_jev` and `load_human` are three copies of one 45-line loop, and five readers know the shape of `evals.json` by string key

**Where:** `src/eval/score.rs:146-190`, `:210-265`, `:287-340`, `:356-413` (`render_jev_questions`), `src/eval/cosine.rs:252-282` (`load_repeat`) and `:288-302` (`judge_labels`), `src/commands/run_show.rs:236`, `:274`, `:338`, `src/commands/run_review.rs:295`; the writers are `src/run/results.rs:162-215` (`write_pair`), `:291-309` (`write_judge`), `:343-390` (`write_jev`).
**What happens:** Each of the three loaders parses `run-config.toml`, loops contestants x repeats, reads `result.json` and `evals.json` with `read_json`, pulls `status`, and counts `checks` the same way (`checks.iter().filter(|c| c["passed"] == true).count()`); only the key (`judge`, `jev`, `human`) and the "is there a score" test differ. `load_human` alone has the extra "all `None` means no ranking" rule. The writer builds `evals.json` with `json!` literals, and the readers re-derive its shape with `evals["judge"]["criteria"]...["score"]`, `jev["model"]`, `human["criteria"]`, `cosine_value["peers"]`, `value["labels"]` on untyped `Value`. A renamed or restructured key compiles and gives "no score" silently: `read_json` is `serde_json::from_str(&fs::read_to_string(path).ok()?).ok()`, so an unreadable or half-written file is the same as a missing one, and `if let Some(result) = read_json(result.json) else continue` drops the pair from the ranking without saying so. One `sbxm run` end prints four rankings, so with 4 contestants x 5 repeats it parses the config 3 times and does about 120 file reads for `load*`, then 20 more for `render_jev_questions` and 20 for the cosine line; `run show` repeats all of it.
**Why it matters:** Kind 1 (three copies that already differ in one place: `load_human`'s all-`None` return), kind 3 (the file format is known by five readers), kind 6 (about 160 reads and 3 config parses for one print; small in time, but each is another place a partial file hides).
**Fix:** One `eval::saved` module: a typed `SavedPair { contestant, repeat, status, checks, judge: Option<Evaluator>, jev, human, cosine }` read once per pair with `serde` structs the writers also use for `evals.json` (so a key renamed on one side is a compile error). `load*` become short wrappers over it (config parsed once, passed in); an unreadable `result.json`/`evals.json` is an error line in the ranking's output, never `continue`.
**Size:** M (a new module and four files switched; the json shape stays, so no migration)
**Depends on:** none known
**Related:** IMP-1 (same loaders), IMP-3 (the writer side of `evals.json`)
**Acceptance criteria:**
- [ ] A test that a pair whose `evals.json` is corrupt is named in the ranking output as unreadable, not left out (fails before)
- [ ] A test that `evals.json` as `write_judge`/`write_jev` write it is read back by the typed reader (a changed key fails the build or the test)
- [ ] The three `load*` functions share one reader; the run-config copy is parsed once per `sbxm run`
- [ ] `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test` pass

### IMP-3 - `merge_evals` treats every read error as "no evals.json yet", so one failed read erases the other evaluators' results

**Where:** `src/run/results.rs:399-408`.
**What happens:**
```rust
let mut evals = match fs::read_to_string(&path) {
    Ok(text) => serde_json::from_str(&text)...?,
    Err(_) => json!({}),
};
evals[key] = value;
write_json(&path, &evals)
```
`Err(_)` also matches `PermissionDenied`, `InvalidData` (a file that isn't UTF-8) and a transient sharing violation (the project's own primary platform is Windows). Concrete input: a pair has `evals.json` with the `checks` and `judge` keys; the file can't be read when `write_jev` runs (it holds invalid UTF-8 bytes); `evals` becomes `{}`, `evals["jev"]` is set, `write_json` renames over it, and the checks and the judge's scores are gone. Invalid JSON is correctly an error, which makes the other arm's choice look deliberate when it isn't: the comment says the function keeps "the other evaluators' entries".
**Why it matters:** Kind 4 (a destructive write on a failed read; results are "the source of truth", decision 24).
**Fix:** Only `ErrorKind::NotFound` starts from `{}`; every other read error returns `Err(...)` with the path, like the JSON arm.
**Size:** S (3 lines and a test)
**Depends on:** none known
**Related:** IMP-2
**Acceptance criteria:**
- [ ] A test: `evals.json` holding invalid UTF-8, `merge_evals(dir, "jev", ..)` returns `Err` and leaves the file as it was (fails before: the file is replaced by `{"jev": ...}`)
- [ ] A test: no `evals.json` yet still creates it
- [ ] `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test` pass

### IMP-4 - The run's `run-config.toml` copy is read a second time, after the kits are built, and the ranking later trusts that copy

**Where:** `src/run/results.rs:136` (`fs::copy(&config.path, ...)`), `src/commands/run.rs:197` (`RunConfig::load`) and `:221-258` (kits built and validated with `sbx`, then `write_run_start`), `src/eval/score.rs:147`.
**What happens:** `RunConfig::load` reads the file once at `run.rs:197`. Then `kits::build_with_templates` and `jev::build_kit` call `backend.validate_kit` for every kit (an `sbx` call each), and only then `write_run_start` copies the file again from disk. A user who edits the rubric weights, or the seed, in that window (a minute with several profiles) gets a copy that is not the config the run used, and `score::load` ranks "from the `run-config.toml` copy for the rubric and weights" (its doc), so the saved ranking, `run show` and `run review` follow the copy, not the run. The run record's `config_hash` values are made from the loaded config, so they would no longer match the copy either.
**Why it matters:** Kind 4 (state that depends on a second read), kind 1 (the config is "what was parsed" in one place and "what is on disk" in another).
**Fix:** Keep the text `load` parsed in `RunConfig` (a `source: String` field) and have `write_run_start` write that string, not copy the path.
**Size:** S (one field, one write, one test)
**Depends on:** none known
**Related:** IMP-1 (what later reads that copy)
**Acceptance criteria:**
- [ ] A test: the config file is changed after `RunConfig::load` and before `write_run_start`; the copy equals the text that was loaded (fails before)
- [ ] `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test` pass

### IMP-5 - Time, path and parsing helpers that `task`, `shared`, `github` and `status` use live in `run/`, and `run/` and `eval/` reach up into `commands/`

**Where:** `src/run/results.rs:35-92` (`now`, `format_timestamp`, `parse_day`, `parse_timestamp`), `src/run/id.rs:51-77` (`date_from_days`, `days_from_civil`), `src/run/orchestrate.rs:340-350` (`in_sandbox_path`), `src/run/checks.rs:78` (`timed_exec`), `src/run/config.rs:658-700` (`headless_harness`, `check_model_flag`, `parse_duration`), `src/run/kits.rs` (`build_for`, `Overrides`, used by `task`); upward imports at `src/run/kits.rs:12` (`crate::commands::invalid_kit_check`) and `src/eval/jev.rs:17` (`crate::commands::doctor`, for `doctor::older` at `:48`).
**What happens:** Outside `src/run/`, 53 lines in 38 files import `crate::run::results` or `crate::run::id` (50 of them the time functions): `src/shared/process.rs:6` and `src/shared/lock.rs`, `src/slot.rs:41`, `src/template.rs:15`, `src/github/gh.rs:1170-1268` (five calls, for GitHub timestamps), `src/status/*`, and about twenty files under `src/task/`. `src/shared/gates.rs:11-12` takes `run_checks` and `Check` from `run`; `src/task/warm_up.rs:21` takes `timed_exec`; three task commands take `headless_harness`, `check_model_flag` and `parse_duration`; `task/pipeline.rs:46` takes `in_sandbox_path`. `src/shared/mod.rs` is documented as the place both sides use, with a test (`task_boundary.rs`) that only checks the sandbox side never names `crate::task`. The other direction is unchecked: a change to "how a run is named" can break `github::gh`. And `run/` itself calls up into `commands/` (`invalid_kit_check`, `doctor::older`, which `template.rs:79` and `task/pipeline.rs:90` also call).
**Why it matters:** Kind 3 (a fact owned in one place, used from 38 others), kind 2 in effect (`results.rs`, a file about run output, is the dependency of the whole crate's clock). Someone changing a run's output has to read about 38 callers to know whether a timestamp rule is safe to touch.
**Fix:** Move the timestamp functions and the two calendar functions to `src/shared/time.rs`, and `in_sandbox_path`, `timed_exec`, `parse_duration`, `headless_harness`, `check_model_flag` to `shared/` too (or leave a `pub use` in `run::` for one release so the diff is a pure move); give `doctor::older` and `invalid_kit_check` a home under `shared/` so `run/` and `eval/` import nothing from `commands/`. Extend `tests/main/task_boundary.rs` with "`run/` and `eval/` never name `crate::commands`".
**Size:** M (mechanical, 40-odd files touched; no behavior change, so the existing suite is the check)
**Depends on:** none known
**Related:** IMP-1 (`headless_harness` moves here)
**Acceptance criteria:**
- [ ] A test in the style of `task_boundary.rs`: no file in `src/run/` or `src/eval/` contains `crate::commands` (fails before: `kits.rs:12`, `jev.rs:17`)
- [ ] `grep -rn "run::results::\(now\|format_timestamp\|parse\)" src` outside `src/run/` finds nothing
- [ ] `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test` pass

### IMP-6 - A pair, the judge and the Jev evaluator each build their own `CreateSpec`, kit-rule check and "remove" message

**Where:** `src/run/orchestrate.rs:236-275` and `:333-338`, `src/eval/judge.rs:271-300` and `:344-346`, `src/eval/jev.rs:999-1015` and `:1045-1047`.
**What happens:** The same 11-field `CreateSpec { name, agent, workspace, cpus, memory, skills, kits, template, deny_network, allow_network: Vec::new(), ttl: None }` is written out in `orchestrate.rs` and `judge.rs` (both read the same `HarnessKits` fields; Jev's differs by design), and the next four lines after it, `template::check_kit_rules(...)` with the same `// A refused sandbox is already removed, unless removing it failed` comment and `self.backend.list().map_or(true, |all| all.iter().any(|s| s.name == ...))`, are a second copy. `format!("cannot remove sandbox {sandbox}: {e:#}; run `sbx rm -f {sandbox}`")` is in three files, character for character. They agree today; a new field on `CreateSpec` (decision 358 and `606c71c3` just added `allow_network` to the cloud create) or a change to the "left behind" rule has to be made in two or three places, and the one missed leaves a sandbox behind that the status line then reports wrongly.
**Why it matters:** Kind 1 (same facts in three places; the leftover-sandbox rule is the one whose drift costs real sandboxes).
**Fix:** One `fn create_for(harness_kits: &HarnessKits, resources: &Resources, name, workspace) -> CreateSpec`, one `fn create_checked(...)` that makes the sandbox, runs `check_kit_rules` and returns whether something is left, and one `remove_report(backend, sandbox) -> Option<String>` in `run/`, used by all three.
**Size:** S (extract, no behavior change; the lifecycle tests in `run_orchestrate.rs` and `eval_judge_run.rs` already pin "create, exec, rm")
**Depends on:** none known
**Related:** IMP-8
**Acceptance criteria:**
- [ ] The three call sites use one `remove_report` and the two harness-kit sites one create helper (a grep for `cannot remove sandbox` in `src/run/` and `src/eval/` finds one)
- [ ] The existing refused-sandbox tests (`run_orchestrate.rs`, `eval_judge_run.rs`) pass unchanged
- [ ] `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test` pass

### IMP-7 - `jev.rs` is 1,218 lines of six jobs, and `plan` has grown by review round

**Where:** `src/eval/jev.rs`: `preflight` (`:42`), `plan` (`:225-376`), `parse_response`/`scored`/`raw_answer`/`combine` (`:466-700`), `classify` (`:747`), the evaluator sandbox (`:829-1060`), `call` (`:1128-1218`).
**What happens:** One file holds the token budget (`plan`, `split_files`, `cut`), the response parsing and combining across chunks, HTTP status classification, the sandbox and secret lifecycle (`evaluate_repeat`, about 130 lines) and the call loop. `plan` is 150 lines with five early returns and comments naming the reviews that shaped it ("PR 289 review round 2, M-1", "M-2", "M-3", "review M-1, rounds 1-4"), so each branch is a patch for a case a reviewer found; the cap arithmetic (`fits`, `answer_fits`, `widest`) is re-derived in three closures. It is the file in the area that changes with every Jev issue (issues 343, 754, decisions 241, 358 each touched it).
**Why it matters:** Kind 2 (a function and a file that grow with nearly every feature). The planning part is pure and testable; today it sits in the same module as the sandbox lifecycle, so a change to one means reading both.
**Fix:** Split into `eval/jev/{plan,parse,call,sandbox}.rs` with `pub use` in `eval/jev/mod.rs` so every path in `tests/main/eval_jev*.rs` stays. In `plan`, name the three outcomes (marker-only, whole diff, split) as small functions that take a shared `Budget { questions, answer }` so each review-round rule has one place.
**Size:** M (move plus one function split; no behavior change)
**Depends on:** none known (best done before issue 754 brings Jev back to `sbx` 0.55)
**Related:** IMP-6
**Acceptance criteria:**
- [ ] `tests/main/eval_jev.rs`, `eval_jev_questions.rs`, `run_jev_command.rs` pass without edits to their `use` lines
- [ ] No file under `src/eval/jev/` is over 450 lines and `plan` is under 60
- [ ] `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test` pass

### IMP-8 - A run's effective profile is worked out in four places

**Where:** `src/run/preflight.rs:55-59` (`run_profile`, `profile_of`) and `:116-125` (`contestants_use`), `src/run/kits.rs:112-117` and `:62-79` (`pairs`), `src/run/orchestrate.rs:326-331` (`effective_profile`), `src/run/results.rs:112` (`c.profile.as_deref().unwrap_or(&kits.profile_name)`).
**What happens:** "the contestant's own profile, else the run's, else `default_profile`" (decision 115) is `run.profile.unwrap_or(global.default_profile)` in `preflight.rs:55-58` and again in `kits.rs:114-117`, and `contestant.profile.unwrap_or(run_profile)` in `preflight.rs:59`, `kits.rs:70`, `orchestrate.rs:326` and `results.rs:112`. `preflight` also re-derives which pairs a contestant uses (`contestants_use`) from the same rule, to decide whether a pair gets a lock check, a rule that `kits::pairs` already encodes. The judge's profile is "the run's" in `pairs` (`run_profile.to_owned()`) and, separately, `kits.get(judge.harness)` in `judge.rs`. The `unwrap()`s on `profiles.iter().find(..)` in `preflight.rs:111` and `kits.rs` hold only because the two functions agree on the same list.
**Why it matters:** Kind 1. A change to "which profile a contestant gets" (a profile per judge, say) has to be made in five spots, and a miss shows as an `unwrap()` panic or as results saying a profile that wasn't the one used.
**Fix:** `RunConfig::profile_for(&self, contestant: &Contestant, run_profile: &str) -> &str` and one `RunProfiles { run, pairs }` computed once (from `kits::pairs`) and passed to preflight, kits, orchestrate and results.
**Size:** S (a small type and four call sites)
**Depends on:** none known
**Related:** IMP-6
**Acceptance criteria:**
- [ ] A grep for `unwrap_or_else(|| global.default_profile` in `src/run/` finds one place
- [ ] `tests/main/run_profiles.rs` passes unchanged
- [ ] `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test` pass

## Questions

### IMP-9 - A killed `sbxm run` leaves its judge and Jev sandboxes, and Jev's scoped secret, where `sbxm status` can't see them

**Where:** `src/run/orchestrate.rs:5-8` (the "every sandbox asked for is removed" doc: in-process only), `src/status/runs.rs:96-110` and `:119-121` (what `status` lists), `src/eval/jev.rs:925-1060`, `src/run/mod.rs:15-31` (`names_sandbox_of`, which knows `JUDGE` and `JEV`).
**What happens:** Removal of the sandboxes and of the scoped secret happens at the end of `judge_repeat` and `evaluate_repeat`. `sbxm run` installs no signal handler (the only `ctrlc::set_handler` is under `task loop`, `src/main.rs:1113`), so Ctrl-C or a kill during a judge or Jev call leaves `sbxm-run-<id>-judge-<n>` or `-jev-<n>` running with its workspace mounted, and for Jev the secret `sbxm-jev-<id>-<n>` (`jev::names`) holding a reference to the token. `status/runs.rs` reports a run without `completed_at` through "the sandbox names of the unsaved pairs in the lowest repeat" only: those are contestant sandboxes, so the judge and Jev ones are never named, and no code outside `jev.rs` and `commands/run.rs` mentions `sbxm-jev` or `custom_secret` (grep over `src/`). Jev is refused on `sbx` 0.55 for now (`jev::preflight`, decision 358), so today only the judge sandbox is exposed; the secret leak returns with issue 754.
**Why it matters:** Kind 4 (state that only lives in memory: the list of what to remove). Cost: a running sandbox that holds cpus and memory slots until someone finds it with `sbx ls`, and a stored secret that is never listed.
**Recommendation:** Do the cheap half now: let `status` list a run's judge and Jev sandboxes (`names_sandbox_of` already recognises them) and print the `sbx rm -f` line (and, for Jev, `sbx secret rm --placeholder ... --sandbox ...`) for an unfinished run. Leave a signal handler out unless you want `Ctrl-C` to stop the run cleanly, which is a decision of its own (the loop's two-press rule is the model).
**Size:** S (status only), M (with a handler)
**Depends on:** none known (the Jev part waits on issue 754)
**Related:** IMP-6
**Acceptance criteria:**
- [ ] A test: a run folder without `completed_at` whose judge sandbox is live shows that sandbox in `sbxm status` with the removal command (fails before)
- [ ] `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test` pass

## Summary

Read at `de01d2d5`, with `rg`/`sed` and by hand (`wc -l`: `src/run/` 2,581 lines in 10 files; `src/eval/` 2,761 in 7 files; 5,342 in all).
Read in full: `run/orchestrate.rs` (350), `run/results.rs` (424), `run/id.rs` (138), `run/log.rs` (127), `run/kits.rs` (252), `run/preflight.rs` (251), `run/checks.rs` (108), `eval/judge.rs` (449), `run/mod.rs`, `eval/mod.rs`.
Read in part: `run/config.rs` (lines 1-330 and the harness/duration helpers 640-713, the rest by function list), `eval/jev.rs` (1-60, 175-420 and 820-1218; `parse_response`, `combine` and `classify`, 420-820, by signature only), `eval/score.rs` (120-345; the render functions by signature), `eval/cosine.rs` (140-303), `eval/human.rs` (1-80), `run/diff.rs` (1-60). Not read: `eval/rubric.rs` body, `human.rs` 80-261, `cosine.rs` 1-140 (model loading), `diff.rs` 60-187.
Callers outside the scope read for evidence: `commands/run.rs` (the flow around `:195-300` and `:480-515`), `commands/run_show.rs:60-95`, `src/status/runs.rs:85-125`, `src/harness.rs:60-95`. Decisions checked: 16, 24, 103, 112, 115, 241, 358 (files in `sdlc/decisions/`); `docs/project.md` and `sdlc/evals-workflow-notes.md` list no tracked gap for these findings (a grep for `evals.json`, `merge_evals` and `run::results` finds only the decisions that describe the file layout).

| Kind | Findings |
|---|---|
| 1 Duplicated logic | IMP-1, IMP-2, IMP-4, IMP-6, IMP-8 |
| 2 Too large | IMP-7 (and IMP-5 in effect) |
| 3 Hidden coupling | IMP-1, IMP-2, IMP-5 |
| 4 Half-done after stop or kill | IMP-3, IMP-4, IMP-9 |
| 5 Tests pinning internals | none found |
| 6 Work done more often than needed | IMP-2 (part) |
| 7 Workflow friction | IMP-1 (issue 755's six review rounds and three fix tasks on PR 758 trace to the harness gates being spread over `config.rs`, `harness.rs`, `jev.rs`, `template.rs`) |

Looked at and left alone:
- **Kind 5:** `run_orchestrate.rs` and `eval_judge_run.rs` assert the call order `["create", "exec", "rm"]` per sandbox. That is the cleanup contract (decision 16), not an implementation detail. No test was found pinning a private helper or a message that a refactor would break for no behavior reason.
- **Kind 6, `jev::plan`:** `fits` rebuilds the state string and re-serialises every question per file, so a 1,000-file diff costs about 1,000 copies of up to 84,000 characters (`TOKEN_CAP` x 3). That is tens of milliseconds next to a call of about a second (S12); not worth a change. It disappears if IMP-7 caches the questions' token count.
- **Kind 4, results writes:** `write_json` writes through a temp file and a rename, and `write_pair` writes `result.json` last, so a kill never leaves a half-read pair. `write_pair`'s plain `fs::write` of `answer.md`, `diff.patch` and `transcript.jsonl` can leave a short file only for a pair without a `result.json`, which `score` and `status` already treat as unsaved.
- **Kind 7, other run data:** the 2026-11-16 to 2026-12-16 task rows are mostly `task`/loop code (issues 676-735, 759-767) and belong to the task-loop area's review; only issue 755's work (and its fix tasks) changed `src/run` or `src/eval` (`git log` for the paths: commits `7ab40ead`, `86cbd2e4`, `f3f57b20`, `9a15950b`, `606c71c3`).
- `run/diff.rs`, `run/checks.rs` and `run/log.rs`: small, one purpose, tested, nothing found. `run/id.rs`: `reserve_with` creates both roots without touching an existing one; sound.
