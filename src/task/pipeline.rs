//! `sbxm task` orchestration, one function per phase (spec §5, §1). Every refusal happens before
//! the first write or backend call; once folders are reserved, a failure removes them again.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};

use std::time::{Duration, Instant};

use super::config::TaskConfig;
use super::findings;
use super::finish;
use super::gates::{self, GateOutcome, HostRunner};
use super::lifetime;
use super::lock::TaskLock;
use super::machine;
use super::next;
use super::pr_fix::{self, ReviewToFix};
use super::prompts::{self, Role};
use super::queue;
use super::record::{
    self, Agent, GateResult, GateRun, Kind, NewTask, OpenFinding, PrBranch, Process, ProcessProbe,
    Record, RunInfo, SandboxRole, Stage, Status,
};
use super::repo::{self, AgentFile, BUNDLE_CAP, Existing, Identity};
use super::review;
use super::rewrite;
use super::risk;
use super::runlog;
use super::secrets;
use super::select::{self, Selection};
use super::session;
use super::shape;
use super::stale_lock;
use super::warm_up;
use crate::backend::{CreateSpec, ExecSpec, Location, SandboxBackend, ScopedSecret, Stdin};
use crate::commands::template_build::WarmStep;
use crate::config::{self, GlobalConfig, Profile, Resources};
use crate::disk;
use crate::github::{GitHubBackend, Issue, IssueText, PrInfo, PrState};
use crate::harness::Harness;
use crate::headless::{self, HeadlessOpts, RunStatus};
use crate::run::kits::{self, HarnessKits, Overrides};
use crate::run::orchestrate::in_sandbox_path;
use crate::run::results::now;
use crate::template::{self, Locks};

/// Folder inside the workspace for sbxm's files (the issue, the prompt, `result.md`, the bundle).
pub const AGENT_DIR: &str = ".sbxm-task";
/// A should-fix round's input in the task's folder (issue 510), for a retry of the round.
const SHOULD_FIX_COPY: &str = "should-fix.md";

/// The `sbx` floor a cloud task checks (P12, decision 262): the one floor since decision 362 (6).
pub const CLOUD_MIN_SBX_VERSION: &str = crate::backend::SBX_MIN;

/// Every refusal of [`cloud_preflight`] ends with the alternative (decision 261), unless the PC
/// is cloud-only (decision 353) where `--local` is itself refused.
fn local_hint(cloud_only: bool) -> &'static str {
    if cloud_only {
        ""
    } else {
        ", or run it here with `--local`"
    }
}

/// The provider OAuth logins the cloud stores (`sbx secret set <provider> --oauth --cloud`), the
/// only secrets with a value source in the cloud (P8 (a), decision 262(f)); `google` isn't one.
pub(crate) const CLOUD_OAUTH_PROVIDERS: [&str; 2] = ["anthropic", "openai"];

/// The cloud preflight (milestone 4 slice 2, decision 261): everything a cloud task needs from
/// `sbx` and the cloud, checked in this order before any write, delete or changing backend call,
/// and before the task folder exists. The first failure refuses, naming its fix and `--local`.
/// `backend` is the cloud instance. The strict-policy check isn't here: it reads the sandbox's
/// own policy, which exists only after `create` (slice 7, [`template::hold_strict_cloud`]).
fn cloud_preflight(
    backend: &dyn SandboxBackend,
    harness: Harness,
    who: &str,
    profile_name: &str,
    profile: &Profile,
    cloud_only: bool,
) -> Result<()> {
    let hint = local_hint(cloud_only);
    // 1. The `sbx` version (P12): the client's, which the cloud instance reads without `--cloud`.
    let version = backend
        .version()
        .map_err(|e| SbxUnavailable(format!("{e:#}{hint}")))?;
    if crate::commands::doctor::older(&version, CLOUD_MIN_SBX_VERSION) {
        bail!(
            "sbx {version} is older than {CLOUD_MIN_SBX_VERSION}, the version a cloud task needs; \
             upgrade sbx{hint}"
        );
    }
    // 2. The cloud answers (decision 267): `sbx --cloud ls --json`, failing for any reason. No
    // wording of the not-logged-in message is matched (captured in sbx-cloud-not-logged-in.txt).
    backend.list().map_err(|e| {
        SbxUnavailable(format!(
            "the cloud didn't answer `sbx --cloud ls --json`: {e:#}; if you're not logged in, \
             run `sbx login`{hint}"
        ))
    })?;
    // 3. A secret with no cloud value source (P8 (a)): the harness's own provider login, then
    // every `secrets.services` entry of the profile.
    let own = harness.provider_secret();
    if !CLOUD_OAUTH_PROVIDERS.contains(&own) {
        bail!(
            "{who}'s harness {}'s provider login '{own}' can't be stored in the cloud (only \
             the anthropic and openai OAuth logins can); use a claude or codex harness{hint}",
            harness.as_str()
        );
    }
    if let Some(secret) = profile
        .secrets
        .services
        .iter()
        .find(|s| !CLOUD_OAUTH_PROVIDERS.contains(&s.as_str()))
    {
        bail!(
            "secret '{secret}' (in secrets.services of profile '{profile_name}') has no value \
             source in the cloud yet; only the anthropic and openai OAuth logins do (decision \
             262(f)), so take it out of the profile{hint}"
        );
    }
    // 4. Every provider login the task needs is stored in the cloud at global scope (P8 (d),
    // decision 256): the harness's own and every one the profile names. `secret_services` on
    // the cloud instance lists `sbx --cloud secret ls --json`'s global service entries only.
    let stored = backend
        .secret_services()
        .map_err(|e| SbxUnavailable(format!("{e:#}{hint}")))?;
    let mut needed = vec![(own, format!("{who}, {}", harness.as_str()))];
    needed.extend(profile.secrets.services.iter().map(|s| {
        (
            s.as_str(),
            format!("secrets.services of profile '{profile_name}'"),
        )
    }));
    if let Some((missing, reason)) = needed.iter().find(|(s, _)| !stored.iter().any(|t| t == s)) {
        return Err(MissingSecret(format!(
            "the cloud has no global '{missing}' login (needed by {reason}); store it with \
             `sbx secret set {missing} --oauth --cloud`{hint}"
        ))
        .into());
    }
    Ok(())
}

/// Where a new task's sandboxes run: `--cloud` or `--local`, else `[sandbox] location` (P14,
/// decision 262(k)). The only place the two are weighed; once the task exists, its record decides.
pub fn choose_location(flag: Option<Location>, config: &TaskConfig) -> Location {
    flag.unwrap_or(config.sandbox.location)
}

/// [`choose_location`] on this PC: a cloud-only one (`sandbox_slots = 0`, decision 353) refuses
/// `--local` and runs everything else in the cloud, whatever `[sandbox] location` says.
pub fn location_here(
    global: &GlobalConfig,
    flag: Option<Location>,
    config: &TaskConfig,
) -> Result<Location> {
    if !global.cloud_only() {
        return Ok(choose_location(flag, config));
    }
    if flag == Some(Location::Local) {
        global.require_local()?;
    }
    Ok(Location::Cloud)
}

/// What every phase of a task needs; the command layer builds it from flags and the environment.
pub struct Ctx<'a> {
    pub config_dir: &'a Path,
    /// `owner/name`.
    pub repo: &'a str,
    /// What `repo.git` is cloned from: the GitHub URL (a local path in tests).
    pub clone_source: &'a str,
    pub base_branch: &'a str,
    pub config: &'a TaskConfig,
    pub backend: &'a dyn SandboxBackend,
    pub github: &'a dyn GitHubBackend,
    /// The committer identity the agent's commits carry.
    pub identity: &'a Identity,
    pub probe: &'a dyn ProcessProbe,
    /// Runs host-tier gates (never the agent's own commands anywhere else).
    pub host: &'a dyn HostRunner,
    /// Waits between a cloud sandbox's removal retries (P6 (a)); `std::thread::sleep` outside
    /// tests.
    pub sleep: &'a (dyn Fn(Duration) + Sync),
    /// The secrets scoped to the task's cloud sandbox before its create and removed after it
    /// (slice 4, decision 256). Empty in production while P8 (a) holds; tests fill it with a fake
    /// value. No config key or flag reads one.
    pub scoped_secrets: &'a [ScopedSecret],
    /// The invoking command's free-space check, for a template rebuild a sandbox's creation
    /// starts (decision 194).
    pub disk: &'a disk::Guard,
}

/// A task that is ready for its worker.
#[derive(Debug)]
pub struct Prepared {
    pub record: Record,
    /// `<base>/.sbxm/tasks/<id>/`
    pub meta: PathBuf,
    /// `<base>/tasks/<id>/`: the worker's clone, mounted in its sandbox.
    pub workspace: PathBuf,
    /// The worker's kits; `None` for a task reopened from its record.
    pub kits: Option<HarnessKits>,
    /// One line each, to print before the run.
    pub warnings: Vec<String>,
    /// What the preparation did that the screen and `run.log` show (decision 265): a cloud
    /// sandbox's create. One line each, to print before the run.
    pub events: Vec<String>,
    /// Whether this command already said what the worker's profile can't do in its sandbox
    /// (decision 11): the preparation's preflight does, and so does the first rebuild.
    pub worker_warned: bool,
    /// The task's mutation lock (issue 58), held while this command changes the task: taken by
    /// the start that made the folder and by [`Prepared::open_locked`]; `None` from
    /// [`Prepared::open`], which only reads.
    pub lock: Option<TaskLock>,
    /// The commit this process's last collect left the delivered branch at, and the paths it
    /// changes once [`check_changed_paths`] listed them (issue #444): in memory only, so a review
    /// right after its collect lists them once. A review uses them only for that very commit.
    collected: Option<Collected>,
}

/// See [`Prepared::collected`].
#[derive(Debug)]
struct Collected {
    tip: String,
    paths: Option<Vec<String>>,
}

impl Prepared {
    /// The worker's clone as its sandbox sees it: the recorded path in a cloud sandbox (P4),
    /// else the mounted workspace.
    pub fn sandbox_clone(&self) -> PathBuf {
        match (self.record.location, &self.record.worker) {
            (Location::Cloud, Some(worker)) => PathBuf::from(&worker.workspace),
            _ => in_sandbox_path(&self.workspace),
        }
    }

    /// A task that already exists, read back from its record (`<base>/.sbxm/tasks/<id>/`).
    /// `id` must look like `issue-<n>` or `pr-<n>` before any path is built from it.
    pub fn open(base_dir: &Path, id: &str) -> Result<Self> {
        if !record::is_valid_id(id) {
            bail!("{id:?} isn't a task id; task ids look like issue-41 or pr-7");
        }
        let meta = record::task_dir(base_dir, id);
        let path = meta.join("task.json");
        if !path.is_file() {
            bail!("no task {id}; run `sbxm task status` to list the tasks");
        }
        Ok(Self {
            record: record::read(&path)?,
            meta,
            workspace: base_dir.join("tasks").join(id),
            kits: None,
            warnings: Vec::new(),
            events: Vec::new(),
            worker_warned: false,
            lock: None,
            collected: None,
        })
    }

    /// [`Prepared::open`] for a command that changes the task: its lock (issue 58) is taken
    /// before the record is read, and held until the returned value is dropped. A task another
    /// live command holds is refused, naming that command's process.
    pub fn open_locked(base_dir: &Path, id: &str, probe: &dyn ProcessProbe) -> Result<Self> {
        let lock = lock_task(base_dir, id, probe)?;
        let mut prepared = Self::open(base_dir, id)?;
        prepared.lock = lock;
        Ok(prepared)
    }
}

/// Takes task `id`'s mutation lock (issue 58); `None` when the task has no folder, so there is
/// nothing to lock (the caller's own read then says there is no task). The id is checked before
/// any path is built from it.
pub fn lock_task(base_dir: &Path, id: &str, probe: &dyn ProcessProbe) -> Result<Option<TaskLock>> {
    if !record::is_valid_id(id) {
        bail!("{id:?} isn't a task id; task ids look like issue-41 or pr-7");
    }
    let meta = record::task_dir(base_dir, id);
    match meta.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Ok(m) if !m.is_dir() && !m.file_type().is_symlink() => return Ok(None),
        _ => {}
    }
    lock_folder(base_dir, &meta, id, probe).map(Some)
}

/// Takes the lock of `meta`, task `id`'s folder, once it is checked to be that folder itself
/// under `base_dir`, with no link on the way (`finish::check_own_folder`): a lock is never
/// written, taken over or removed anywhere else (issue 58 review M-1).
fn lock_folder(
    base_dir: &Path,
    meta: &Path,
    id: &str,
    probe: &dyn ProcessProbe,
) -> Result<TaskLock> {
    finish::check_own_folder(base_dir, meta)?;
    TaskLock::acquire(meta, &format!("task {id}"), probe)
}

/// Reserves `meta`, a new task's folder (`create_dir` fails if it appeared meanwhile), and takes
/// its lock. A lock that can't be taken means another command may own the folder by now, so it
/// is removed only while still empty, never with what is in it (issue 58 review M-2).
fn reserve_locked(
    base_dir: &Path,
    meta: &Path,
    id: &str,
    probe: &dyn ProcessProbe,
) -> Result<TaskLock> {
    fs::create_dir(meta).with_context(|| format!("cannot reserve {}", meta.display()))?;
    lock_folder(base_dir, meta, id, probe).inspect_err(|_| {
        let _ = fs::remove_dir(meta);
    })
}

/// Whether gates may run on this task now (`task gates`): after the worker or the fix round has
/// finished, or again after earlier gates ended. Decided through `machine::TABLE`; the reason for
/// a refusal says what to do.
pub fn check_can_gate(task: &Record, probe: &dyn ProcessProbe) -> Result<()> {
    let id = &task.id;
    let number = task.number;
    if machine::verdict(&machine::State::of(task, probe), machine::Event::Gates) {
        return Ok(());
    }
    match (task.stage, task.status) {
        (Stage::Working | Stage::Fixing, Status::Running) => {
            if task.is_interrupted(probe) {
                bail!(
                    "task {id} was interrupted while its {} stage was running; see `sbxm task status --issue {number}`",
                    task.stage.name()
                )
            }
            bail!(
                "the worker is still running for task {id} (worker still running); wait for `sbxm task start` to finish"
            )
        }
        (Stage::Working | Stage::Fixing, _) => {
            bail!(
                "the worker failed for task {id}, so there is nothing to gate; see `sbxm task status --issue {number}`"
            )
        }
        (Stage::Gating, _) => bail!(
            "gates are running for task {id}, or were interrupted; see `sbxm task status --issue {number}`"
        ),
        (stage, _) => bail!(
            "task {id} is at stage {}; gates run after the worker or after the fix round",
            stage.name()
        ),
    }
}

/// What running gates and reviews need from the outside world (less than a whole [`Ctx`]: no
/// GitHub, no clone source).
pub struct TaskEnv<'a> {
    pub config_dir: &'a Path,
    pub config: &'a TaskConfig,
    /// The instance for the task's own location (decision 253).
    pub backend: &'a dyn SandboxBackend,
    pub probe: &'a dyn ProcessProbe,
    pub host: &'a dyn HostRunner,
    /// Waits between a cloud sandbox's removal retries (P6 (a)); `std::thread::sleep` outside
    /// tests.
    pub sleep: &'a (dyn Fn(Duration) + Sync),
    /// The secrets scoped to each of the task's cloud sandboxes, as [`Ctx::scoped_secrets`].
    pub scoped_secrets: &'a [ScopedSecret],
    /// The committer identity a cloud worker sandbox made again for a fix round gives its clone
    /// (milestone 4 slice 5); `None` where no such sandbox can be made (a local task, a PR).
    pub identity: Option<&'a Identity>,
    /// Where a PR task whose preparation failed before its `repo.git` was made clones it from
    /// (issue 379), as [`Ctx::clone_source`]; `None` where no such clone is needed.
    pub clone_source: Option<&'a str>,
    /// As [`Ctx::disk`].
    pub disk: &'a disk::Guard,
    /// Prints a line the moment a phase starts (issue 538): the worker, the gates, a review
    /// round, a fix round. The command's `out`, so the line reaches `run.log` then too.
    pub progress: &'a dyn Fn(&str),
    /// What a loop task's changed files are checked against once its gates pass, before its
    /// review (issue 727, decision 331(3)): set only for a child of `task loop`; `None` holds
    /// nothing.
    pub hold: Option<&'a dyn super::hold::Check>,
}

/// A [`TaskEnv::progress`] that prints nothing.
pub fn quiet(_line: &str) {}

/// The machine's cloud slot for a step of a cloud task, taken by the step once its checks have
/// passed and before it changes anything (issue 599), held until the returned handle (or the
/// command's [`crate::slot::Hold`]) is dropped. None for a local task: its command took a sandbox
/// slot (decision 304). A wait's lines go to `env.progress`.
pub fn take_cloud_slot(env: &TaskEnv, record: &Record) -> Result<crate::slot::Slot> {
    if record.location != Location::Cloud {
        return Ok(crate::slot::Slot::none());
    }
    let global = GlobalConfig::load(env.config_dir)?;
    let mut lines = Lines {
        say: env.progress,
        line: Vec::new(),
    };
    crate::slot::take_cloud(&global, &env.disk.slot, Some(&record.id), &mut lines)
}

/// The machine's sandbox slot for a cloud task's host-tier gates (decision 317(5)), held until
/// the returned handle drops, also inside the command's [`crate::slot::Hold`]: no host build
/// runs next to a local sandbox. None for a local task: its command holds the slot already
/// (decision 304). A wait's lines go to `env.progress`.
fn take_host_slot(env: &TaskEnv, record: &Record) -> Result<crate::slot::Slot> {
    if record.location != Location::Cloud {
        return Ok(crate::slot::Slot::none());
    }
    let global = GlobalConfig::load(env.config_dir)?;
    let mut lines = Lines {
        say: env.progress,
        line: Vec::new(),
    };
    crate::slot::take_for_step(&global, &env.disk.slot, Some(&record.id), &mut lines)
}

/// The cloud sandboxes a starting command goes on to make, for [`take_cloud_slot_checked`].
#[derive(Debug, Clone, Copy)]
pub struct Makes {
    pub worker: bool,
    pub reviewer: bool,
}

/// A starting cloud command's cloud slot (issue 599): first the cloud preflight of every sandbox
/// `makes` names (decision 261), so what no free slot could fix (a missing login, a profile, a
/// TTL) is refused before any wait, then the slot. `backend` is the cloud instance. The command
/// checks its other inputs before calling this, and the preparation checks again before it writes.
#[allow(clippy::too_many_arguments)]
pub fn take_cloud_slot_checked(
    config_dir: &Path,
    backend: &dyn SandboxBackend,
    config: &TaskConfig,
    makes: Makes,
    guard: &disk::Guard,
    task: Option<&str>,
    warn: &mut dyn std::io::Write,
) -> Result<crate::slot::Slot> {
    if makes.worker {
        check_worker_inputs(config_dir, backend, config, Location::Cloud)?;
    }
    if makes.reviewer {
        check_reviewer_inputs(config_dir, backend, config, Location::Cloud)?;
    }
    crate::slot::take_cloud(&GlobalConfig::load(config_dir)?, &guard.slot, task, warn)
}

/// The machine's review slot of the reviewer's provider (issue 757): waits in arrival order while
/// every slot of it is held, a wait's lines going to `env.progress`. A [`crate::slot::Stopped`]
/// (the loop's stop request) comes back as it is, so the task stops as for any slot wait. Nothing
/// is read or written when the command's gate takes no review slots.
fn take_review_slot(env: &TaskEnv, record: &Record, resume: &str) -> Result<crate::slot::Slot> {
    if !env.disk.slot.review_slots {
        return Ok(crate::slot::Slot::none());
    }
    let global = GlobalConfig::load(env.config_dir)?;
    let mut lines = Lines {
        say: env.progress,
        line: Vec::new(),
    };
    crate::slot::take_review(
        &global,
        &env.disk.slot,
        env.config.reviewer.harness,
        Some(&record.id),
        resume,
        &mut lines,
    )
}

/// Passes each whole line written to it on to `say`.
struct Lines<'a> {
    say: &'a dyn Fn(&str),
    line: Vec<u8>,
}

impl std::io::Write for Lines<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        for &byte in buf {
            if byte == b'\n' {
                (self.say)(&String::from_utf8_lossy(&self.line));
                self.line.clear();
            } else {
                self.line.push(byte);
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Ctx<'_> {
    /// The task's environment, printing no phase start line.
    pub fn env(&self) -> TaskEnv<'_> {
        self.env_with(&quiet)
    }

    /// The task's environment, printing each phase start line through `progress`.
    pub fn env_with<'b>(&'b self, progress: &'b dyn Fn(&str)) -> TaskEnv<'b> {
        TaskEnv {
            config_dir: self.config_dir,
            config: self.config,
            backend: self.backend,
            probe: self.probe,
            host: self.host,
            sleep: self.sleep,
            scoped_secrets: self.scoped_secrets,
            disk: self.disk,
            identity: Some(self.identity),
            clone_source: Some(self.clone_source),
            hold: None,
            progress,
        }
    }
}

/// Spec §5.2 "PR": a task for reviewing an open pull request from a branch of this same repo.
/// Everything that can be refused is refused first (a fork, a closed or merged PR, an existing
/// task, a missing reviewer secret, a bad profile); then the task folder, `repo.git` with the
/// PR's head as the local branch `pr-<n>`, the review context (the PR and the issues it closes)
/// and the first record. No worker, no clone, no sandbox yet; a failure removes the folder again.
pub fn prepare_pr(ctx: &Ctx, pr: &PrInfo) -> Result<Prepared> {
    prepare_pr_at(ctx, pr, Location::Local)
}

/// [`prepare_pr`] at `location`. At [`Location::Cloud`] (milestone 4 slice 5) the reviewer's
/// checks are the cloud preflight (decision 261), its strict harness check and its TTL, and the
/// record carries the location; `ctx`'s backend is the cloud instance.
pub fn prepare_pr_at(ctx: &Ctx, pr: &PrInfo, location: Location) -> Result<Prepared> {
    let global = GlobalConfig::load(ctx.config_dir)?;
    let number = pr.number;
    let id = format!("pr-{number}");
    let meta = record::task_dir(&global.base_dir, &id);
    let workspace = global.base_dir.join("tasks").join(&id);

    check_pr_reviewable(pr, ctx.repo)?;
    if meta.exists() {
        let stage = record::read(&meta.join("task.json"))
            .map(|r| r.stage.name().to_owned())
            .unwrap_or_else(|_| "no readable record".to_owned());
        bail!(
            "task {id} exists (stage {stage}); use `sbxm task status`, or `sbxm task rm --pr {number}` to remove it first"
        );
    }
    let reviewer = &ctx.config.reviewer;
    secrets::check(location, ctx.scoped_secrets)?;
    let warnings = check_reviewer_inputs(ctx.config_dir, ctx.backend, ctx.config, location)?;
    let overrides = shape::overrides(&ctx.config.sandbox, &global.resources, location)?;

    let parent = meta.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(parent).with_context(|| format!("cannot create {}", parent.display()))?;
    let lock = reserve_locked(&global.base_dir, &meta, &id, ctx.probe)?;
    let built = (|| -> Result<Record> {
        // The reviewer's kits must validate before anything else is made.
        let kit_set = kits::build_for(
            ctx.config_dir,
            &ctx.config.sandbox.profile,
            &[reviewer.harness],
            &overrides,
            None,
            &meta.join("kits-review"),
            ctx.backend,
        )?;
        let config_hash = kit_set
            .get(reviewer.harness)
            .map(|k| k.config_hash.clone())
            .context("no kits were built for the reviewer's harness")?;

        let repo_git = meta.join("repo.git");
        repo::clone_bare(ctx.clone_source, &repo_git)?;
        let branch = repo::fetch_pr_head(&repo_git, number)?;

        fs::write(meta.join("issue.md"), pr_context(ctx.github, ctx.repo, pr)?)?;

        let mut task = Record::new(
            &NewTask {
                kind: Kind::Pr,
                number,
                repo: ctx.repo,
                title: &pr.title,
                base: ctx.base_branch,
                branch: &branch,
                config_hash: &config_hash,
                id: None,
            },
            now(),
            Process::current(ctx.probe),
        );
        // A PR task has no worker, so it never fixes anything (decision 173(d)).
        task.fix_rounds = 0;
        task.checkout = Some(ctx.config.repo_root.to_string_lossy().into_owned());
        task.location = location;
        // An issue task for something this PR closes is related work (spec §5.2).
        task.related = pr
            .closing_issues
            .iter()
            .copied()
            .filter(|n| {
                record::task_dir(&global.base_dir, &format!("issue-{n}"))
                    .join("task.json")
                    .is_file()
            })
            .collect();
        record::write(&meta, &task)?;
        Ok(task)
    })();

    match built {
        Ok(record) => Ok(Prepared {
            record,
            meta,
            workspace,
            kits: None,
            warnings,
            events: Vec::new(),
            worker_warned: false,
            lock: Some(lock),
            collected: None,
        }),
        Err(e) => {
            let _ = fs::remove_dir_all(&meta);
            Err(e)
        }
    }
}

/// Only an open PR from a branch of `repo` itself is reviewed, both when its task is made and
/// each time a `ready` task reviews it again (issue 195).
pub(crate) fn check_pr_reviewable(pr: &PrInfo, repo: &str) -> Result<()> {
    let number = pr.number;
    match pr.state {
        PrState::Open => {}
        PrState::Closed => bail!("PR #{number} is closed; only open PRs are reviewed"),
        PrState::Merged => bail!("PR #{number} is merged; only open PRs are reviewed"),
    }
    if pr.is_cross_repository {
        bail!(
            "PR #{number} comes from a fork; only PRs from branches of {repo} are reviewed, \
             because a fork's code is not something to fetch and run here (decision 87)"
        );
    }
    Ok(())
}

/// The review context `issue.md` holds: the PR itself, then each issue it closes.
fn pr_context(github: &dyn GitHubBackend, repo: &str, pr: &PrInfo) -> Result<String> {
    let mut context = format!(
        "Pull request #{}: {}\nBranch: {}\n\n{}\n",
        pr.number, pr.title, pr.head_ref, pr.body
    );
    for issue_number in &pr.closing_issues {
        let issue = github.issue(repo, *issue_number).with_context(|| {
            format!("cannot read issue #{issue_number}, which the pull request closes")
        })?;
        context.push_str(&format!(
            "\n---\n\nIssue #{issue_number} (closed by this pull request):\n\n{}\n",
            issue.text
        ));
    }
    Ok(context)
}

/// `--restart` deletes a task and then starts the issue again, so before the first deletion every
/// issue in `restarting` (those that have a task) must be able to start: open, not a question, not
/// blocked, not related to another task. Otherwise the restart would leave the user with nothing.
/// The tasks being restarted don't count as "already has a task" here.
pub fn check_restartable(ctx: &Ctx, restarting: &[u32]) -> Result<()> {
    if restarting.is_empty() {
        return Ok(());
    }
    let base = GlobalConfig::load(ctx.config_dir)?.base_dir;
    let open = ctx.github.issues_open(ctx.repo)?;
    let taken: Vec<u32> = record::load_all(&base)?
        .into_iter()
        .filter(|r| r.kind == Kind::Issue && !restarting.contains(&r.number))
        .map(|r| r.number)
        .collect();
    let selection = select::select(
        &open,
        &taken,
        Some(restarting),
        restarting.len(),
        &HashMap::new(),
    );
    let mut problems: Vec<String> = selection
        .not_open
        .iter()
        .map(|n| format!("#{n} isn't an open issue"))
        .collect();
    problems.extend(
        selection
            .skips
            .iter()
            .map(|(n, why)| format!("#{n}: {why}")),
    );
    if !problems.is_empty() {
        bail!(
            "--restart would delete a task it then could not start again ({}); fix that, or remove \
             the task with `sbxm task rm --issue <n>`",
            problems.join("; ")
        );
    }
    Ok(())
}

/// The state of every PR an open `must-fix` issue names on its first line (`PR: #n`), so selection
/// can put those of an open PR first (decision 169). A PR that can't be read (deleted, a typo, a
/// network error) is not an error here: it is left out of the map, `select` skips the issues that
/// name it, and the warning says why, so one stale reference never stops the other issues and
/// nothing starts whose PR isn't known to be open.
fn must_fix_pr_states(
    ctx: &Ctx,
    open: &[Issue],
    taken: &[u32],
) -> (HashMap<u32, PrState>, Vec<String>) {
    let mut named = select::needs_pr_state(open, taken);
    named.sort_unstable();
    let mut states = HashMap::new();
    let mut warnings = Vec::new();
    let mut unreadable: Vec<u32> = Vec::new();
    for (pr, issue) in named {
        if unreadable.contains(&pr) {
            warnings.push(format!(
                "#{issue}: PR #{pr} couldn't be read (see above); skipped"
            ));
        } else if let std::collections::hash_map::Entry::Vacant(slot) = states.entry(pr) {
            match ctx.github.pr(ctx.repo, pr) {
                Ok(info) => {
                    slot.insert(info.state);
                }
                Err(e) => {
                    unreadable.push(pr);
                    warnings.push(format!("#{issue}: couldn't read PR #{pr} ({e:#}); skipped"));
                }
            }
        }
    }
    (states, warnings)
}
/// Chooses the issues to start (spec §8) and refuses when there is nothing to pick.
pub fn select_issues(ctx: &Ctx, explicit: Option<&[u32]>, workers: usize) -> Result<Selection> {
    require_picks(choose_issues(ctx, explicit, workers)?)
}

/// Applies the selection rules and returns the result whether or not anything was picked, so a
/// caller can show the warnings and skips before it refuses (see `require_picks`).
pub fn choose_issues(ctx: &Ctx, explicit: Option<&[u32]>, workers: usize) -> Result<Selection> {
    let base = GlobalConfig::load(ctx.config_dir)?.base_dir;
    let open = ctx.github.issues_open(ctx.repo)?;
    let taken: Vec<u32> = record::load_all(&base)?
        .into_iter()
        .filter(|r| r.kind == Kind::Issue)
        .map(|r| r.number)
        .collect();
    let (prs, warnings) = if explicit.is_none() {
        must_fix_pr_states(ctx, &open, &taken)
    } else {
        (HashMap::new(), Vec::new())
    };
    let mut selection = select::select(&open, &taken, explicit, workers, &prs);
    selection.warnings = warnings;
    selection.labeled = open
        .iter()
        .filter(|i| selection.picks.contains(&i.number))
        .filter(|i| i.labels.iter().any(|l| l == queue::READY_LABEL))
        .map(|i| i.number)
        .collect();
    Ok(selection)
}

/// With nothing to pick, the error says why for each candidate.
pub fn require_picks(selection: Selection) -> Result<Selection> {
    if selection.picks.is_empty() {
        let mut lines: Vec<String> = selection
            .not_open
            .iter()
            .map(|n| format!("#{n} isn't an open issue"))
            .collect();
        lines.extend(
            selection
                .skips
                .iter()
                .map(|(n, why)| format!("#{n}: {why}")),
        );
        if lines.is_empty() {
            lines.push("no open issues".to_owned());
        }
        bail!("nothing to start: {}", lines.join("; "));
    }
    Ok(selection)
}

