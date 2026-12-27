//! `sbxm task run (--issue N | --spec FILE)` (spec §4, decision 158): `start` then `review` for
//! one task, and then it stops; `finish` publishes, so it stays a deliberate command of its own.
//! Gates that fail after the worker don't stop it: the review reruns them (decision 180).

use crate::settings::Dirs;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};

use super::task_review;
use super::task_start::{self, Restart};
use crate::backend::{Location, SandboxBackend};
use crate::config::GlobalConfig;
use crate::disk;
use crate::github::GitHubBackend;
use crate::harness::Harness;
use crate::run::config::{check_model_flag, headless_harness, parse_duration};
use crate::slot;
use crate::task::config::{Sink, TaskConfig};
use crate::task::finish;
use crate::task::fixes;
use crate::task::gates::HostRunner;
use crate::task::next;
use crate::task::outcome;
use crate::task::pipeline;
use crate::task::record::{self, ProcessProbe};
use crate::task::repo::Identity;

/// The flags `start` and `review` share, and each one's own.
pub struct Options {
    /// The target repo's root, where `sbxm-task.toml` is.
    pub repo_root: PathBuf,
    pub issue: u32,
    pub worker_harness: Option<Harness>,
    pub worker_model: Option<String>,
    pub reviewer_harness: Option<Harness>,
    pub reviewer_model: Option<String>,
    /// The worker's time limit, also for the fix round.
    pub time_limit: Option<String>,
    pub reviewer_time_limit: Option<String>,
    pub profile: Option<String>,
    pub base: Option<String>,
    pub repo: Option<String>,
    /// For tests: what `repo.git` is cloned from.
    pub clone_source: Option<String>,
    /// For tests: the committer identity.
    pub identity: Option<Identity>,
    /// The free-space check of the sandbox drive before a sandbox is created (decision 194).
    pub disk: disk::Guard,
    /// `--cloud` or `--local`; `None` leaves it to `[sandbox] location` (P14).
    pub location: Option<Location>,
}

/// How often the check before the review reads the drive again while it is under
/// `min_free_disk`, and for how long at most (issue 389).
const DISK_WAIT_STEP: Duration = Duration::from_secs(5);
const DISK_WAIT_MAX: Duration = Duration::from_secs(60);

/// The drive can fill up while the worker runs, so it is checked again before the reviewer's
/// sandbox (decision 194). The space the worker's just-removed sandbox used can take a moment to
/// come back (issue 389), so a drive under `min_free_disk` is read again every
/// [`DISK_WAIT_STEP`] for up to [`DISK_WAIT_MAX`], saying so once, before refusing. A refusal
/// names `task review`, which goes on from here: `task run` would not pick the task up again.
/// Returns the guard to hand the review, which has nothing left to check: its own refusal would
/// name no way to continue.
fn review_has_room(
    config_dir: &Dirs,
    guard: &disk::Guard,
    flag: &str,
    warn: &mut dyn Write,
) -> Result<disk::Guard> {
    wait_for_room(config_dir, guard, warn).with_context(|| {
        format!(
            "the worker is done but its review was not started; continue with `sbxm task review \
             {flag}`"
        )
    })?;
    Ok(disk::Guard {
        ignore: true,
        ..guard.clone()
    })
}

fn wait_for_room(config_dir: &Dirs, guard: &disk::Guard, warn: &mut dyn Write) -> Result<()> {
    let config = GlobalConfig::load(config_dir)?;
    let mut waited = Duration::ZERO;
    while let Some((dir, free)) = disk::shortfall(&config, guard) {
        if waited >= DISK_WAIT_MAX {
            return Err(disk::refusal(&config, config_dir, &dir, free));
        }
        if waited.is_zero() {
            writeln!(
                warn,
                "waiting for disk space: {} free on {}, need {}",
                disk::gib(free),
                disk::describe(&dir),
                disk::gib(config.min_free_disk)
            )?;
        }
        (guard.sleep)(DISK_WAIT_STEP);
        waited += DISK_WAIT_STEP;
    }
    Ok(())
}

/// The machine's sandbox slot for a command whose sandboxes run at `location` (decision 304). A
/// cloud one's steps take its cloud slot once their own inputs are checked (issue 599), and the
/// caller's [`slot::Hold`] keeps it to the end.
fn take_slot(
    config_dir: &Dirs,
    guard: &disk::Guard,
    location: Location,
    task: Option<String>,
    warn: &mut dyn Write,
) -> Result<slot::Slot> {
    match location {
        Location::Local => slot::take(
            &GlobalConfig::load(config_dir)?,
            &guard.slot,
            task.as_deref(),
            warn,
        ),
        Location::Cloud => Ok(slot::Slot::none()),
    }
}

/// Drops the `next:` hint of a step that isn't the last one, passing every other line on as soon
/// as it is whole (issue 538): `task run`'s start lines reach the screen, and so `run.log`, when
/// printed, not once the start is over.
struct WithoutNext<'a> {
    inner: &'a mut dyn Write,
    line: Vec<u8>,
}

impl<'a> WithoutNext<'a> {
    fn new(inner: &'a mut dyn Write) -> Self {
        Self {
            inner,
            line: Vec::new(),
        }
    }

    fn pass(&mut self, line: &[u8]) -> std::io::Result<()> {
        if String::from_utf8_lossy(line)
            .trim_start()
            .starts_with("next:")
        {
            return Ok(());
        }
        self.inner.write_all(line)
    }

    /// Passes on a last line that had no newline, with one.
    fn finish(mut self) -> std::io::Result<()> {
        let mut rest = std::mem::take(&mut self.line);
        if rest.is_empty() {
            return Ok(());
        }
        rest.push(b'\n');
        self.pass(&rest)
    }
}