/// Decision 193(a): a secret every task of a `task run` list needs is one of the three problems
/// that stop the whole list, not this target's own failure (issue 201 review M-2). Carries the
/// same message [`check_secrets`] always bailed with; only the type is new.
#[derive(Debug)]
pub struct MissingSecret(String);

impl MissingSecret {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }
}

impl std::fmt::Display for MissingSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for MissingSecret {}

/// Decision 193(a): `sbx` itself not answering is the second of the three list-wide stops (issue
/// 201 review M-2), found here because [`check_secrets`] is the one place every task's own
/// preflight asks `sbx` something before it creates anything.
#[derive(Debug)]
pub struct SbxUnavailable(String);

impl SbxUnavailable {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }
}

impl std::fmt::Display for SbxUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SbxUnavailable {}

/// A loop task held before its review (issue 727, decision 331(3)): not a failure. Its record is
/// at `held`, naming what it waits on; the loop releases it once nothing overlaps.
#[derive(Debug)]
pub struct OnHold(String);

impl OnHold {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }
}

impl std::fmt::Display for OnHold {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for OnHold {}

/// The words a harness's lapsed sign-in is recorded with (issue 445, answer 2), lowercase: Claude
/// Code's "OAuth session expired and could not be refreshed" (G64, 2026-10-27).
const HARNESS_SIGNED_OUT: [&str; 1] = ["oauth session expired"];

/// Whether a failed run's reason is a harness's lapsed sign-in, one of [`HARNESS_SIGNED_OUT`].
/// Any other text is a plain failure, as before.
pub fn says_harness_signed_out(why: &str) -> bool {
    let why = why.to_lowercase();
    HARNESS_SIGNED_OUT.iter().any(|said| why.contains(said))
}

/// The sign-in failure of `who`'s `harness` with its fix (issue 445): sign in again, or rebuild
/// an aged template (README, Troubleshooting); the task stays resumable, as [`goes_on`] names it.
pub fn harness_sign_in_lapsed(
    who: &str,
    harness: Harness,
    profile: &str,
    record: &Record,
    why: &str,
) -> String {
    format!(
        "{who}'s {} sign-in has lapsed ({why}); sign in again (`sbx setup`, or `sbx secret set \
         {}`) and {}; if a plain sandbox signs in and this task's doesn't, rebuild profile \
         '{profile}''s template (`sbxm template build {profile} --harness {}`) and start the task \
         again",
        harness.as_str(),
        harness.provider_secret(),
        goes_on(record),
        harness.as_str()
    )
}

/// How a stopped task goes on, by its kind (issue 445 review M-1; issue 512): the command
/// [`next::resume`] gives.
fn goes_on(record: &Record) -> String {
    format!("continue with `{}`", next::resume(record))
}

/// Issue 445: a worker, fix round or reviewer run failed with a harness's lapsed sign-in. The
/// task is left as any failed run leaves it, resumable; a `task run` list and `task loop` stop for
/// it, since every later task would fail the same way.
#[derive(Debug)]
pub struct HarnessSignedOut(pub String);

impl std::fmt::Display for HarnessSignedOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HarnessSignedOut {}

/// Issue 445: `sbx` is not signed in to Docker, found by [`check_signed_in`] before anything is
/// created. Like [`SbxUnavailable`], it stops a whole `task run` list and `task loop` (decision
/// 193): a lapsed sign-in never fixes itself. `then` is the command, or commands, that go on once
/// the user has signed in again; each caller that knows them names them.
#[derive(Debug)]
pub struct NotSignedIn {
    /// `sbx`'s own words.
    said: String,
    pub then: Vec<String>,
}

impl NotSignedIn {
    /// `sbx` said `said`, and no next command is named yet.
    pub fn new(said: impl Into<String>) -> NotSignedIn {
        NotSignedIn {
            said: said.into(),
            then: Vec::new(),
        }
    }

    /// `sbx`'s own words.
    pub fn said(&self) -> &str {
        &self.said
    }

    /// The same stop, going on with `then` instead.
    pub fn then(&self, then: Vec<String>) -> NotSignedIn {
        NotSignedIn {
            said: self.said.clone(),
            then,
        }
    }
}

impl std::fmt::Display for NotSignedIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "sbx is not signed in ({}); run `sbx login`", self.said)?;
        for command in &self.then {
            write!(f, ", then `{command}`")?;
        }
        Ok(())
    }
}

impl std::error::Error for NotSignedIn {}

/// Whether a failing `sbx` call's words say it isn't signed in to Docker (issue 445, answer 1):
/// `sbx ls --json` run with stdin closed says `Not authenticated to Docker`, and every call once
/// signed out answers `401 Unauthorized: user is not authenticated to Docker`. `sbx` 0.55.2 says
/// `not signed in to Docker` instead (`sbx-cloud-not-logged-in.txt`, milestone 6 slice 4).
pub fn says_not_signed_in(text: &str) -> bool {
    let text = text.to_lowercase();
    text.contains("not authenticated")
        || text.contains("not signed in to docker")
        || text.contains("401 unauthorized")
}

/// Issue 445: `sbx ls --json` answers, signed in. Signed out is [`NotSignedIn`]; any other
/// failure is decision 193's "`sbx` not answering", [`SbxUnavailable`].
fn check_signed_in(backend: &dyn SandboxBackend) -> Result<()> {
    match backend.list() {
        Ok(_) => Ok(()),
        Err(e) => {
            let said = format!("{e:#}");
            if says_not_signed_in(&said) {
                Err(NotSignedIn::new(said).into())
            } else {
                Err(SbxUnavailable(said).into())
            }
        }
    }
}

/// The harness's provider secret and the profile's own `secrets.services` must all be stored in
/// `sbx` before anything is created; the error says which and how to add it. `sbx`'s sign-in is
/// checked first (issue 445): signed out, `sbx` answers nothing else either.
fn check_secrets(
    backend: &dyn SandboxBackend,
    harness: Harness,
    who: &str,
    profile_name: &str,
    profile: &Profile,
) -> Result<()> {
    check_signed_in(backend)?;
    let stored = backend
        .secret_services()
        .map_err(|e| SbxUnavailable(format!("{e:#}")))?;
    let mut needed = vec![(
        harness.provider_secret().to_owned(),
        format!("{who}, {}", harness.as_str()),
    )];
    needed.extend(profile.secrets.services.iter().map(|s| {
        (
            s.clone(),
            format!("secrets.services of profile '{profile_name}'"),
        )
    }));
    if let Some((missing, reason)) = needed.iter().find(|(s, _)| !stored.contains(s)) {
        return Err(MissingSecret(format!(
            "secret '{missing}' (needed by {reason}) is not stored in sbx; add it with \
             `sbx secret set {missing}` or import it with `sbx setup`"
        ))
        .into());
    }
    Ok(())
}

fn bullets(commands: &[String]) -> String {
    if commands.is_empty() {
        "(none configured)".to_owned()
    } else {
        commands
            .iter()
            .map(|c| format!("- `{c}`"))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn slashes(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// The PR an issue belongs to: `PR: #n` on the first line of its body (decision 169), the body
/// being what follows the `--` line of `gh issue view`'s output.
pub fn issue_pr(issue: &IssueText) -> Option<u32> {
    let body = issue
        .text
        .split_once("\n--\n")
        .map_or(issue.text.as_str(), |(_, body)| body);
    super::findings::pr_of(body)
}

/// The branch of the open PR that issue `number` belongs to (decision 169 (d)), read before any
/// write. A closed or merged PR, or one from a fork, is refused: there is no branch to continue.
/// Takes `repo`/`github` rather than a whole [`Ctx`] so a `task run` list's preflight (issue 201
/// review M-1) can call it before the rest of a [`Ctx`] (config, base branch, identity) is ever
/// resolved.
fn pr_to_continue(repo: &str, github: &dyn GitHubBackend, number: u32, pr: u32) -> Result<String> {
    let info = github.pr(repo, pr).with_context(|| {
        format!(
            "issue #{number} belongs to PR #{pr} (`PR: #{pr}` in its body), which cannot be read"
        )
    })?;
    let fix = format!(
        "remove the `PR: #{pr}` line from issue #{number} to start it from the base branch instead"
    );
    match info.state {
        PrState::Open => {}
        PrState::Closed => {
            bail!(
                "issue #{number} belongs to PR #{pr}, which is closed, so it has no branch to continue; {fix}"
            )
        }
        PrState::Merged => {
            bail!(
                "issue #{number} belongs to PR #{pr}, which is merged, so it has no branch to continue; {fix}"
            )
        }
    }
    if info.is_cross_repository {
        bail!(
            "issue #{number} belongs to PR #{pr}, which comes from a fork; only branches of {} are \
             continued, because a fork's code is not something to fetch and run here (decision 87); {fix}",
            repo
        );
    }
    if !repo::valid_ref_name(&info.head_ref) {
        bail!(
            "issue #{number} belongs to PR #{pr}, whose branch {:?} isn't a usable branch name; {fix}",
            info.head_ref
        );
    }
    Ok(info.head_ref)
}

/// The PR whose branch an issue's task continues, as (PR number, its branch), or `None` when the
/// issue names no PR; an error when it names one that can't be continued. `prepare`, `task start
/// --restart` and a `task run` list's preflight (issue 201 review M-1) all use it, so a restart
/// never deletes a task it couldn't start again and the preflight agrees with `prepare` on what
/// is startable.
pub fn continued_pr(
    repo: &str,
    github: &dyn GitHubBackend,
    issue: &IssueText,
) -> Result<Option<(u32, String)>> {
    match issue_pr(issue) {
        Some(pr) => Ok(Some((pr, pr_to_continue(repo, github, issue.number, pr)?))),
        None => Ok(None),
    }
}

/// The identity checks [`prepare`] makes before any write (issue state, no conflicting task, PR
/// eligibility), factored out so a `task run` list's preflight (issue 201 review M-1) can make
/// the same checks for every target before the first one's sandbox is created.
fn issue_startable(
    base_dir: &Path,
    repo: &str,
    github: &dyn GitHubBackend,
    issue: &IssueText,
) -> Result<Option<(u32, String)>> {
    if issue.state != "OPEN" {
        bail!(
            "issue #{} is {}, not open; pick an open issue",
            issue.number,
            issue.state.to_lowercase()
        );
    }
    let id = format!("issue-{}", issue.number);
    let meta = record::task_dir(base_dir, &id);
    let workspace = base_dir.join("tasks").join(&id);
    if meta.exists() || workspace.exists() {
        let stage = record::read(&meta.join("task.json"))
            .map(|r| r.stage.name().to_owned())
            .unwrap_or_else(|_| "no readable record".to_owned());
        bail!(
            "task {id} exists (stage {stage}); use `sbxm task status`, or --restart to start it again"
        );
    }
    continued_pr(repo, github, issue)
}

/// Validates every `--issue N` target of a `task run` list together, without creating anything
/// (issue 201 review M-1, repeat of M-1): the same rules `choose_issues` applies to an explicit
/// list — already has a task, a question, blocked by an open dependency, or related to another
/// issue in the same batch or an existing task (`select::select`) — plus each still-eligible
/// issue's own continued-PR eligibility (`issue_startable`), so a later target's selection problem
/// is found before an earlier target's sandbox exists. One shared snapshot of open issues and
/// existing tasks for the whole batch, so two targets related to each other are caught the same
/// way `task start --issue A --issue B` already would be — checking each number on its own, as the
/// previous `preflight_issue` did, missed exactly this (and the question/blocked rules), because
/// `issue_startable` alone was never where those rules lived. Returns the problem for each number
/// that isn't startable; a number missing from the result is startable.
pub fn preflight_issues(
    config_dir: &Path,
    repo: &str,
    github: &dyn GitHubBackend,
    numbers: &[u32],
) -> Result<HashMap<u32, String>> {
    let base_dir = GlobalConfig::load(config_dir)?.base_dir;
    let open = github.issues_open(repo)?;
    preflight_issues_in(&base_dir, repo, github, &open, numbers)
}

/// [`preflight_issues`] under a `base_dir` already known and over the `open` issues already read:
/// what `task loop --check` and `sbxm status` check an issue with (issue 536), with no config
/// read and no second issue list of their own.
pub fn preflight_issues_in(
    base_dir: &Path,
    repo: &str,
    github: &dyn GitHubBackend,
    open: &[Issue],
    numbers: &[u32],
) -> Result<HashMap<u32, String>> {
    let taken: Vec<u32> = record::load_all(base_dir)?
        .into_iter()
        .filter(|r| r.kind == Kind::Issue)
        .map(|r| r.number)
        .collect();
    let selection = select::select(open, &taken, Some(numbers), numbers.len(), &HashMap::new());
    let mut problems: HashMap<u32, String> = selection
        .not_open
        .iter()
        .map(|n| (*n, "isn't an open issue".to_owned()))
        .collect();
    for (n, why) in &selection.skips {
        problems.entry(*n).or_insert_with(|| why.to_string());
    }
    for &n in numbers {
        if problems.contains_key(&n) {
            continue;
        }
        let issue = github.issue(repo, n)?;
        if let Err(e) = issue_startable(base_dir, repo, github, &issue) {
            problems.insert(n, format!("{e:#}"));
        }
    }
    Ok(problems)
}

/// The issues with a task record under `base_dir` that issue `number` is related to (decision
/// 317(9)): `task loop` waits for each record to be gone instead of refusing `number`, which
/// [`preflight_issues_in`] does.
pub fn related_tasks_in(base_dir: &Path, open: &[Issue], number: u32) -> Result<Vec<u32>> {
    let taken: Vec<u32> = record::load_all(base_dir)?
        .into_iter()
        .filter(|r| r.kind == Kind::Issue)
        .map(|r| r.number)
        .collect();
    Ok(select::related_among(open, number, &taken))
}

/// Spec §5.1 steps 1 and 2: checks, then the task's folders, `repo.git`, the worker's clone,
/// `issue.md` and the prompt, the sandbox and the first record. Here; [`prepare_at`] takes the
/// location.
pub fn prepare(ctx: &Ctx, issue: &IssueText) -> Result<Prepared> {
    prepare_at(ctx, issue, Location::Local)
}

/// [`prepare`] at `location` (milestone 4 slice 5b): an issue task takes the path a spec task
/// takes ([`prepare_spec_resolved`]), the cloud's included. Only its source differs: the issue is
/// checked first, its text is the worker's input, and its branch is the one of the pull request
/// it continues, if any.
pub fn prepare_at(ctx: &Ctx, issue: &IssueText, location: Location) -> Result<Prepared> {
    prepare_recorded(ctx, issue, location, &|| {})
}

/// [`prepare_at`], calling `on_recorded` the moment the task's first record is written, before
/// its sandbox is made (issue 623).
fn prepare_recorded(
    ctx: &Ctx,
    issue: &IssueText,
    location: Location,
    on_recorded: &dyn Fn(),
) -> Result<Prepared> {
    let id = format!("issue-{}", issue.number);
    prepare_source_with(ctx, &id, Source::Issue(issue), location, on_recorded)
}

/// The issue worker's prompt, rendered: `continues` is the pull request the issue belongs to and
/// that pull request's branch, if any.
fn issue_worker_prompt(
    ctx: &Ctx,
    issue: &IssueText,
    branch: &str,
    continues: Option<&(u32, String)>,
) -> Result<String> {
    let template = prompts::template(Role::Worker, &ctx.config.prompts)?;
    let pr_context = continues.map_or_else(String::new, |(pr, branch)| {
        format!(
            " This issue belongs to pull request #{pr}, and {branch} is that pull request's \
             branch: it already has commits, so build on them instead of starting over."
        )
    });
    // Where the branch starts (issue 107): the base for a new branch, else the PR's own branch.
    let branch_context = continues.map_or_else(
        || format!("which started from {}.", ctx.base_branch),
        |(pr, _)| {
            format!(
                "the branch of pull request #{pr}: this issue belongs to that pull request, and \
                 the branch already has commits, so build on them instead of starting over."
            )
        },
    );
    let closing_line = closing_line(issue);
    prompts::render(
        &template.name,
        &template.text,
        &[
            ("issue", &issue.text),
            ("number", &issue.number.to_string()),
            ("branch", branch),
            ("base", ctx.base_branch),
            ("repo", ctx.repo),
            ("pr_context", &pr_context),
            ("branch_context", &branch_context),
            ("gates_sandbox", &bullets(&ctx.config.gates.sandbox)),
            ("gates_host", &bullets(&ctx.config.gates.host)),
            ("closing_line", &closing_line),
        ],
    )
}

/// The worker prompt's sentence on how the commits name the issue: `Fixes #N` in the last one,
/// or, for an issue whose body says `**Closes on merge:** no`, `Refs #N` and no closing keyword
/// (issue 506).
fn closing_line(issue: &IssueText) -> String {
    let n = issue.number;
    if super::closes::leaves_open(&issue.text) {
        format!(
            "This issue stays open after its PR is merged (its body says `**Closes on merge:** \
             no`): write \"Refs #{n}\" in your commit messages, and never a closing keyword \
             (Fixes, Closes, Resolves, in any form) before #{n}."
        )
    } else {
        format!("The last commit message must contain \"Fixes #{n}\".")
    }
}

/// Checks that `source_path` is a plain, readable UTF-8 file and returns its text: the part of
/// [`prepare_spec`]'s checks that don't depend on whether the task already exists, so a caller
/// can validate the file before a destructive action (`--restart`'s discard, issue #194 review
/// finding M-1) without risking the "task exists" bail that a restart is meant to get past.
pub fn validate_spec_file(source_path: &Path) -> Result<String> {
    // A plain file copy only: a link could point anywhere the user can read, and a device or a
    // pipe could block the read or never end.
    let kind = fs::symlink_metadata(source_path)
        .with_context(|| format!("cannot read {}", source_path.display()))?
        .file_type();
    if kind.is_symlink() {
        bail!(
            "{} is a link; give sbxm the file itself, not a link to it",
            source_path.display()
        );
    }
    if !kind.is_file() {
        bail!("{} is not a regular file", source_path.display());
    }
    fs::read_to_string(source_path)
        .with_context(|| format!("cannot read {}", source_path.display()))
}

/// The identity check [`prepare_spec_resolved`] makes before any write (no conflicting task),
/// factored out so a `task run` list's preflight (issue 201 review M-1) can make the same check
/// for every target before the first one's sandbox is created.
fn spec_startable(base_dir: &Path, id: &str, source_path: &Path) -> Result<()> {
    let meta = record::task_dir(base_dir, id);
    let workspace = base_dir.join("tasks").join(id);
    if meta.exists() || workspace.exists() {
        let stage = record::read(&meta.join("task.json"))
            .map(|r| r.stage.name().to_owned())
            .unwrap_or_else(|_| "no readable record".to_owned());
        bail!(
            "task {id} exists (stage {stage}); use `sbxm task status`, or remove it with \
             `sbxm task rm {}` to start it again",
            crate::commands::task_start::spec_flag(source_path)
        );
    }
    Ok(())
}

/// Validates one `--spec FILE` target of a `task run` list without creating anything (issue 201
/// review M-1): the same checks [`prepare_spec`] makes before its first write. No GitHub call.
pub fn preflight_spec(config_dir: &Path, source_path: &Path) -> Result<()> {
    validate_spec_file(source_path)?;
    let (id, _title) = record::spec_id(source_path)?;
    let base_dir = GlobalConfig::load(config_dir)?.base_dir;
    spec_startable(&base_dir, &id, source_path)
}

/// Spec §5.1 steps 1 and 2, for a spec source (decision 174(d), issue 142): same as [`prepare`],
/// but the source is a file read from disk instead of a GitHub issue. The id and the record's
/// title come from [`record::spec_id`]; the file's text is copied in as `source.md` (in the
/// task's own folder and the worker's workspace) and the worker prompt points at that instead of
/// `issue.md`. There is no PR to continue, so `continues` is always `None`; no GitHub call is
/// made anywhere in this function.
pub fn prepare_spec(ctx: &Ctx, source_path: &Path) -> Result<Prepared> {
    let text = validate_spec_file(source_path)?;
    let (id, title) = record::spec_id(source_path)?;
    prepare_spec_resolved(ctx, source_path, &text, &id, &title, Location::Local)
}

/// The spec worker's prompt, rendered. It needs only the config and the resolved names, so
/// `--restart` also calls it before its discard: a custom prompt that cannot be rendered for a
/// spec task is refused while the old task is still there (decision 184).
pub fn spec_worker_prompt(
    config: &TaskConfig,
    id: &str,
    base_branch: &str,
    repo: &str,
) -> Result<String> {
    let template = prompts::template(Role::WorkerSpec, &config.prompts)?;
    prompts::render(
        &template.name,
        &template.text,
        &[
            ("branch", id),
            ("base", base_branch),
            ("repo", repo),
            ("gates_sandbox", &bullets(&config.gates.sandbox)),
            ("gates_host", &bullets(&config.gates.host)),
        ],
    )
}

/// [`prepare_spec`], taking the spec file's already-read text and already-derived id/title
/// instead of reading or deriving them itself: a caller that validated the spec before a
/// destructive action elsewhere (`--restart`'s discard, issue #194 review finding M-1, repeat)
/// passes that same snapshot here, so the file is never read again after the file could have
/// changed or vanished.
///
/// At [`Location::Cloud`] (milestone 4) there is no host clone and no mount: the sandbox is created
/// from the profile's two kits with no workspace, the task branch goes in as a bundle of
/// `repo.git` and is cloned under `$HOME/work/<id>` inside it, and the prompt files are copied in
/// ([`seed_cloud_clone`]); the record carries the location and that clone path.
pub fn prepare_spec_resolved(
    ctx: &Ctx,
    source_path: &Path,
    text: &str,
    id: &str,
    title: &str,
    location: Location,
) -> Result<Prepared> {
    // The spec's first heading, else its file name (issue 246): the title its PR gets too.
    let title = super::fixes::title(text, title);
    let source = Source::Spec {
        path: source_path,
        text,
        title: &title,
    };
    prepare_source(ctx, id, source, location)
}

/// What a task starts from: an issue, a spec file already read, or a pull request's review.
enum Source<'a> {
    Issue(&'a IssueText),
    Spec {
        path: &'a Path,
        text: &'a str,
        title: &'a str,
    },
    /// `task fix --pr N` (issue 313): the must-fix findings of the PR's latest review, already
    /// chosen and checked by [`super::pr_fix::review_to_fix`].
    Fix {
        pr: &'a PrInfo,
        review: &'a ReviewToFix,
    },
}

/// Spec section 5.1 steps 1 and 2 for `task fix --pr N` (issue 313): a task on the PR's own
/// branch, starting at the head `review` covered, whose worker gets that review's must-fix
/// findings. The PR's state, its branch and the review were checked by
/// [`super::pr_fix::review_to_fix`]; this checks the rest (no task of this id yet, the branch's
/// name, the worker's inputs) before any write, and refuses after the fetch, removing what it
/// made, if the head moved meanwhile.
pub fn prepare_fix(
    ctx: &Ctx,
    pr: &PrInfo,
    review: &ReviewToFix,
    location: Location,
) -> Result<Prepared> {
    let Some(id) = record::fix_id(pr.number, &review.commit) else {
        bail!(
            "PR #{}'s head {:?} isn't a full commit id; check `gh pr view {}`",
            pr.number,
            review.commit,
            pr.number
        );
    };
    prepare_source(ctx, &id, Source::Fix { pr, review }, location)
}

/// The fix task's worker prompt, rendered: a log-fix's (decision 300) names `check-log.md`.
fn pr_fix_worker_prompt(ctx: &Ctx, pr: &PrInfo, from_log: bool) -> Result<String> {
    let role = if from_log {
        Role::WorkerPrFixCheck
    } else {
        Role::WorkerPrFix
    };
    let template = prompts::template(role, &ctx.config.prompts)?;
    prompts::render(
        &template.name,
        &template.text,
        &[
            ("number", &pr.number.to_string()),
            ("branch", &pr.head_ref),
            ("base", ctx.base_branch),
            ("repo", ctx.repo),
            ("gates_sandbox", &bullets(&ctx.config.gates.sandbox)),
            ("gates_host", &bullets(&ctx.config.gates.host)),
        ],
    )
}

/// The check [`prepare_fix`] makes before any write: no task of this id (a fix of the same PR at
/// the same head) exists, whatever stage it is at, since its folder may hold the only copy of a
/// result.
fn fix_startable(base_dir: &Path, id: &str, pr: &PrInfo) -> Result<(u32, String)> {
    let meta = record::task_dir(base_dir, id);
    let workspace = base_dir.join("tasks").join(id);
    if meta.exists() || workspace.exists() {
        let stage = record::read(&meta.join("task.json"))
            .map(|r| r.stage.name().to_owned())
            .unwrap_or_else(|_| "no readable record".to_owned());
        bail!(
            "task {id} exists (stage {stage}): a fix of PR #{n} at this head was started before, \
             and its folder may hold its only result; see `sbxm task status`, then continue it \
             with `sbxm task resume --pr {n}`, or remove it with `sbxm task rm --pr {n}` to start \
             it again",
            n = pr.number
        );
    }
    if !repo::valid_ref_name(&pr.head_ref) {
        bail!(
            "PR #{}'s branch {:?} isn't a usable branch name, so sbxm can't push to it",
            pr.number,
            pr.head_ref
        );
    }
    Ok((pr.number, pr.head_ref.clone()))
}

/// Spec §5.1 steps 1 and 2 for either source, here or in the cloud: the one preparation
/// [`prepare_at`] and [`prepare_spec_resolved`] share (milestone 4 slice 5b).
fn prepare_source(ctx: &Ctx, id: &str, source: Source, location: Location) -> Result<Prepared> {
    prepare_source_with(ctx, id, source, location, &|| {})
}

/// [`prepare_source`], calling `on_recorded` once the first record is written.
fn prepare_source_with(
    ctx: &Ctx,
    id: &str,
    source: Source,
    location: Location,
    on_recorded: &dyn Fn(),
) -> Result<Prepared> {
    let global = GlobalConfig::load(ctx.config_dir)?;
    let meta = record::task_dir(&global.base_dir, id);
    let workspace = global.base_dir.join("tasks").join(id);

    // Check before acting: nothing is written until every one of these passes.
    check_on_sbx(ctx.config_dir, ctx.config, ctx.backend)?;
    let continues = match &source {
        Source::Issue(issue) => issue_startable(&global.base_dir, ctx.repo, ctx.github, issue)?,
        Source::Spec { path, .. } => {
            spec_startable(&global.base_dir, id, path)?;
            None
        }
        Source::Fix { pr, .. } => Some(fix_startable(&global.base_dir, id, pr)?),
    };
    secrets::check(location, ctx.scoped_secrets)?;
    // A cloud worker's shape (issue 559), also checked before anything is written.
    let overrides = shape::overrides(&ctx.config.sandbox, &global.resources, location)?;
    let worker = &ctx.config.worker;
    let profile = Profile::load(global.profiles_dir(), &ctx.config.sandbox.profile)?;
    // A cloud worker's TTL (P5 (d)), checked with the rest before anything is written.
    let cloud_ttl = match location {
        Location::Local => {
            check_secrets(
                ctx.backend,
                worker.harness,
                "the worker",
                &ctx.config.sandbox.profile,
                &profile,
            )?;
            None
        }
        Location::Cloud => {
            cloud_preflight(
                ctx.backend,
                worker.harness,
                "the worker",
                &ctx.config.sandbox.profile,
                &profile,
                global.cloud_only(),
            )?;
            template::check_strict_cloud(
                &ctx.config.sandbox.profile,
                &profile,
                worker.harness,
                ctx.backend,
            )?;
            Some(lifetime::worker_ttl_or(
                ctx.config,
                ctx.config.fix_rounds,
                lifetime::new_task_fix,
            )?)
        }
    };
    let mut warnings = ctx.config.warnings.clone();
    warnings.extend(worker.harness.unsupported(&profile, "the worker's sandbox"));
    // An issue that continues a pull request works on that pull request's branch.
    let branch = continues
        .as_ref()
        .map_or_else(|| id.to_owned(), |(_, branch)| branch.clone());
    let (kind, number, title, source_file, text, prompt) = match &source {
        Source::Issue(issue) => (
            Kind::Issue,
            issue.number,
            issue.title.as_str(),
            "issue.md",
            issue.text.as_str(),
            issue_worker_prompt(ctx, issue, &branch, continues.as_ref())?,
        ),
        Source::Spec { text, title, .. } => (
            Kind::Spec,
            0,
            *title,
            "source.md",
            *text,
            spec_worker_prompt(ctx.config, id, ctx.base_branch, ctx.repo)?,
        ),
        Source::Fix { pr, review } => (
            Kind::Fix,
            pr.number,
            pr.title.as_str(),
            "issue.md",
            review.text.as_str(),
            pr_fix_worker_prompt(ctx, pr, review.check_log.is_some())?,
        ),
    };
    // A log-fix's failed run log (decision 300), a file of its own next to the source.
    let check_log = match &source {
        Source::Fix { review, .. } => review.check_log.as_deref(),
        _ => None,
    };
    // The head a fix task's review covered: the fetched branch must still be there.
    let expected_start = match &source {
        Source::Fix { review, .. } => Some(review.commit.as_str()),
        _ => None,
    };

    // Reserve the folders (a cloud task has no host clone); `create_dir` fails if one appeared
    // meanwhile.
    let local = location == Location::Local;
    let reserved: &[&PathBuf] = if local {
        &[&meta, &workspace]
    } else {
        &[&meta]
    };
    for dir in reserved {
        let parent = dir.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
    }
    let lock = reserve_locked(&global.base_dir, &meta, id, ctx.probe)?;
    if local && let Err(e) = fs::create_dir(&workspace) {
        let _ = fs::remove_dir_all(&meta);
        return Err(e).with_context(|| format!("cannot reserve {}", workspace.display()));
    }

    let sandbox = record::sandbox_name(id, worker.harness.as_str());
    // What this start did that the screen (and so `run.log`) should show: a cloud create.
    let mut events = Vec::new();
    // What a cloud create that failed had to say about the secrets it took back (slice 4).
    let mut cleanup_warnings = Vec::new();
    // The task's record, once written: kept outside the closure so a failure after a cloud
    // create still has it for the stop below (review M-1 of slice 3).
    let mut record: Option<Record> = None;
    let built = (|| -> Result<HarnessKits> {
        let repo_git = meta.join("repo.git");
        repo::clone_bare(ctx.clone_source, &repo_git)?;
        // The worker's starting commit, or the PR head it continues from (decision 216).
        let (continued, start) = match &continues {
            Some((pr, pr_branch)) => {
                let base = repo::fetch_pr_branch(&repo_git, *pr, pr_branch)?;
                let continued = PrBranch {
                    pr: *pr,
                    branch: pr_branch.clone(),
                    base: base.clone(),
                };
                (Some(continued), base)
            }
            None => (
                None,
                repo::create_branch(&repo_git, &branch, ctx.base_branch)?,
            ),
        };
        if let Some(expected) = expected_start
            && start != expected
        {
            bail!(
                "the latest sbxm review covers {expected}, but PR #{number}'s head is now \
                 {start}; review the new head first with `{}`",
                review::review_pr_command(number, ctx.repo, Some(ctx.base_branch), false)
            );
        }
        let plan = match location {
            Location::Local => plan_sandbox(
                &stale_lock::Refresh {
                    config_dir: ctx.config_dir,
                    backend: ctx.backend,
                    probe: ctx.probe,
                    sleep: ctx.sleep,
                    base: ctx.base_branch,
                    scratch: &meta,
                    disk: ctx.disk,
                    merges_base: matches!(source, Source::Fix { .. }),
                    task: stale_lock::Task {
                        kind,
                        number,
                        pr: continues
                            .as_ref()
                            .map(|(pr, _)| *pr)
                            .or((kind == Kind::Fix).then_some(number)),
                    },
                },
                &ctx.config.sandbox.profile,
                worker.harness,
                &sandbox,
                &overrides,
                &meta.join("kits"),
                Locks::Commit {
                    repo_git: &repo_git,
                    commit: &start,
                },
                (&mut warnings, &mut events),
            )?,
            Location::Cloud => plan_cloud_sandbox(
                ctx.config_dir,
                ctx.backend,
                &ctx.config.sandbox.profile,
                worker.harness,
                &sandbox,
                &overrides,
                &meta.join("kits"),
                &mut warnings,
            )?,
        };
        let (kit_set, harness_kits) = (&plan.kit_set, plan.kits.clone());
        if local {
            repo::clone_workspace(&repo_git, &workspace, &branch, ctx.identity)?;

            // The agent's `git add -A` must not pick up sbxm's own files.
            let info = workspace.join(".git").join("info");
            fs::create_dir_all(&info)?;
            fs::write(info.join("exclude"), format!("# sbxm\n{AGENT_DIR}/\n"))?;
            let mut files = vec![
                (source_file, text.as_bytes()),
                ("prompt.md", prompt.as_bytes()),
            ];
            if let Some(log) = check_log {
                files.push((pr_fix::CHECK_LOG, log.as_bytes()));
            }
            repo::write_agent_files(&workspace, &files, Existing::Replace)?;
        }
        fs::write(meta.join(source_file), text)?;
        fs::write(meta.join("worker-prompt.md"), &prompt)?;
        if let Some(log) = check_log {
            fs::write(meta.join(pr_fix::CHECK_LOG), log)?;
        }

        // The record goes first: sandbox setup takes minutes, and `status` (and a restart after a
        // kill) must see the task during it.
        let task = record.insert(Record::new(
            &NewTask {
                kind,
                number,
                repo: ctx.repo,
                title,
                base: ctx.base_branch,
                branch: &branch,
                config_hash: &harness_kits.config_hash,
                id: (kind != Kind::Issue).then_some(id),
            },
            now(),
            Process::current(ctx.probe),
        ));
        task.continues = continued;
        task.checkout = Some(ctx.config.repo_root.to_string_lossy().into_owned());
        task.fix_rounds = ctx.config.fix_rounds;
        task.location = location;
        task.worker = Some(Agent {
            harness: worker.harness.as_str().to_owned(),
            model: worker.harness.model_or_default(worker.model.as_deref()),
            sandbox: sandbox.clone(),
            // A cloud clone's path is known once the sandbox answers `printenv HOME`.
            workspace: if local {
                slashes(&workspace)
            } else {
                String::new()
            },
            profile: Some(ctx.config.sandbox.profile.clone()),
            cpus: Some(kit_set.resources.cpus),
            memory: Some(kit_set.resources.memory.clone()),
            template: plan.template.clone(),
            run: None,
            session: None,
        });
        record::write(&meta, task)?;
        on_recorded();

        match cloud_ttl {
            None => {
                let log = |line: &str| runlog::task_line(&meta, line);
                plan.create(ctx.backend, &sandbox, worker.harness, &workspace, &log)?;
                // Its removal once the worker's phase ends is recorded against it (issue 341).
                task.add_sandbox(&sandbox, SandboxRole::Worker, Location::Local, now(), 0);
                record::write(&meta, task)?;
            }
            Some(ttl) => {
                let hold = Hold::of(&plan, worker.harness, ctx.config, &repo_git, task)?;
                create_recorded(
                    ctx.backend,
                    &meta,
                    task,
                    &plan,
                    &sandbox,
                    (worker.harness, SandboxRole::Worker),
                    ttl,
                    ctx.scoped_secrets,
                    (&mut events, &mut cleanup_warnings),
                )?;
                events.push(lifetime::created_line(&sandbox, SandboxRole::Worker, ttl));
                let clone = seed_cloud_clone(
                    ctx.backend,
                    &meta,
                    &sandbox,
                    &task.id,
                    &task.branch,
                    &|dest| repo::bundle_for_clone(&repo_git, &task.branch, &task.base, dest),
                    ctx.identity,
                    &worker_files(&meta, task.kind),
                    (&hold, &mut events),
                )?;
                if let Some(agent) = task.worker.as_mut() {
                    agent.workspace = clone;
                }
                record::write(&meta, task)?;
            }
        }
        Ok(harness_kits)
    })();

    match built {
        Ok(kits) => Ok(Prepared {
            record: record.expect("the record is written before the preparation succeeds"),
            meta,
            workspace,
            kits: Some(kits),
            warnings,
            events,
            worker_warned: true,
            lock: Some(lock),
            collected: None,
        }),
        Err(e) => {
            // Back to nothing: the sandbox and the folders this start made. A local start
            // removes its sandbox even if `create` failed, as before this milestone, and keeps
            // no record of it.
            if local {
                let log = |line: &str| runlog::task_line(&meta, line);
                let _ = ctx.backend.remove(&sandbox, Some(&log));
                let _ = fs::remove_dir_all(&workspace);
                let mut warnings = Vec::new();
                let archived = archive_failed(&global.base_dir, id, &mut warnings);
                let _ = fs::remove_dir_all(&meta);
                if archived.is_none() && warnings.is_empty() {
                    return Err(e);
                }
                return Err(e.context(FailedAfterCreate {
                    id: id.to_owned(),
                    events: Vec::new(),
                    kept: None,
                    warnings,
                    archived,
                }));
            }
            // A cloud start removes only the sandbox it owns, the one whose `create` returned
            // (review M-1 of slice 1; decision 268), and has no host clone, so a
            // folder there isn't its own. The removal is every other stop's (behavior 2):
            // retried, the lifetime entry stamped, one line for the screen, then the scoped
            // secrets this start set, read back from the cloud's list (slice 4); a create that
            // failed took its secrets back itself and holds nothing. The folder goes only once
            // the sandbox is gone: while it may still be there, `task.json` is its only record
            // and stays (review M-1 of slice 3).
            let Some(task) = record.as_mut().filter(|t| t.has_open_sandbox(&sandbox)) else {
                // A create whose return couldn't be saved (round 2, M-1) is ambiguous: the
                // sandbox and its secrets stay, and so does `task.json`, its only record.
                let kept = record
                    .as_ref()
                    .and_then(Record::ambiguous_create)
                    .map(|name| lifetime::ambiguous_create(name, lifetime::FORGET_BY_RM));
                let mut archived = None;
                if kept.is_none() {
                    archived = archive_failed(&global.base_dir, id, &mut cleanup_warnings);
                    let _ = fs::remove_dir_all(&meta);
                }
                // A create that failed took its secrets back: what that said still shows.
                if events.is_empty()
                    && cleanup_warnings.is_empty()
                    && kept.is_none()
                    && archived.is_none()
                {
                    return Err(e);
                }
                return Err(e.context(FailedAfterCreate {
                    id: id.to_owned(),
                    events,
                    kept,
                    warnings: cleanup_warnings,
                    archived,
                }));
            };
            let stopped =
                lifetime::release_worker(ctx.backend, &meta, task, ctx.sleep, ctx.scoped_secrets);
            let kept = match stopped.sandbox {
                Some(lifetime::Released::Warning(why)) => Some(why),
                Some(lifetime::Released::Line(line)) => {
                    events.push(line);
                    None
                }
                None => None,
            };
            let mut warnings = cleanup_warnings;
            for said in stopped.secrets {
                match said {
                    lifetime::Released::Line(line) => events.push(line),
                    lifetime::Released::Warning(warning) => warnings.push(warning),
                }
            }
            let mut archived = None;
            if warm_up::failed(&e) {
                // Issue 560, review M-1: a failed warm-up keeps the task, `prepared/failed`, so
                // `run.log` gets the step's output and `task resume` makes the sandbox afresh.
                task.notes.push(
                    "start: the strict cloud sandbox's warm-up failed; `sbxm task resume` makes \
                     the sandbox afresh"
                        .to_owned(),
                );
                if let Err(w) = task
                    .finish(Status::Failed)
                    .and_then(|()| record::write(&meta, task))
                {
                    warnings.push(format!(
                        "task.json couldn't record the failed warm-up: {w:#}"
                    ));
                }
            } else if kept.is_none() {
                archived = archive_failed(&global.base_dir, id, &mut warnings);
                let _ = fs::remove_dir_all(&meta);
            }
            Err(e.context(FailedAfterCreate {
                id: id.to_owned(),
                events,
                kept,
                warnings,
                archived,
            }))
        }
    }
}

/// Archives the text records of `id`'s folder before a failed preparation's rollback deletes it
/// (issue 682), unless the start is a `--restart`'s: the old task is set aside then
/// ([`finish::has_leftover`]) and goes back in place of the failed one (decision 185), so nothing
/// is archived as failed. A failure to archive is one line in `warnings`, never the start's error.
fn archive_failed(base_dir: &Path, id: &str, warnings: &mut Vec<String>) -> Option<PathBuf> {
    if finish::has_leftover(base_dir, id) {
        return None;
    }
    match super::merged::archive_failed(base_dir, id, now()) {
        Ok(archived) => archived,
        Err(e) => {
            warnings.push(format!(
                "the failed start's log and records couldn't be archived under {}: {e:#}",
                super::merged::archive_root(base_dir).display()
            ));
            None
        }
    }
}

/// A start that failed after its first changing cloud call, a scoped secret's set or the
/// sandbox's create (milestone 4 slice 3, review M-1; slice 4): the context on the failure
/// itself, carrying what the screen, and so `run.log`, still has to show (decision 265); also a
/// local start's, once its folder's records were archived or couldn't be (issue 682).
/// `task_start::run_spec_from` and the issue start read it back with `downcast_ref`.
#[derive(Debug)]
pub struct FailedAfterCreate {
    /// The task's id.
    pub id: String,
    /// The create, the removal once the sandbox is gone, and each scoped secret removed: one line
    /// each.
    pub events: Vec<String>,
    /// Why the task's folder stays, as the warning to show: the sandbox's removal failed (or
    /// couldn't be recorded), so `task.json`, its only record, keeps the entry open. `None` when
    /// the sandbox is gone and the folder went with it, or stays `prepared/failed` after a failed
    /// warm-up (issue 560) for `task resume`.
    pub kept: Option<String>,
    /// A scoped secret that couldn't be removed, or a secret list the cloud wouldn't give: one
    /// warning each, never dropped. The folder doesn't stay for them: `task.json` records no
    /// secret, the cloud's list does.
    pub warnings: Vec<String>,
    /// Where the text records of a new task's folder were archived before the folder went
    /// (issue 682), named in the error; `None` when the folder stays, held no record yet, or
    /// couldn't be archived (one of `warnings` then says why).
    pub archived: Option<PathBuf>,
}

impl std::fmt::Display for FailedAfterCreate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The manual `sbx --cloud rm` in `why` is the one recovery named: `task rm` doesn't
        // follow the recorded location until slice 6 (review round 3, M-1).
        match &self.kept {
            Some(why) => write!(
                f,
                "the start failed, and {why}; the task {} keeps its record of the sandbox",
                self.id
            )?,
            None => f.write_str("the start failed")?,
        }
        if let Some(archive) = &self.archived {
            write!(f, "; its log and records are kept in {}", archive.display())?;
        }
        Ok(())
    }
}

/// What happened to one pick of `start`.
#[derive(Debug)]
pub struct TaskReport {
    pub number: u32,
    /// Lines to print before the run (unsupported settings, same-harness reviewer).
    pub warnings: Vec<String>,
    /// `Err` is a refusal or a failure before or while running; the task's own folders are
    /// already cleaned up when it happened before the record existed.
    pub result: Result<Worked>,
    /// The gates after the worker; `None` when the worker failed or never ran.
    pub gates: Option<Result<Gated>>,
    /// What the preparation did that the screen should show (a cloud create), printed before
    /// the worker's line.
    pub events: Vec<String>,
    /// What the task's stop said, when it stopped instead of handing over to the review: its cloud
    /// worker sandbox's removal and its scoped secrets'; and a local worker sandbox's removal at
    /// the end of the worker's phase (issue 341). Printed after everything else.
    pub stopped: Vec<lifetime::Released>,
}

/// [`start`], taking `on_prepared` as well: called with each issue's number the moment its
/// preparation succeeds (folder, kits and sandbox made, `task.json` written), before its worker
/// runs. `--restart` (decision 185(b)) uses this to settle that issue's set-aside old task right
/// then, instead of waiting for the worker or its gates, so a later failure of either never finds
/// anything left to put back. Called from each issue's own thread, so it must be `Sync`.
pub fn start_with(
    ctx: &Ctx,
    numbers: &[u32],
    on_prepared: &(dyn Fn(u32) + Sync),
) -> Vec<TaskReport> {
    let hooks = Hooks {
        recorded: &|_| {},
        prepared: on_prepared,
    };
    start_at(ctx, numbers, Location::Local, &hooks, &quiet)
}

/// What [`start_at`] calls back with an issue's number, from that issue's own thread.
pub struct Hooks<'a> {
    /// The moment the task's first record is written, before its sandbox is made (issue 623).
    pub recorded: &'a (dyn Fn(u32) + Sync),
    /// The moment its preparation succeeds: see [`start_with`].
    pub prepared: &'a (dyn Fn(u32) + Sync),
}

/// [`start_with`] at `location` (milestone 4 slice 5b): in the cloud, each issue gets its own cloud
/// worker sandbox (P15 (a)), and `ctx`'s backend is the cloud instance. The caller makes the cloud
/// preflight before this, so every worker is checked before any is created. Each phase start
/// line (issue 538) goes to `progress` on this thread while the tasks run, as it happens.
pub fn start_at(
    ctx: &Ctx,
    numbers: &[u32],
    location: Location,
    hooks: &Hooks,
    progress: &dyn Fn(&str),
) -> Vec<TaskReport> {
    // Each line comes with a channel to say it was printed: its phase starts only then.
    let (said, lines) = std::sync::mpsc::channel::<(String, std::sync::mpsc::Sender<()>)>();
    std::thread::scope(|scope| {
        let handles: Vec<_> = numbers
            .iter()
            .map(|&number| {
                let said = said.clone();
                scope.spawn(move || {
                    let progress = |line: &str| {
                        let (printed, done) = std::sync::mpsc::channel();
                        if said.send((line.to_owned(), printed)).is_ok() {
                            let _ = done.recv();
                        }
                    };
                    start_one(ctx, number, location, hooks, &progress)
                })
            })
            .collect();
        // Every thread's sender gone ends the lines: each task has run.
        drop(said);
        for (line, printed) in lines {
            progress(&line);
            let _ = printed.send(());
        }
        handles
            .into_iter()
            .zip(numbers)
            .map(|(handle, &number)| {
                handle.join().unwrap_or_else(|_| TaskReport {
                    number,
                    warnings: Vec::new(),
                    result: Err(anyhow::anyhow!(
                        "the task for issue #{number} stopped unexpectedly"
                    )),
                    gates: None,
                    events: Vec::new(),
                    stopped: Vec::new(),
                })
            })
            .collect()
    })
}

/// Starts a task for each of `numbers` at the same time (`--workers`, decision 144): each gets
/// its own folders and sandbox on its own thread, and one failing does not stop the others.
/// Reports come back in the order of `numbers`.
pub fn start(ctx: &Ctx, numbers: &[u32]) -> Vec<TaskReport> {
    start_with(ctx, numbers, &|_| {})
}

fn start_one(
    ctx: &Ctx,
    number: u32,
    location: Location,
    hooks: &Hooks,
    progress: &dyn Fn(&str),
) -> TaskReport {
    let env = ctx.env_with(progress);
    let mut warnings = Vec::new();
    let mut gates = None;
    let mut events = Vec::new();
    let mut started: Option<Prepared> = None;
    let result = (|| {
        let issue = ctx.github.issue(ctx.repo, number)?;
        let recorded = || (hooks.recorded)(number);
        let prepared = started.insert(prepare_recorded(ctx, &issue, location, &recorded)?);
        warnings.clone_from(&prepared.warnings);
        events = std::mem::take(&mut prepared.events);
        (hooks.prepared)(number);
        let worked = run_worker_in(&env, prepared)?;
        // A failed worker is not gated; a timed-out one is (its partial commits count), except in
        // the cloud, where it stops the task (milestone 4 slice 3, behavior 2), as a spec task's.
        let stops = match worked.status {
            RunStatus::Failed(_) => true,
            RunStatus::TimedOut => location == Location::Cloud,
            RunStatus::Completed => false,
        };
        if !stops {
            gates = Some(run_gates(&env, prepared, "after-worker", Tiers::ALL));
        }
        Ok(worked)
    })();
    // Gates that passed, or ran and failed, hand over to the review (decision 180); anything
    // else stops the task, and its cloud worker sandbox goes now (P5 (d)), as a spec task's.
    let hands_over = result.is_ok()
        && matches!(
            &gates,
            Some(Ok(gated)) if gated.passed
                || !gated.failed_outcome().is_some_and(|o| o.could_not_run)
        );
    let mut stopped = Vec::new();
    if let Some(prepared) = started.as_mut() {
        if !hands_over {
            let said = lifetime::release_worker(
                ctx.backend,
                &prepared.meta,
                &mut prepared.record,
                ctx.sleep,
                ctx.scoped_secrets,
            );
            stopped = said.all().cloned().collect();
        }
        // The worker's phase is over, whatever its outcome: a local worker sandbox goes now
        // (issue 341).
        stopped.extend(release_local_worker(ctx.backend, prepared));
    }
    TaskReport {
        number,
        warnings,
        result,
        gates,
        events,
        stopped,
    }
}

/// Which gate tiers to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tiers {
    pub sandbox: bool,
    pub host: bool,
}

impl Tiers {
    pub const ALL: Self = Self {
        sandbox: true,
        host: true,
    };
    pub const SANDBOX: Self = Self {
        sandbox: true,
        host: false,
    };
    pub const HOST: Self = Self {
        sandbox: false,
        host: true,
    };
}

/// How the gates went.
#[derive(Debug)]
pub struct Gated {
    pub passed: bool,
    /// The first gate that failed, if any.
    pub failed: Option<GateResult>,
    pub outcomes: Vec<GateOutcome>,
}

impl Gated {
    /// The outcome behind `failed`, if any (issue 186): carries `could_not_run` and the reason
    /// text, which never reach `task.json`.
    pub fn failed_outcome(&self) -> Option<&GateOutcome> {
        self.outcomes.iter().find(|o| !o.result.passed)
    }
}

fn gates_log_entry(phase: &str, outcomes: &[GateOutcome]) -> String {
    if outcomes.is_empty() {
        return format!("== {phase}: no gates configured\n\n");
    }
    let mut log = String::new();
    for outcome in outcomes {
        let result = &outcome.result;
        let exit = result
            .exit
            .map_or_else(|| "no exit code".to_owned(), |code| format!("exit {code}"));
        log.push_str(&format!(
            "== {phase} {}: {}\n{}: {exit}{}\n{}\n\n",
            result.tier,
            result.command,
            if result.passed { "passed" } else { "failed" },
            if outcome.timed_out { ", timed out" } else { "" },
            gate_output(outcome),
        ));
    }
    log
}

/// The end of a gate's output as `gates.log` shows it, secret-looking values masked as in
/// `run.log`; a gate stopped at its timeout before printing anything says so (issue 471).
fn gate_output(outcome: &GateOutcome) -> String {
    let output = outcome.output_tail.trim_end();
    if outcome.timed_out && output.trim().is_empty() {
        return "(no output before the timeout)".to_owned();
    }
    runlog::redact(output)
}

/// Spec §5.1 step 5 and §7: runs the gates of the chosen `tiers`. The sandbox tier runs in the
/// worker's sandbox on its workspace; the host tier (only when listed, and only after the
/// sandbox tier passed, unless it was asked for alone) runs on this machine in a clean checkout
/// of the task branch from `repo.git`, which is removed afterwards. The stage is written before
/// anything runs; results go to the record and `gates.log`; the first failure stops a tier.
pub fn run_gates(
    env: &TaskEnv,
    prepared: &mut Prepared,
    phase: &str,
    tiers: Tiers,
) -> Result<Gated> {
    // Decision 291, whoever asks for the gates: a start, a fix round, a review or `task gates`.
    check_branch_locks(env, prepared)?;
    gates_started(env, prepared);
    let gates = &env.config.gates;
    let sandbox = prepared
        .record
        .worker
        .as_ref()
        .context("the task has no worker")?
        .sandbox
        .clone();
    let restarted =
        prepared
            .record
            .abandon_interrupted_gates(now(), Process::current(env.probe), env.probe);
    if restarted {
        prepared
            .record
            .notes
            .push("earlier gates were interrupted before they finished".to_owned());
    }
    // What the last passed run covered, and the commit the gates are about to see: a host-only run
    // builds on a sandbox pass of this same commit, and a partial run adds to what was covered.
    let tip = repo::branch_tip(&prepared.meta.join("repo.git"), &prepared.record.branch).ok();
    let covered = prepared
        .record
        .gate_run
        .clone()
        .filter(|run| tip.is_some() && run.commit == tip);
    if tiers.host && !tiers.sandbox && !covered.as_ref().is_some_and(|run| run.sandbox) {
        bail!(
            "the host tier runs only after the sandbox tier passed on the task's current commit; run `sbxm task gates --issue {} --tier sandbox` (or all tiers) first",
            prepared.record.number
        );
    }
    if !restarted {
        prepared
            .record
            .begin_gating(now(), Process::current(env.probe))?;
    }
    record::write(&prepared.meta, &prepared.record)?;

    let mut outcomes = Vec::new();
    let mut sandbox_ok = true;
    if tiers.sandbox {
        let ran = gates::run_sandbox_tier(
            env.backend,
            &sandbox,
            &prepared.sandbox_clone(),
            phase,
            &gates.sandbox,
            gates.timeout,
        );
        sandbox_ok = ran.iter().all(|o| o.result.passed);
        outcomes.extend(ran);
    }
    if tiers.host && sandbox_ok && !gates.host.is_empty() {
        let _slot = take_host_slot(env, &prepared.record)?;
        outcomes.extend(host_gate_outcomes(env, prepared, phase));
    }

    let run = GateRun {
        sandbox: tiers.sandbox || covered.as_ref().is_some_and(|r| r.sandbox),
        host: tiers.host || covered.as_ref().is_some_and(|r| r.host),
        commit: tip,
    };
    finish_gating(prepared, phase, outcomes, Some(run))
}

/// The host tier (spec §7): a clean checkout of the task branch from `repo.git` in `<id>-gates`
/// (a folder left by a killed run goes first), the host commands run there, and the checkout is
/// removed. A checkout that can't be made is one failed gate, not an error.
fn host_gate_outcomes(env: &TaskEnv, prepared: &mut Prepared, phase: &str) -> Vec<GateOutcome> {
    let gates = &env.config.gates;
    let id = prepared.record.id.clone();
    let checkout = prepared.workspace.with_file_name(format!("{id}-gates"));
    let cleared = if checkout.exists() {
        remove_with_retries(&checkout).map_err(|e| {
            anyhow::anyhow!(
                "could not clear {}, left by an earlier run: {e}; close whatever uses it and \
                 delete it by hand",
                checkout.display()
            )
        })
    } else {
        Ok(())
    };
    match cleared.and_then(|()| {
        repo::clean_checkout(
            &prepared.meta.join("repo.git"),
            &prepared.record.branch,
            &checkout,
        )
    }) {
        Ok(()) => {
            let outcomes =
                gates::run_host_tier(env.host, &checkout, phase, &gates.host, gates.timeout);
            if let Err(e) = remove_with_retries(&checkout) {
                prepared
                    .record
                    .notes
                    .push(format!("could not remove {}: {e}", checkout.display()));
            }
            outcomes
        }
        Err(e) => vec![GateOutcome {
            result: GateResult {
                phase: phase.to_owned(),
                tier: "host".to_owned(),
                command: "(clean checkout)".to_owned(),
                exit: None,
                passed: false,
            },
            output_tail: format!("{e:#}"),
            timed_out: false,
            could_not_run: true,
        }],
    }
}

/// Records how the gates went: `gates.log`, the record's results, and the stage's status
/// (`passed` or `gates-failed`), written to disk.
fn finish_gating(
    prepared: &mut Prepared,
    phase: &str,
    outcomes: Vec<GateOutcome>,
    run: Option<GateRun>,
) -> Result<Gated> {
    let failed = outcomes
        .iter()
        .find(|o| !o.result.passed)
        .map(|o| o.result.clone());
    let log_path = prepared.meta.join("gates.log");
    let mut log = fs::read_to_string(&log_path).unwrap_or_default();
    log.push_str(&gates_log_entry(phase, &outcomes));
    // The log is a convenience: failing to write it must not leave the task stuck in `running`.
    if let Err(e) = fs::write(&log_path, log) {
        prepared
            .record
            .notes
            .push(format!("could not write {}: {e}", log_path.display()));
    }
    prepared
        .record
        .gates
        .extend(outcomes.iter().map(|o| o.result.clone()));
    prepared.record.gate_run = run.filter(|_| failed.is_none());
    prepared.record.finish(if failed.is_some() {
        Status::GatesFailed
    } else {
        Status::Passed
    })?;
    record::write(&prepared.meta, &prepared.record)?;
    Ok(Gated {
        passed: failed.is_none(),
        failed,
        outcomes,
    })
}
/// Removes a folder a build may still hold files in for a moment (antivirus, indexers).
fn remove_with_retries(dir: &Path) -> std::io::Result<()> {
    let mut last = Ok(());
    for attempt in 0..5 {
        match fs::remove_dir_all(dir) {
            Ok(()) => return Ok(()),
            Err(e) if !dir.exists() => {
                let _ = e;
                return Ok(());
            }
            Err(e) => last = Err(e),
        }
        std::thread::sleep(std::time::Duration::from_millis(100 << attempt));
    }
    last
}

/// The profile the task's worker sandbox was built with, else the config's (a record from before
/// issue 118 saved none): only for naming a template to rebuild.
fn recorded_profile(env: &TaskEnv, record: &Record) -> String {
    record
        .worker
        .as_ref()
        .and_then(|w| w.profile.clone())
        .unwrap_or_else(|| env.config.sandbox.profile.clone())
}

/// The recorded worker, and the profile its sandbox was built with: `None` only in a record
/// written before issue 118's resume fix (M-2, PR 163 review), which never saved one. Refused with
/// a one-line recovery instead of guessing a profile the task never ran under.
fn worker_profile<'a>(record: &'a Record, worker: &'a Agent) -> Result<&'a str> {
    worker.profile.as_deref().ok_or_else(|| {
        anyhow::anyhow!(
            "task {}'s record has no saved sandbox profile (it predates issue 118's resume fix); \
             remove it and start it again: `sbxm task rm {}`",
            record.id,
            next::record_flag(record)
        )
    })
}

/// The recorded worker's resolved CPU and memory: `None` only in a record written before issue
/// 118's resume fix round 2 (M-2, PR 163 review), which saved the optional overrides instead of
/// what the sandbox was actually created with. Refused the same way as a missing profile, instead
/// of substituting today's global defaults for a task that never ran under them.
fn worker_resources(record: &Record, worker: &Agent) -> Result<Resources> {
    match (worker.cpus, worker.memory.clone()) {
        (Some(cpus), Some(memory)) => Ok(Resources {
            cpus,
            memory,
            sandbox_slots: None,
            cloud_slots: None,
            placement: Default::default(),
            review_slots: Default::default(),
        }),
        _ => Err(anyhow::anyhow!(
            "task {}'s record has no saved sandbox resources (it predates issue 118's resume \
             fix); remove it and start it again: `sbxm task rm {}`",
            record.id,
            next::record_flag(record)
        )),
    }
}

/// What to run instead, once [`check_config_drift`] refuses: an issue task's worker is recreated
/// afresh by `--restart`; a spec task has no such flag, so it is removed and started again from
/// the same file.
fn restart_hint(record: &Record) -> String {
    match record.kind {
        Kind::Issue => format!("sbxm task start --restart --issue {}", record.number),
        _ => format!("sbxm task rm {}", next::record_flag(record)),
    }
}

/// What a worker sandbox made again is made with (issue 410): today's resources, and the fields
/// that changed since the task started, each as `<field> old -> new`, for the one warning line
/// [`adopt_rebuild`] gives.
struct Rebuild {
    resources: Resources,
    changes: Vec<String>,
}

/// The CPUs and memory a sandbox of `record` made now gets, resolved as `task start` resolves
/// them ([`shape::overrides`]): locally `sbxm-task.toml`'s overrides, else the global
/// `[resources]`; in the cloud, its shape.
fn current_resources(env: &TaskEnv, record: &Record) -> Result<Resources> {
    let global = GlobalConfig::load(env.config_dir)?;
    let overrides = shape::overrides(&env.config.sandbox, &global.resources, record.location)?;
    Ok(Resources {
        cpus: overrides.cpus.unwrap_or(global.resources.cpus),
        memory: overrides.memory.unwrap_or(global.resources.memory),
        sandbox_slots: None,
        cloud_slots: None,
        placement: Default::default(),
        review_slots: Default::default(),
    })
}

/// `cpus` and `memory` where `now` differs from `recorded`, as `<field> old -> new`.
fn resource_changes(recorded: &Resources, now: &Resources) -> Vec<String> {
    let mut changes = Vec::new();
    if recorded.cpus != now.cpus {
        changes.push(format!("cpus {} -> {}", recorded.cpus, now.cpus));
    }
    if recorded.memory != now.memory {
        changes.push(format!("memory {} -> {}", recorded.memory, now.memory));
    }
    changes
}

/// Refuses before `ensure_worker_sandbox` removes, rebuilds or records anything (M-2, PR 163
/// review round 2): hashes the recorded profile's contents as they are on disk right now, together
/// with the recorded resources and the worker's harness, the same way [`config::config_hash`]
/// hashed them when the task started, and bails if the result no longer matches
/// `Record::config_hash`. An edit to the profile (egress, instructions, setup, secrets, skills)
/// must never silently run resumed work in a differently provisioned or differently restricted
/// sandbox. A change of resources alone is no such edit (issue 410): the sandbox is made with
/// today's, returned with the change; the refusal names every field that changed.
fn check_config_drift(
    env: &TaskEnv,
    record: &Record,
    profile_name: &str,
    recorded: &Resources,
) -> Result<Rebuild> {
    let global = GlobalConfig::load(env.config_dir)?;
    let profile = Profile::load(global.profiles_dir(), profile_name)?;
    let harness = env.config.worker.harness;
    let resources = current_resources(env, record)?;
    let mut changes = resource_changes(recorded, &resources);
    // The variant the worker was created with (decisions 208, 230).
    let from_template = record.worker.as_ref().is_some_and(|w| w.template.is_some());
    let hash = match from_template {
        true => config::template_config_hash,
        false => config::config_hash,
    }(profile_name, &profile, recorded, harness);
    if hash != record.config_hash {
        // The hash covers sbxm's version and the harness too; with neither changed, it is the
        // profile's settings.
        let version = env!("CARGO_PKG_VERSION");
        if record.sbxm_version != version {
            changes.push(format!("sbxm {} -> {version}", record.sbxm_version));
        }
        let recorded_harness = record.worker.as_ref().map(|w| w.harness.as_str());
        if let Some(was) = recorded_harness.filter(|was| *was != harness.as_str()) {
            changes.push(format!("harness {was} -> {}", harness.as_str()));
        }
        if record.sbxm_version == version && recorded_harness.is_none_or(|w| w == harness.as_str())
        {
            changes.push(format!("the settings of profile {profile_name:?}"));
        }
        bail!(
            "task {}'s sandbox config changed since it started ({}); restart it with `{}`, or \
             restore the profile {profile_name:?} to what it was",
            record.id,
            changes.join(", "),
            restart_hint(record)
        );
    }
    Ok(Rebuild { resources, changes })
}