impl Write for WithoutNext<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        for &byte in buf {
            self.line.push(byte);
            if byte == b'\n' {
                let line = std::mem::take(&mut self.line);
                self.pass(&line)?;
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// Passes each line on once: `start` and `review` both say the config's warnings.
struct Once<'a> {
    inner: &'a mut dyn Write,
    seen: Vec<Vec<u8>>,
    line: Vec<u8>,
}

impl Write for Once<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        for &byte in buf {
            self.line.push(byte);
            if byte == b'\n' {
                let line = std::mem::take(&mut self.line);
                if !self.seen.contains(&line) {
                    self.inner.write_all(&line)?;
                    self.seen.push(line);
                }
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

#[allow(clippy::too_many_arguments)]
pub fn run(
    config_dir: &Dirs,
    opts: &Options,
    restart: Option<&Restart>,
    backend: &dyn SandboxBackend,
    github: &dyn GitHubBackend,
    probe: &dyn ProcessProbe,
    host: &dyn HostRunner,
    out: &mut dyn Write,
    warn: &mut dyn Write,
) -> Result<()> {
    // Its outcome as it ends (decision 321(2)), for the loop that started it or anyone after.
    outcome::recorded(out, warn, |recorder, out, warn| {
        recorder.at_config(config_dir, &format!("issue-{}", opts.issue))?;
        run_unrecorded(
            config_dir, opts, restart, backend, github, probe, host, out, warn,
        )
    })
}

#[allow(clippy::too_many_arguments)]
fn run_unrecorded(
    config_dir: &Dirs,
    opts: &Options,
    restart: Option<&Restart>,
    backend: &dyn SandboxBackend,
    github: &dyn GitHubBackend,
    probe: &dyn ProcessProbe,
    host: &dyn HostRunner,
    out: &mut dyn Write,
    warn: &mut dyn Write,
) -> Result<()> {
    let target = Target::Issue(opts.issue);
    if restart.is_none() {
        return run_issue(
            config_dir, opts, None, backend, github, probe, host, out, warn,
        )
        .map_err(|e| sign_in_goes_on(config_dir, &target, false, e));
    }
    // As in `task_start::run_with`: a restart's screen output can't stop it on the way.
    let (mut out, mut warn) = (finish::Unfailing::new(out), finish::Unfailing::new(warn));
    let result = run_issue(
        config_dir, opts, restart, backend, github, probe, host, &mut out, &mut warn,
    );
    finish::after_output(result, [out.into_error(), warn.into_error()])
        .map_err(|e| sign_in_goes_on(config_dir, &target, true, e))
}

/// The command that goes on with `target` once `sbx` is signed in again (issue 445): `task resume`
/// for a task that exists, else the same `task run` again, since nothing was created.
fn goes_on(config_dir: &Dirs, target: &Target, restart: bool) -> String {
    let flag = target.flag();
    if restart {
        format!("sbxm task run --restart {flag}")
    } else if read_record(config_dir, target).is_some() {
        format!("sbxm task resume {flag}")
    } else {
        format!("sbxm task run {flag}")
    }
}

/// A [`pipeline::NotSignedIn`] stop that names no next command yet names `target`'s.
fn sign_in_goes_on(
    config_dir: &Dirs,
    target: &Target,
    restart: bool,
    e: anyhow::Error,
) -> anyhow::Error {
    match e.downcast_ref::<pipeline::NotSignedIn>() {
        Some(stop) if stop.then.is_empty() => {
            stop.then(vec![goes_on(config_dir, target, restart)]).into()
        }
        _ => e,
    }
}

#[allow(clippy::too_many_arguments)]
fn run_issue(
    config_dir: &Dirs,
    opts: &Options,
    restart: Option<&Restart>,
    backend: &dyn SandboxBackend,
    github: &dyn GitHubBackend,
    probe: &dyn ProcessProbe,
    host: &dyn HostRunner,
    out: &mut dyn Write,
    warn: &mut dyn Write,
) -> Result<()> {
    // The review's flags are checked now, not after the worker has spent its time.
    if let Some(harness) = opts.reviewer_harness {
        headless_harness("--reviewer-harness", harness.as_str()).map_err(|e| anyhow!(e))?;
    }
    if let Some(model) = &opts.reviewer_model {
        check_model_flag("--reviewer-model", model).map_err(|e| anyhow!(e))?;
    }
    if let Some(model) = &opts.worker_model {
        check_model_flag("--worker-model", model).map_err(|e| anyhow!(e))?;
    }

    // The reviewer's secret and profile are checked now too: a missing one must not be found only
    // after the worker has spent its time (spec §5.2). The effective config is the one both
    // phases will build from their flags.
    // The location is resolved once, here, and handed to the start as it is, so `--local` over
    // a cloud `[sandbox] location` holds for the whole command (P14).
    let location = {
        let mut config = TaskConfig::load(&opts.repo_root)?;
        let location =
            pipeline::location_here(&GlobalConfig::load(config_dir)?, opts.location, &config)?;
        if let Some(harness) = opts.worker_harness {
            let harness =
                headless_harness("--worker-harness", harness.as_str()).map_err(|e| anyhow!(e))?;
            config.set_worker_harness(harness);
        }
        if let Some(harness) = opts.reviewer_harness {
            let harness =
                headless_harness("--reviewer-harness", harness.as_str()).map_err(|e| anyhow!(e))?;
            config.set_reviewer_harness(harness);
        }
        // The reviewer's limit is part of both TTLs the cloud preflight checks (decision 263).
        if let Some(limit) = &opts.reviewer_time_limit {
            config.reviewer.time_limit =
                parse_duration("--reviewer-time-limit", limit).map_err(|e| anyhow!(e))?;
        }
        if let Some(profile) = &opts.profile {
            config.sandbox.profile = profile.clone();
        }
        // A cloud sandbox doesn't use the drive of `sbx`'s local sandbox state (P11, decision
        // 262(h)).
        if location == Location::Local {
            disk::require(&GlobalConfig::load(config_dir)?, config_dir, &opts.disk)?;
        }
        // Before the slot (decision 304(2)): waiting cannot make a deferred feature usable.
        pipeline::check_on_sbx(config_dir, &config, backend.located(location))?;
        // At the cloud, the cloud preflight for the reviewer's sandboxes too (decision 261).
        pipeline::check_reviewer_inputs(config_dir, backend.located(location), &config, location)?;
        location
    };
    // The machine's slot is held through the worker and the review (decision 304, issue 599).
    let _hold = slot::hold();
    let _slot = take_slot(
        config_dir,
        &opts.disk,
        location,
        Some(format!("issue-{}", opts.issue)),
        warn,
    )?;

    let start = task_start::Options {
        repo_root: opts.repo_root.clone(),
        issues: vec![opts.issue],
        workers: None,
        worker_harness: opts.worker_harness,
        worker_model: opts.worker_model.clone(),
        time_limit: opts.time_limit.clone(),
        reviewer_harness: opts.reviewer_harness,
        reviewer_time_limit: opts.reviewer_time_limit.clone(),
        profile: opts.profile.clone(),
        base: opts.base.clone(),
        repo: opts.repo.clone(),
        clone_source: opts.clone_source.clone(),
        identity: opts.identity.clone(),
        disk: opts.disk.clone(),
        location: Some(location),
    };
    let mut warn = Once {
        inner: warn,
        seen: Vec::new(),
        line: Vec::new(),
    };
    let mut started = WithoutNext::new(out);
    let result = task_start::run_with(
        config_dir,
        &start,
        restart,
        backend,
        github,
        probe,
        &mut started,
        &mut warn,
    );
    started.finish()?;
    // Gates that failed after the worker go on to the review, which reruns them and gives a
    // failure to a fix round (decision 180); every other failure stops here.
    if let Err(e) = result
        && !e.is::<task_start::GatesFailed>()
    {
        return Err(e);
    }

    let disk = match location {
        Location::Local => review_has_room(
            config_dir,
            &opts.disk,
            &format!("--issue {}", opts.issue),
            &mut warn,
        )?,
        Location::Cloud => opts.disk.clone(),
    };
    task_review::run(
        config_dir,
        &task_review::Options {
            repo_root: opts.repo_root.clone(),
            target: task_review::Target::Issue(opts.issue),
            repo: opts.repo.clone(),
            base: opts.base.clone(),
            clone_source: opts.clone_source.clone(),
            reviewer_harness: opts.reviewer_harness,
            reviewer_model: opts.reviewer_model.clone(),
            reviewer_time_limit: opts.reviewer_time_limit.clone(),
            time_limit: opts.time_limit.clone(),
            profile: opts.profile.clone(),
            resolved_spec_id: None,
            force: false,
            disk,
            // A task that exists runs where its record says (decision 253).
            location: None,
            identity: opts.identity.clone(),
        },
        backend,
        github,
        probe,
        host,
        out,
        &mut warn,
    )
}

/// `task run --spec <FILE>` (decision 174(d), issue 194): `start --spec` then `review --spec` for
/// one spec task, stopping at `ready`. No GitHub call is made anywhere in this path.
pub struct SpecOptions {
    /// The target repo's root, where `sbxm-task.toml` is.
    pub repo_root: PathBuf,
    pub spec: PathBuf,
    pub worker_harness: Option<Harness>,
    pub worker_model: Option<String>,
    pub reviewer_harness: Option<Harness>,
    pub reviewer_model: Option<String>,
    /// The worker's time limit, also for the fix round.
    pub time_limit: Option<String>,
    pub reviewer_time_limit: Option<String>,
    pub profile: Option<String>,
    pub base: Option<String>,
    pub repo: Option<String>,
    /// For tests: what `repo.git` is cloned from.
    pub clone_source: Option<String>,
    /// For tests: the committer identity.
    pub identity: Option<Identity>,
    /// The free-space check of the sandbox drive before a sandbox is created (decision 194).
    pub disk: disk::Guard,
    /// `--cloud` or `--local`; `None` leaves it to `[sandbox] location` (P14).
    pub location: Option<Location>,
}

/// Sets the spec task of `spec` aside, if one exists, instead of deleting it (decision 185): the
/// caller decides, once it knows whether the new one's preparation completed, whether to put it
/// back or delete it for good. Everything is checked and shown before it is moved: no leftover
/// from an earlier, unsettled `--restart` ([`finish::check_no_leftover`]), and a finished result
/// that lives only in the task's `repo.git` (not yet fetched into `repo_root`, decision 178) is
/// protected the same way `task rm --spec` protects it, since `--restart` has no `--force` of its
/// own; fetch the result first, or run `sbxm task rm --spec FILE --force` before restarting.
fn discard_existing_spec(
    config_dir: &Dirs,
    repo_root: &Path,
    spec: &Path,
    restart: &Restart,
    backend: &dyn SandboxBackend,
    probe: &dyn ProcessProbe,
    out: &mut dyn Write,
) -> Result<Option<finish::SetAside>> {
    let base_dir = GlobalConfig::load(config_dir)?.base_dir;
    let (id, _) = record::spec_id(spec)?;
    finish::check_no_leftover(&base_dir, &id)?;
    if !finish::exists(&base_dir, &id) {
        return Ok(None);
    }
    // Its sandboxes are removed where its record says they are (milestone 4 slice 6). The
    // result is checked under the task's lock (issue 58), once it is planned.
    let aside = finish::set_aside_with_sleep(
        &base_dir,
        &id,
        restart.yes,
        backend,
        probe,
        restart.confirm,
        out,
        &std::thread::sleep,
        &|| finish::check_spec_result_fetched(&base_dir, &id, repo_root),
    )?;
    Ok(Some(aside))
}

/// [`run_spec`], optionally discarding an existing spec task first (`--restart`, as for `--issue`).
#[allow(clippy::too_many_arguments)]
pub fn run_spec(
    config_dir: &Dirs,
    opts: &SpecOptions,
    restart: Option<&Restart>,
    backend: &dyn SandboxBackend,
    github: &dyn GitHubBackend,
    probe: &dyn ProcessProbe,
    host: &dyn HostRunner,
    out: &mut dyn Write,
    warn: &mut dyn Write,
) -> Result<()> {
    outcome::recorded(out, warn, |recorder, out, warn| {
        if let Ok((id, _)) = record::spec_id(&opts.spec) {
            recorder.at_config(config_dir, &id)?;
        }
        run_spec_unrecorded(
            config_dir, opts, restart, backend, github, probe, host, out, warn,
        )
    })
}

#[allow(clippy::too_many_arguments)]
fn run_spec_unrecorded(
    config_dir: &Dirs,
    opts: &SpecOptions,
    restart: Option<&Restart>,
    backend: &dyn SandboxBackend,
    github: &dyn GitHubBackend,
    probe: &dyn ProcessProbe,
    host: &dyn HostRunner,
    out: &mut dyn Write,
    warn: &mut dyn Write,
) -> Result<()> {
    let target = Target::Spec(opts.spec.clone());
    if restart.is_none() {
        return run_spec_task(
            config_dir, opts, None, backend, github, probe, host, out, warn,
        )
        .map_err(|e| sign_in_goes_on(config_dir, &target, false, e));
    }
    // As in `task_start::run_with`: a restart's screen output can't stop it on the way.
    let (mut out, mut warn) = (finish::Unfailing::new(out), finish::Unfailing::new(warn));
    let result = run_spec_task(
        config_dir, opts, restart, backend, github, probe, host, &mut out, &mut warn,
    );
    finish::after_output(result, [out.into_error(), warn.into_error()])
        .map_err(|e| sign_in_goes_on(config_dir, &target, true, e))
}

#[allow(clippy::too_many_arguments)]
fn run_spec_task(
    config_dir: &Dirs,
    opts: &SpecOptions,
    restart: Option<&Restart>,
    backend: &dyn SandboxBackend,
    github: &dyn GitHubBackend,
    probe: &dyn ProcessProbe,
    host: &dyn HostRunner,
    out: &mut dyn Write,
    warn: &mut dyn Write,
) -> Result<()> {
    // The review's flags are checked now, not after the worker has spent its time.
    if let Some(harness) = opts.reviewer_harness {
        headless_harness("--reviewer-harness", harness.as_str()).map_err(|e| anyhow!(e))?;
    }
    if let Some(model) = &opts.reviewer_model {
        check_model_flag("--reviewer-model", model).map_err(|e| anyhow!(e))?;
    }
    if let Some(model) = &opts.worker_model {
        check_model_flag("--worker-model", model).map_err(|e| anyhow!(e))?;
    }

    // As for `--issue`: the reviewer's secret and profile are checked now too, before the worker
    // has spent its time (spec §5.2).
    let location = {
        let mut config = TaskConfig::load(&opts.repo_root)?;
        let location =
            pipeline::location_here(&GlobalConfig::load(config_dir)?, opts.location, &config)?;
        if let Some(harness) = opts.worker_harness {
            let harness =
                headless_harness("--worker-harness", harness.as_str()).map_err(|e| anyhow!(e))?;
            config.set_worker_harness(harness);
        }
        if let Some(harness) = opts.reviewer_harness {
            let harness =
                headless_harness("--reviewer-harness", harness.as_str()).map_err(|e| anyhow!(e))?;
            config.set_reviewer_harness(harness);
        }
        // The reviewer's limit is part of both TTLs the cloud preflight checks (decision 263).
        if let Some(limit) = &opts.reviewer_time_limit {
            config.reviewer.time_limit =
                parse_duration("--reviewer-time-limit", limit).map_err(|e| anyhow!(e))?;
        }
        if let Some(profile) = &opts.profile {
            config.sandbox.profile = profile.clone();
        }
        // A cloud sandbox doesn't use the drive of `sbx`'s local sandbox state (P11, decision
        // 262(h)).
        if location == Location::Local {
            disk::require(&GlobalConfig::load(config_dir)?, config_dir, &opts.disk)?;
        }
        // Before the slot (decision 304(2)): waiting cannot make a deferred feature usable.
        pipeline::check_on_sbx(config_dir, &config, backend.located(location))?;
        // At the cloud, the cloud preflight for the reviewer's sandboxes too (decision 261).
        pipeline::check_reviewer_inputs(config_dir, backend.located(location), &config, location)?;
        location
    };
    // As for `--issue`: held through the worker and the review (decision 304).
    let _slot = take_slot(
        config_dir,
        &opts.disk,
        location,
        record::spec_id(&opts.spec).ok().map(|(id, _)| id),
        warn,
    )?;

    let start = task_start::SpecOptions {
        repo_root: opts.repo_root.clone(),
        spec: opts.spec.clone(),
        worker_harness: opts.worker_harness,
        worker_model: opts.worker_model.clone(),
        time_limit: opts.time_limit.clone(),
        reviewer_harness: opts.reviewer_harness,
        reviewer_time_limit: opts.reviewer_time_limit.clone(),
        profile: opts.profile.clone(),
        base: opts.base.clone(),
        repo: opts.repo.clone(),
        clone_source: opts.clone_source.clone(),
        identity: opts.identity.clone(),
        disk: opts.disk.clone(),
        location: Some(location),
    };
    // The same preflight `task_start::run_spec` itself runs, so a bad --time-limit, repo,
    // identity, base or spec file is caught here too: `--restart`'s discard below must not cost
    // the old task its result over an input that was always going to be rejected (issue #194
    // review finding M-1).
    let mut resolved =
        task_start::resolve_spec_start(&GlobalConfig::load(config_dir)?, &start, github)?;
    // The worker's secret, checked the same way the reviewer's already is above, before anything
    // is discarded: a missing one must not be found only after the old task is gone (issue #194
    // review finding M-2).
    let located = backend.located(location);
    pipeline::check_worker_inputs(config_dir, located, &resolved.config, location)?;
    // Every input checked, before `--restart` discards anything: a cloud run's cloud slot, held
    // through the worker and the review (issue 599).
    let _cloud_slot = match location {
        Location::Local => slot::Slot::none(),
        Location::Cloud => pipeline::take_cloud_slot_checked(
            config_dir,
            located,
            &resolved.config,
            pipeline::Makes {
                worker: true,
                reviewer: false,
            },
            &opts.disk,
            Some(&resolved.id),
            warn,
        )?,
    };

    let mut aside: Option<finish::SetAside> = None;
    if let Some(restart) = restart {
        aside = discard_existing_spec(
            config_dir,
            &opts.repo_root,
            &opts.spec,
            restart,
            backend,
            probe,
            out,
        )?;
        if let Some(aside) = &aside {
            // The resolution above was the preflight only. The spec file could have changed or
            // vanished while the confirmation prompt was pending, so it is resolved again and the
            // start fails here if it no longer names the same task (decision 184): a task started
            // under the old id would be one `task finish|resume|rm --spec FILE` cannot address.
            // Either way the old task, set aside rather than deleted (decision 185), is put back:
            // its preparation never got far enough to need it gone for good.
            let discarded = resolved.id.clone();
            let refreshed = GlobalConfig::load(config_dir)
                .and_then(|g| task_start::resolve_spec_start(&g, &start, github))
                .context("the old task was discarded, but the new one could not be started")
                .and_then(|fresh| {
                    if fresh.id == discarded {
                        Ok(fresh)
                    } else {
                        Err(anyhow!(
                            "the old task was discarded, but the new one could not be started: \
                             {} now names another task ({}, was {discarded})",
                            opts.spec.display(),
                            fresh.id
                        ))
                    }
                });
            match refreshed {
                Ok(fresh) => resolved = fresh,
                Err(e) => return Err(finish::restore_after_failed_start(aside, e)),
            }
        }
    }
    // The composed review below opens the task this snapshot starts, not one whose id is derived
    // from `opts.spec` again.
    let spec_id = resolved.id.clone();

    let mut warn = Once {
        inner: warn,
        seen: Vec::new(),
        line: Vec::new(),
    };
    // Settled the moment the new task's preparation succeeds (decision 185(b)), before its worker
    // runs: `aside_cell` still holds it only if preparation itself fails, which is the only case
    // `run_spec_from` can return without ever calling `on_prepared`.
    let aside_cell = std::cell::RefCell::new(aside);
    let settle_warning = std::cell::RefCell::new(None);
    let on_prepared = |_id: &str| {
        let Some(aside) = aside_cell.borrow_mut().take() else {
            return;
        };
        if let Err(e) = aside.settle() {
            *settle_warning.borrow_mut() = Some(format!(
                "the old task's set-aside copy at {} could not be deleted: {e:#}",
                aside.folder().display()
            ));
        }
    };
    let mut started = WithoutNext::new(out);
    let result = task_start::run_spec_from(
        config_dir,
        &start,
        resolved,
        backend,
        github,
        probe,
        &mut started,
        &mut warn,
        &on_prepared,
        &std::thread::sleep,
        // Empty in production while P8 (a) holds (slice 4).
        &[],
    );
    started.finish()?;

    if let Some(warning) = settle_warning.into_inner() {
        writeln!(warn, "warning: {warning}")?;
    }
    // Still holding its `SetAside` means preparation itself failed (the only way `run_spec_from`
    // can return without `on_prepared` ever running), so the old task goes back; a later worker
    // or gate failure never reaches here, since `on_prepared` already settled it for good.
    if let Some(aside) = aside_cell.into_inner() {
        let start_failed = match &result {
            Err(e) => anyhow!("{e:#}"),
            Ok(()) => unreachable!("preparation failed, so run_spec_from cannot have succeeded"),
        };
        return Err(finish::restore_after_failed_start(&aside, start_failed));
    }

    // Gates that failed after the worker go on to the review, which reruns them and gives a
    // failure to a fix round (decision 180); every other failure stops here.
    if let Err(e) = result
        && !e.is::<task_start::GatesFailed>()
    {
        return Err(e);
    }

    let disk = match location {
        Location::Local => review_has_room(
            config_dir,
            &opts.disk,
            &task_start::spec_flag(&opts.spec),
            &mut warn,
        )?,
        Location::Cloud => opts.disk.clone(),
    };
    task_review::run(
        config_dir,
        &task_review::Options {
            repo_root: opts.repo_root.clone(),
            target: task_review::Target::Spec(opts.spec.clone()),
            repo: opts.repo.clone(),
            base: opts.base.clone(),
            clone_source: opts.clone_source.clone(),
            reviewer_harness: opts.reviewer_harness,
            reviewer_model: opts.reviewer_model.clone(),
            reviewer_time_limit: opts.reviewer_time_limit.clone(),
            time_limit: opts.time_limit.clone(),
            profile: opts.profile.clone(),
            resolved_spec_id: Some(spec_id),
            force: false,
            disk,
            // A task that exists runs where its record says (decision 253).
            location: None,
            identity: opts.identity.clone(),
        },
        backend,
        github,
        probe,
        host,
        out,
        &mut warn,
    )
}

/// One target of a `task run` list (decision 193): an issue or a spec file, each run to its own
/// `ready` or its own stop, in the order they're written.
#[derive(Debug, Clone)]
pub enum Target {
    Issue(u32),
    Spec(PathBuf),
}

impl Target {
    /// `--issue N` or `--spec FILE`, as a retry hint or the summary line names it.
    fn flag(&self) -> String {
        match self {
            Target::Issue(n) => format!("--issue {n}"),
            Target::Spec(path) => task_start::spec_flag(path),
        }
    }

    /// The task id this target names, when it can be told without a backend call: `issue-<n>`
    /// always, a spec's own derived id only once its file resolves to one. Used only to read the
    /// task's record back for the summary line; a spec file that never resolved to an id has no
    /// record to read either way.
    fn id(&self) -> Option<String> {
        match self {
            Target::Issue(n) => Some(format!("issue-{n}")),
            Target::Spec(path) => record::spec_id(path).ok().map(|(id, _)| id),
        }
    }
}

/// The flags every task of a `task run` list shares (decision 193): the same as [`Options`] and
/// [`SpecOptions`] minus the one target each task carries on its own.
#[derive(Clone)]
pub struct ListOptions {
    /// The target repo's root, where `sbxm-task.toml` is.
    pub repo_root: PathBuf,
    pub worker_harness: Option<Harness>,
    pub worker_model: Option<String>,
    pub reviewer_harness: Option<Harness>,
    pub reviewer_model: Option<String>,
    /// The worker's time limit, also for the fix round.
    pub time_limit: Option<String>,
    pub reviewer_time_limit: Option<String>,
    pub profile: Option<String>,
    pub base: Option<String>,
    pub repo: Option<String>,
    /// For tests: what `repo.git` is cloned from.
    pub clone_source: Option<String>,
    /// For tests: the committer identity.
    pub identity: Option<Identity>,
    /// The free-space check of the sandbox drive, read again before every task of the list, not
    /// only the first (decision 193 point 2): a task's own sandbox can fill the drive the next
    /// one needs.
    pub disk: disk::Guard,
    /// `--cloud` or `--local`; `None` leaves it to `[sandbox] location` (P14).
    pub location: Option<Location>,
}

impl ListOptions {
    fn for_issue(&self, issue: u32) -> Options {
        Options {
            repo_root: self.repo_root.clone(),
            issue,
            worker_harness: self.worker_harness,
            worker_model: self.worker_model.clone(),
            reviewer_harness: self.reviewer_harness,
            reviewer_model: self.reviewer_model.clone(),
            time_limit: self.time_limit.clone(),
            reviewer_time_limit: self.reviewer_time_limit.clone(),
            profile: self.profile.clone(),
            base: self.base.clone(),
            repo: self.repo.clone(),
            clone_source: self.clone_source.clone(),
            identity: self.identity.clone(),
            disk: self.disk.clone(),
            location: self.location,
        }
    }

    fn for_spec(&self, spec: PathBuf) -> SpecOptions {
        SpecOptions {
            repo_root: self.repo_root.clone(),
            spec,
            worker_harness: self.worker_harness,
            worker_model: self.worker_model.clone(),
            reviewer_harness: self.reviewer_harness,
            reviewer_model: self.reviewer_model.clone(),
            time_limit: self.time_limit.clone(),
            reviewer_time_limit: self.reviewer_time_limit.clone(),
            profile: self.profile.clone(),
            base: self.base.clone(),
            repo: self.repo.clone(),
            clone_source: self.clone_source.clone(),
            identity: self.identity.clone(),
            disk: self.disk.clone(),
            location: self.location,
        }
    }
}

/// The command's next step for a task at `record`'s stage, as the summary line names it: the
/// same wording `task review` itself prints when a task reaches `ready` (decision 193).
fn next_command(record: &record::Record, flag: &str) -> String {
    if let Some(ready) = next::ready(record, flag) {
        return ready;
    }
    match record.stage {
        record::Stage::Finished => "already finished".to_owned(),
        _ => "see `sbxm task status` and the task's folder for what it left".to_owned(),
    }
}

/// The target's task record, read fresh; `None` when it names no id yet (a spec file that hasn't
/// resolved to one) or the record can't be read.
fn read_record(config_dir: &Dirs, target: &Target) -> Option<record::Record> {
    let id = target.id()?;
    let base_dir = GlobalConfig::load(config_dir).ok()?.base_dir;
    record::read(&record::task_dir(&base_dir, &id).join("task.json")).ok()
}

/// The summary line for one target once its run has finished (decision 193): its stage, its
/// must-fix findings left, and the next command, read back from its record so it reflects what
/// actually happened rather than the error text alone; a target whose preparation never reserved
/// a task folder (its own input was refused before anything was created) has no record to read,
/// so the line falls back to that refusal. `pre_record` is that same read taken *before* this
/// target's run, so a refusal that never touched an already-existing task (issue 201 review S-1,
/// e.g. `task issue-N exists`) is told apart from a worker or review failure that did advance the
/// task: the record is identical either way, but only the latter is this run's own doing.
fn summary_line(
    config_dir: &Dirs,
    target: &Target,
    pre_record: Option<&record::Record>,
    result: &Result<()>,
) -> (String, bool) {
    let flag = target.flag();
    let record = read_record(config_dir, target);
    let unchanged = matches!((&record, pre_record), (Some(r), Some(p)) if r == p);
    // The target with its task's title (issue 246), once it has a record to take it from.
    let named = record
        .as_ref()
        .map_or_else(|| flag.clone(), |r| crate::title::named(&flag, &r.title));
    let line = match (&record, result) {
        (Some(_), Err(e)) if unchanged => format!("{named}: not started: {e:#}"),
        (Some(record), _) => {
            let must_fix = record
                .review
                .as_ref()
                .map_or_else(|| "-".to_owned(), |r| r.must_fix.to_string());
            format!(
                "{named}: stage {}, must-fix {must_fix}; next: {}",
                record.stage.name(),
                next_command(record, &flag)
            )
        }
        (None, Err(e)) => format!("{flag}: not started: {e:#}"),
        // A task that reached `ready` always has a record; this only guards against the record
        // becoming unreadable between the run finishing and this line reading it back (self-
        // review: don't panic on a race this function can't rule out by construction).
        (None, Ok(())) => format!("{flag}: ready (its record could not be read back)"),
    };
    (line, result.is_ok())
}

/// Whether `e` is one of decision 193(a)'s three list-wide stops that aren't the free-disk check
/// (issue 201 review M-2, repeat of M-2): a missing shared secret, `sbx` itself not answering a
/// preflight call (`check_secrets`), or `SandboxBackend::exec` itself failing while the worker,
/// fix round or reviewer ran (`headless::run`'s `ExecUnavailable`, which carries the same "`sbx`
/// couldn't run" meaning `SbxUnavailable` does, just found at a different point). Either stops the
/// whole list instead of being counted as this target's own failure and asked again for every
/// later one; a harness-reported failure or an ordinary failing gate is still `Ok` with a status,
/// not this, so it stays a per-task stop that the list goes on past.
fn queue_wide_stop(e: &anyhow::Error) -> bool {
    e.is::<pipeline::MissingSecret>()
        || e.is::<pipeline::SbxUnavailable>()
        || e.is::<pipeline::NotSignedIn>()
        || e.is::<pipeline::HarnessSignedOut>()
        || e.is::<crate::headless::ExecUnavailable>()
}

/// Checks every target's own identity before the first one's sandbox is created (decision 193,
/// issue 201 review M-1): an issue that doesn't exist, isn't open, already has a task, or names a
/// PR that can't be continued; a spec file that can't be read or already has a task, or, under the
/// `pr` sink, whose `Fixes:` line is malformed or names something not an open issue. Skipped, not
/// an error, when the list's shared repo can't even be resolved (no `--repo` and no git origin):
/// each target then discovers that the same way a single `task run` always has, one at a time as
/// the loop below reaches it — decision 193 point 1 still applies to that shared failure, and the
/// existing per-target checks already catch it before that target's own sandbox.
fn preflight_targets(
    config_dir: &Dirs,
    opts: &ListOptions,
    targets: &[Target],
    github: &dyn GitHubBackend,
) -> Result<()> {
    let Ok(repo) = task_start::resolve_repo(opts.repo.as_deref(), &opts.repo_root) else {
        return Ok(());
    };
    // All of this batch's issue numbers are checked together (issue 201 review M-1), not one at a
    // time, so two targets related to each other are caught the same way an explicit `task start
    // --issue A --issue B` already catches it.
    let issue_numbers: Vec<u32> = targets
        .iter()
        .filter_map(|target| match target {
            Target::Issue(n) => Some(*n),
            Target::Spec(_) => None,
        })
        .collect();
    let issue_problems = if issue_numbers.is_empty() {
        HashMap::new()
    } else {
        pipeline::preflight_issues(config_dir, &repo, github, &issue_numbers)?
    };
    // A config that can't be read is left to each target's own start, which reports it.
    let pr_sink = TaskConfig::load(&opts.repo_root).is_ok_and(|c| c.sink == Sink::Pr);
    let mut problems = Vec::new();
    for target in targets {
        match target {
            Target::Issue(n) => {
                if let Some(reason) = issue_problems.get(n) {
                    problems.push(format!("{}: {reason}", target.flag()));
                }
            }
            Target::Spec(path) => {
                let checked = pipeline::preflight_spec(config_dir, path).and_then(|()| {
                    // Under the `pr` sink, the spec's `Fixes:` line too (decision 301).
                    if pr_sink {
                        let text = pipeline::validate_spec_file(path)?;
                        fixes::check_spec(github, &repo, &text)?;
                    }
                    Ok(())
                });
                if let Err(e) = checked {
                    problems.push(format!("{}: {e:#}", target.flag()));
                }
            }
        }
    }
    if !problems.is_empty() {
        bail!(
            "every target is checked before any of them starts:\n{}",
            problems.join("\n")
        );
    }
    Ok(())
}

/// `task run` over a list of `--issue`/`--spec` targets (decision 193): each one runs the same
/// `start` then `review` as a single `task run`, to its own `ready` or its own stop, before the
/// next one starts. The tasks are independent: a later one never gets an earlier one's work, and
/// a task that stops short of `ready` does not stop the others — only a problem that would hit
/// every task does (here, too little free disk, checked again before each one). A single-target
/// list runs through the unchanged single-task path below, so `--restart` still works there;
/// with more than one target it is refused; there is nothing left to show the user when several
/// tasks' old copies would be discarded at once.
#[allow(clippy::too_many_arguments)]
pub fn run_list(
    config_dir: &Dirs,
    opts: &ListOptions,
    targets: &[Target],
    restart: Option<&Restart>,
    backend: &dyn SandboxBackend,
    github: &dyn GitHubBackend,
    probe: &dyn ProcessProbe,
    host: &dyn HostRunner,
    out: &mut dyn Write,
    warn: &mut dyn Write,
) -> Result<()> {
    if targets.is_empty() {
        bail!("say which tasks to run: --issue <n> or --spec <file> (repeatable)");
    }
    if targets.len() > 1 && restart.is_some() {
        bail!(
            "--restart isn't allowed with more than one task; run `sbxm task run --restart` on \
             one issue or spec at a time"
        );
    }
    if let [one] = targets {
        return match one {
            Target::Issue(n) => run(
                config_dir,
                &opts.for_issue(*n),
                restart,
                backend,
                github,
                probe,
                host,
                out,
                warn,
            ),
            Target::Spec(path) => run_spec(
                config_dir,
                &opts.for_spec(path.clone()),
                restart,
                backend,
                github,
                probe,
                host,
                out,
                warn,
            ),
        };
    }

    // One location for the whole list (P14), resolved once: every target runs where the first
    // does, whatever happens to `sbxm-task.toml` meanwhile. A config that can't be read is each
    // target's own failure, found as it starts (decision 193 point 1), as before.
    let global = GlobalConfig::load(config_dir)?;
    let location = match TaskConfig::load(&opts.repo_root) {
        Ok(config) => pipeline::location_here(&global, opts.location, &config)?,
        Err(_) if global.cloud_only() => {
            if opts.location == Some(Location::Local) {
                global.require_local()?;
            }
            Location::Cloud
        }
        Err(_) => opts.location.unwrap_or_default(),
    };
    let opts = &ListOptions {
        location: Some(location),
        ..opts.clone()
    };
    preflight_targets(config_dir, opts, targets, github)?;
    // What every target would make, after the list's overrides, before the list's slot. A config
    // that can't be read is left to each target's own start, as above.
    if let Ok(mut config) = TaskConfig::load(&opts.repo_root) {
        if let Some(harness) = opts.worker_harness {
            config.set_worker_harness(harness);
        }
        if let Some(harness) = opts.reviewer_harness {
            config.set_reviewer_harness(harness);
        }
        if let Some(profile) = &opts.profile {
            config.sandbox.profile = profile.clone();
        }
        pipeline::check_on_sbx(config_dir, &config, backend.located(location))?;
    }
    // The whole list holds one slot, through every target (decision 304, issue 599).
    let _hold = slot::hold();
    let _slot = take_slot(config_dir, &opts.disk, location, None, warn)?;

    let mut summaries: Vec<(String, bool)> = Vec::new();
    let mut signed_out: Option<pipeline::NotSignedIn> = None;
    let mut harness_signed_out: Option<String> = None;
    for (i, target) in targets.iter().enumerate() {
        writeln!(
            out,
            "task {} of {}: {}",
            i + 1,
            targets.len(),
            target.flag()
        )?;
        // A cloud sandbox doesn't use the drive of `sbx`'s local sandbox state (P11, decision
        // 262(h)), for any target of the list.
        let room = match location {
            Location::Local => {
                disk::require(&GlobalConfig::load(config_dir)?, config_dir, &opts.disk)
            }
            Location::Cloud => Ok(()),
        };
        if let Err(e) = room {
            let reason = format!("{e:#}");
            writeln!(out, "{}: not started: {reason}", target.flag())?;
            summaries.push((format!("{}: not started: {reason}", target.flag()), false));
            for later in &targets[i + 1..] {
                summaries.push((
                    format!(
                        "{}: not started; the list stopped (see above)",
                        later.flag()
                    ),
                    false,
                ));
            }
            break;
        }

        let pre_record = read_record(config_dir, target);
        let result = match target {
            Target::Issue(n) => run(
                config_dir,
                &opts.for_issue(*n),
                None,
                backend,
                github,
                probe,
                host,
                out,
                warn,
            ),
            Target::Spec(path) => run_spec(
                config_dir,
                &opts.for_spec(path.clone()),
                None,
                backend,
                github,
                probe,
                host,
                out,
                warn,
            ),
        };
        // Decision 193(a) (issue 201 review M-2): a missing shared secret or `sbx` itself not
        // answering stops the whole list, rather than being asked again for every later target.
        let stop = result.as_ref().err().is_some_and(queue_wide_stop);
        // A sign-in stop (issue 445) names the list's own way on, once, at the end.
        let result = result.map_err(|e| match e.downcast_ref::<pipeline::NotSignedIn>() {
            Some(stop) => {
                let mut then = Vec::new();
                let mut rerun: Vec<String> = Vec::new();
                if read_record(config_dir, target).is_some() {
                    then.push(format!("sbxm task resume {}", target.flag()));
                } else {
                    rerun.push(target.flag());
                }
                rerun.extend(targets[i + 1..].iter().map(Target::flag));
                if !rerun.is_empty() {
                    then.push(format!("sbxm task run {}", rerun.join(" ")));
                }
                signed_out = Some(stop.then(then));
                anyhow::Error::new(stop.then(Vec::new()))
            }
            None => {
                if let Some(lapsed) = e.downcast_ref::<pipeline::HarnessSignedOut>() {
                    harness_signed_out =
                        Some(format!("{} stopped the list: {lapsed}", target.flag()));
                }
                e
            }
        });
        summaries.push(summary_line(
            config_dir,
            target,
            pre_record.as_ref(),
            &result,
        ));
        if stop {
            for later in &targets[i + 1..] {
                summaries.push((
                    format!(
                        "{}: not started; the list stopped (see above)",
                        later.flag()
                    ),
                    false,
                ));
            }
            break;
        }
    }

    writeln!(out, "\nsummary:")?;
    for (line, _) in &summaries {
        writeln!(out, "  {line}")?;
    }

    if let Some(stop) = signed_out {
        return Err(stop.into());
    }
    if let Some(stop) = harness_signed_out {
        return Err(pipeline::HarnessSignedOut(stop).into());
    }
    let not_ready = summaries.iter().filter(|(_, ready)| !ready).count();
    if not_ready > 0 {
        bail!(
            "{not_ready} of {} task(s) did not reach ready; see the summary above",
            summaries.len()
        );
    }
    Ok(())
}