/// Records in `prepared` what its worker sandbox is made again with, before it is created (issue
/// 410): the hash, template and resources of `plan`; and when any of them differs from what the
/// task started with, one warning line naming each change.
fn adopt_rebuild(prepared: &mut Prepared, rebuild: Rebuild, plan: &SandboxPlan) {
    let Rebuild {
        resources,
        mut changes,
    } = rebuild;
    prepared.record.config_hash = plan.kits.config_hash.clone();
    if let Some(worker) = prepared.record.worker.as_mut() {
        if worker.template != plan.template {
            let tag = |t: &Option<String>| t.clone().unwrap_or_else(|| "none".to_owned());
            changes.push(format!(
                "template {} -> {}",
                tag(&worker.template),
                tag(&plan.template)
            ));
        }
        worker.template = plan.template.clone();
        worker.cpus = Some(resources.cpus);
        worker.memory = Some(resources.memory);
    }
    if !changes.is_empty() {
        prepared.warnings.push(format!(
            "task {}'s worker sandbox config changed since it started ({}); it is made again with \
             the new values",
            prepared.record.id,
            changes.join(", ")
        ));
    }
}

/// Checks before `task resume` restores the worker's input, rebuilds its sandbox, or runs the
/// worker or a fix round again (M-3, PR 163 review): the recorded worker's harness and the
/// profile its sandbox was built with — never the current `sbxm-task.toml`, which `--profile` or
/// an edit could have changed since the task started — must have their secrets stored in `sbx`,
/// the same way `prepare` checks the worker up front. Shares `check_secrets` with `prepare` so the
/// two can't drift.
pub fn check_worker(env: &TaskEnv, prepared: &Prepared) -> Result<()> {
    env.config
        .worker
        .harness
        .check_on_sbx("worker: ", env.backend)?;
    let worker = prepared
        .record
        .worker
        .as_ref()
        .context("the task has no worker")?;
    let profile_name = worker_profile(&prepared.record, worker)?;
    let global = GlobalConfig::load(env.config_dir)?;
    let profile = Profile::load(global.profiles_dir(), profile_name)?;
    template::check_strict(profile_name, &profile, env.backend)?;
    check_secrets(
        env.backend,
        env.config.worker.harness,
        "the worker",
        profile_name,
        &profile,
    )
}

/// What a task's sandbox is created from (decisions 206, 216): the profile's template when it can
/// be used with the lock files at the commit the sandbox checks out, else its install steps (or a
/// refusal for a strict profile, decision 200); the kits of that variant, and the hosts a strict
/// `codex` sandbox denies (decision 221).
pub(super) struct SandboxPlan {
    pub(super) kit_set: kits::RunKits,
    pub(super) kits: HarnessKits,
    pub(super) template: Option<String>,
    deny_network: Option<Vec<String>>,
    profile_name: String,
    profile: Profile,
}

/// Chooses and builds a [`SandboxPlan`] before anything is created; an unusable template's
/// warning goes to `warnings`.
#[allow(clippy::too_many_arguments)]
pub(super) fn plan_sandbox(
    refresh: &stale_lock::Refresh,
    profile_name: &str,
    harness: Harness,
    sandbox: &str,
    overrides: &Overrides,
    kits_root: &Path,
    locks: Locks,
    (warnings, events): (&mut Vec<String>, &mut Vec<String>),
) -> Result<SandboxPlan> {
    harness.check_on_sbx("", refresh.backend)?;
    let (config_dir, backend) = (refresh.config_dir, refresh.backend);
    let global = GlobalConfig::load(config_dir)?;
    let profile = Profile::load(global.profiles_dir(), profile_name)?;
    // Decisions 290, 291: a stale warm template is rebuilt from the base, a branch that changes
    // the lock files stops.
    let inherited = stale_lock::refresh(refresh, profile_name, &profile, harness, locks, events)?;
    // A fix's head that only inherits an older lock is chosen a template as main's tip, which the
    // worker then merges (decision 292).
    let locks = match (&inherited, locks) {
        (Some(main), Locks::Commit { repo_git, .. }) => Locks::Commit {
            repo_git,
            commit: main,
        },
        _ => locks,
    };
    let request = template::Request {
        base_dir: &global.base_dir,
        profile_name,
        profile: &profile,
        // A task has no project `sandbox.toml`.
        merged: &profile,
        project_config: Path::new(""),
        harness,
        sandbox,
        locks,
    };
    let mut warned = Vec::new();
    let template = template::choose(&request, backend, &mut warned)?;
    warnings.extend(
        String::from_utf8_lossy(&warned)
            .lines()
            .map(|l| l.strip_prefix("warning: ").unwrap_or(l).to_owned()),
    );
    let deny_network = template::denied_hosts(&profile, harness, template.as_deref());
    let kit_set = kits::build_for(
        config_dir,
        profile_name,
        &[harness],
        overrides,
        template.as_deref(),
        kits_root,
        backend,
    )?;
    let kits = kit_set
        .get(harness)
        .cloned()
        .with_context(|| format!("no kits were built for {sandbox}'s harness"))?;
    Ok(SandboxPlan {
        kit_set,
        kits,
        template,
        deny_network,
        profile_name: profile_name.to_owned(),
        profile,
    })
}

impl SandboxPlan {
    /// Creates `sandbox` over `workspace`, then holds a strict `codex` or `pi` sandbox to its
    /// allow list (decisions 221, 232, 323).
    pub(super) fn create(
        &self,
        backend: &dyn SandboxBackend,
        sandbox: &str,
        harness: Harness,
        workspace: &Path,
        log: &dyn Fn(&str),
    ) -> Result<()> {
        backend
            .create(
                &CreateSpec {
                    name: sandbox.to_owned(),
                    agent: harness.agent_arg().into(),
                    workspace: Some(workspace.to_path_buf()),
                    cpus: self.kit_set.resources.cpus,
                    memory: self.kit_set.resources.memory.clone(),
                    skills: self.kits.skills_store,
                    kits: self.kits.dirs.clone(),
                    template: self.template.clone(),
                    deny_network: self.deny_network.clone().unwrap_or_default(),
                    allow_network: Vec::new(),
                    ttl: None,
                },
                Some(log),
            )
            .with_context(|| format!("cannot create sandbox {sandbox}"))?;
        template::check_kit_rules(
            &self.profile_name,
            &self.profile,
            harness,
            sandbox,
            backend,
            self.deny_network.as_deref(),
            Some(log),
        )
    }
}

/// [`plan_sandbox`] for a cloud sandbox: always the profile's kits, since there are no cloud
/// templates (decision 254); a profile with a `[template]` gets one line saying so (decision
/// 262(g)).
#[allow(clippy::too_many_arguments)]
fn plan_cloud_sandbox(
    config_dir: &Path,
    backend: &dyn SandboxBackend,
    profile_name: &str,
    harness: Harness,
    sandbox: &str,
    overrides: &Overrides,
    kits_root: &Path,
    warnings: &mut Vec<String>,
) -> Result<SandboxPlan> {
    harness.check_on_sbx("", backend)?;
    let global = GlobalConfig::load(config_dir)?;
    let profile = Profile::load(global.profiles_dir(), profile_name)?;
    template::check_strict_cloud(profile_name, &profile, harness, backend)?;
    if profile.template.is_some() {
        warnings.push(format!(
            "cloud templates aren't used (decision 254); {sandbox} is built from \
             the kits of profile '{profile_name}'"
        ));
    }
    let kit_set = kits::build_for(
        config_dir,
        profile_name,
        &[harness],
        overrides,
        None,
        kits_root,
        backend,
    )?;
    let kits = kit_set
        .get(harness)
        .cloned()
        .with_context(|| format!("no kits were built for {sandbox}'s harness"))?;
    Ok(SandboxPlan {
        kit_set,
        kits,
        template: None,
        deny_network: None,
        profile_name: profile_name.to_owned(),
        profile,
    })
}

/// What a cloud create allows (decision 361, P1 of milestone 6): the profile's whole allow list,
/// which its kit's install steps need too, then `harness`'s provider hosts, each host once.
fn cloud_allows(profile: &Profile, harness: Harness) -> Vec<String> {
    let mut allows: Vec<String> = Vec::new();
    let provider = harness.provider_hosts().iter().map(|h| (*h).to_owned());
    for host in profile.network.allow.iter().cloned().chain(provider) {
        if !allows.contains(&host) {
            allows.push(host);
        }
    }
    allows
}

impl SandboxPlan {
    /// Creates the cloud sandbox `sandbox`: no workspace, the profile's two kits in order
    /// (decision 254), deleted by the cloud after `ttl` (decision 259).
    fn create_cloud(
        &self,
        backend: &dyn SandboxBackend,
        sandbox: &str,
        harness: Harness,
        ttl: Duration,
        log: &dyn Fn(&str),
    ) -> Result<()> {
        backend
            .create(
                &CreateSpec {
                    name: sandbox.to_owned(),
                    agent: harness.agent_arg().into(),
                    workspace: None,
                    cpus: self.kit_set.resources.cpus,
                    memory: self.kit_set.resources.memory.clone(),
                    skills: self.kits.skills_store,
                    kits: self.kits.dirs.clone(),
                    template: None,
                    deny_network: Vec::new(),
                    allow_network: cloud_allows(&self.profile, harness),
                    ttl: Some(ttl),
                },
                Some(log),
            )
            .with_context(|| format!("cannot create sandbox {sandbox}"))
    }

    /// Holds a strict profile's cloud sandbox to its runtime list before anything runs in it
    /// (decisions 255, 264): the denied hosts' line goes to `lines`; an error means the caller
    /// removes the sandbox, then its scoped secrets. Nothing for a profile that isn't strict.
    fn hold_strict(
        &self,
        backend: &dyn SandboxBackend,
        sandbox: &str,
        harness: Harness,
        lines: &mut Vec<String>,
    ) -> Result<()> {
        template::hold_strict_cloud(
            &self.profile_name,
            &self.profile,
            harness,
            sandbox,
            backend,
            lines,
        )
    }
}

/// An `exec` in the cloud sandbox with no working folder; a non-zero exit is an error naming
/// `what`.
fn exec_in(
    backend: &dyn SandboxBackend,
    sandbox: &str,
    what: &str,
    argv: &[&str],
) -> Result<String> {
    let out = backend
        .exec(
            sandbox,
            &ExecSpec {
                workdir: None,
                argv: argv.iter().map(|a| (*a).to_owned()).collect(),
                stdin: Stdin::Closed,
            },
        )
        .with_context(|| format!("cannot {what} in {sandbox}"))?;
    if out.exit_code != Some(0) {
        bail!("cannot {what} in {sandbox}: {}", out.stderr.trim());
    }
    Ok(out.stdout)
}

/// What clones a cloud task's branch inside its sandbox, run by `sh -c` with the values as
/// positional arguments (never pasted into the script): `$1` the bundle, `$2` the clone, `$3` the
/// branch, `$4`/`$5` the committer's name and email, and `$6`, when not empty, the commit the
/// clone is then checked out at, detached (a strict sandbox's base, issue 560). Like
/// `repo::clone_workspace`, no hooks come along, and `.sbxm-task/` is excluded so the agent's
/// `git add -A` leaves sbxm's files alone.
const CLONE_SCRIPT: &str = concat!(
    "set -e; ",
    "git clone --quiet --template= --branch \"$3\" -- \"$1\" \"$2\"; ",
    "git -C \"$2\" config user.name \"$4\"; ",
    "git -C \"$2\" config user.email \"$5\"; ",
    "mkdir -p \"$2/.git/info\"; ",
    "printf '# sbxm\\n.sbxm-task/\\n' >> \"$2/.git/info/exclude\"; ",
    "if [ -n \"$6\" ]; then git -C \"$2\" checkout --quiet --detach \"$6\"; fi",
);

/// How a cloud sandbox is held to its runtime list once its clone is made (decisions 255, 264;
/// issue 560), worked out before its create so nothing after the create can fail on it.
struct Hold<'a> {
    plan: &'a SandboxPlan,
    harness: Harness,
    /// A strict profile's base commit, at which the clone is warmed up with these steps (none for
    /// a repo with neither `[warm]` nor a `Cargo.toml`) before sbxm's deny; `None` for a profile
    /// that isn't strict, whose clone is the branch from the start.
    warm: Option<(String, Vec<WarmStep>)>,
}

impl<'a> Hold<'a> {
    /// The hold of a sandbox of `record`'s task made from `plan`: for a strict profile, the base
    /// commit where the agent's own commits start, resolved in `repo_git`, and the warm-up's steps
    /// there ([`warm_up::steps`]).
    fn of(
        plan: &'a SandboxPlan,
        harness: Harness,
        config: &TaskConfig,
        repo_git: &Path,
        record: &Record,
    ) -> Result<Self> {
        let strict = plan.profile.template.as_ref().is_some_and(|t| t.strict);
        let warm = if strict {
            let base = repo::resolve_commit(repo_git, &record.rewrite_start())?;
            let steps = warm_up::steps(config.warm.as_ref(), repo_git, &base)?;
            Some((base, steps))
        } else {
            None
        };
        Ok(Self {
            plan,
            harness,
            warm,
        })
    }
}

/// Clones a cloud task's branch inside its sandbox (P4 (a), decision 262(d)) and returns the
/// clone's path: `$HOME` is read once (`printenv HOME`), a bundle of `branch` and its base, which
/// `bundle` makes on the host from `repo.git` (never from an agent's clone, decision 159), is
/// copied in and cloned under `$HOME/work/<name>`, then the sandbox is held as `hold` says (its
/// line to `lines`), and each of `files` (a host file, the name it gets) goes into the clone's
/// `.sbxm-task/` by copy. A strict sandbox's clone is checked out at the base, detached, warmed
/// up there while the build hosts are still allowed, and checked out at `branch` only once sbxm's
/// deny is checked (issue 560): no agent's commit is built before the deny.
#[allow(clippy::too_many_arguments)]
fn seed_cloud_clone(
    backend: &dyn SandboxBackend,
    meta: &Path,
    sandbox: &str,
    name: &str,
    branch: &str,
    bundle: &dyn Fn(&Path) -> Result<()>,
    identity: &Identity,
    files: &[(PathBuf, &str)],
    (hold, lines): (&Hold, &mut Vec<String>),
) -> Result<String> {
    let reported = exec_in(backend, sandbox, "read $HOME", &["printenv", "HOME"])?;
    let home = reported.trim_end_matches(['\n', '\r']);
    if !home.starts_with('/') || home.chars().any(|c| c.is_control() || c.is_whitespace()) {
        bail!(
            "{sandbox} reports HOME as {home:?}, which isn't an absolute path; sbxm can't place \
             the task's clone there"
        );
    }
    let home = home.trim_end_matches('/');
    let clone = format!("{home}/work/{name}");
    let in_sandbox = format!("{home}/.sbxm-task-{name}.bundle");

    let staging = Staged::fresh(meta, "clone-bundle")?;
    let host_bundle = staging.dir().join("task.bundle");
    bundle(&host_bundle)?;
    backend
        .copy_in(sandbox, &host_bundle, &in_sandbox)
        .with_context(|| format!("cannot copy the task's bundle into {sandbox}"))?;
    drop(staging);

    exec_in(
        backend,
        sandbox,
        "clone the task's branch",
        &[
            "sh",
            "-c",
            CLONE_SCRIPT,
            "sh",
            &in_sandbox,
            &clone,
            branch,
            &identity.name,
            &identity.email,
            hold.warm.as_ref().map_or("", |(base, _)| base.as_str()),
        ],
    )?;
    if let Some((_, steps)) = &hold.warm {
        warm_up::run(backend, sandbox, &clone, steps, warm_up::LIMIT)?;
    }
    hold.plan
        .hold_strict(backend, sandbox, hold.harness, lines)?;
    if hold.warm.is_some() {
        exec_in(
            backend,
            sandbox,
            "check out the task's branch",
            &[
                "git", "-C", &clone, "checkout", "--quiet", "--force", branch, "--",
            ],
        )?;
    }
    let control = format!("{clone}/{AGENT_DIR}");
    exec_in(
        backend,
        sandbox,
        "make the clone's .sbxm-task folder",
        &["mkdir", "-p", &control],
    )?;
    copy_in_all(backend, sandbox, &control, files)?;
    Ok(clone)
}

/// Copies each of `files` (a host file, the name it gets) into `control`, a cloud clone's
/// `.sbxm-task` folder.
fn copy_in_all(
    backend: &dyn SandboxBackend,
    sandbox: &str,
    control: &str,
    files: &[(PathBuf, &str)],
) -> Result<()> {
    for (host, name) in files {
        backend
            .copy_in(sandbox, host, &format!("{control}/{name}"))
            .with_context(|| format!("cannot copy {name} into {sandbox}"))?;
    }
    Ok(())
}

/// The task's own text files a worker's clone gets, as `(host file, name in .sbxm-task/)`: the
/// source (`source.md` for a spec task, `issue.md` otherwise) and the worker's prompt.
fn worker_files(meta: &Path, kind: Kind) -> Vec<(PathBuf, &'static str)> {
    let source = source_name(kind);
    let mut files = vec![
        (meta.join(source), source),
        (meta.join("worker-prompt.md"), "prompt.md"),
    ];
    // A log-fix's failed run log (decision 300).
    let log = meta.join(pr_fix::CHECK_LOG);
    if kind == Kind::Fix && log.is_file() {
        files.push((log, pr_fix::CHECK_LOG));
    }
    files
}

/// The name of a task's source in its folder and in the worker's `.sbxm-task/`: `source.md` for a
/// spec task, `issue.md` otherwise.
fn source_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Spec => "source.md",
        _ => "issue.md",
    }
}

/// A new, empty host folder under the task's `staging/`, made for one copy out of (or into) a
/// cloud sandbox and removed with everything in it when dropped. What a copy out leaves in it
/// came from the sandbox, so it is read only through `repo`'s link-free, size-capped readers.
pub struct Staged {
    dir: PathBuf,
}

impl Staged {
    /// `<meta>/staging/<name>-<n>`, the first `n` free: `create_dir` refuses anything already
    /// there, so the folder is always new and empty.
    fn fresh(meta: &Path, name: &str) -> Result<Self> {
        let root = meta.join("staging");
        fs::create_dir_all(&root).with_context(|| format!("cannot create {}", root.display()))?;
        for n in 0..1000 {
            let dir = root.join(format!("{name}-{n}"));
            match fs::create_dir(&dir) {
                Ok(()) => return Ok(Self { dir }),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    return Err(e).with_context(|| format!("cannot create {}", dir.display()));
                }
            }
        }
        bail!(
            "{} is full of earlier staging folders; delete them",
            root.display()
        )
    }

    /// The folder; a copied-out file is at `<dir>/.sbxm-task/<name>`.
    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        // `remove_dir_all` removes a link the sandbox sent, never what it points at.
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Copies `<clone>/.sbxm-task/<name>` out of a cloud sandbox into a fresh staging folder, laid
/// out as `<staging>/.sbxm-task/<name>` so `repo::read_agent_file` and `repo::fetch_bundle` read
/// it with their link and size checks (a folder or a link the sandbox sent is refused there).
/// Nothing is written for a path that isn't there.
pub fn copy_out_staged(
    backend: &dyn SandboxBackend,
    meta: &Path,
    sandbox: &str,
    clone: &str,
    name: &str,
) -> Result<Staged> {
    let staged = Staged::fresh(meta, name)?;
    let control = staged.dir.join(AGENT_DIR);
    fs::create_dir(&control).with_context(|| format!("cannot create {}", control.display()))?;
    backend.copy_out(
        sandbox,
        &format!("{clone}/{AGENT_DIR}/{name}"),
        &control.join(name),
    )?;
    Ok(staged)
}

/// Says, for a worker sandbox made again, what `profile` can't do there, unless this command
/// already did.
fn warn_unsupported_once(prepared: &mut Prepared, harness: Harness, profile: &Profile) {
    if !std::mem::replace(&mut prepared.worker_warned, true) {
        prepared
            .warnings
            .extend(harness.unsupported(profile, "the worker's sandbox"));
    }
}

/// Makes the worker's sandbox again from the profile and resources its record saved when it is
/// gone (`task resume`, issue 118; a sandbox can vanish between stages, workflow note G17), over
/// the same clone: the kits are built again under the task's `kits/`. With `replace`, a sandbox
/// that still exists is removed first (a preparation that was cut off may have left one half
/// made), but only once the recorded profile and resources are confirmed and [`check_config_drift`]
/// passes, so a refusal never removes, rebuilds or records anything. Returns whether it was made.
/// It follows the profile's template as a new worker does (decisions 206, 216), at the delivered
/// branch's tip; the record takes the variant it was made with, and an unusable template's
/// warning goes to `prepared.warnings`.
pub(super) fn ensure_worker_sandbox(
    env: &TaskEnv,
    prepared: &mut Prepared,
    replace: bool,
) -> Result<bool> {
    if prepared.record.location == Location::Cloud {
        return ensure_cloud_worker_for_resume(env, prepared, replace);
    }
    let worker = prepared
        .record
        .worker
        .as_ref()
        .context("the task has no worker")?;
    let sandbox = worker.sandbox.clone();
    if !replace && env.backend.list()?.iter().any(|s| s.name == sandbox) {
        return Ok(false);
    }
    let profile_name = worker_profile(&prepared.record, worker)?.to_owned();
    let rebuild = check_config_drift(
        env,
        &prepared.record,
        &profile_name,
        &worker_resources(&prepared.record, worker)?,
    )?;
    let harness = env.config.worker.harness;
    let repo_git = prepared.meta.join("repo.git");
    let tip = repo::branch_tip(&repo_git, &prepared.record.branch)?;
    let plan = plan_sandbox(
        &stale_lock::Refresh {
            config_dir: env.config_dir,
            backend: env.backend,
            probe: env.probe,
            sleep: env.sleep,
            base: &prepared.record.base,
            scratch: &prepared.meta,
            disk: env.disk,
            merges_base: prepared.record.kind == Kind::Fix,
            task: stale_lock::Task::of(&prepared.record),
        },
        &profile_name,
        harness,
        &sandbox,
        &Overrides {
            cpus: Some(rebuild.resources.cpus),
            memory: Some(rebuild.resources.memory.clone()),
        },
        &prepared.meta.join("kits"),
        Locks::Commit {
            repo_git: &repo_git,
            commit: &tip,
        },
        (&mut prepared.warnings, &mut prepared.events),
    )?;
    warn_unsupported_once(prepared, harness, &plan.profile);
    let meta = prepared.meta.clone();
    let log = |line: &str| runlog::task_line(&meta, line);
    if replace {
        let _ = env.backend.remove(&sandbox, Some(&log));
    }
    adopt_rebuild(prepared, rebuild, &plan);
    // One that vanished or was replaced is gone: its open entry, if any, is closed.
    prepared.record.sandbox_removed(&sandbox, now());
    // The record goes first, as in `prepare`: `template rm` reads it to see what the sandbox uses.
    record::write(&prepared.meta, &prepared.record)?;
    plan.create(env.backend, &sandbox, harness, &prepared.workspace, &log)?;
    let role = match prepared.record.stage {
        Stage::Fixing => SandboxRole::Fix,
        _ => SandboxRole::Worker,
    };
    prepared
        .record
        .add_sandbox(&sandbox, role, Location::Local, now(), 0);
    record::write(&prepared.meta, &prepared.record)?;
    Ok(true)
}

/// A local task's worker sandbox, made again through [`ensure_worker_sandbox`] for a phase that
/// starts without it (the gates before a review, `task gates`; issue 341) when the task has no
/// open entry for it: it removed the sandbox when the last phase ended, or its record is from
/// before those entries. Nothing for a cloud task, or one whose sandbox the task still holds.
fn ensure_local_worker(env: &TaskEnv, prepared: &mut Prepared) -> Result<()> {
    let Some(worker) = prepared.record.worker.as_ref() else {
        return Ok(());
    };
    if prepared.record.location != Location::Local
        || prepared.record.has_open_sandbox(&worker.sandbox)
    {
        return Ok(());
    }
    if ensure_worker_sandbox(env, prepared, false)? {
        prepared.events.push(format!(
            "{}: the worker's sandbox was gone; made it again",
            prepared.record.id
        ));
    }
    Ok(())
}

/// A local task's worker sandbox goes when the phase that uses it ends (issue 341): the worker
/// and its gates, or a fix round and its gates, whatever the outcome, and always before a
/// reviewer sandbox is created. Uncommitted changes in the worker's clone are named first (they
/// stay in the workspace); then the removal ([`lifetime::release_local`]). Nothing for a cloud
/// task, whose worker sandbox lives through the automatic run (P5 (d), decision 263), or when
/// the task has no open entry for the sandbox. A record with no entry for it at all (saved
/// before issue 341) gets one first when `sbx ls` lists the sandbox. Never fails: what it says
/// is returned in order.
pub fn release_local_worker(
    backend: &dyn SandboxBackend,
    prepared: &mut Prepared,
) -> Vec<lifetime::Released> {
    let Some(sandbox) = prepared.record.worker.as_ref().map(|w| w.sandbox.clone()) else {
        return Vec::new();
    };
    if prepared.record.location != Location::Local {
        return Vec::new();
    }
    let mut said = Vec::new();
    // A record saved before issue 341 has no entry for its worker sandbox at all (one whose entry
    // is closed was removed): when `sbx ls` still lists it, it is the task's, and goes like any.
    if !prepared.record.sandboxes.iter().any(|s| s.name == sandbox) {
        match backend.list() {
            Ok(listed) if listed.iter().any(|s| s.name == sandbox) => {
                prepared.record.add_sandbox(
                    &sandbox,
                    SandboxRole::Worker,
                    Location::Local,
                    now(),
                    0,
                );
            }
            Ok(_) => {}
            Err(e) => said.push(lifetime::Released::Warning(format!(
                "could not check whether sandbox {sandbox} is still there: {e:#}"
            ))),
        }
    }
    if !prepared.record.has_open_sandbox(&sandbox) {
        return said;
    }
    let ws = prepared.sandbox_clone().to_string_lossy().into_owned();
    if let Ok(out) = backend.exec(
        &sandbox,
        &ExecSpec {
            workdir: None,
            argv: ["git", "-C", &ws, "status", "--porcelain"]
                .map(str::to_owned)
                .into(),
            stdin: Stdin::Closed,
        },
    ) {
        let changed = out.stdout.lines().filter(|l| !l.trim().is_empty()).count();
        if out.exit_code == Some(0) && changed > 0 {
            said.push(lifetime::Released::Line(format!(
                "{changed} uncommitted change(s) in the worker's clone stay in {}; its sandbox \
                 {sandbox} is removed",
                prepared.workspace.display()
            )));
        }
    }
    said.extend(lifetime::release_local(
        backend,
        &prepared.meta,
        &mut prepared.record,
        &sandbox,
    ));
    said
}

/// [`release_local_worker`], what it says going to `prepared.events` and `prepared.warnings`.
pub(super) fn release_local_worker_into(env: &TaskEnv, prepared: &mut Prepared) {
    for said in release_local_worker(env.backend, prepared) {
        match said {
            lifetime::Released::Line(line) => prepared.events.push(line),
            lifetime::Released::Warning(warning) => prepared.warnings.push(warning),
        }
    }
}

/// A cloud task's fix round runs in its worker sandbox, kept through the automatic run (P5 (d),
/// decision 263). When that sandbox is gone (removed, or its TTL lapsed; `sbx --cloud ls` no
/// longer lists it), its open lifetime entry is closed and it is made again as slice 1 makes it:
/// from the profile and resources the record saved (refused, before anything, when they changed
/// since, as [`ensure_worker_sandbox`] refuses), with the worker's TTL, its scoped secrets and a
/// lifetime entry of `role` (`fix` for a fix round), and a clone of the agent's own history,
/// bundled from `repo.git` ([`repo::bundle_agent_for_clone`]); `purpose` names what it is made
/// for. Returns whether it was made; nothing for a local task.
fn ensure_cloud_worker(
    env: &TaskEnv,
    prepared: &mut Prepared,
    role: SandboxRole,
    purpose: &str,
) -> Result<bool> {
    ensure_cloud_worker_as(env, prepared, role, purpose, false)
}

/// [`ensure_cloud_worker`]; with `replace`, the sandbox is made again whether or not the cloud
/// lists it (the caller has removed a half-made one).
fn ensure_cloud_worker_as(
    env: &TaskEnv,
    prepared: &mut Prepared,
    role: SandboxRole,
    purpose: &str,
    replace: bool,
) -> Result<bool> {
    if prepared.record.location != Location::Cloud {
        return Ok(false);
    }
    super::resume::refuse_ambiguous(&prepared.record, "use its worker sandbox")?;
    let worker = prepared
        .record
        .worker
        .as_ref()
        .context("the task has no worker")?;
    let sandbox = worker.sandbox.clone();
    if !replace && env.backend.list()?.iter().any(|s| s.name == sandbox) {
        // Still there: the task's own worker, if its entry is open. One without (its own went
        // at a stop) can't be told from someone else's, so it is never used or removed
        // (decision 268).
        if !prepared.record.has_open_sandbox(&sandbox) {
            return Err(name_taken(&sandbox));
        }
        return Ok(false);
    }
    let profile_name = worker_profile(&prepared.record, worker)?.to_owned();
    let rebuild = check_config_drift(
        env,
        &prepared.record,
        &profile_name,
        &worker_resources(&prepared.record, worker)?,
    )?;
    let identity = env
        .identity
        .context("no committer identity for the worker's new clone")?;
    // The task's own budget, `--rounds N` included, never the config's now (PR 322 review M-2).
    let ttl = rebuild_ttl(env.config, &prepared.record)?;
    let plan = plan_cloud_sandbox(
        env.config_dir,
        env.backend,
        &profile_name,
        env.config.worker.harness,
        &sandbox,
        &Overrides {
            cpus: Some(rebuild.resources.cpus),
            memory: Some(rebuild.resources.memory.clone()),
        },
        &prepared.meta.join("kits"),
        &mut prepared.warnings,
    )?;
    warn_unsupported_once(prepared, env.config.worker.harness, &plan.profile);
    let repo_git = prepared.meta.join("repo.git");
    let hold = Hold::of(
        &plan,
        env.config.worker.harness,
        env.config,
        &repo_git,
        &prepared.record,
    )?;
    if prepared.record.sandbox_removed(&sandbox, now()) {
        record::write(&prepared.meta, &prepared.record)?;
        prepared.events.push(format!(
            "cloud sandbox {sandbox} is gone; it is made again for {purpose}"
        ));
    }
    // Written with the create's start, before the create.
    adopt_rebuild(prepared, rebuild, &plan);
    create_cloud_sandbox(env, prepared, &plan, &sandbox, role, ttl)?;
    let (meta, record) = (&prepared.meta, &prepared.record);
    let clone = seed_cloud_clone(
        env.backend,
        meta,
        &sandbox,
        &record.id,
        &record.branch,
        &|dest| {
            let scratch = Staged::fresh(meta, "clone-repo")?;
            repo::bundle_agent_for_clone(
                &repo_git,
                &record.branch,
                &record.base,
                &scratch.dir().join("repo.git"),
                dest,
            )
        },
        identity,
        &worker_files(meta, record.kind),
        (&hold, &mut prepared.events),
    )?;
    if let Some(agent) = prepared.record.worker.as_mut() {
        agent.workspace = clone;
    }
    record::write(&prepared.meta, &prepared.record)?;
    Ok(true)
}

/// [`ensure_worker_sandbox`] for a task recorded in the cloud (`task resume`, milestone 4 slice
/// 6): the worker sandbox, made again when gone (or, with `replace`, after the one a cut-off
/// preparation may have left half made is removed, retried), as a fix round makes it: a `fix`
/// lifetime entry for a fix round, a `worker` one otherwise. The caller ran
/// [`check_cloud_rebuild`] first.
fn ensure_cloud_worker_for_resume(
    env: &TaskEnv,
    prepared: &mut Prepared,
    replace: bool,
) -> Result<bool> {
    let role = match prepared.record.stage {
        Stage::Fixing => SandboxRole::Fix,
        _ => SandboxRole::Worker,
    };
    if replace {
        let worker = prepared
            .record
            .worker
            .as_ref()
            .context("the task has no worker")?;
        let sandbox = worker.sandbox.clone();
        // What the task owns goes: an open entry, its create having returned. A create the
        // cut-off run never heard back from was refused or forgotten before this (decision
        // 268), so a record with no open entry has nothing of its own to remove.
        if prepared.record.has_open_sandbox(&sandbox) {
            stop_cloud_worker(env, prepared);
        }
        if prepared.record.has_open_sandbox(&sandbox) {
            bail!(
                "the half-made cloud sandbox {sandbox} could not be removed, so it isn't made \
                 again; remove it with `sbx --cloud rm {sandbox} -f`, then resume again"
            );
        }
    }
    ensure_cloud_worker_as(env, prepared, role, "the resumed task", replace)
}

/// Whether a cloud task's worker sandbox is gone (`sbx --cloud ls` doesn't list it), so the next
/// phase that needs it makes it again; `false` for a local task. A listed name is the task's own
/// only with an open lifetime entry; otherwise it is refused, as [`ensure_cloud_worker_as`]
/// refuses it (decision 268).
fn cloud_worker_gone(env: &TaskEnv, record: &Record) -> Result<bool> {
    if record.location != Location::Cloud {
        return Ok(false);
    }
    let worker = record.worker.as_ref().context("the task has no worker")?;
    if !env.backend.list()?.iter().any(|s| s.name == worker.sandbox) {
        return Ok(true);
    }
    if !record.has_open_sandbox(&worker.sandbox) {
        return Err(name_taken(&worker.sandbox));
    }
    Ok(false)
}

/// `task gates` (spec §4, §7): whatever is committed in the worker's clone is collected, then the
/// gates of `tiers` run. A cloud task's (milestone 4 slice 6) run in its worker sandbox at the
/// recorded clone path; when that sandbox is gone, the cloud preflight of its rebuild runs first,
/// before anything changes, then it is made again as `task resume` makes it (a new `worker`
/// lifetime entry, P5 (d)), and removed again when the gates end. What that says is in
/// `prepared.events` and `prepared.warnings`.
pub fn gate_on_demand(env: &TaskEnv, prepared: &mut Prepared, tiers: Tiers) -> Result<Gated> {
    gate_on_demand_taking(env, prepared, tiers, &mut || Ok(crate::slot::Slot::none()))
}

/// [`gate_on_demand`], calling `take_cloud_slot` when a cloud worker sandbox is gone, once its
/// rebuild's inputs are checked and before it is made, and holding what it gives until the gates
/// end (issue 599).
pub fn gate_on_demand_taking(
    env: &TaskEnv,
    prepared: &mut Prepared,
    tiers: Tiers,
    take_cloud_slot: &mut dyn FnMut() -> Result<crate::slot::Slot>,
) -> Result<Gated> {
    // Before any listing: a listed name proves nothing about an ambiguous create (decision 268).
    super::resume::refuse_ambiguous(&prepared.record, "run its gates")?;
    if prepared.record.location == Location::Local {
        // A local task's worker sandbox went when its last phase ended (issue 341): made again,
        // and removed again once the gates end.
        let gated = ensure_local_worker(env, prepared)
            .and_then(|()| recollect_commits(env, prepared))
            .and_then(|()| run_gates(env, prepared, "on-demand", tiers));
        release_local_worker_into(env, prepared);
        return gated;
    }
    // A host tier run alone takes the sandbox slot before anything is written, so that a
    // `--no-wait` refusal changes nothing; and only after the cloud slot, never before it: a
    // running cloud task holds its cloud slot while it waits for the sandbox slot (issue 634).
    let host_alone = tiers.host && !tiers.sandbox && !env.config.gates.host.is_empty();
    let take_host_slot_alone = |prepared: &Prepared| match host_alone {
        true => take_host_slot(env, &prepared.record),
        false => Ok(crate::slot::Slot::none()),
    };
    let rebuild = cloud_worker_gone(env, &prepared.record)?;
    if !rebuild {
        let _host_slot = take_host_slot_alone(prepared)?;
        recollect_commits(env, prepared)?;
        return run_gates(env, prepared, "on-demand", tiers);
    }
    check_cloud_rebuild(env, &prepared.record, None)?;
    let _slot = take_cloud_slot()?;
    let _host_slot = take_host_slot_alone(prepared)?;
    let gated = ensure_cloud_worker(env, prepared, SandboxRole::Worker, "the gates")
        .and_then(|_| run_gates(env, prepared, "on-demand", tiers));
    stop_cloud_worker(env, prepared);
    gated
}

/// Whether a review can go on without running the gates again.
fn gates_are_current(config: &TaskConfig, prepared: &Prepared) -> bool {
    match (prepared.record.stage, prepared.record.status) {
        // Passed gates count only if they covered every configured tier on the branch as it is now.
        (Stage::Gating, Status::Passed) => gates_cover_everything(config, prepared),
        // A review that failed already had its gates pass; they ran for the same commits.
        (Stage::Reviewing, Status::Failed) => true,
        _ => false,
    }
}

/// Whether the last passed gate run covered the sandbox tier and, when one is configured, the host
/// tier, on the task branch's current commit.
fn gates_cover_everything(config: &TaskConfig, prepared: &Prepared) -> bool {
    let tip = repo::branch_tip(&prepared.meta.join("repo.git"), &prepared.record.branch).ok();
    prepared.record.gate_run.as_ref().is_some_and(|run| {
        tip.is_some()
            && run.commit == tip
            && run.sandbox
            && (run.host || config.gates.host.is_empty())
    })
}

/// What the worker is told on its command line; the real prompt is a file (decision 131), since
/// a rendered prompt carries the whole issue and can outgrow a command line.
const AGENT_PROMPT: &str =
    "Read the file .sbxm-task/prompt.md in the current directory and follow it exactly.";

/// The biggest `result.md` copied to the host.
const RESULT_CAP: u64 = 1024 * 1024;

/// How the worker's run went and what was collected from it.
#[derive(Debug)]
pub struct Worked {
    pub status: RunStatus,
    /// Also saved in the record.
    pub notes: Vec<String>,
    /// Commits the worker's branch has over the base, after collecting its bundle.
    pub commits: u32,
    /// The harness and model that ran, as [`review::agent_label`] names them (issue 314).
    pub agent: String,
}

/// A run's usage as `task.json` keeps it.
fn usage_json(usage: &headless::Usage) -> serde_json::Value {
    serde_json::json!({
        "input_tokens": usage.input_tokens,
        "output_tokens": usage.output_tokens,
        "cost_usd": usage.cost_usd,
    })
}

/// Appends a worker, fix-round or reviewer run that `started` then to the task's `runs` (issue
/// 419), with the model its harness reported, or `unknown`.
fn record_run(
    prepared: &mut Prepared,
    role: SandboxRole,
    round: u32,
    result: &headless::HeadlessResult,
    started: Instant,
) {
    prepared.record.runs.push(record::RunEntry {
        role,
        round,
        model: result.model.clone().unwrap_or_else(|| "unknown".to_owned()),
        status: run_label(&result.status),
        usage: usage_json(&result.usage),
        duration_s: started.elapsed().as_secs(),
    });
}

fn run_label(status: &RunStatus) -> String {
    match status {
        RunStatus::Completed => "completed".to_owned(),
        RunStatus::TimedOut => "timed-out".to_owned(),
        RunStatus::Failed(why) => format!("failed: {why}"),
    }
}

/// The gates' start line (issue 538), for each place that runs them: [`run_gates`] and a PR's
/// review, which gates in its reviewer's sandbox.
fn gates_started(env: &TaskEnv, prepared: &Prepared) {
    (env.progress)(&format!("{}: gates started", prepared.record.id));
}

/// `<harness>, <model>` for a phase start line (issue 538).
fn started_by(harness: &str, model: Option<&str>) -> String {
    format!("{harness}, {}", model.unwrap_or("default model"))
}

/// Spec §5.1 steps 3 and 4: runs the worker, then collects what it left, whatever its status
/// (a timed-out or failed run keeps its partial commits). The stage is written before the agent
/// starts; a write failure stops the command. `Err` means the run couldn't be attempted.
pub fn run_worker(ctx: &Ctx, prepared: &mut Prepared) -> Result<Worked> {
    run_worker_in(&ctx.env(), prepared)
}

/// [`run_worker`] in `env`, which prints the worker's start line (issue 538).
pub fn run_worker_in(env: &TaskEnv, prepared: &mut Prepared) -> Result<Worked> {
    prepared
        .record
        .worker
        .as_ref()
        .context("the task has no worker")?;
    prepared
        .record
        .advance(Stage::Working, now(), Process::current(env.probe))?;
    record::write(&prepared.meta, &prepared.record)?;
    work(env, prepared)
}

/// Writes the task's input (`prompt.md`, and `issue.md` or a spec task's `source.md`) into the
/// worker's clone again from the copies in the task's folder, for a worker that runs again (`task
/// resume`, issue 118): the last run could change or delete the clone's copies. Refuses a control
/// folder or file the agent replaced with a link.
pub(super) fn restore_worker_input(
    backend: &dyn SandboxBackend,
    prepared: &Prepared,
) -> Result<()> {
    // A cloud clone has no host copy: the task's copies go in by `cp` (milestone 4 slice 6).
    if prepared.record.location == Location::Cloud {
        let worker = prepared
            .record
            .worker
            .as_ref()
            .context("the task has no worker")?;
        let control = format!("{}/{AGENT_DIR}", prepared.sandbox_clone().to_string_lossy());
        return copy_in_all(
            backend,
            &worker.sandbox,
            &control,
            &worker_files(&prepared.meta, prepared.record.kind),
        );
    }
    let source = source_name(prepared.record.kind);
    let read = |name: &str| {
        fs::read(prepared.meta.join(name))
            .with_context(|| format!("the task's {name} is missing from its folder"))
    };
    let (prompt, text) = (read("worker-prompt.md")?, read(source)?);
    let mut files: Vec<(&str, Vec<u8>)> = vec![(source, text), ("prompt.md", prompt)];
    if prepared.record.kind == Kind::Fix && prepared.meta.join(pr_fix::CHECK_LOG).is_file() {
        files.push((pr_fix::CHECK_LOG, read(pr_fix::CHECK_LOG)?));
    }
    let files: Vec<(&str, &[u8])> = files.iter().map(|(n, b)| (*n, b.as_slice())).collect();
    repo::write_agent_files(&prepared.workspace, &files, Existing::Refuse)
}

/// The worker's run itself, in a task already at `working/running` (written): the headless agent,
/// its transcript and status, then what it left collected. Shared by [`run_worker`] and `task
/// resume`, which runs it again in the same clone (issue 118).
pub(super) fn work(env: &TaskEnv, prepared: &mut Prepared) -> Result<Worked> {
    let worker = &env.config.worker;
    let sandbox = prepared
        .record
        .worker
        .as_ref()
        .context("the task has no worker")?
        .sandbox
        .clone();
    (env.progress)(&format!(
        "{}: worker started ({})",
        prepared.record.id,
        started_by(worker.harness.as_str(), worker.model.as_deref())
    ));

    let started = Instant::now();
    let opts = HeadlessOpts {
        model: worker.model.clone(),
        high_effort: false,
        budget_usd: None,
        is_git_repo: true,
        resume: None,
    };
    let result = match headless::run(
        env.backend,
        &sandbox,
        &prepared.sandbox_clone(),
        worker.harness,
        AGENT_PROMPT,
        &opts,
        worker.time_limit,
    ) {
        Ok(result) => result,
        Err(e) => {
            prepared.record.finish(Status::Failed)?;
            record::write(&prepared.meta, &prepared.record)?;
            return Err(e.context(format!("cannot run the worker in {sandbox}")));
        }
    };

    let transcripts = prepared.meta.join("transcripts");
    fs::create_dir_all(&transcripts)?;
    fs::write(transcripts.join("worker.jsonl"), &result.transcript)?;
    // While the sandbox is still there: it may be released or removed before a fix round.
    session::keep(env, prepared, &sandbox, result.session_id.as_deref())?;
    if let Some(agent) = prepared.record.worker.as_mut() {
        agent.run = Some(RunInfo {
            status: run_label(&result.status),
            usage: usage_json(&result.usage),
            duration_s: started.elapsed().as_secs(),
        });
    }
    record_run(prepared, SandboxRole::Worker, 0, &result, started);
    let mut status = result.status;
    prepared.record.finish(match &status {
        RunStatus::Completed => Status::Completed,
        RunStatus::TimedOut => Status::TimedOut,
        RunStatus::Failed(_) => Status::Failed,
    })?;
    record::write(&prepared.meta, &prepared.record)?;

    let mut notes = Vec::new();
    if let RunStatus::Failed(why) = &status
        && says_harness_signed_out(why)
    {
        notes.push(harness_sign_in_lapsed(
            "the worker",
            worker.harness,
            &recorded_profile(env, &prepared.record),
            &prepared.record,
            why,
        ));
    }
    let commits = collect(env.backend, prepared, &sandbox, &mut status, &mut notes)?;
    prepared.record.notes.extend(notes.iter().cloned());
    record::write(&prepared.meta, &prepared.record)?;
    Ok(Worked {
        status,
        notes,
        commits,
        agent: review::agent_label(
            worker.harness.as_str(),
            worker
                .harness
                .model_or_default(worker.model.as_deref())
                .as_deref(),
        ),
    })
}

/// What the bundle step found in the worker's clone.
enum Bundled {
    /// The branch's commits ahead of the base now in `repo.git`, and its tip.
    Commits(rewrite::Rebuilt),
    /// Nothing ahead of the base.
    Nothing,
}

/// The fixed bundle command runs in the sandbox; the bundle is verified and fetched into
/// `repo.git` on the host, onto the agent's own ref, and the delivered branch
/// (`refs/heads/<branch>`) is then rebuilt from it with every closing reference and mention
/// defanged (issue 244), so the gates, the review and `finish` always see exactly what would be
/// pushed. Nothing runs git in the agent's clone here (decision 159).
fn bundle_and_fetch(
    backend: &dyn SandboxBackend,
    prepared: &Prepared,
    sandbox: &str,
) -> Result<Bundled> {
    let branch = prepared.record.branch.clone();
    let ws = prepared.sandbox_clone().to_string_lossy().into_owned();
    let origin = prepared.record.bundle_exclusion();
    let out = backend.exec(
        sandbox,
        &ExecSpec {
            workdir: None,
            argv: [
                "git",
                "-C",
                &ws,
                "bundle",
                "create",
                ".sbxm-task/branch.bundle",
                &branch,
                &origin,
            ]
            .map(str::to_owned)
            .into(),
            stdin: Stdin::Closed,
        },
    )?;
    if out.exit_code == Some(0) {
        let repo_git = prepared.meta.join("repo.git");
        let start = prepared.record.rewrite_start();
        let rebuilt = match prepared.record.location {
            Location::Local => rewrite::fetch_and_rebuild(
                &repo_git,
                &prepared.workspace,
                &start,
                &branch,
                BUNDLE_CAP,
            )?,
            Location::Cloud => {
                let staged =
                    copy_out_staged(backend, &prepared.meta, sandbox, &ws, "branch.bundle")?;
                rewrite::fetch_and_rebuild(&repo_git, staged.dir(), &start, &branch, BUNDLE_CAP)?
            }
        };
        Ok(Bundled::Commits(rebuilt))
    } else if out.stderr.contains("empty bundle") {
        Ok(Bundled::Nothing)
    } else {
        bail!(
            "`git bundle create` failed in the sandbox: {}",
            out.stderr.trim()
        )
    }
}

/// Before gates run on demand: whatever is committed in the worker's clone now (a fix made by
/// hand after a failed gate, say) is collected into `repo.git`, because the host tier, the
/// reviewer's checkout and `finish` all read `repo.git`, never the clone. Without it a task could
/// pass its gates on one revision and be reviewed and published on an older one.
pub fn recollect_commits(env: &TaskEnv, prepared: &Prepared) -> Result<()> {
    let sandbox = prepared
        .record
        .worker
        .as_ref()
        .context("the task has no worker")?
        .sandbox
        .clone();
    bundle_and_fetch(env.backend, prepared, &sandbox).context(concat!(
        "cannot collect the commits in the worker's clone before the gates; ",
        "the gates would not be testing what review and finish will use"
    ))?;
    Ok(())
}

/// Brings the worker's commits, `result.md` and a note about unsaved work to the host. A failure
/// to collect marks the worker failed (with a note); it is not an `Err`.
fn collect(
    backend: &dyn SandboxBackend,
    prepared: &mut Prepared,
    sandbox: &str,
    status: &mut RunStatus,
    notes: &mut Vec<String>,
) -> Result<u32> {
    let ws = prepared.sandbox_clone().to_string_lossy().into_owned();
    let in_sandbox = |argv: &[&str]| ExecSpec {
        workdir: None,
        argv: argv.iter().map(|a| (*a).to_owned()).collect(),
        stdin: Stdin::Closed,
    };

    let mut commits = 0;
    prepared.collected = None;
    match bundle_and_fetch(backend, prepared, sandbox) {
        Ok(Bundled::Commits(rebuilt)) => {
            commits = rebuilt.ahead;
            prepared.collected = Some(Collected {
                tip: rebuilt.tip,
                paths: None,
            });
        }
        Ok(Bundled::Nothing) => notes.push("the worker made no commits".to_owned()),
        Err(e) => {
            let why = format!("{e:#}");
            notes.push(format!("could not collect the worker's commits: {why}"));
            *status = RunStatus::Failed(why);
            prepared.record.finish(Status::Failed)?;
        }
    }

    // Work the agent left uncommitted is not collected: say so (the agent may have ended early).
    if let Ok(out) = backend.exec(
        sandbox,
        &in_sandbox(&["git", "-C", &ws, "status", "--porcelain"]),
    ) {
        let changed: Vec<&str> = out
            .stdout
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        if out.exit_code == Some(0) && !changed.is_empty() {
            let shown = changed
                .iter()
                .take(5)
                .copied()
                .collect::<Vec<_>>()
                .join(", ");
            let more = if changed.len() > 5 { ", ..." } else { "" };
            notes.push(format!(
                "{} uncommitted change(s) in the worker's clone were not collected \
                 ({shown}{more}); the agent may have ended early",
                changed.len()
            ));
        }
    }

    let result = match prepared.record.location {
        Location::Local => repo::read_agent_file(&prepared.workspace, "result.md", RESULT_CAP),
        Location::Cloud => copy_out_staged(backend, &prepared.meta, sandbox, &ws, "result.md")
            .and_then(|staged| repo::read_agent_file(staged.dir(), "result.md", RESULT_CAP)),
    };
    match result {
        Ok(AgentFile::Text(text)) => fs::write(prepared.meta.join("result.md"), text)?,
        Ok(AgentFile::Missing) => notes.push("the worker wrote no result.md".to_owned()),
        Ok(AgentFile::TooLarge(_)) => notes.push(
            "result.md is larger than 1 MiB and was not copied; read it in the worker's clone"
                .to_owned(),
        ),
        Err(e) => notes.push(format!("result.md was refused: {e:#}")),
    }
    Ok(commits)
}

/// The biggest `review.md` read from the reviewer's clone.
const REVIEW_CAP: u64 = 1024 * 1024;

/// What the worker is told for the fix round; the prompt itself is a file.
const FIX_PROMPT: &str =
    "Read the file .sbxm-task/fix-prompt.md in the current directory and follow it exactly.";

/// Whether a review may start now (`task review`). Decided through `machine::TABLE`; the reason
/// for a refusal says what to do.
pub fn check_can_review(task: &Record, probe: &dyn ProcessProbe) -> Result<()> {
    let id = &task.id;
    // The reviewer's and any fix round's sandbox names are decided against the record, never the
    // cloud's listing (decision 268).
    super::resume::refuse_ambiguous(task, "be reviewed")?;
    // A spec task has no issue number: its status is read without a filter.
    let status_hint = match task.kind {
        record::Kind::Spec | record::Kind::Fix => "sbxm task status".to_owned(),
        _ => format!("sbxm task status --issue {}", task.number),
    };
    // What continues a failed or interrupted stage (issue 118).
    let resume = next::resume(task);
    if machine::verdict(&machine::State::of(task, probe), machine::Event::Review) {
        return Ok(());
    }
    match (task.stage, task.status) {
        (Stage::Working | Stage::Fixing, Status::Running) => {
            if task.is_interrupted(probe) {
                bail!(
                    "task {id} was interrupted while its {} stage was running; continue it with \
                     `{resume}`, or see `{status_hint}`",
                    task.stage.name()
                )
            }
            bail!(
                "the worker is still running for task {id} (worker still running); wait for `sbxm task start` to finish"
            )
        }
        (Stage::Working | Stage::Fixing, _) => bail!(
            "the worker failed for task {id}, so there is nothing to review; run it again with \
             `{resume}`, or see `{status_hint}`"
        ),
        (Stage::Gating, _) => {
            bail!("gates are running for task {id}, or were interrupted; see `{status_hint}`")
        }
        (Stage::Reviewing, _) => bail!(
            "task {id} is already being reviewed or has been (stage reviewing); if the sbxm \
             process that ran it is gone, continue it with `{resume}`, or see `{status_hint}`"
        ),
        (Stage::Held, _) => bail!(
            "task {id} is held before its review while its changed files overlap other open \
             work; the loop releases it, or continue it with `{resume}`; see `{status_hint}`"
        ),
        (Stage::Prepared, _) if matches!(task.kind, record::Kind::Spec | record::Kind::Fix) => {
            bail!(
                "no worker has run for task {id}; see `{status_hint}`, and remove its folders under the base dir to start it again"
            )
        }
        (Stage::Prepared, _) => {
            bail!("no worker has run for task {id}; run `sbxm task start` first")
        }
        (stage @ (Stage::Ready | Stage::Finished), _) => bail!(
            "task {id} is already {}; the review is review.md in its folder",
            stage.name()
        ),
    }
}

/// How a whole review went.
#[derive(Debug, Default)]
pub struct ReviewReport {
    /// One entry per reviewer round that finished.
    pub rounds: Vec<Reviewed>,
    /// Whether at least one fix round ran.
    pub fix_ran: bool,
    /// Set when the round budget ran out with a gate still failing, or a gate could not run at
    /// all: the review stops there.
    pub gates_failed: Option<GateResult>,
    /// Set instead of retrying when the gate named in `gates_failed` could not run at all (issue
    /// 186: the shell could not even start it, so a fix round has nothing to react to), holding
    /// the reason (`GateOutcome::output_tail`). `None` when `gates_failed` ran and failed, or
    /// wasn't set.
    pub gates_could_not_run: Option<String>,
    /// Must-fix findings in the last review (reported, not an error; `0` unless the round budget
    /// ran out too, see `Record::stopped`).
    pub must_fix_left: u32,
    pub warnings: Vec<String>,
}

/// Runs the gates, feeding a fix round for the gate's own output on a failure and retrying, until
/// they pass, the round budget (`Record::fix_rounds`) is used (issue 117, decision 173(d)), or the
/// failed gate could not run at all (issue 186): that is never worth a fix round, since nothing
/// ran for the worker to react to, so the loop stops there whatever budget is left. Sets
/// `report.gates_failed` (and, for the could-not-run case, `report.gates_could_not_run`) when it
/// stops on a failure. Returns whether it stopped on a failure (`true`) or every gate passed
/// (`false`).
fn pass_gates(
    env: &TaskEnv,
    prepared: &mut Prepared,
    report: &mut ReviewReport,
    phase: &str,
) -> Result<bool> {
    loop {
        let gated = run_gates(env, prepared, phase, Tiers::ALL);
        // Each gate run ends the phase of the worker or fix round before it, whatever its
        // outcome: a local worker sandbox goes now, before a reviewer is created, the task stops
        // or the next fix round makes it again (issue 341).
        release_local_worker_into(env, prepared);
        let gated = gated?;
        let Some(failed) = gated.failed.clone() else {
            return Ok(false);
        };
        let outcome = gated
            .failed_outcome()
            .context("a failed gate run has no failing outcome")?;
        if outcome.could_not_run || prepared.record.round >= prepared.record.fix_rounds {
            report.gates_could_not_run = outcome.could_not_run.then(|| outcome.output_tail.clone());
            report.gates_failed = Some(failed);
            return Ok(true);
        }
        run_fix_round(env, prepared, Some(outcome))?;
        prepared.record.round += 1;
        report.fix_ran = true;
    }
}

/// Decision 292: a fix task's worker merges the base before it fixes the findings, so the
/// delivered branch must contain the base's tip as the task fetched it; otherwise nothing is
/// pushed.
pub fn check_base_merged(prepared: &Prepared) -> Result<()> {
    let task = &prepared.record;
    let repo_git = prepared.meta.join("repo.git");
    let base = repo::branch_tip(&repo_git, &task.base)?;
    let tip = repo::branch_tip(&repo_git, &task.branch)?;
    if !repo::is_ancestor(&repo_git, &base, &tip)? {
        bail!(
            "the worker of {} didn't merge {} (at {base}) into {}, so nothing was pushed to PR \
             #{} (decision 292); see {} for what it handed back",
            task.id,
            task.base,
            task.branch,
            task.number,
            prepared.meta.join("result.md").display()
        );
    }
    Ok(())
}

/// Decision 291: a branch whose commits change the lock files of a strict profile's warm template
/// stops before its gates, with the hand-back, instead of failing them for want of a crate.
fn check_branch_locks(env: &TaskEnv, prepared: &Prepared) -> Result<()> {
    if prepared.record.location != Location::Local {
        return Ok(());
    }
    let repo_git = prepared.meta.join("repo.git");
    stale_lock::check_branch(
        env.config_dir,
        env.backend,
        &env.config.sandbox.profile,
        &[env.config.worker.harness, env.config.reviewer.harness],
        &repo_git,
        &prepared.record.base,
        &|| repo::branch_tip(&repo_git, &prepared.record.branch).ok(),
    )
    .map_err(|e| with_resume_hint(&prepared.record, e))
}

/// Spec §5.2, issue tasks (issue 117, decisions 173(a)(d)(e), 174): checks first (nothing is
/// created if a secret is missing), gates when they haven't passed since the last change, then a
/// reviewer. A review with must-fix findings gets a fix round by the worker, as long as the round
/// budget (`[worker] fix_rounds`) isn't used: its commits are collected, the gates run again (also
/// feeding a fix round on their own failure), and the review runs again, scoped to only the
/// commits since the last one. Once a narrow review finds nothing, one more, full review runs
/// before the task is `ready`, so nothing a narrow scope missed stands in the way. The task never
/// ends `ready` with must-fix findings while rounds are left; when the budget runs out first, it
/// ends `ready` with `Record::stopped` set to `rounds-exhausted`.
///
/// Every way it ends after those checks is the task stopping: `ready`, gates that stopped it, or
/// a failure. A cloud task's worker sandbox is removed then (P5 (d), decision 263), and what that
/// says is in `prepared.events` and `prepared.warnings`.
pub fn review_issue(env: &TaskEnv, prepared: &mut Prepared) -> Result<ReviewReport> {
    check_can_review(&prepared.record, env.probe)?;
    let (warnings, listed) = check_reviewer_listing(env, prepared)?;
    keep_listed(prepared, listed);
    let report = ReviewReport {
        warnings,
        ..ReviewReport::default()
    };
    // Refused before the gates run when no review round number is left (worked out again after
    // them, as their fix rounds count).
    next_review_round(prepared)?;
    let _slot = take_cloud_slot(env, &prepared.record)?;
    let reviewed = review_checked(env, prepared, report);
    stop_or_keep_cloud_worker(env, prepared);
    // A fix round that failed, or gates that stopped the task, end its phase too (issue 341).
    release_local_worker_into(env, prepared);
    reviewed
}

/// [`review_issue`] once its checks have passed.
fn review_checked(
    env: &TaskEnv,
    prepared: &mut Prepared,
    mut report: ReviewReport,
) -> Result<ReviewReport> {
    if !gates_are_current(env.config, prepared) {
        // Decision 291, before the worker's sandbox is made again for the gates.
        check_branch_locks(env, prepared)?;
        // The gates run in the worker's sandbox, which a local task removed when its last phase
        // ended (issue 341).
        ensure_local_worker(env, prepared)?;
        if pass_gates(env, prepared, &mut report, "before-review")? {
            return Ok(report);
        }
    }

    let round = next_review_round(prepared)?;
    review_rounds(env, prepared, report, round, None, false)
}

/// Decision 331(3), issue 727: a loop task (`env.hold` set) whose gates passed before its first
/// review is held there while its changed files overlap other open work: the record goes to
/// `held`, naming what it waits on and since when, and [`OnHold`] ends the command, which frees
/// its sandbox slot. Called where every route to a first review meets ([`review_rounds`]), so a
/// resumed gate-fix round is checked too. A task released from a hold goes on to its review
/// without another check. A check that can't be made (GitHub not answering) holds nothing: the
/// task goes on to its review, with a warning.
fn hold_if_overlapping(env: &TaskEnv, prepared: &mut Prepared) -> Result<()> {
    let Some(check) = env.hold else {
        return Ok(());
    };
    let task = &prepared.record;
    let before_review = task.stage == Stage::Gating
        && task.status == Status::Passed
        && task.review.is_none()
        && task.holds.is_empty()
        && matches!(task.kind, Kind::Issue | Kind::Spec);
    if !before_review {
        return Ok(());
    }
    // Held until what the check decided is recorded (held, or on to the review), so another
    // task's check never runs in between and misses it.
    let _decision = check.decide()?;
    let waits = task
        .changed_paths(&prepared.meta.join("repo.git"))
        .and_then(|paths| check.waits(task, &paths));
    let waits = match waits {
        Ok(waits) => waits,
        Err(e) => {
            prepared.warnings.push(format!(
                "{}: could not check its changed files against other open work ({e:#}); it goes \
                 on to its review",
                task.id
            ));
            return Ok(());
        }
    };
    if waits.is_empty() {
        // On to its review: from now on it holds a later task that overlaps it.
        return record::write_change(&prepared.meta, &mut prepared.record, |t| {
            if !t.hooks.is_object() {
                t.hooks = serde_json::Value::Object(serde_json::Map::new());
            }
            t.hooks[super::hold::CHECKED_HOOK] = serde_json::Value::Bool(true);
        });
    }
    let line = format!(
        "{} is held before its review: {}; the loop releases it once that work has merged or \
         ended",
        task.id,
        super::hold::waits_line(&waits)
    );
    let at = now();
    record::write_change(&prepared.meta, &mut prepared.record, |t| {
        if t.advance(Stage::Held, at, Process::current(env.probe))
            .is_ok()
        {
            super::hold::start(t, at, waits);
        }
    })?;
    if prepared.record.stage != Stage::Held {
        bail!("{} could not be held before its review", prepared.record.id);
    }
    (env.progress)(&line);
    Err(OnHold(line).into())
}

/// The number for a review round that is about to start: after the last recorded review and
/// every saved `review-<n>.md`, and never below the fix rounds counted. Review rounds outnumber fix
/// rounds (a clean narrow review is followed by a full one), and a record older than
/// `Record::review` (issue 118) only has the files to go by: a number taken from the fix-round
/// counter alone would overwrite an earlier round's saved review.
fn next_review_round(prepared: &Prepared) -> Result<u32> {
    let saved = review::saved_rounds(&prepared.meta)
        .last()
        .copied()
        .unwrap_or(0);
    let recorded = prepared.record.review.as_ref().map_or(0, |last| last.round);
    let from_record = prepared.record.round.max(recorded);
    // Moving files out cannot lower the maximum the record itself holds: only a saved file
    // strictly above both record fields is freed by moving it out (issue 162).
    review_round_after(prepared, from_record.max(saved), saved > from_record)
}

/// The review round after `round`, or an error once the numbers run out: a wrapped number would
/// reuse, and overwrite, a saved `review-<n>.md` (decision 177(o)). `moving_helps` must be set
/// only when a saved `review-<n>.md` file is the sole reason `round` is exhausted: moving it out
/// of the task's folder is then a recovery that works on the next attempt. `record.round` or
/// `record.review.round` reaching `u32::MAX` is never freed by moving any file, so the hint must
/// not claim it is (issue 162).
fn review_round_after(prepared: &Prepared, round: u32, moving_helps: bool) -> Result<u32> {
    round.checked_add(1).with_context(|| {
        if moving_helps {
            format!(
                "task {} has no review round number left after {round}; move the review-<n>.md files out of {} or remove the task with `sbxm task rm`",
                prepared.record.id,
                prepared.meta.display()
            )
        } else {
            format!(
                "task {} has no review round number left after {round}; remove the task with `sbxm task rm`",
                prepared.record.id
            )
        }
    })
}

/// Whether the task has a fix round left in its budget (`Record::fix_rounds`).
fn budget_left(record: &record::Record) -> bool {
    record.round < record.fix_rounds
}

/// Whether a review with must-fix findings stops the task with `repeat-finding`, even with fix
/// rounds left: it repeats one, and the task's one tolerated repeat is used up (decision 325).
fn stops_on_repeat(record: &record::Record, repeat: bool) -> bool {
    repeat && record.repeat_tolerated
}

/// Refuses a recorded review result that [`review_rounds`] would follow with another review
/// round (a clean narrow review, or findings with fix-round budget left and no repeat or the
/// task's first, issue 647) when no review round number is left after it, so `task resume`
/// refuses before it touches a sandbox, runs a fix round or writes anything (issue 161).
pub(super) fn check_replay(prepared: &Prepared, result: &record::ReviewResult) -> Result<()> {
    let another_review = if result.must_fix == 0 {
        !result.full
    } else {
        !stops_on_repeat(&prepared.record, result.repeat) && budget_left(&prepared.record)
    };
    if another_review {
        // `result.round` came from the record, not freshly read from `review-<n>.md` files.
        review_round_after(prepared, result.round, false)?;
    }
    Ok(())
}

/// The review rounds of [`review_issue`], from review round `round` on: each review, and while
/// must-fix findings are left and the budget allows, a fix round and the gates before the next;
/// then `ready`. `first` is a review that already completed (`task resume` replaying the recorded
/// [`record::ReviewResult`], issue 118): it stands in for the first round instead of running the
/// reviewer again (it was reported when it ran, so it is not one of `report.rounds`), and the
/// rounds go on from its number. With `ignore_repeat`, the first review that runs does not stop
/// the task on a repeat: the first review after `task resume` reopened a stopped task (spec
/// §5.3), so it is not stopped again at once.
pub(super) fn review_rounds(
    env: &TaskEnv,
    prepared: &mut Prepared,
    mut report: ReviewReport,
    mut round: u32,
    mut first: Option<record::ReviewResult>,
    mut ignore_repeat: bool,
) -> Result<ReviewReport> {
    if first.is_none() {
        hold_if_overlapping(env, prepared)?;
    }
    loop {
        let (must_fix, full, repeat) = match first.take() {
            Some(replayed) => {
                round = replayed.round;
                (replayed.must_fix, replayed.full, replayed.repeat)
            }
            None => {
                let reviewed = run_reviewer(env, prepared, round)?;
                let repeat = reviewed.repeat && !std::mem::take(&mut ignore_repeat);
                let outcome = (reviewed.must_fix, reviewed.full, repeat);
                report.warnings.extend(reviewed.warnings.clone());
                report.rounds.push(reviewed);
                outcome
            }
        };
        report.must_fix_left = must_fix;

        if must_fix == 0 {
            if full {
                break;
            }
            // A clean narrow review proves nothing about what it didn't see: one more, full
            // review runs before the task is ready (spec §5.2). `round` is already in memory,
            // not freshly read from files, so moving one would not free it.
            round = review_round_after(prepared, round, false)?;
            continue;
        }
        // The no-progress rule (spec §5.3, issue 119): a validated repeat stops the task even
        // with rounds left in the budget, before the rounds-exhausted check below. The task's
        // first one is tolerated once (issue 647): it gets one more fix round if the budget
        // has one, and stops as rounds-exhausted if not.
        if stops_on_repeat(&prepared.record, repeat) {
            prepared.record.stopped = Some(record::Stopped::RepeatFinding);
            break;
        }
        if !budget_left(&prepared.record) {
            prepared.record.stopped = Some(record::Stopped::RoundsExhausted);
            break;
        }

        // The review after the fix needs a number: refused before the fix round and the gates
        // change anything (issue 161). `round` is already in memory, not freshly read from
        // files, so moving one would not free it.
        let next = review_round_after(prepared, round, false)?;
        let input = fix_input(env, prepared, None)?;
        if repeat {
            // Spent only once the round can start (its input read, no ambiguous create in the
            // way), and before it writes the record, so a resume can't tolerate a second.
            super::resume::refuse_ambiguous(&prepared.record, "run a fix round")?;
            prepared.record.repeat_tolerated = true;
            (env.progress)(&format!(
                "{}: review round {round} repeats a must-fix finding, tolerated once: one more \
                 fix round",
                prepared.record.id
            ));
        }
        start_fix_round(env, prepared, &input)?;
        prepared.record.round += 1;
        report.fix_ran = true;
        if pass_gates(env, prepared, &mut report, "after-fix")? {
            return Ok(report);
        }
        round = next;
    }

    prepared
        .record
        .advance(Stage::Ready, now(), Process::current(env.probe))?;
    record::write(&prepared.meta, &prepared.record)?;
    Ok(report)
}

/// After a fix round that `task resume` ran again (issue 118): the round is counted (a failed
/// round never was), the gates run (feeding further fix rounds while the budget allows), then
/// the review rounds go on from the one after the last recorded review, to `ready`.
pub(super) fn continue_after_fix(env: &TaskEnv, prepared: &mut Prepared) -> Result<ReviewReport> {
    after_fix(env, prepared, false)
}

/// A task released from its hold before review (decision 331(3), issue 727), by the loop or by
/// `task resume`: it merges the default branch in, as `task fix` does (decision 292): an agent in
/// the worker's sandbox, which resolves any conflict (decision 298); then its gates run again
/// and it gets its review, to `ready`. Nothing is merged when the branch has the base already
/// (the PR it waited on was closed). A merge the agent didn't make stops the task for the user,
/// `held` and `failed`. The hold records whether the merge had a conflict.
pub(super) fn release_hold(env: &TaskEnv, prepared: &mut Prepared) -> Result<ReviewReport> {
    // A merge that ended before its process went may not have had its commits collected: they
    // are collected again, as after a worker or fix round that ended (a fetch of what `repo.git`
    // has already changes nothing).
    if matches!(prepared.record.status, Status::Completed | Status::TimedOut)
        && let Err(e) = recollect_commits(env, prepared)
    {
        release_local_worker_into(env, prepared);
        return Err(e);
    }
    if matches!(
        prepared.record.status,
        Status::Ok | Status::Running | Status::Failed
    ) {
        merge_base_round(env, prepared)?;
    }
    let repo_git = prepared.meta.join("repo.git");
    let base = repo::branch_tip(&repo_git, &prepared.record.base)?;
    let tip = repo::branch_tip(&repo_git, &prepared.record.branch)?;
    if !repo::is_ancestor(&repo_git, &base, &tip)? {
        let line = format!(
            "the merge of {} (at {base}) into {} wasn't made, so {} stops here for you: see {} \
             for what the agent handed back, merge it in the worker's clone, then `{}`",
            prepared.record.base,
            prepared.record.branch,
            prepared.record.id,
            prepared.meta.join("result.md").display(),
            next::resume(&prepared.record)
        );
        prepared.record.notes.push(format!("hold: {line}"));
        prepared.record.finish(Status::Failed)?;
        record::write(&prepared.meta, &prepared.record)?;
        release_local_worker_into(env, prepared);
        bail!("{line}");
    }
    let mut report = ReviewReport::default();
    check_branch_locks(env, prepared)?;
    ensure_local_worker(env, prepared)?;
    if pass_gates(env, prepared, &mut report, "after-merge")? {
        return Ok(report);
    }
    let round = next_review_round(prepared)?;
    review_rounds(env, prepared, report, round, None, false)
}

/// The merge round of [`release_hold`]: the hold is stamped released, `repo.git`'s base moves to
/// origin's, and when the branch doesn't have it yet, the base goes into the worker's clone as
/// `.sbxm-task/base.bundle` with the merge prompt, and the worker merges it, its commits
/// collected as a fix round's are.
fn merge_base_round(env: &TaskEnv, prepared: &mut Prepared) -> Result<()> {
    let at = now();
    let repo_git = prepared.meta.join("repo.git");
    let base_name = prepared.record.base.clone();
    // Every input is read before `repo.git`'s base moves: the merge prompt, and no ambiguous
    // create in the way of the worker's sandbox (decision 268).
    super::resume::refuse_ambiguous(&prepared.record, "merge the base")?;
    let template = prompts::template(Role::MergeBase, &env.config.prompts)?;
    let prompt = prompts::render(
        &template.name,
        &template.text,
        &[
            ("branch", &prepared.record.branch),
            ("base", &base_name),
            ("gates_sandbox", &bullets(&env.config.gates.sandbox)),
        ],
    )?;
    repo::fetch_base_branch(&repo_git, &base_name)?;
    let base = repo::branch_tip(&repo_git, &base_name)?;
    let tip = repo::branch_tip(&repo_git, &prepared.record.branch)?;
    if repo::is_ancestor(&repo_git, &base, &tip)? {
        record::write_change(&prepared.meta, &mut prepared.record, |t| {
            super::hold::release(t, at);
            if let Some(hold) = t.holds.last_mut() {
                hold.conflict.get_or_insert(false);
            }
            t.status = Status::Ok;
            t.ended_at = None;
        })?;
        (env.progress)(&format!(
            "{}: released; {} has {base_name} already, nothing to merge",
            prepared.record.id, prepared.record.branch
        ));
        return Ok(());
    }
    let conflict = repo::merge_conflicts(&repo_git, &base, &tip)?;
    let bundle = prepared.meta.join("base.bundle");
    // What the worker's clone has for sure is the branch's own history: the bundle leaves out
    // only where it parted from the base, never what `repo.git`'s base ref said before (a retry
    // finds it moved already).
    let known = repo::merge_base(&repo_git, &base, &tip)?;
    repo::bundle_base(&repo_git, &base_name, Some(&known), &bundle)?;
    let bundle_bytes =
        fs::read(&bundle).with_context(|| format!("cannot read {}", bundle.display()))?;
    let process = Process::current(env.probe);
    record::write_change(&prepared.meta, &mut prepared.record, |t| {
        super::hold::release(t, at);
        if let Some(hold) = t.holds.last_mut() {
            hold.conflict = Some(conflict);
        }
        // Checked above: the task is held.
        let _ = t.begin_merge(at, process);
    })?;
    (env.progress)(&format!(
        "{}: released; merging {base_name} in{}",
        prepared.record.id,
        if conflict { ", which conflicts" } else { "" }
    ));
    let ensured = match prepared.record.location {
        Location::Cloud => ensure_cloud_worker(env, prepared, SandboxRole::Fix, "the merge"),
        Location::Local => ensure_worker_sandbox(env, prepared, false),
    };
    if let Err(e) = ensured {
        prepared
            .record
            .notes
            .push(format!("merge of the base: the worker sandbox: {e:#}"));
        prepared.record.finish(Status::Failed)?;
        record::write(&prepared.meta, &prepared.record)?;
        return Err(e);
    }
    let files: [(&str, &[u8]); 2] = [
        ("base.bundle", &bundle_bytes),
        ("fix-prompt.md", prompt.as_bytes()),
    ];
    let merged = place_agent_files(env.backend, prepared, &files, "merge-input")
        .and_then(|()| fix_as(env, prepared, true));
    if let Err(e) = merged {
        if prepared.record.status == Status::Running {
            prepared.record.finish(Status::Failed)?;
            record::write(&prepared.meta, &prepared.record)?;
        }
        release_local_worker_into(env, prepared);
        return Err(e);
    }
    Ok(())
}

/// A task that stopped `ready` with must-fix findings, reopened by `task resume` (issue 118,
/// decisions 173(c), 177(b)(q)): a fix round from the recorded review (its `input`, read and
/// placed before anything changed), then as after any fix round, except that the first review
/// after it doesn't stop the task on a repeat.
pub(super) fn fix_from_ready(
    env: &TaskEnv,
    prepared: &mut Prepared,
    input: &FixInput,
) -> Result<ReviewReport> {
    start_fix_round(env, prepared, input)?;
    after_fix(env, prepared, true)
}

fn after_fix(env: &TaskEnv, prepared: &mut Prepared, ignore_repeat: bool) -> Result<ReviewReport> {
    let mut report = ReviewReport::default();
    prepared.record.round += 1;
    report.fix_ran = true;
    if pass_gates(env, prepared, &mut report, "after-fix")? {
        return Ok(report);
    }
    let round = next_review_round(prepared)?;
    review_rounds(env, prepared, report, round, None, ignore_repeat)
}

/// How the review of a pull request went.
#[derive(Debug, Default)]
pub struct PrReview {
    /// `None` when the gates failed first.
    pub reviewed: Option<Reviewed>,
    pub gates_failed: Option<GateResult>,
    /// Whether the review was posted as a comment on the PR.
    pub posted: bool,
    pub warnings: Vec<String>,
    /// The accepted review was recorded, but `github.pr_comment` failed (issue 179, M-1): `Some`
    /// here instead of an `Err` return, so a caller still sees `reviewed` (and so its risk, which
    /// may need the unknown-risk warning) before it reports this error.
    pub post_error: Option<anyhow::Error>,
}

/// Whether a pull request's review may start (or be tried again) now. A `running` task is moved
/// on only once `probe` says its process is gone (issue 379).
pub fn check_can_review_pr(task: &Record, probe: &dyn ProcessProbe) -> Result<()> {
    let (id, number) = (&task.id, task.number);
    // A PR task's reviewer name is decided against the record too (decision 268).
    super::resume::refuse_ambiguous(task, "be reviewed")?;
    if machine::verdict(&machine::State::of(task, probe), machine::Event::Review) {
        return Ok(());
    }
    match (task.stage, task.status) {
        (stage @ (Stage::Gating | Stage::Reviewing), Status::Running) => bail!(
            "task {id} is {} by an sbxm process that is still running; wait for it, or see \
             `sbxm task status --pr {number}`",
            match stage {
                Stage::Gating => "running its gates",
                _ => "being reviewed",
            }
        ),
        (stage @ Stage::Finished, _) => bail!(
            "task {id} is already {}; its review is review.md in the task folder",
            stage.name()
        ),
        (stage, status) => bail!(
            "task {id} is at stage {} ({}); see `sbxm task status --pr {number}`",
            stage.name(),
            status.name()
        ),
    }
}

/// Spec §5.2 "PR": the gates run on a clean checkout of the PR's head (the sandbox tier inside the
/// reviewer's own sandbox, since a PR has no worker; the host tier as usual), then the reviewer
/// runs, and a valid review is posted as a PR comment. The reviewer's sandbox and clone are
/// removed on every path. A failed gate stops before the reviewer; an invalid review is never
/// posted; a failed post keeps the saved review and says how to post it by hand.
///
/// A task left `ready` by an earlier round is reviewed again (issue 195, gap G34): refused while
/// the PR's head is still the commit that round's review covered and that review's `sbxm/review`
/// status is on it (or can't be read; issue 586), unless `force`. That refusal,
/// the reviewer's checks and the fetch of the PR's new head all happen before anything is
/// written, so a refused attempt or a failed fetch leaves `issue.md`, `review.md` and `task.json`
/// as they were (only the fetched ref in `repo.git` moves). Once it proceeds,
/// the earlier round's `review-<n>.md` stays in the task folder (as for an issue task, issue 169)
/// and the reviewer gets every one of them as context; the gates run again, since the commits are
/// new.
///
/// A task stuck where only `task rm` used to move it on (issue 379, decision 282) starts over the
/// same way, in its own folder: a preparation that failed, or gates or a review whose process is
/// gone. The PR is read and its head fetched again (`repo.git` cloned first when the failed
/// preparation never made it), with no unchanged-head refusal since no review of it was recorded;
/// after every check, the reviewer sandbox and clone the interrupted run left are removed, then the
/// gates and the reviewer run. A review that completed but was never recorded `ready` runs the
/// reviewer again, as after a failure.
pub fn review_pr(
    env: &TaskEnv,
    github: &dyn GitHubBackend,
    prepared: &mut Prepared,
    force: bool,
) -> Result<PrReview> {
    check_can_review_pr(&prepared.record, env.probe)?;
    let restart = prepared.record.restarts_pr_gating();
    let id = prepared.record.id.clone();
    let number = prepared.record.number;
    let repo_git = prepared.meta.join("repo.git");
    let mut report = PrReview {
        warnings: check_reviewer_inputs(
            env.config_dir,
            env.backend,
            env.config,
            prepared.record.location,
        )?,
        ..PrReview::default()
    };
    let mut context = None;
    let mut title = None;
    if prepared.record.stage == Stage::Ready || restart {
        // The PR may have been closed, or its description and issues changed, since the last
        // round: checked and rebuilt like a new task's, but written only after every refusal.
        let pr = github.pr(&prepared.record.repo, number)?;
        check_pr_reviewable(&pr, &prepared.record.repo)?;
        context = Some(pr_context(github, &prepared.record.repo, &pr)?);
        // A renamed PR's title is taken from this read too (issue 246); no read of its own.
        title = Some(pr.title.clone()).filter(|t| !t.trim().is_empty());
        if restart && !repo_git.exists() {
            let source = env
                .clone_source
                .context("no clone source to make the task's repo.git again")?;
            repo::clone_bare(source, &repo_git)
                .with_context(|| format!("cannot clone {source} to review PR #{number}"))?;
        }
        repo::fetch_pr_head(&repo_git, number)
            .with_context(|| format!("cannot fetch PR #{number}'s head to review it again"))?;
    }
    if prepared.record.stage == Stage::Ready {
        let head = repo::branch_tip(&repo_git, &prepared.record.branch)?;
        let reviewed = prepared
            .record
            .review
            .as_ref()
            .and_then(|r| r.commit.as_deref());
        if !force
            && reviewed == Some(head.as_str())
            && let Some(unread) = review::still_reviewed(github, &prepared.record.repo, &head)
        {
            bail!(
                "PR #{number} is already reviewed at `{head}`{unread}; to review it again anyway, \
                 run `{}`",
                review::review_pr_command(
                    number,
                    &prepared.record.repo,
                    Some(&prepared.record.base),
                    true
                )
            );
        }
    }
    let listed = check_changed_paths(prepared)?;
    keep_listed(prepared, listed);
    let round = next_review_round(prepared)?;
    // Every refusal is behind: a cloud review takes its cloud slot (issue 599); a new task's
    // command took it before preparing it, which this finds held.
    let _slot = take_cloud_slot(env, &prepared.record)?;
    if let Some(context) = context {
        fs::write(prepared.meta.join("issue.md"), context)?;
    }
    if let Some(title) = title {
        prepared.record.title = title;
    }
    let reviewer = &env.config.reviewer;
    let gates = &env.config.gates;
    let clone = prepared.workspace.with_file_name(format!("{id}-review"));
    let sandbox = record::sandbox_name(&id, &format!("review-{}", reviewer.harness.as_str()));
    let earlier: Vec<String> = review::saved_rounds(&prepared.meta)
        .into_iter()
        .filter(|&r| r > 0 && r < round)
        .filter_map(|r| fs::read_to_string(prepared.meta.join(format!("review-{r}.md"))).ok())
        .collect();
    let tip = repo::branch_tip(&repo_git, &prepared.record.branch).ok();
    let _ = fs::remove_file(prepared.meta.join("review.md"));

    // Gating: in the reviewer's sandbox, over a clean clone of the PR's head.
    if restart {
        // What the interrupted run left goes first, after every check above: the recorded
        // reviewer, whose name can differ from this round's when the reviewer harness changed
        // (issue 379 review M-1). A cloud one goes only with an open lifetime entry (decision 268).
        if let Some(left) = prepared.record.reviewer.as_ref().map(|a| a.sandbox.clone()) {
            remove_reviewer(env, prepared, &left, &clone);
        }
        prepared
            .record
            .restart_pr_gating(now(), Process::current(env.probe))?;
        record::write(&prepared.meta, &prepared.record)?;
    } else if prepared.record.stage != Stage::Reviewing {
        prepared
            .record
            .begin_gating(now(), Process::current(env.probe))?;
        record::write(&prepared.meta, &prepared.record)?;
    }
    let mut opened = Vec::new();
    let gated_or_ready = (|| -> Result<Option<Gated>> {
        if prepared.record.stage == Stage::Reviewing {
            // A review that failed is tried again; its gates passed before.
            prepared
                .record
                .begin_review(now(), Process::current(env.probe))?;
            record::write(&prepared.meta, &prepared.record)?;
            opened = open_review_workspace(
                env,
                prepared,
                round,
                &clone,
                &sandbox,
                &earlier,
                tip.as_deref(),
            )?;
            return Ok(None);
        }
        opened = open_review_workspace(
            env,
            prepared,
            round,
            &clone,
            &sandbox,
            &earlier,
            tip.as_deref(),
        )?;
        gates_started(env, prepared);
        let mut outcomes = gates::run_sandbox_tier(
            env.backend,
            &sandbox,
            &reviewer_clone(prepared, &clone),
            "pr",
            &gates.sandbox,
            gates.timeout,
        );
        if outcomes.iter().all(|o| o.result.passed) && !gates.host.is_empty() {
            let _slot = take_host_slot(env, &prepared.record)?;
            outcomes.extend(host_gate_outcomes(env, prepared, "pr"));
        }
        Ok(Some(finish_gating(prepared, "pr", outcomes, None)?))
    })();
    report.warnings.extend(opened);
    let cleanup = |prepared: &mut Prepared| remove_reviewer(env, prepared, &sandbox, &clone);
    match gated_or_ready {
        Err(e) => {
            cleanup(prepared);
            prepared
                .record
                .notes
                .push(format!("could not start the review: {e:#}"));
            // Whichever stage was running did not finish.
            let failed = if prepared.record.stage == Stage::Gating {
                Status::GatesFailed
            } else {
                Status::Failed
            };
            prepared.record.finish(failed)?;
            record::write(&prepared.meta, &prepared.record)?;
            return Err(e);
        }
        Ok(Some(gated)) if !gated.passed => {
            cleanup(prepared);
            record::write(&prepared.meta, &prepared.record)?;
            report.gates_failed = gated.failed;
            return Ok(report);
        }
        Ok(Some(_)) => {
            prepared
                .record
                .begin_review(now(), Process::current(env.probe))?;
            record::write(&prepared.meta, &prepared.record)?;
        }
        Ok(None) => {}
    }

    // The reviewer: a PR task always covers the whole diff (it has no worker to fix anything and
    // so never narrows a later round, and so never repeats a finding of an earlier one either).
    // The command that goes on with this PR's review if its slot wait is refused or stopped: the
    // same one, with the `--force` of this run, since the head may be one an in-task review
    // covered (decisions 187(c), 371).
    let retry = review::review_pr_command(
        number,
        &prepared.record.repo,
        Some(&prepared.record.base),
        force,
    );
    let ran = run_review_agent(
        env,
        prepared,
        round,
        &clone,
        &sandbox,
        &earlier,
        tip.as_deref(),
        &retry,
    );
    cleanup(prepared);
    let outcome = match ran {
        Ok(outcome) => outcome,
        Err(e) => {
            prepared.record.notes.push(format!("review: {e:#}"));
            prepared.record.finish(Status::Failed)?;
            record::write(&prepared.meta, &prepared.record)?;
            return Err(e);
        }
    };
    let must_fix = outcome.must_fix;
    let (risk, risk_reasons) = (outcome.risk, outcome.risk_reasons.clone());
    prepared.record.open_findings = Some(outcome.open);
    prepared.record.review = Some(record::ReviewResult {
        round,
        commit: tip.clone(),
        posted: None,
        must_fix,
        full: true,
        repeat: false,
        risk: outcome.risk,
        risk_reasons: outcome.risk_reasons,
        not_run: outcome.not_run.clone(),
    });
    prepared.record.finish(Status::Completed)?;
    prepared
        .record
        .advance(Stage::Ready, now(), Process::current(env.probe))?;
    record::write(&prepared.meta, &prepared.record)?;
    report.reviewed = Some(Reviewed {
        round,
        must_fix,
        full: true,
        repeat: false,
        warnings: outcome.warnings,
        risk,
        not_run: outcome.not_run,
    });

    let review_path = prepared.meta.join("review.md");
    let text = fs::read_to_string(&review_path)?;
    let (repo, number) = (prepared.record.repo.clone(), prepared.record.number);
    let risk_section = risk::render_section(risk, &risk_reasons);
    let comment = review::pr_comment(number, &risk_section, &text);
    let again = review::review_pr_command(number, &repo, Some(&prepared.record.base), true);
    let reviewed = StatusInput {
        commit: tip.as_deref(),
        must_fix,
        text: &text,
        risk,
    };
    let published = review::publish(github, &repo, number, &comment, &reviewed, &again);
    match published.comment {
        Ok(()) => {
            report.posted = true;
            prepared
                .record
                .notes
                .push(format!("the review was posted on PR #{number}"));
            record::write(&prepared.meta, &prepared.record)?;
            report.warnings.extend(published.warnings);
            Ok(report)
        }
        Err(e) => {
            prepared
                .record
                .notes
                .push(format!("the review was not posted: {e:#}"));
            record::write(&prepared.meta, &prepared.record)?;
            report.post_error = Some(e.context(format!(
                "the review is saved in {} but could not be posted on PR #{number}; post it \
                 yourself with `gh pr comment {number} --body-file {}`",
                review_path.display(),
                review_path.display()
            )));
            Ok(report)
        }
    }
}

/// What a review's `sbxm/review` status is built from (issue 317): the commit the reviewer was
/// given, its must-fix count, its text and its risk level.
pub struct StatusInput<'a> {
    pub commit: Option<&'a str>,
    pub must_fix: u32,
    pub text: &'a str,
    pub risk: risk::Level,
}

/// Posts the status of `reviewed` on its commit (issue 317), the only way a status is posted, and
/// only once the review's own `Scope:` line is checked to end at that commit
/// ([`review::check_scope_end`], review M-1): otherwise nothing is posted. A status not posted
/// doesn't fail the command: the review is already posted, so it is a warning saying why and
/// naming `again`, the command that reviews the PR (and so posts the status) again.
pub fn post_status(
    github: &dyn GitHubBackend,
    repo: &str,
    reviewed: &StatusInput,
    again: &str,
) -> Option<String> {
    let context = review::STATUS_CONTEXT;
    let failed = match reviewed.commit {
        Some(commit) => match review::check_scope_end(reviewed.text, commit) {
            Ok(()) => {
                let status = review::status(reviewed.must_fix, reviewed.text, reviewed.risk);
                match github.commit_status(repo, commit, &status) {
                    Ok(()) => return None,
                    Err(e) => {
                        format!("the {context} status on commit {commit} couldn't be posted: {e:#}")
                    }
                }
            }
            Err(why) => format!("the {context} status wasn't posted: {why}"),
        },
        None => format!("the {context} status wasn't posted: the reviewed commit is unknown"),
    };
    Some(format!(
        "{failed}; GitHub won't count the review until it is, so post it with `{again}`"
    ))
}

/// The text written as `.sbxm-task/gate-failure.md`: the failing command, its tier and exit
/// status, and the end of its output, so the fix prompt can point at it (issue 117, decision
/// 173(d)).
fn gate_failure_text(outcome: &GateOutcome) -> String {
    let result = &outcome.result;
    let exit = result
        .exit
        .map_or_else(|| "no exit code".to_owned(), |code| format!("exit {code}"));
    format!(
        "Gate failed: `{}` ({}, {exit}{})\n\n{}\n",
        result.command,
        result.tier,
        if outcome.timed_out { ", timed out" } else { "" },
        outcome.output_tail.trim_end(),
    )
}

/// A fix round (spec §5.2, issue 117): the worker, in its own sandbox, gets either the review or
/// a failed gate's own output and a fix prompt; its new commits are collected like the first
/// time. A failed run, or commits that can't be collected, stop the review (the task is
/// `fixing/failed`). Counts against `Record::fix_rounds`; the caller increments `round`.
fn run_fix_round(
    env: &TaskEnv,
    prepared: &mut Prepared,
    gate_failure: Option<&GateOutcome>,
) -> Result<()> {
    let input = fix_input(env, prepared, gate_failure)?;
    start_fix_round(env, prepared, &input)
}

/// What a fix round is given: the review or a gate's output, as the file the prompt names, the
/// rendered prompt, and the task's source as its folder has it now (issue 435: it may have been
/// updated since the start). Read and rendered before the round changes anything, so a missing
/// review stops it first (issue 118).
pub(super) struct FixInput {
    extra_name: &'static str,
    extra_text: String,
    /// A should-fix round's (issue 510): `extra_text` is only the review's should-fix findings
    /// sized S, kept in the task's folder as `should-fix.md` so a retry of the round is given the
    /// same.
    should_fix: bool,
    prompt: String,
    source_name: &'static str,
    source_text: Vec<u8>,
}

impl FixInput {
    /// Writes the input, the prompt and the source into the worker's clone, refusing a link the
    /// agent left; into a cloud clone they go by copy, from a fresh staging folder (milestone 4
    /// slice 5).
    pub(super) fn place(&self, backend: &dyn SandboxBackend, prepared: &Prepared) -> Result<()> {
        let files = [
            (self.extra_name, self.extra_text.as_bytes()),
            ("fix-prompt.md", self.prompt.as_bytes()),
            (self.source_name, self.source_text.as_slice()),
        ];
        place_agent_files(backend, prepared, &files, "fix-input")
    }
}

/// Writes `files` into the worker's clone's `.sbxm-task`, refusing a link the agent left; into a
/// cloud clone they go by copy, from a fresh staging folder named `staging` (milestone 4 slice 5).
fn place_agent_files(
    backend: &dyn SandboxBackend,
    prepared: &Prepared,
    files: &[(&str, &[u8])],
    staging: &str,
) -> Result<()> {
    if prepared.record.location == Location::Local {
        return repo::write_agent_files(&prepared.workspace, files, Existing::Refuse);
    }
    let worker = prepared
        .record
        .worker
        .as_ref()
        .context("the task has no worker")?;
    let staging = Staged::fresh(&prepared.meta, staging)?;
    let mut staged = Vec::new();
    for &(name, bytes) in files {
        let host = staging.dir().join(name);
        fs::write(&host, bytes).with_context(|| format!("cannot write {}", host.display()))?;
        staged.push((host, name));
    }
    let control = format!("{}/{AGENT_DIR}", prepared.sandbox_clone().to_string_lossy());
    copy_in_all(backend, &worker.sandbox, &control, &staged)
}

/// A fix round's [`FixInput`]: the review in the task's folder, or `gate_failure`'s output.
pub(super) fn fix_input(
    env: &TaskEnv,
    prepared: &Prepared,
    gate_failure: Option<&GateOutcome>,
) -> Result<FixInput> {
    prepared
        .record
        .worker
        .as_ref()
        .context("the task has no worker")?;
    let kind = prepared.record.kind;
    let (role, extra_name, extra_text) = match gate_failure {
        None => (
            match kind {
                Kind::Spec => Role::FixSpec,
                Kind::Fix => Role::FixPrFix,
                Kind::Issue | Kind::Pr => Role::Fix,
            },
            "review.md",
            fs::read_to_string(prepared.meta.join("review.md"))
                .context("the review to fix is missing; run the review again")?,
        ),
        Some(outcome) => (
            match kind {
                Kind::Spec => Role::FixGateSpec,
                Kind::Fix => Role::FixGatePrFix,
                Kind::Issue | Kind::Pr => Role::FixGate,
            },
            "gate-failure.md",
            gate_failure_text(outcome),
        ),
    };
    let template = prompts::template(role, &env.config.prompts)?;
    let prompt = prompts::render(
        &template.name,
        &template.text,
        &[
            ("issue", ""),
            ("number", &prepared.record.number.to_string()),
            ("branch", &prepared.record.branch),
            ("base", &prepared.record.base),
            ("repo", &prepared.record.repo),
            ("gates_sandbox", &bullets(&env.config.gates.sandbox)),
            ("gates_host", &bullets(&env.config.gates.host)),
            ("review_path", ".sbxm-task/review.md"),
            ("previous_review_path", ".sbxm-task/previous-review.md"),
            ("gate_output_path", ".sbxm-task/gate-failure.md"),
        ],
    )?;
    let (source_name, source_text) = read_source(prepared)?;
    Ok(FixInput {
        extra_name,
        extra_text,
        should_fix: false,
        prompt,
        source_name,
        source_text,
    })
}

/// A should-fix round's [`FixInput`] (issue 510, decision 306): a review fix round's, given as its
/// `review.md` only `small`, the review's should-fix findings sized S.
pub(super) fn should_fix_input(
    env: &TaskEnv,
    prepared: &Prepared,
    small: &[findings::Finding],
) -> Result<FixInput> {
    let mut input = fix_input(env, prepared, None)?;
    input.extra_text = super::resume::should_fix_review(&input.extra_text, small);
    input.should_fix = true;
    Ok(input)
}

/// Starts a fix round with its input: the task goes to `fixing/running`, the input is kept in the
/// task's folder and written into the clone, and the worker runs.
pub(super) fn start_fix_round(
    env: &TaskEnv,
    prepared: &mut Prepared,
    input: &FixInput,
) -> Result<()> {
    // Before the stage changes: a fix round uses or rebuilds the worker's name (decision 268).
    super::resume::refuse_ambiguous(&prepared.record, "run a fix round")?;
    prepared
        .record
        .advance(Stage::Fixing, now(), Process::current(env.probe))?;
    record::write(&prepared.meta, &prepared.record)?;
    // The round's input is kept in the task's folder too, before anything can fail: a gate's
    // output as `gate-failure.md` (a review's is `review.md` already) and the prompt, so `task
    // resume` can run this round again with it, a round whose sandbox could not be made included.
    let gate_copy = prepared.meta.join("gate-failure.md");
    if input.extra_name == "gate-failure.md" {
        fs::write(&gate_copy, &input.extra_text)?;
    } else {
        let _ = fs::remove_file(&gate_copy);
    }
    let should_fix_copy = prepared.meta.join(SHOULD_FIX_COPY);
    if input.should_fix {
        fs::write(&should_fix_copy, &input.extra_text)?;
    } else {
        let _ = fs::remove_file(&should_fix_copy);
    }
    fs::write(prepared.meta.join("fix-prompt.md"), &input.prompt)?;
    // A fix round runs in the task's worker sandbox, made again when it is gone: a cloud one as
    // P5 (d) makes it, a local one as `task resume` does (issue 359), since stage 4 of
    // `sdlc-issue-flow` lets it be removed once the worker's commits are saved.
    let ensured = match prepared.record.location {
        Location::Cloud => ensure_cloud_worker(env, prepared, SandboxRole::Fix, "the fix round"),
        Location::Local => ensure_worker_sandbox(env, prepared, false),
    };
    if prepared.record.location == Location::Local && matches!(ensured, Ok(true)) {
        prepared.events.push(format!(
            "{}: the worker's sandbox was gone; made it again",
            prepared.record.id
        ));
    }
    if let Err(e) = ensured {
        prepared
            .record
            .notes
            .push(format!("fix round: the worker sandbox: {e:#}"));
        prepared.record.finish(Status::Failed)?;
        record::write(&prepared.meta, &prepared.record)?;
        return Err(e);
    }

    let fixed = input
        .place(env.backend, prepared)
        .and_then(|()| fix(env, prepared));
    if fixed.is_err() {
        // The round's phase ended there (issue 341).
        release_local_worker_into(env, prepared);
    }
    fixed
}

/// A fix round that failed, or whose process was gone while it ran, runs again (`task resume`,
/// issue 118) in the same clone, which keeps what the last run did: the prompt and the input it
/// was given (the review, or the gate's output) are written into the clone again from the task's
/// folder, and the worker runs. Like [`run_fix_round`], the caller counts the round.
pub(super) fn rerun_fix_round(
    env: &TaskEnv,
    prepared: &mut Prepared,
    input: &FixInput,
) -> Result<()> {
    // The clone is agent-controlled, so it is validated and the input placed in it before the
    // record says the retry is running (as `restore_worker_input` and the stopped-ready fix path
    // already do): a link the failed worker left must be refused with nothing recorded yet. A
    // local clone got it from `task resume` before its sandbox was made again (issue 341); a
    // cloud clone gets it by `cp` here, its sandbox there (milestone 4 slice 6).
    if prepared.record.location == Location::Cloud {
        input.place(env.backend, prepared)?;
    }
    prepared.record.rerun(now(), Process::current(env.probe))?;
    record::write(&prepared.meta, &prepared.record)?;
    let fixed = fix(env, prepared);
    if fixed.is_err() {
        // The round's phase ended there (issue 341).
        release_local_worker_into(env, prepared);
    }
    fixed
}

/// What a failed fix round ran with, read back from the task's folder for [`rerun_fix_round`]:
/// its prompt, and the input it was given (the gate's output, else the review).
pub(super) fn rerun_fix_input(prepared: &Prepared) -> Result<FixInput> {
    let prompt = fs::read_to_string(prepared.meta.join("fix-prompt.md"))
        .context("the failed fix round's prompt (fix-prompt.md) is missing from the task folder")?;
    let gate_copy = prepared.meta.join("gate-failure.md");
    let should_fix_copy = prepared.meta.join(SHOULD_FIX_COPY);
    let should_fix = !gate_copy.is_file() && should_fix_copy.is_file();
    let (extra_name, extra_text) = if gate_copy.is_file() {
        ("gate-failure.md", fs::read_to_string(&gate_copy)?)
    } else if should_fix {
        ("review.md", fs::read_to_string(&should_fix_copy)?)
    } else {
        (
            "review.md",
            fs::read_to_string(prepared.meta.join("review.md"))
                .context("the review to fix is missing; run the review again")?,
        )
    };
    let (source_name, source_text) = read_source(prepared)?;
    Ok(FixInput {
        extra_name,
        extra_text,
        should_fix,
        prompt,
        source_name,
        source_text,
    })
}

/// The task's source in its folder, for a fix round's [`FixInput`]: its name and its bytes.
fn read_source(prepared: &Prepared) -> Result<(&'static str, Vec<u8>)> {
    let name = source_name(prepared.record.kind);
    let text = fs::read(prepared.meta.join(name))
        .with_context(|| format!("the task's {name} is missing from its folder"))?;
    Ok((name, text))
}

/// The fix round's run itself, in a task at `fixing/running` whose prompt is in the clone: the
/// worker, its transcript and status, then its commits collected.
fn fix(env: &TaskEnv, prepared: &mut Prepared) -> Result<()> {
    fix_as(env, prepared, false)
}

/// [`fix`]; with `merge`, the round is a released task's merge of the base (issue 727): said as
/// such, and not one of the task's fix rounds on its issue (`fix_runs`).
fn fix_as(env: &TaskEnv, prepared: &mut Prepared, merge: bool) -> Result<()> {
    let worker = &env.config.worker;
    let sandbox = prepared
        .record
        .worker
        .as_ref()
        .context("the task has no worker")?
        .sandbox
        .clone();
    // The caller counts the round once it is over.
    (env.progress)(&if merge {
        format!(
            "{}: the merge of {} started",
            prepared.record.id, prepared.record.base
        )
    } else {
        format!(
            "{}: fix round {} started",
            prepared.record.id,
            prepared.record.round.saturating_add(1)
        )
    });
    let clone = prepared.sandbox_clone();
    let run = |resume: Option<String>| {
        headless::run(
            env.backend,
            &sandbox,
            &clone,
            worker.harness,
            FIX_PROMPT,
            &HeadlessOpts {
                model: worker.model.clone(),
                high_effort: false,
                budget_usd: None,
                is_git_repo: true,
                resume,
            },
            worker.time_limit,
        )
    };
    // The worker's own session, with `[fix] resume` (issue 418); fresh when there is none.
    let resume = session::restore(env, prepared, &sandbox);
    let mut resumed = resume.is_some();
    // `round` counts the rounds before this one.
    let round = prepared.record.round + 1;
    let mut started = Instant::now();
    let mut ran = run(resume.clone());
    if let (Some(id), Ok(result)) = (&resume, &ran)
        && session::not_found(result)
    {
        prepared.events.push(format!(
            "{}: the worker's session {id} could not be resumed (the CLI has no such session); \
             the fix round runs fresh",
            prepared.record.id
        ));
        // The resume that failed was a run too, and may have cost something (issue 419).
        record_run(prepared, SandboxRole::Fix, round, result, started);
        started = Instant::now();
        ran = run(None);
        resumed = false;
    }
    if let Ok(result) = &ran {
        record_run(prepared, SandboxRole::Fix, round, result, started);
        // Issue 430: `task finish` says on the issue how each fix round ran. A round run again
        // by `task resume` replaces its entry. A merge of the base is no fix round.
        if !merge {
            prepared.record.fix_runs.retain(|r| r.round != round);
            prepared
                .record
                .fix_runs
                .push(record::FixRun { round, resumed });
        }
    }
    let result = match ran {
        Ok(result) => result,
        Err(e) => {
            prepared.record.finish(Status::Failed)?;
            record::write(&prepared.meta, &prepared.record)?;
            return Err(e.context(format!("cannot run the fix round in {sandbox}")));
        }
    };
    let transcripts = prepared.meta.join("transcripts");
    fs::create_dir_all(&transcripts)?;
    fs::write(transcripts.join("fix.jsonl"), &result.transcript)?;
    session::keep(env, prepared, &sandbox, result.session_id.as_deref())?;
    let mut status = result.status;
    prepared.record.finish(match &status {
        RunStatus::Completed => Status::Completed,
        RunStatus::TimedOut => Status::TimedOut,
        RunStatus::Failed(_) => Status::Failed,
    })?;
    record::write(&prepared.meta, &prepared.record)?;
    if let RunStatus::Failed(why) = &status {
        if says_harness_signed_out(why) {
            return Err(HarnessSignedOut(harness_sign_in_lapsed(
                "the fix round",
                env.config.worker.harness,
                &recorded_profile(env, &prepared.record),
                &prepared.record,
                why,
            ))
            .into());
        }
        let what = if merge {
            "merge of the base"
        } else {
            "fix round"
        };
        bail!("the {what} failed ({why}); the worker's clone keeps whatever it did");
    }

    let mut notes = Vec::new();
    collect(env.backend, prepared, &sandbox, &mut status, &mut notes)?;
    prepared
        .record
        .notes
        .extend(notes.iter().map(|n| format!("fix round: {n}")));
    record::write(&prepared.meta, &prepared.record)?;
    if let RunStatus::Failed(why) = status {
        bail!("the fix round's commits could not be collected ({why})");
    }
    Ok(())
}

/// What a reviewer round found.
#[derive(Debug)]
pub struct Reviewed {
    pub round: u32,
    pub must_fix: u32,
    /// Whether this round covered every commit since the task's base (`true`), or only those
    /// since the last review (`false`, spec §5.2, issue 117).
    pub full: bool,
    /// Whether a must-fix finding validly claimed `Repeat of:` a must-fix finding of any review
    /// round before this one (spec §5.3, decisions 174(b), 177(o)): always `false` for round 1,
    /// which has no earlier round to repeat.
    pub repeat: bool,
    /// One warning per must-fix finding whose `Repeat of:` claim was invalid (decision 177(e)):
    /// an id no earlier round has a must-fix finding for, or one in a different file.
    pub warnings: Vec<String>,
    /// The risk level (decision 176): the reviewer's own `Risk:` line, raised to the path-rule
    /// floor but never lowered; `Level::Unknown` for a review with no readable `Risk:` line.
    pub risk: risk::Level,
    /// The checks the review couldn't run ([`review::not_run`], issue 545); `None` when its
    /// `## Not run` list is missing or empty.
    pub not_run: Option<Vec<String>>,
}

/// Checks before a review creates anything (spec §5.2): the reviewer's provider secret and the
/// profile's secrets are stored, the profile loads, and the task's changed paths can be listed
/// (the risk floor needs them; decision 176). Returns the warnings to print.
pub fn check_reviewer(env: &TaskEnv, task: &Prepared) -> Result<Vec<String>> {
    Ok(check_reviewer_listing(env, task)?.0)
}

/// [`check_reviewer`], also returning what [`check_changed_paths`] listed.
fn check_reviewer_listing(env: &TaskEnv, task: &Prepared) -> Result<(Vec<String>, Listed)> {
    let listed = check_changed_paths(task)?;
    let warnings = check_reviewer_inputs(
        env.config_dir,
        env.backend,
        env.config,
        task.record.location,
    )?;
    if task.record.location == Location::Cloud && may_fix(&task.record) {
        check_cloud_rebuild(env, &task.record, None)?;
    }
    Ok((warnings, listed))
}

/// Whether a review of this task may still run a fix round: it has a worker and fix rounds left
/// in its budget (a gate's failure or a review's findings can each start one).
pub fn may_fix(record: &Record) -> bool {
    record.kind != Kind::Pr && record.worker.is_some() && record.round < record.fix_rounds
}

/// The cloud preflight of the worker sandbox a fix round would make again if it is gone by then
/// (milestone 4 slice 5): every refusal [`ensure_cloud_worker`] makes before it creates anything
/// (the worker's own recorded profile and resources, never the reviewer's, their drift since the
/// task started, a committer identity for its clone and the worker's TTL), plus the cloud
/// preflight of that profile, all before the review changes anything. Whether it is gone is only
/// known at the fix round, so this runs whenever one may come. The TTL is the one the rebuild
/// will get: from the task's recorded `fix_rounds` plus `rounds`, a `task resume --rounds N` not
/// yet added to the record (PR 322 review M-2).
pub(super) fn check_cloud_rebuild(
    env: &TaskEnv,
    record: &Record,
    rounds: Option<u32>,
) -> Result<()> {
    env.config
        .worker
        .harness
        .check_on_sbx("worker: ", env.backend)?;
    let worker = record.worker.as_ref().context("the task has no worker")?;
    let profile_name = worker_profile(record, worker)?;
    check_config_drift(
        env,
        record,
        profile_name,
        &worker_resources(record, worker)?,
    )?;
    let global = GlobalConfig::load(env.config_dir)?;
    let profile = Profile::load(global.profiles_dir(), profile_name)?;
    cloud_preflight(
        env.backend,
        env.config.worker.harness,
        "the worker",
        profile_name,
        &profile,
        global.cloud_only(),
    )?;
    template::check_strict_cloud(
        profile_name,
        &profile,
        env.config.worker.harness,
        env.backend,
    )?;
    check_rebuild_ttl(env.config, record, rounds)?;
    if env.identity.is_none() {
        bail!(
            "task {} may need its cloud worker sandbox made again for a fix round, and there is \
             no committer identity for its clone; set git's user.name and user.email",
            record.id
        );
    }
    Ok(())
}

/// The TTL a rebuilt worker sandbox of `record` gets ([`check_cloud_rebuild`]), refused when the
/// cap `--rounds` sets ([`super::resume::rounds_cap`]) is too large to add up.
fn check_rebuild_ttl(config: &TaskConfig, record: &Record, rounds: Option<u32>) -> Result<()> {
    let Some(n) = rounds else {
        rebuild_ttl(config, record)?;
        return Ok(());
    };
    let budget = super::resume::rounds_cap(record, n).with_context(|| {
        format!(
            "--rounds {n} is too many: task {} has used {} fix rounds, and the total can be at \
             most {}",
            record.id,
            record.round,
            u32::MAX
        )
    })?;
    lifetime::worker_ttl_or(config, budget, || {
        format!(
            "resume task {} with a smaller --rounds, or lower the time limits in sbxm-task.toml",
            record.id
        )
    })?;
    Ok(())
}

/// A rebuilt worker sandbox's TTL, from the task's recorded budget: the time limits are the
/// config's now, but `[worker] fix_rounds` was read once, at the start (PR 322 review S-1).
fn rebuild_ttl(config: &TaskConfig, record: &Record) -> Result<Duration> {
    lifetime::worker_ttl_or(config, record.fix_rounds, || {
        format!(
            "task {}'s {} fix rounds were fixed at its start, so lower the time limits in \
             sbxm-task.toml",
            record.id, record.fix_rounds
        )
    })
}

/// The changed-paths part of [`check_reviewer`], for a caller that must make it after fetching
/// new commits but its other checks before ([`review_pr`] on a `ready` task).
///
/// Listed for the commit this process's collect left the branch at when there is one, and
/// returned with it for [`keep_listed`].
fn check_changed_paths(task: &Prepared) -> Result<Listed> {
    let repo_git = task.meta.join("repo.git");
    let context = "cannot list the task's changed paths for the risk floor";
    match &task.collected {
        Some(collected) => {
            let paths = task
                .record
                .changed_paths_at(&repo_git, &collected.tip)
                .context(context)?;
            Ok(Some((collected.tip.clone(), paths)))
        }
        None => {
            task.record.changed_paths(&repo_git).context(context)?;
            Ok(None)
        }
    }
}

/// What [`check_changed_paths`] listed: the paths, and the commit they are for, when that was the
/// commit this process's collect left the branch at.
type Listed = Option<(String, Vec<String>)>;

/// Keeps what [`check_changed_paths`] listed for the review of that same commit (issue #444).
fn keep_listed(task: &mut Prepared, listed: Listed) {
    if let (Some((tip, paths)), Some(collected)) = (listed, task.collected.as_mut())
        && collected.tip == tip
    {
        collected.paths = Some(paths);
    }
}

/// A sandbox of a task a command could make: where its harness was chosen (`"worker: "` or
/// `"reviewer: "`), the harness, and the name of its profile when known.
pub type Planned<'a> = (&'a str, Harness, Option<&'a str>);

/// Refuses what `sbx` can't run yet (decisions 357, 358, 362 (7)) among the sandboxes a command
/// could make: every harness first, then every profile. Every command that could make one calls
/// this before it takes a slot, creates a sandbox or discards anything of a task.
pub fn check_planned(
    config_dir: &Path,
    planned: &[Planned],
    backend: &dyn SandboxBackend,
) -> Result<()> {
    if backend.runs_deferred_features() {
        return Ok(());
    }
    for &(at, harness, _) in planned {
        template::check_creatable(at, harness, None, backend)?;
    }
    let global = GlobalConfig::load(config_dir)?;
    for &(at, harness, profile_name) in planned {
        if let Some(name) = profile_name {
            let profile = Profile::load(global.profiles_dir(), name)?;
            template::check_creatable(at, harness, Some((name, &profile)), backend)?;
        }
    }
    Ok(())
}

/// The config's worker, for [`check_planned`].
pub fn planned_worker(config: &TaskConfig) -> Planned<'_> {
    let profile = config.sandbox.profile.as_str();
    ("worker: ", config.worker.harness, Some(profile))
}

/// The config's reviewer, for [`check_planned`].
pub fn planned_reviewer(config: &TaskConfig) -> Planned<'_> {
    let profile = config.sandbox.profile.as_str();
    ("reviewer: ", config.reviewer.harness, Some(profile))
}

/// The worker `task` recorded, for [`check_planned`], with the profile its sandbox was built
/// from. `config` has the recorded harness. `None` for a task without a worker.
pub fn recorded_planned_worker<'a>(config: &TaskConfig, task: &'a Record) -> Option<Planned<'a>> {
    let worker = task.worker.as_ref()?;
    Some(("worker: ", config.worker.harness, worker.profile.as_deref()))
}

/// [`check_planned`] for both roles of a task that is about to be made from `config`.
pub fn check_on_sbx(
    config_dir: &Path,
    config: &TaskConfig,
    backend: &dyn SandboxBackend,
) -> Result<()> {
    check_planned(
        config_dir,
        &[planned_worker(config), planned_reviewer(config)],
        backend,
    )
}

/// Whether `sbx` doesn't list `task`'s worker sandbox, so that a step needing it makes it.
pub(super) fn worker_unlisted(backend: &dyn SandboxBackend, task: &Record) -> Result<bool> {
    let Some(worker) = &task.worker else {
        return Ok(false);
    };
    Ok(!backend.list()?.iter().any(|s| s.name == worker.sandbox))
}

/// Whether running a local task's gates makes its worker sandbox ([`ensure_local_worker`]): the
/// task holds no open entry for it, and `sbx` doesn't list one to reuse.
pub fn gates_make_worker(backend: &dyn SandboxBackend, task: &Record) -> Result<bool> {
    let Some(worker) = &task.worker else {
        return Ok(false);
    };
    Ok(task.location == Location::Local
        && !task.has_open_sandbox(&worker.sandbox)
        && worker_unlisted(backend, task)?)
}

/// Whether a review of `task` may have to make its worker sandbox: for a fix round while the
/// budget has one, or to run its gates again.
pub fn review_may_make_worker(
    config: &TaskConfig,
    task: &Prepared,
    backend: &dyn SandboxBackend,
) -> Result<bool> {
    Ok(may_fix(&task.record)
        || (!gates_are_current(config, task) && gates_make_worker(backend, &task.record)?))
}

/// Whether [`review_rounds`], replaying `result`, can still come to a fix round: not after a
/// clean full review, nor after a second repeat, nor with no round left.
pub(super) fn replay_may_fix(task: &Record, result: &record::ReviewResult) -> bool {
    let ends = if result.must_fix == 0 {
        result.full
    } else {
        stops_on_repeat(task, result.repeat)
    };
    !ends && may_fix(task)
}

/// [`check_planned`] for a review of `task`: its reviewer, and its recorded worker when the
/// review may have to make that one's sandbox.
pub fn check_review_on_sbx(
    config_dir: &Path,
    config: &TaskConfig,
    task: &Prepared,
    backend: &dyn SandboxBackend,
) -> Result<()> {
    let mut planned = Vec::new();
    if review_may_make_worker(config, task, backend)? {
        planned.extend(recorded_planned_worker(config, &task.record));
    }
    planned.push(planned_reviewer(config));
    check_planned(config_dir, &planned, backend)
}

/// The checks of [`check_reviewer`] without a task, so `task run` can make them before its worker
/// has created anything.
///
/// At [`Location::Cloud`], `backend` is the cloud instance and the checks are the cloud preflight
/// (decision 261) for the reviewer's harness and profile, its strict harness check (slice 7) and
/// its TTL (milestone 4 slice 5), instead of the local secret check.
pub fn check_reviewer_inputs(
    config_dir: &Path,
    backend: &dyn SandboxBackend,
    config: &TaskConfig,
    location: Location,
) -> Result<Vec<String>> {
    config
        .reviewer
        .harness
        .check_on_sbx("reviewer: ", backend)?;
    let global = GlobalConfig::load(config_dir)?;
    let reviewer = &config.reviewer;
    let profile_name = &config.sandbox.profile;
    let profile = Profile::load(global.profiles_dir(), profile_name)?;
    template::check_strict(profile_name, &profile, backend)?;
    match location {
        Location::Local => {
            check_secrets(
                backend,
                reviewer.harness,
                "the reviewer",
                profile_name,
                &profile,
            )?;
        }
        Location::Cloud => {
            cloud_preflight(
                backend,
                reviewer.harness,
                "the reviewer",
                profile_name,
                &profile,
                global.cloud_only(),
            )?;
            template::check_strict_cloud(profile_name, &profile, reviewer.harness, backend)?;
            lifetime::reviewer_ttl(config)?;
            shape::overrides(&config.sandbox, &global.resources, location)?;
        }
    }
    let mut warnings = config.warnings.clone();
    warnings.extend(
        reviewer
            .harness
            .unsupported(&profile, "the reviewer's sandbox"),
    );
    Ok(warnings)
}

/// The worker-secret part of [`prepare_spec_resolved`]/[`prepare`]'s checks, without a task, so a
/// caller can check the worker's secret before a destructive action (`task run --spec --restart`'s
/// discard, issue #194 review finding M-2) rather than only inside the preparation that runs after
/// it. Mirrors [`check_reviewer_inputs`] for the worker.
/// At [`Location::Cloud`], as [`check_reviewer_inputs`] there: the cloud preflight, the strict
/// harness check and the worker's TTL.
pub fn check_worker_inputs(
    config_dir: &Path,
    backend: &dyn SandboxBackend,
    config: &TaskConfig,
    location: Location,
) -> Result<Vec<String>> {
    config.worker.harness.check_on_sbx("worker: ", backend)?;
    let global = GlobalConfig::load(config_dir)?;
    let worker = &config.worker;
    let profile_name = &config.sandbox.profile;
    let profile = Profile::load(global.profiles_dir(), profile_name)?;
    template::check_strict(profile_name, &profile, backend)?;
    match location {
        Location::Local => {
            check_secrets(
                backend,
                worker.harness,
                "the worker",
                profile_name,
                &profile,
            )?;
        }
        Location::Cloud => {
            cloud_preflight(
                backend,
                worker.harness,
                "the worker",
                profile_name,
                &profile,
                global.cloud_only(),
            )?;
            template::check_strict_cloud(profile_name, &profile, worker.harness, backend)?;
            lifetime::worker_ttl_or(config, config.fix_rounds, lifetime::new_task_fix)?;
            shape::overrides(&config.sandbox, &global.resources, location)?;
        }
    }
    let mut warnings = config.warnings.clone();
    warnings.extend(worker.harness.unsupported(&profile, "the worker's sandbox"));
    Ok(warnings)
}

/// One reviewer round (spec §5.2): the reviewer runs in its own sandbox on its own clone of the
/// task branch (made from `repo.git`, so it sees exactly the collected commits and can change
/// nothing of the worker's), writes `review.md`, and sbxm saves it as `review-<round>.md` (and
/// `review.md`) under the reviewer's name. The sandbox and the clone are removed afterwards,
/// also when the round fails; a failed round leaves the task `reviewing/failed` and nothing used.
/// Scoped to every commit since the base when `Record::last_reviewed_commit` is unset (`full`),
/// else only to the commits since that review (issue 117, spec §5.2); a review that still finds
/// must-fix findings narrows the next one to this one's commit, and a clean one clears it so the
/// next review (the confirmatory full one, if this was narrow) starts fresh.
pub fn run_reviewer(env: &TaskEnv, prepared: &mut Prepared, round: u32) -> Result<Reviewed> {
    // The worker's or the fix round's phase is over before a reviewer sandbox exists: a local
    // worker sandbox still held goes first (issue 341).
    release_local_worker_into(env, prepared);
    let id = prepared.record.id.clone();
    let reviewer = &env.config.reviewer;
    let clone = prepared.workspace.with_file_name(format!("{id}-review"));
    let sandbox = record::sandbox_name(&id, &format!("review-{}", reviewer.harness.as_str()));
    let full = prepared.record.last_reviewed_commit.is_none();
    let tip = repo::branch_tip(&prepared.meta.join("repo.git"), &prepared.record.branch).ok();

    // Every earlier round's saved review, oldest first: the no-progress rule matches a claimed
    // repeat against any of them, not only the one right before (spec §5.3, decisions 174(b),
    // 177(o)), so a narrow round that misses an older finding can't hide it. A stale `review.md`
    // must never stand in for this round's. Walking the saved rounds (issue 169), rather than
    // every number below `round`, keeps the cost proportional to the files present: at
    // `round == u32::MAX`, trying every number first would be about 4.3 billion file reads.
    let earlier: Vec<String> = review::saved_rounds(&prepared.meta)
        .into_iter()
        .filter(|&r| r > 0 && r < round)
        .filter_map(|r| fs::read_to_string(prepared.meta.join(format!("review-{r}.md"))).ok())
        .collect();
    let _ = fs::remove_file(prepared.meta.join("review.md"));

    prepared
        .record
        .begin_review(now(), Process::current(env.probe))?;
    record::write(&prepared.meta, &prepared.record)?;

    let result = review_round(
        env,
        prepared,
        round,
        &clone,
        &sandbox,
        &earlier,
        tip.as_deref(),
    );

    // Always: the reviewer's sandbox and clone are gone, whatever happened.
    remove_reviewer(env, prepared, &sandbox, &clone);
    match result {
        Ok(outcome) => {
            let must_fix = outcome.must_fix;
            prepared.record.last_reviewed_commit = if must_fix == 0 { None } else { tip.clone() };
            prepared.record.open_findings = Some(outcome.open);
            prepared.record.review = Some(record::ReviewResult {
                round,
                commit: tip,
                posted: None,
                must_fix,
                full,
                repeat: outcome.repeat,
                risk: outcome.risk,
                risk_reasons: outcome.risk_reasons,
                not_run: outcome.not_run.clone(),
            });
            prepared.record.finish(Status::Completed)?;
            record::write(&prepared.meta, &prepared.record)?;
            Ok(Reviewed {
                round,
                must_fix,
                full,
                repeat: outcome.repeat,
                warnings: outcome.warnings,
                risk: outcome.risk,
                not_run: outcome.not_run,
            })
        }
        Err(e) => {
            prepared
                .record
                .notes
                .push(format!("review round {round}: {e:#}"));
            prepared.record.finish(Status::Failed)?;
            record::write(&prepared.meta, &prepared.record)?;
            Err(e)
        }
    }
}

/// Removes the reviewer's sandbox and its host clone after its round, on every path: a cloud
/// one through [`release_cloud_sandbox`] (retried, stamped, then its scoped secrets), which has
/// no host clone.
fn remove_reviewer(env: &TaskEnv, prepared: &mut Prepared, sandbox: &str, clone: &Path) {
    if prepared.record.location == Location::Cloud {
        release_cloud_sandbox(env, prepared, sandbox);
        return;
    }
    let log = |line: &str| runlog::task_line(&prepared.meta, line);
    let _ = env.backend.remove(sandbox, Some(&log));
    if let Err(e) = remove_with_retries(clone) {
        prepared
            .record
            .notes
            .push(format!("could not remove {}: {e}", clone.display()));
    }
}

/// What a reviewer round's own `review.md` decided, before any of it is recorded (decision 176).
struct ReviewOutcome {
    must_fix: u32,
    /// Whether a must-fix finding validly repeats one of `earlier`'s (spec §5.3, decisions
    /// 174(b), 177(o)).
    repeat: bool,
    /// One warning per invalid `Repeat of:` claim (decision 177(e)).
    warnings: Vec<String>,
    /// The must-fix findings open once this round is accepted ([`review::open_after`], decision
    /// 177(p)).
    open: Vec<OpenFinding>,
    /// The risk level (decision 176): the reviewer's own, raised to the path-rule floor but
    /// never lowered.
    risk: risk::Level,
    risk_reasons: Vec<String>,
    /// The checks the review couldn't run ([`review::not_run`], issue 545); `None` when unknown.
    not_run: Option<Vec<String>>,
}

/// One review round: its workspace, then the reviewer.
fn review_round(
    env: &TaskEnv,
    prepared: &mut Prepared,
    round: u32,
    clone: &Path,
    sandbox: &str,
    earlier: &[String],
    tip: Option<&str>,
) -> Result<ReviewOutcome> {
    let warnings = open_review_workspace(env, prepared, round, clone, sandbox, earlier, tip)?;
    let resume = next::resume(&prepared.record);
    let mut outcome =
        run_review_agent(env, prepared, round, clone, sandbox, earlier, tip, &resume)?;
    outcome.warnings.splice(0..0, warnings);
    Ok(outcome)
}

/// The reviewer's context for a re-review (spec §5.3, decisions 174(b), 177(o)): every earlier
/// round's saved review, oldest first, so a finding from any of them (not only the one right
/// before) can still be named in a `Repeat of:` claim. `None` for round 1, which has nothing to
/// repeat.
fn combined_earlier_reviews(earlier: &[String]) -> Option<String> {
    if earlier.is_empty() {
        return None;
    }
    Some(
        earlier
            .iter()
            .enumerate()
            .map(|(i, text)| format!("## Review round {}\n\n{text}", i + 1))
            .collect::<Vec<_>>()
            .join("\n\n---\n\n"),
    )
}

/// Decisions 235, 290: an issue or spec task's reviewer refused for its template, or stopped
/// because the branch changes the lock files, gets the command that goes on. A PR task's error
/// is returned as it is.
fn with_resume_hint(task: &Record, err: anyhow::Error) -> anyhow::Error {
    let text = format!("{err:#}");
    if task.kind == Kind::Pr
        || !(text.contains("differ from the ones it was warmed")
            || text.contains(stale_lock::BRANCH_CHANGED)
            || text.contains("rebuilding it from"))
    {
        return err;
    }
    anyhow::anyhow!("{text}; then run `{}`", next::resume(task))
}

/// The reviewer's clone as its sandbox sees it: the recorded path in a cloud sandbox, else the
/// mounted host clone.
fn reviewer_clone(prepared: &Prepared, clone: &Path) -> PathBuf {
    match (prepared.record.location, &prepared.record.reviewer) {
        (Location::Cloud, Some(reviewer)) => PathBuf::from(&reviewer.workspace),
        _ => in_sandbox_path(clone),
    }
}

/// Makes the reviewer's workspace: a clean clone of the task branch (a pull request's head for
/// a PR task) with the context and the prompt in `.sbxm-task/`, and the reviewer's own sandbox
/// over it. Nothing has run in the sandbox yet. Returns the warning of a template it couldn't use.
/// A cloud task's goes through [`open_cloud_review`] instead: there is no host clone.
fn open_review_workspace(
    env: &TaskEnv,
    prepared: &mut Prepared,
    round: u32,
    clone: &Path,
    sandbox: &str,
    earlier: &[String],
    known_tip: Option<&str>,
) -> Result<Vec<String>> {
    if prepared.record.location == Location::Cloud {
        return open_cloud_review(env, prepared, round, sandbox, earlier);
    }
    let reviewer = &env.config.reviewer;
    let repo_git = prepared.meta.join("repo.git");
    let branch = prepared.record.branch.clone();

    // A clone left by a killed run (and its sandbox) goes first.
    let log = |line: &str| runlog::task_line(&prepared.meta, line);
    if clone.exists() {
        let _ = env.backend.remove(sandbox, Some(&log));
        remove_with_retries(clone)
            .with_context(|| format!("cannot clear {}, left by an earlier run", clone.display()))?;
    }
    // The commit the reviewer checks out: the delivered branch's tip, or the PR's fetched head
    // (decision 216).
    // The caller has just read it (issue #444: one git start less per round).
    let tip = match known_tip {
        Some(tip) => tip.to_owned(),
        None => repo::branch_tip(&repo_git, &branch)?,
    };
    let mut warnings = Vec::new();
    let plan = plan_sandbox(
        &stale_lock::Refresh {
            config_dir: env.config_dir,
            backend: env.backend,
            probe: env.probe,
            sleep: env.sleep,
            base: &prepared.record.base,
            scratch: &prepared.meta,
            disk: env.disk,
            merges_base: false,
            task: stale_lock::Task::of(&prepared.record),
        },
        &env.config.sandbox.profile,
        reviewer.harness,
        sandbox,
        &Overrides {
            cpus: env.config.sandbox.cpus,
            memory: env.config.sandbox.memory.clone(),
        },
        &prepared.meta.join("kits-review"),
        Locks::Commit {
            repo_git: &repo_git,
            commit: &tip,
        },
        (&mut warnings, &mut prepared.events),
    )
    .map_err(|e| with_resume_hint(&prepared.record, e))?;

    // `tip` above resolved the branch itself, so it exists.
    repo::clean_checkout_existing(&repo_git, &branch, clone)?;
    let info = clone.join(".git").join("info");
    fs::create_dir_all(&info)?;
    fs::write(info.join("exclude"), format!("# sbxm\n{AGENT_DIR}/\n"))?;
    let files = review_files(env, prepared, round, earlier)?;
    // The checkout is the worker's committed tree, so `.sbxm-task` may be a link it planted.
    let agent_files: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(name, text)| (*name, text.as_bytes()))
        .collect();
    repo::write_agent_files(clone, &agent_files, Existing::Replace)?;

    // The record goes first: the create takes minutes, and a kill during it must leave the name
    // that `task rm` needs to find the sandbox.
    prepared.record.reviewer = Some(reviewer_agent(env, sandbox, slashes(clone), &plan));
    record::write(&prepared.meta, &prepared.record)?;
    plan.create(env.backend, sandbox, reviewer.harness, clone, &log)?;
    Ok(warnings)
}

/// The reviewer's record entry. Its sandbox is rebuilt from the current config every round and is
/// never resumed, so it has no reconstruction settings to save (issue 118, PR 163 review M-2).
fn reviewer_agent(env: &TaskEnv, sandbox: &str, workspace: String, plan: &SandboxPlan) -> Agent {
    let reviewer = &env.config.reviewer;
    Agent {
        harness: reviewer.harness.as_str().to_owned(),
        model: reviewer.harness.model_or_default(reviewer.model.as_deref()),
        sandbox: sandbox.to_owned(),
        workspace,
        profile: None,
        cpus: None,
        memory: None,
        template: plan.template.clone(),
        run: None,
        session: None,
    }
}

/// What a review round's `.sbxm-task/` holds, as `(name, text)`: the task's source (the issue,
/// the PR's context or the spec), the rendered prompt, and every earlier round's review when there
/// is one. The prompt is also kept as `reviewer-prompt-<round>.md` in the task's folder.
fn review_files(
    env: &TaskEnv,
    prepared: &Prepared,
    round: u32,
    earlier: &[String],
) -> Result<Vec<(&'static str, String)>> {
    let (source_file, role) = match prepared.record.kind {
        Kind::Pr => ("issue.md", Role::ReviewerPr),
        Kind::Spec => ("source.md", Role::ReviewerSpec),
        Kind::Issue => ("issue.md", Role::Reviewer),
        Kind::Fix => ("issue.md", Role::ReviewerPrFix),
    };
    let issue = fs::read_to_string(prepared.meta.join(source_file)).unwrap_or_default();
    // Narrow to the commits since the last review when one is recorded, else the task's whole
    // scope (spec §5.2, issue 117): a PR task and the first review of an issue task never set
    // `last_reviewed_commit`, so both fall back to the full scope unchanged.
    let scope_base = prepared
        .record
        .last_reviewed_commit
        .clone()
        .unwrap_or_else(|| prepared.record.scope_base());
    let template = prompts::template(role, &env.config.prompts)?;
    let prompt = prompts::render(
        &template.name,
        &template.text,
        &[
            ("issue", &issue),
            ("number", &prepared.record.number.to_string()),
            ("branch", &prepared.record.branch),
            ("base", &prepared.record.base),
            ("scope_base", &scope_base),
            ("repo", &prepared.record.repo),
            ("gates_sandbox", &bullets(&env.config.gates.sandbox)),
            ("gates_host", &bullets(&env.config.gates.host)),
            ("review_path", ".sbxm-task/review.md"),
            ("previous_review_path", ".sbxm-task/previous-review.md"),
        ],
    )?;
    fs::write(
        prepared.meta.join(format!("reviewer-prompt-{round}.md")),
        &prompt,
    )?;
    let mut files = vec![(source_file, issue), ("prompt.md", prompt)];
    // A log-fix's reviewer checks the fix against the failed run's log (decision 300).
    if prepared.record.kind == Kind::Fix
        && let Ok(log) = fs::read_to_string(prepared.meta.join(pr_fix::CHECK_LOG))
    {
        files.push((pr_fix::CHECK_LOG, log));
    }
    if let Some(text) = combined_earlier_reviews(earlier) {
        files.push(("previous-review.md", text));
    }
    Ok(files)
}

/// The committer identity a reviewer's cloud clone is given: the reviewer commits nothing.
fn reviewer_identity() -> Identity {
    Identity {
        name: "sbxm".into(),
        email: "sbxm@localhost".into(),
    }
}

/// [`open_review_workspace`] for a cloud task (milestone 4 slice 5): a reviewer sandbox of its
/// own, from the reviewer profile's two kits (no templates in the cloud, decision 254), with the
/// reviewer TTL and a `reviewer` lifetime entry; the task branch goes in as a bundle made on the
/// host from `repo.git` (decision 159), cloned under `$HOME/work/<id>-review`, and the round's
/// files are copied in. A reviewer sandbox a killed run left behind is removed first.
fn open_cloud_review(
    env: &TaskEnv,
    prepared: &mut Prepared,
    round: u32,
    sandbox: &str,
    earlier: &[String],
) -> Result<Vec<String>> {
    let reviewer = &env.config.reviewer;
    let ttl = lifetime::reviewer_ttl(env.config)?;
    let global = GlobalConfig::load(env.config_dir)?;
    let overrides = shape::overrides(&env.config.sandbox, &global.resources, Location::Cloud)?;
    let mut warnings = Vec::new();
    let plan = plan_cloud_sandbox(
        env.config_dir,
        env.backend,
        &env.config.sandbox.profile,
        reviewer.harness,
        sandbox,
        &overrides,
        &prepared.meta.join("kits-review"),
        &mut warnings,
    )?;
    let files = review_files(env, prepared, round, earlier)?;
    let repo_git = prepared.meta.join("repo.git");
    let hold = Hold::of(
        &plan,
        reviewer.harness,
        env.config,
        &repo_git,
        &prepared.record,
    )?;
    // Once every input is read: the leftover goes just before its successor is made.
    if prepared.record.has_open_sandbox(sandbox) {
        release_cloud_sandbox(env, prepared, sandbox);
    }

    // The record goes first, as for a local reviewer; the clone's path is known once the sandbox
    // answers `printenv HOME`.
    prepared.record.reviewer = Some(reviewer_agent(env, sandbox, String::new(), &plan));
    record::write(&prepared.meta, &prepared.record)?;
    create_cloud_sandbox(env, prepared, &plan, sandbox, SandboxRole::Reviewer, ttl)?;

    let staging = Staged::fresh(&prepared.meta, "review-input")?;
    let mut staged = Vec::new();
    for (name, text) in &files {
        let host = staging.dir().join(name);
        fs::write(&host, text).with_context(|| format!("cannot write {}", host.display()))?;
        staged.push((host, *name));
    }
    let (id, branch, base) = (
        prepared.record.id.clone(),
        prepared.record.branch.clone(),
        prepared.record.base.clone(),
    );
    let clone = seed_cloud_clone(
        env.backend,
        &prepared.meta,
        sandbox,
        &format!("{id}-review"),
        &branch,
        &|dest| repo::bundle_for_clone(&repo_git, &branch, &base, dest),
        &reviewer_identity(),
        &staged,
        (&hold, &mut prepared.events),
    )?;
    drop(staging);
    if let Some(agent) = prepared.record.reviewer.as_mut() {
        agent.workspace = clone;
    }
    record::write(&prepared.meta, &prepared.record)?;
    Ok(warnings)
}

/// Creates one of a task's cloud sandboxes from `plan` ([`create_recorded`]: the name checked
/// free, the create recorded as started, every scoped secret, the create with `ttl`, its
/// lifetime entry), then its
/// line for the screen (decision 265). What a failure after the create leaves is removed by
/// [`release_cloud_sandbox`].
fn create_cloud_sandbox(
    env: &TaskEnv,
    prepared: &mut Prepared,
    plan: &SandboxPlan,
    sandbox: &str,
    role: SandboxRole,
    ttl: Duration,
) -> Result<()> {
    let harness = match role {
        SandboxRole::Reviewer => env.config.reviewer.harness,
        _ => env.config.worker.harness,
    };
    create_recorded(
        env.backend,
        &prepared.meta,
        &mut prepared.record,
        plan,
        sandbox,
        (harness, role),
        ttl,
        env.scoped_secrets,
        (&mut prepared.events, &mut prepared.warnings),
    )?;
    prepared
        .events
        .push(lifetime::created_line(sandbox, role, ttl));
    Ok(())
}

/// Refuses a cloud sandbox name that `sbx --cloud ls` already lists, before any secret is scoped
/// to it or its create asked for (PR 322 review M-1, round 3). Not ownership (decision 268: only
/// a create that returned is): it keeps the task's secret values off a name another caller's
/// sandbox has, and keeps a failed create's take-back of the secrets scoped to the name (the
/// cloud lists them by scope) from removing that caller's. The cloud would refuse the duplicate
/// create anyway. A name the task still owns (its removal just failed) gets its own words.
fn check_name_free(backend: &dyn SandboxBackend, task: &Record, sandbox: &str) -> Result<()> {
    let listed = backend
        .list_detailed()
        .with_context(|| format!("cannot list the cloud's sandboxes before creating {sandbox}"))?;
    if !listed.iter().any(|s| s.name == sandbox) {
        return Ok(());
    }
    if task.has_open_sandbox(sandbox) {
        bail!(
            "cloud sandbox {sandbox} is still there after its removal failed, so it can't be made \
             again; remove it with `sbx --cloud rm {sandbox} -f`, then run the command again"
        );
    }
    Err(name_taken(sandbox))
}

/// The refusal of a cloud sandbox name that exists and isn't the task's own.
fn name_taken(sandbox: &str) -> anyhow::Error {
    anyhow!(
        "cloud sandbox {sandbox} already exists and isn't one this task made; remove it with \
         `sbx --cloud rm {sandbox} -f` if it is nobody's, then run the command again"
    )
}

/// Makes one of a cloud task's sandboxes the task's own (decisions 256, 265, 268): the name must
/// be free in `sbx --cloud ls` ([`check_name_free`]), then `task.json` records the create as
/// started, then every one of `scoped_secrets` is set under it (secrets attach at create, S14
/// Q2), then the create with `ttl` is asked for, and its lifetime entry appended once it returned
/// success: only that entry makes the sandbox the task's. A run killed anywhere in between leaves
/// the started create, which every later path treats as ambiguous: it leaves that sandbox and its
/// secrets alone and refuses until `--forget-ambiguous`. A secret or the create that returned an
/// error clears it too, once the secrets set under the name are taken back (their lines and
/// warnings go to `said`): the task then owns nothing of that name, and never removes a sandbox
/// a failed create didn't make (review M-1 of slice 1). Refused before anything while an earlier
/// ambiguous create is still in the record: `task.json` holds one at a time.
#[allow(clippy::too_many_arguments)]
fn create_recorded(
    backend: &dyn SandboxBackend,
    meta: &Path,
    task: &mut Record,
    plan: &SandboxPlan,
    sandbox: &str,
    (harness, role): (Harness, SandboxRole),
    ttl: Duration,
    scoped_secrets: &[ScopedSecret],
    said: (&mut Vec<String>, &mut Vec<String>),
) -> Result<()> {
    if let Some(name) = task.ambiguous_create() {
        bail!(
            "{}",
            lifetime::ambiguous_create(
                name,
                "run `sbxm task resume` with --forget-ambiguous, or remove the task with `sbxm \
                 task rm` and --forget-ambiguous"
            )
        );
    }
    check_name_free(backend, task, sandbox)?;
    // Each change to the record below is made in memory only once it is saved (round 2, M-1):
    // the cleanup that follows an error trusts the in-memory record, and an open entry there
    // that `task.json` doesn't have would remove a sandbox the task can't prove is its own.
    record::write_change(meta, task, |t| t.create_started(sandbox, role, now()))?;
    let log = |line: &str| runlog::task_line(meta, line);
    let asked = secrets::set_all(backend, sandbox, scoped_secrets)
        .and_then(|()| plan.create_cloud(backend, sandbox, harness, ttl, &log));
    let Err(e) = asked else {
        return record::write_change(meta, task, |t| {
            t.add_sandbox(sandbox, role, Location::Cloud, now(), ttl.as_secs());
        });
    };
    if !scoped_secrets.is_empty() {
        for released in secrets::remove_all(backend, sandbox) {
            match released {
                lifetime::Released::Line(line) => said.0.push(line),
                lifetime::Released::Warning(warning) => said.1.push(warning),
            }
        }
    }
    // A create that returned an error is no ambiguous one: left in task.json, a later `task rm`
    // would refuse over a sandbox the cloud never made.
    record::write_change(meta, task, Record::create_failed).map_err(|w| {
        anyhow!(
            "{e:#}; task.json couldn't record that the create of {sandbox} failed ({w:#}), so a \
             later `sbxm task rm` would take it for an ambiguous one and need --forget-ambiguous"
        )
    })?;
    Err(e)
}

/// Removes one of a cloud task's sandboxes, its lifetime entry stamped, then the secrets scoped
/// to it (slice 3's retried removal, then slice 4's), whatever went before: never fails, and what
/// it has to say goes to `prepared.events` (a line) and `prepared.warnings`.
fn release_cloud_sandbox(env: &TaskEnv, prepared: &mut Prepared, sandbox: &str) {
    let stopped = lifetime::release(
        env.backend,
        &prepared.meta,
        &mut prepared.record,
        sandbox,
        env.sleep,
        env.scoped_secrets,
    );
    said(prepared, stopped);
}

/// The task stops (ready, or for any reason): its cloud worker sandbox goes now (P5 (d),
/// decision 263), then its scoped secrets; nothing for a local task.
/// [`stop_cloud_worker`], except for a task held before its review (issue 727): its cloud worker
/// sandbox is only stopped, and kept for its release; one gone by then is made again from the
/// saved branch, as `task resume` makes it. On `sbx` 0.55.2 a stopped cloud sandbox's TTL is
/// paused, so it never expires, and the task's log says so (milestone 6, P3).
pub(super) fn stop_or_keep_cloud_worker(env: &TaskEnv, prepared: &mut Prepared) {
    if super::hold::waiting(&prepared.record).is_none() {
        return stop_cloud_worker(env, prepared);
    }
    let Some(sandbox) = prepared.record.worker.as_ref().map(|w| w.sandbox.clone()) else {
        return;
    };
    if prepared.record.location != Location::Cloud || !prepared.record.has_open_sandbox(&sandbox) {
        return;
    }
    match env.backend.stop(&sandbox) {
        Ok(()) => prepared.events.push(format!(
            "{}: its cloud sandbox {sandbox} is stopped and kept while it is held; a stopped \
             cloud sandbox never expires: its release or `sbxm task rm` removes it",
            prepared.record.id
        )),
        Err(e) => prepared.warnings.push(format!(
            "could not stop cloud sandbox {sandbox} while {} is held: {e:#}",
            prepared.record.id
        )),
    }
}

pub(super) fn stop_cloud_worker(env: &TaskEnv, prepared: &mut Prepared) {
    let stopped = lifetime::release_worker(
        env.backend,
        &prepared.meta,
        &mut prepared.record,
        env.sleep,
        env.scoped_secrets,
    );
    said(prepared, stopped);
}

fn said(prepared: &mut Prepared, stopped: lifetime::Stopped) {
    for said in stopped.all() {
        match said {
            lifetime::Released::Line(line) => prepared.events.push(line.clone()),
            lifetime::Released::Warning(warning) => prepared.warnings.push(warning.clone()),
        }
    }
}

/// The base of the range a review round's prompt gives the reviewer ([`review_files`]'s
/// `scope_base`), resolved to a full commit in `repo_git`: the last reviewed commit for a narrow
/// round, else where the task's own commits start.
fn review_scope_base(prepared: &Prepared, repo_git: &Path) -> Result<String> {
    let rev = prepared
        .record
        .last_reviewed_commit
        .clone()
        .unwrap_or_else(|| prepared.record.rewrite_start());
    repo::resolve_commit(repo_git, &rev)
        .with_context(|| format!("cannot resolve {rev}, the base of the review's Scope line"))
}

/// Runs the reviewer in its (already open) sandbox, saves its transcript, and reads and saves what
/// it wrote: `review-<round>.md` (and `review.md` when its first line has the count), with sbxm's
/// own `Scope:` line from the round's base to `tip` ([`review::with_scope`], issue 565). The
/// must-fix claims, repeats and findings are [`ReviewOutcome`]'s, as is the risk level (decision
/// 176): the reviewer's own `Risk:` line (`Level::Unknown`, with a warning, when it is missing or
/// unparseable), raised to the path-rule floor computed from the task's own changed paths, but
/// never lowered.
#[allow(clippy::too_many_arguments)]
fn run_review_agent(
    env: &TaskEnv,
    prepared: &mut Prepared,
    round: u32,
    clone: &Path,
    sandbox: &str,
    earlier: &[String],
    tip: Option<&str>,
    resume: &str,
) -> Result<ReviewOutcome> {
    let reviewer = &env.config.reviewer;
    // Here, where every review's reviewer runs (an issue's, a spec's, a PR's), so none waits
    // behind a provider's quota unseen (issue 757, decision 371). Taken before anything else of
    // the review is read or written, given back right after the reviewer's run.
    let review_slot = take_review_slot(env, &prepared.record, resume)?;
    // Here, where every review's reviewer runs (an issue's, a spec's, a PR's), so none is silent.
    (env.progress)(&format!(
        "{}: review round {round} started ({})",
        prepared.record.id,
        started_by(reviewer.harness.as_str(), reviewer.model.as_deref())
    ));
    // Listed again here for `tip`, the commit under review, as a fix round may have added commits
    // since `check_reviewer` did; kept from it only when it listed them for that very commit
    // (issue #444). A git error must stop the review, never drop the floor.
    let repo_git = prepared.meta.join("repo.git");
    let kept = match (tip, &prepared.collected) {
        (Some(tip), Some(Collected { tip: at, paths })) if at == tip => paths.clone(),
        _ => None,
    };
    let changed_paths = match (kept, tip) {
        (Some(paths), _) => Ok(paths),
        (None, Some(tip)) => prepared.record.changed_paths_at(&repo_git, tip),
        (None, None) => prepared.record.changed_paths(&repo_git),
    }
    .context("cannot list the task's changed paths for the risk floor")?;
    // The range the prompt gave the reviewer, as full commits: sbxm writes the review's Scope
    // line from it (issue 565), so it is resolved before the reviewer runs.
    let scope = match tip {
        Some(tip) => Some((review_scope_base(prepared, &repo_git)?, tip)),
        None => None,
    };
    let started = Instant::now();
    let workdir = reviewer_clone(prepared, clone);
    let result = headless::run(
        env.backend,
        sandbox,
        &workdir,
        reviewer.harness,
        AGENT_PROMPT,
        &HeadlessOpts {
            model: reviewer.model.clone(),
            // A review is worth the model's best effort (Codex defaults to a low one).
            high_effort: true,
            budget_usd: None,
            is_git_repo: true,
            resume: None,
        },
        reviewer.time_limit,
    )
    .with_context(|| format!("cannot run the reviewer in {sandbox}"));
    // The provider's quota is spent by now, whatever the run found.
    drop(review_slot);
    let result = result?;

    let transcripts = prepared.meta.join("transcripts");
    fs::create_dir_all(&transcripts)?;
    fs::write(
        transcripts.join(format!("review-{round}.jsonl")),
        &result.transcript,
    )?;
    if let Some(agent) = prepared.record.reviewer.as_mut() {
        agent.run = Some(RunInfo {
            status: run_label(&result.status),
            usage: usage_json(&result.usage),
            duration_s: started.elapsed().as_secs(),
        });
    }
    record_run(prepared, SandboxRole::Reviewer, round, &result, started);
    match &result.status {
        RunStatus::Completed => {}
        RunStatus::TimedOut => bail!(
            "the reviewer hit its time limit ({}s), so its review isn't used",
            reviewer.time_limit.as_secs()
        ),
        RunStatus::Failed(why) if says_harness_signed_out(why) => {
            return Err(HarnessSignedOut(harness_sign_in_lapsed(
                "the reviewer",
                reviewer.harness,
                &env.config.sandbox.profile,
                &prepared.record,
                why,
            ))
            .into());
        }
        RunStatus::Failed(why) => bail!("the reviewer failed ({why}), so its review isn't used"),
    }

    let read = match prepared.record.location {
        Location::Local => repo::read_agent_file(clone, "review.md", REVIEW_CAP),
        // Copied out into a fresh staging folder and read there with the same checks (slice 1).
        Location::Cloud => {
            let ws = workdir.to_string_lossy().into_owned();
            copy_out_staged(env.backend, &prepared.meta, sandbox, &ws, "review.md")
                .and_then(|staged| repo::read_agent_file(staged.dir(), "review.md", REVIEW_CAP))
        }
    };
    let text = match read? {
        AgentFile::Text(text) => text,
        AgentFile::Missing => bail!("the reviewer wrote no review.md"),
        AgentFile::TooLarge(_) => {
            bail!("the reviewer's review.md is larger than 1 MiB, so it isn't used")
        }
    };
    let text = match scope {
        Some((base, tip)) => review::with_scope(&text, &base, tip),
        None => text,
    };
    let model = reviewer.harness.model_or_default(reviewer.model.as_deref());
    let saved = review::with_header(reviewer.harness.as_str(), model.as_deref(), &text);
    fs::write(prepared.meta.join(format!("review-{round}.md")), &saved)?;
    let Some(must_fix) = review::must_fix_count(&text) else {
        bail!(
            "the reviewer's review.md doesn't start with 'Must-fix findings: <count>', so it isn't \
             used; read it in review-{round}.md"
        );
    };
    if !review::count_matches(must_fix, &text) {
        let listed = review::must_fix_findings(&text, round).len();
        bail!(
            "the reviewer's review.md says {must_fix} must-fix finding(s) but lists {listed} as \
             '### <id> - <title>' under '## Must fix', so it isn't used; read it in \
             review-{round}.md"
        );
    }
    fs::write(prepared.meta.join("review.md"), &saved)?;
    let earlier_refs: Vec<&str> = earlier.iter().map(String::as_str).collect();
    let repeat = review::repeats_a_must_fix_finding(&text, &earlier_refs);
    let warnings = review::invalid_repeat_claims(&text, &earlier_refs);
    let full = prepared.record.last_reviewed_commit.is_none();
    let earlier_open = match &prepared.record.open_findings {
        Some(open) => open.clone(),
        // A record from before the list: rebuilt from the saved reviews, never taken as empty.
        None => review::open_from_task_dir(&prepared.meta, round.saturating_sub(1)),
    };
    let open = review::open_after(Some(&earlier_open), &text, round, full);

    let (floor_level, floor_reasons) = risk::floor(&changed_paths, &env.config.risk);
    let (risk_level, risk_reasons) = match review::risk_level(&text) {
        Some(level) => {
            let mut reasons = review::risk_reasons(&text);
            let combined = level.max(floor_level);
            if combined > level {
                reasons.extend(floor_reasons);
            }
            (combined, reasons)
        }
        // Recorded as `Level::Unknown`, never silently `low` (decision 176(e)); `print_review`
        // and `run_pr` warn about it on their own, separately from a `Repeat of:` warning, so
        // this never changes `warnings`'s count for a review that has neither.
        None => (risk::Level::Unknown, review::risk_reasons(&text)),
    };
    Ok(ReviewOutcome {
        must_fix,
        repeat,
        warnings,
        open,
        risk: risk_level,
        risk_reasons,
        not_run: review::not_run(&text),
    })
}
