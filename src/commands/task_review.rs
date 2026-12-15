//! `sbxm task review (--issue N | --pr N)` (spec §4, §5.2). An issue's task: gates, an independent
//! reviewer in its own sandbox, at most one fix round, then `ready`; findings left over are
//! reported, not an error. A pull request: gates on a clean checkout of its head, one reviewer,
//! and the review posted as a PR comment.

use std::io::Write;
use std::path::PathBuf;

use anyhow::{Result, anyhow, bail};

use super::task_log;
use super::task_start::{resolve_repo, spec_flag};
use crate::backend::{Location, SandboxBackend};
use crate::config::GlobalConfig;
use crate::disk;
use crate::github::GitHubBackend;
use crate::harness::Harness;
use crate::run::config::{check_model_flag, headless_harness, parse_duration};
use crate::slot;
use crate::task::config::{self, TaskConfig};
use crate::task::finish;
use crate::task::gates::HostRunner;
use crate::task::hold;
use crate::task::outcome;
use crate::task::pipeline::{self, Ctx, Prepared, TaskEnv};
use crate::task::record::{self, GateResult, ProcessProbe};
use crate::task::repo::{self, Identity};
use crate::task::review;
use crate::task::risk;

/// What is reviewed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Issue(u32),
    Pr(u32),
    /// A spec task's file (decision 174(d), issue 142).
    Spec(PathBuf),
}

pub struct Options {
    /// The target repo's root, where `sbxm-task.toml` is.
    pub repo_root: PathBuf,
    pub target: Target,
    /// `owner/name`; default: the `origin` of the checkout (pull requests only).
    pub repo: Option<String>,
    /// The base branch a pull request is diffed against; default: the repo's default branch.
    pub base: Option<String>,
    /// For tests: what `repo.git` is cloned from instead of `https://github.com/<repo>.git`.
    pub clone_source: Option<String>,
    pub reviewer_harness: Option<Harness>,
    pub reviewer_model: Option<String>,
    pub reviewer_time_limit: Option<String>,
    /// The worker's time limit for the fix round (issue tasks).
    pub time_limit: Option<String>,
    pub profile: Option<String>,
    /// Set only by `task run --spec`'s composed review (issue #194 review finding M-1, repeat of
    /// the repeat): the id its own preflight already resolved from the spec file, before a
    /// `--restart` discard could change or remove it. `run_spec` opens the task by this id instead
    /// of re-deriving it from `Target::Spec`'s path, which would re-read a file that may no longer
    /// match (or exist). Every other caller leaves this `None`, so the id is derived from the path
    /// as usual.
    pub resolved_spec_id: Option<String>,
    /// Review a pull request whose head a local issue task's in-task review already covered
    /// (issue 198); without it, that is refused.
    pub force: bool,
    /// The free-space check of the sandbox drive before a sandbox is created (decision 194).
    pub disk: disk::Guard,
    /// `--cloud` or `--local`, for a pull request's new task only (P14); `None` leaves it to
    /// `[sandbox] location`. A task that exists runs where its record says (decision 253).
    pub location: Option<Location>,
    /// For tests: the committer identity a cloud worker sandbox rebuilt for a fix round gives
    /// its clone, instead of the user's global git config.
    pub identity: Option<Identity>,
}

/// The line for a gate that ran and failed (an exit the shell reported, or a timeout).
fn gates_failed_line(id: &str, failed: &GateResult, log: &std::path::Path) -> String {
    let exit = failed
        .exit
        .map_or_else(|| "no exit code".to_owned(), |code| format!("exit {code}"));
    format!(
        "{id}: gates failed: `{}` ({}, {exit}, {}); output in {}",
        failed.command,
        failed.tier,
        failed.phase,
        log.display()
    )
}

/// The line for a gate that could not run at all (issue 186): says so, not "failed", and gives the
/// reason instead of an exit code, so it reads differently from one that ran and failed.
fn gates_could_not_run_line(
    id: &str,
    failed: &GateResult,
    reason: &str,
    log: &std::path::Path,
) -> String {
    format!(
        "{id}: gates could not run: `{}` ({}, {}); {reason}; see {}",
        failed.command,
        failed.tier,
        failed.phase,
        log.display()
    )
}

#[allow(clippy::too_many_arguments)]
pub fn run(
    config_dir: &std::path::Path,
    opts: &Options,
    backend: &dyn SandboxBackend,
    github: &dyn GitHubBackend,
    probe: &dyn ProcessProbe,
    host: &dyn HostRunner,
    out: &mut dyn Write,
    warn: &mut dyn Write,
) -> Result<()> {
    // Its outcome as it ends (decision 321(2)).
    outcome::recorded(out, warn, |recorder, out, warn| {
        let id = match &opts.target {
            Target::Issue(n) => Some(format!("issue-{n}")),
            Target::Pr(n) => Some(format!("pr-{n}")),
            Target::Spec(path) => opts
                .resolved_spec_id
                .clone()
                .or_else(|| record::spec_id(path).ok().map(|(id, _)| id)),
        };
        if let Some(id) = id.filter(|_| !matches!(opts.target, Target::Issue(0) | Target::Pr(0))) {
            recorder.at_config(config_dir, &id)?;
        }
        run_unrecorded(config_dir, opts, backend, github, probe, host, out, warn)
    })
}

#[allow(clippy::too_many_arguments)]
fn run_unrecorded(
    config_dir: &std::path::Path,
    opts: &Options,
    backend: &dyn SandboxBackend,
    github: &dyn GitHubBackend,
    probe: &dyn ProcessProbe,
    host: &dyn HostRunner,
    out: &mut dyn Write,
    warn: &mut dyn Write,
) -> Result<()> {
    if let Target::Issue(0) | Target::Pr(0) = opts.target {
        bail!("issue and PR numbers start at 1");
    }
    // Every input is checked before anything is created.
    let named = match &opts.target {
        Target::Issue(n) => Some(format!("issue-{n}")),
        Target::Pr(n) => Some(format!("pr-{n}")),
        Target::Spec(path) => opts
            .resolved_spec_id
            .clone()
            .or_else(|| record::spec_id(path).ok().map(|(id, _)| id)),
    };
    let mut config = config::load_for_task(&opts.repo_root, config_dir, named.as_deref())?;
    // Refused before anything else on a cloud-only PC, whatever is under review.
    if opts.location == Some(Location::Local) {
        GlobalConfig::load(config_dir)?.require_local()?;
    }
    if opts.location.is_some() && !matches!(opts.target, Target::Pr(_)) {
        bail!(
            "--cloud and --local go with --pr only; a task under review runs where its task.json \
             says (decision 253)"
        );
    }
    if let Some(harness) = opts.reviewer_harness {
        let harness =
            headless_harness("--reviewer-harness", harness.as_str()).map_err(|e| anyhow!(e))?;
        config.set_reviewer_harness(harness);
    }
    if let Some(model) = &opts.reviewer_model {
        check_model_flag("--reviewer-model", model).map_err(|e| anyhow!(e))?;
        config.reviewer.model = Some(model.clone());
    }
    if let Some(limit) = &opts.reviewer_time_limit {
        config.reviewer.time_limit =
            parse_duration("--reviewer-time-limit", limit).map_err(|e| anyhow!(e))?;
    }
    if let Some(limit) = &opts.time_limit {
        config.worker.time_limit = parse_duration("--time-limit", limit).map_err(|e| anyhow!(e))?;
    }
    if let Some(profile) = &opts.profile {
        config.sandbox.profile = profile.clone();
    }
    // The same-harness warning is wanted even if the review then fails, so say it up front.
    for warning in &config.warnings {
        writeln!(warn, "warning: {warning}")?;
    }
    match &opts.target {
        Target::Issue(n) => run_issue(
            config_dir, opts, &config, *n, backend, github, probe, host, out, warn,
        ),
        Target::Pr(n) => run_pr(
            config_dir, opts, &config, *n, backend, github, probe, host, out, warn,
        ),
        Target::Spec(path) => run_spec(
            config_dir,
            opts,
            &config,
            path,
            opts.resolved_spec_id.as_deref(),
            backend,
            github,
            probe,
            host,
            out,
            warn,
        ),
    }
}

/// The free-space check of the sandbox drive (decision 194), then the machine's sandbox slot
/// for task `id`, held until the review ends (decision 304), for a review whose sandboxes run
/// here: a cloud sandbox uses neither (P11, decision 262(h)). A cloud review takes its cloud slot
/// once its own checks have passed (issue 599): `pipeline::review_issue` and `review_pr` do.
fn check_disk(
    config_dir: &std::path::Path,
    opts: &Options,
    location: Location,
    id: &str,
    warn: &mut dyn Write,
) -> Result<slot::Slot> {
    if location == Location::Local {
        let global = GlobalConfig::load(config_dir)?;
        global.require_local()?;
        disk::require(&global, config_dir, &opts.disk)?;
        return slot::take(&global, &opts.disk.slot, Some(id), warn);
    }
    Ok(slot::Slot::none())
}

/// The committer identity a cloud worker sandbox made again for a fix round gives its clone
/// (milestone 4 slice 5): the flag's (tests), else the user's global git config, read before
/// anything changes; `None` for a task that never makes one (a local task, or one with no fix
/// round left).
fn cloud_identity(opts: &Options, task: &record::Record) -> Result<Option<Identity>> {
    if task.location == Location::Local || !pipeline::may_fix(task) {
        return Ok(None);
    }
    match &opts.identity {
        Some(identity) => Ok(Some(identity.clone())),
        None => Identity::read_from(None).map(Some),
    }
}

/// What the review's cloud sandboxes said on the way (their creates and removals, decision
/// 265): printed whether the review succeeded or not, so `run.log` has every one.
fn print_said(out: &mut dyn Write, warn: &mut dyn Write, prepared: &mut Prepared) {
    for line in prepared.events.drain(..) {
        let _ = writeln!(out, "{line}");
    }
    for warning in prepared.warnings.drain(..) {
        let _ = writeln!(warn, "warning: {warning}");
    }
}

#[allow(clippy::too_many_arguments)]
fn run_issue(
    config_dir: &std::path::Path,
    opts: &Options,
    config: &TaskConfig,
    number: u32,
    backend: &dyn SandboxBackend,
    github: &dyn GitHubBackend,
    probe: &dyn ProcessProbe,
    host: &dyn HostRunner,
    out: &mut dyn Write,
    warn: &mut dyn Write,
) -> Result<()> {
    let base_dir = GlobalConfig::load(config_dir)?.base_dir;
    let id = format!("issue-{number}");
    let mut prepared = Prepared::open_locked(&base_dir, &id, probe)?;
    // The task's sandboxes run where it was started (decision 253).
    let location = prepared.record.location;
    // The worker is whoever the task recorded: a flag of `task start`/`run` may have chosen it, and
    // the file read now can say something else. The fix round runs that harness in that sandbox,
    // and the default reviewer must differ from it (decision 148).
    let mut config = config.clone();
    if let Some(worker) = &prepared.record.worker {
        if let Ok(harness) = <Harness as clap::ValueEnum>::from_str(&worker.harness, true) {
            config.set_worker_harness(harness);
        }
        config.worker.model.clone_from(&worker.model);
    }
    let config = &config;
    // Before the slot (decision 304(2)): waiting cannot make a deferred feature usable.
    pipeline::check_can_review(&prepared.record, probe)?;
    // Before `sbx` is asked which sandboxes exist: a cloud-only PC reviews no local task.
    if location == Location::Local {
        GlobalConfig::load(config_dir)?.require_local()?;
    }
    pipeline::check_review_on_sbx(config_dir, config, &prepared, backend)?;
    let _slot = check_disk(config_dir, opts, location, &id, warn)?;
    let identity = cloud_identity(opts, &prepared.record)?;
    let backend = backend.located(location);
    // A loop's task is held before its review while its changed files overlap other open work
    // (issue 727); a review run by hand never is.
    let repo = prepared.record.repo.clone();
    let checker = hold::Checker {
        base_dir: &base_dir,
        repo: &repo,
        github,
        probe,
    };
    let env = TaskEnv {
        config_dir,
        config,
        backend,
        probe,
        host,
        sleep: &std::thread::sleep,
        scoped_secrets: &[],
        disk: &opts.disk,
        identity: identity.as_ref(),
        clone_source: None,
        hold: record::run_by_loop().then_some(&checker as &dyn hold::Check),
        progress: &pipeline::quiet,
    };
    let reviewed = task_log::live(out, |progress| {
        pipeline::review_issue(&TaskEnv { progress, ..env }, &mut prepared)
    });
    print_said(out, warn, &mut prepared);
    let report = reviewed?;
    let meta = record::task_dir(&base_dir, &id);
    if let Some(failed) = print_review(out, warn, config, &id, &meta, &report, &prepared.record)? {
        match &report.gates_could_not_run {
            Some(reason) => bail!(
                "gates for {id} could not run: `{}`; {reason}; see {}",
                failed.command,
                meta.join("gates.log").display()
            ),
            None => bail!(
                "gates failed for {id}: `{}`; fix it, then run `sbxm task gates --issue {number}` and review again",
                failed.command
            ),
        }
    }
    let comment = crate::title::hint_comment(&prepared.record);
    match report.must_fix_left {
        0 => writeln!(out, "  next: sbxm task finish --issue {number}{comment}")?,
        _ => writeln!(
            out,
            "  next: fix them by hand, or file them: sbxm task file-findings --issue {number}{comment}"
        )?,
    }
    if let Some(hint) = resume_hint(&prepared.record, &format!("--issue {number}")) {
        writeln!(out, "{hint}")?;
    }
    Ok(())
}

/// A warning when a review round's risk (decision 176(e)) couldn't be read: never silently
/// `low`, and never folded into `report.warnings`, so it doesn't change the count of `Repeat of:`
/// warnings a round without a readable `Risk:` line would otherwise still have none of. Likewise
/// when its `## Not run` list (issue 545) couldn't be read: the loop never arms such a PR.
fn print_risk_warning(
    warn: &mut dyn Write,
    risk: risk::Level,
    not_run: Option<&[String]>,
) -> Result<()> {
    if risk == risk::Level::Unknown {
        writeln!(
            warn,
            "warning: the reviewer's review.md has no readable 'Risk: low|medium|high' line; its risk is \"unknown\""
        )?;
    }
    if not_run.is_none() {
        writeln!(
            warn,
            "warning: the reviewer's review.md has no '## Not run' section with a bullet in it; its not-run list is unknown, so auto-merge is never armed on it"
        )?;
    }
    Ok(())
}

/// The line after `next:` for a task that stopped `ready` (issue 118): `task resume` gives it
/// another fix round, with `--rounds` once its budget is used. `None` for a task that didn't stop.
pub(super) fn resume_hint(record: &record::Record, flag: &str) -> Option<String> {
    let stopped = record.stopped?;
    Some(
        if stopped == record::Stopped::RoundsExhausted || record.round >= record.fix_rounds {
            format!("  or give it more fix rounds: sbxm task resume {flag} --rounds 1")
        } else {
            format!("  or fix them in another round: sbxm task resume {flag}")
        },
    )
}

/// ` by <harness> (<model>)` for a review round line: the reviewer the record names (issue 314).
fn reviewed_by(record: &record::Record) -> String {
    record.reviewer.as_ref().map_or_else(String::new, |agent| {
        format!(
            " by {}",
            review::agent_label(&agent.harness, agent.model.as_deref())
        )
    })
}

/// ` — <meta>/review-<n>.md` for a review round line: the round's own findings file (issue 538).
fn review_file(meta: &std::path::Path, round: u32) -> String {
    format!(" — {}", meta.join(format!("review-{round}.md")).display())
}

/// Prints how the review of a task with a worker went (`task review`, `task resume`): warnings
/// not already printed, each review round, the fix rounds, and where the task ended. When the
/// gates stopped it, prints that instead of the ready line and returns the failed gate, so the
/// caller can say what to do; the caller adds its own `next:` line otherwise.
pub(super) fn print_review<'a>(
    out: &mut dyn Write,
    warn: &mut dyn Write,
    config: &TaskConfig,
    id: &str,
    meta: &std::path::Path,
    report: &'a pipeline::ReviewReport,
    record: &record::Record,
) -> Result<Option<&'a GateResult>> {
    for warning in report
        .warnings
        .iter()
        .filter(|w| !config.warnings.contains(w))
    {
        writeln!(warn, "warning: {warning}")?;
    }
    let by = reviewed_by(record);
    if let Some(failed) = &report.gates_failed {
        let log = meta.join("gates.log");
        let line = match &report.gates_could_not_run {
            Some(reason) => gates_could_not_run_line(id, failed, reason, &log),
            None => gates_failed_line(id, failed, &log),
        };
        writeln!(out, "{line}")?;
        for round in &report.rounds {
            writeln!(
                out,
                "{id}: review round {}{by}: {} must-fix finding(s){}",
                round.round,
                round.must_fix,
                review_file(meta, round.round)
            )?;
            print_risk_warning(warn, round.risk, round.not_run.as_deref())?;
        }
        return Ok(Some(failed));
    }

    for round in &report.rounds {
        writeln!(
            out,
            "{id}: review round {}{by}: {} must-fix finding(s){}{}",
            round.round,
            round.must_fix,
            if round.full { "" } else { " (narrow)" },
            review_file(meta, round.round)
        )?;
        print_risk_warning(warn, round.risk, round.not_run.as_deref())?;
    }
    if report.fix_ran {
        writeln!(
            out,
            "{id}: the fix round ran {} time(s); the gates after each passed",
            record.round
        )?;
    }
    let review = meta.join("review.md");
    match (report.must_fix_left, record.stopped) {
        (0, _) => writeln!(out, "{id}: ready; the review is {}", review.display())?,
        (n, Some(stopped)) => writeln!(
            out,
            "{id}: ready, with {n} must-fix finding(s) left (stopped: {}); read {}",
            stopped.name(),
            review.display()
        )?,
        (n, None) => writeln!(
            out,
            "{id}: ready, with {n} must-fix finding(s) left; read {}",
            review.display()
        )?,
    }
    Ok(None)
}

/// `task review --spec <FILE>` (decision 174(d), issue 142): the same gates/review/fix-round loop
/// as `run_issue`'s (`pipeline::review_issue`, which makes no GitHub call), but `finish` is
/// refused for the result, so the "ready" hint says where the review is instead of naming it.
/// `id_hint`, when given, is a snapshot already resolved from `path` (`task run --spec`'s composed
/// review); it is used as-is instead of re-deriving the id from `path`, which would re-read a file
/// that may have changed or vanished since (issue #194 review finding M-1, repeat of the repeat).
#[allow(clippy::too_many_arguments)]
fn run_spec(
    config_dir: &std::path::Path,
    opts: &Options,
    config: &TaskConfig,
    path: &std::path::Path,
    id_hint: Option<&str>,
    backend: &dyn SandboxBackend,
    github: &dyn GitHubBackend,
    probe: &dyn ProcessProbe,
    host: &dyn HostRunner,
    out: &mut dyn Write,
    warn: &mut dyn Write,
) -> Result<()> {
    let base_dir = GlobalConfig::load(config_dir)?.base_dir;
    let id = match id_hint {
        Some(id) => id.to_owned(),
        None => record::spec_id(path)?.0,
    };
    let mut prepared = Prepared::open_locked(&base_dir, &id, probe)?;
    // As `run_issue`: where the task was started, and the worker it recorded.
    let location = prepared.record.location;
    let mut config = config.clone();
    if let Some(worker) = &prepared.record.worker {
        if let Ok(harness) = <Harness as clap::ValueEnum>::from_str(&worker.harness, true) {
            config.set_worker_harness(harness);
        }
        config.worker.model.clone_from(&worker.model);
    }
    let config = &config;
    pipeline::check_can_review(&prepared.record, probe)?;
    // Before `sbx` is asked which sandboxes exist: a cloud-only PC reviews no local task.
    if location == Location::Local {
        GlobalConfig::load(config_dir)?.require_local()?;
    }
    pipeline::check_review_on_sbx(config_dir, config, &prepared, backend)?;
    let _slot = check_disk(config_dir, opts, location, &id, warn)?;
    let identity = cloud_identity(opts, &prepared.record)?;
    let backend = backend.located(location);
    // A queued spec job's task, run by the loop, is held before its review as an issue task is
    // (issue 727); one run by hand never is.
    let repo = prepared.record.repo.clone();
    let checker = hold::Checker {
        base_dir: &base_dir,
        repo: &repo,
        github,
        probe,
    };
    let env = TaskEnv {
        config_dir,
        config,
        backend,
        probe,
        host,
        sleep: &std::thread::sleep,
        scoped_secrets: &[],
        disk: &opts.disk,
        identity: identity.as_ref(),
        clone_source: None,
        hold: record::run_by_loop().then_some(&checker as &dyn hold::Check),
        progress: &pipeline::quiet,
    };
    let reviewed = task_log::live(out, |progress| {
        pipeline::review_issue(&TaskEnv { progress, ..env }, &mut prepared)
    });
    print_said(out, warn, &mut prepared);
    let report = reviewed?;
    let meta = record::task_dir(&base_dir, &id);
    if let Some(failed) = print_review(out, warn, config, &id, &meta, &report, &prepared.record)? {
        match &report.gates_could_not_run {
            Some(reason) => bail!(
                "gates for {id} could not run: `{}`; {reason}; see {}",
                failed.command,
                meta.join("gates.log").display()
            ),
            None => bail!(
                "gates failed for {id}: `{}`; fix it in the worker's clone and commit, then run \
                 `sbxm task review {}` again",
                failed.command,
                spec_flag(path)
            ),
        }
    }
    writeln!(
        out,
        "  next: sbxm task finish {}{}",
        spec_flag(path),
        crate::title::hint_comment(&prepared.record)
    )?;
    if let Some(hint) = resume_hint(&prepared.record, &spec_flag(path)) {
        writeln!(out, "{hint}")?;
    }
    Ok(())
}

/// "here" or "in the cloud", for a message.
fn where_(location: Location) -> &'static str {
    match location {
        Location::Local => "here",
        Location::Cloud => "in the cloud",
    }
}

fn check_base(base: &str) -> Result<()> {
    if !repo::valid_ref_name(base) {
        bail!("base {base:?} isn't a usable branch name; pass --base <branch>");
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_pr(
    config_dir: &std::path::Path,
    opts: &Options,
    config: &TaskConfig,
    number: u32,
    backend: &dyn SandboxBackend,
    github: &dyn GitHubBackend,
    probe: &dyn ProcessProbe,
    host: &dyn HostRunner,
    out: &mut dyn Write,
    warn: &mut dyn Write,
) -> Result<()> {
    let base_dir = GlobalConfig::load(config_dir)?.base_dir;
    let id = format!("pr-{number}");
    // A new task's location is the flag's, else the config's (P14); a task that exists runs
    // where its record says (decision 253), and a flag that says otherwise is refused rather
    // than quietly ignored.
    let location = match finish::exists(&base_dir, &id) {
        false => pipeline::location_here(&GlobalConfig::load(config_dir)?, opts.location, config)?,
        true => {
            let recorded = Prepared::open(&base_dir, &id)?.record.location;
            if let Some(flag) = opts.location.filter(|l| *l != recorded) {
                bail!(
                    "task {id} runs {} (its task.json says so), not {}; review it again without \
                     --{}, or remove it first with `sbxm task rm --pr {number}`",
                    where_(recorded),
                    where_(flag),
                    flag.as_str()
                );
            }
            recorded
        }
    };
    // A PR's review makes only a reviewer sandbox; checked before the slot.
    pipeline::check_planned(config_dir, &[pipeline::planned_reviewer(config)], backend)?;
    let _slot = check_disk(config_dir, opts, location, &id, warn)?;
    let backend = backend.located(location);
    let repo_name = resolve_repo(opts.repo.as_deref(), &opts.repo_root)?;
    // Checked before the refusal below, which prints it in a command.
    if let Some(base) = &opts.base {
        check_base(base)?;
    }
    // Issue 198: a head the local issue task's in-task review covered has its review already.
    // Only the task folders on this machine decide which commit that is; on GitHub only the head
    // and its `sbxm/review` status are read (issue 586: a review with no status counts as none).
    let mut pr_info = None;
    if !opts.force
        && let Some((task, commit)) = finish::reviewed_pr_task(&base_dir, &repo_name, number)
    {
        let pr = github.pr(&repo_name, number)?;
        // Issue 229: a closed, merged or fork PR is refused as such, never with a `--force` hint.
        pipeline::check_pr_reviewable(&pr, &repo_name)?;
        if pr.head_oid == commit
            && let Some(unread) = review::still_reviewed(github, &repo_name, &commit)
        {
            bail!(
                "PR #{number} is already reviewed at `{commit}`{unread}: its head is the commit task \
                 {task}'s in-task review covered, which `sbxm task finish` posted as the PR's \
                 review; to review it again anyway, run `{}`",
                review::review_pr_command(number, &repo_name, opts.base.as_deref(), true)
            );
        }
        pr_info = Some(pr);
    }
    let base_branch = match &opts.base {
        Some(base) => base.clone(),
        None => github.default_branch(&repo_name)?,
    };
    check_base(&base_branch)?;
    let clone_source = opts
        .clone_source
        .clone()
        .unwrap_or_else(|| format!("https://github.com/{repo_name}.git"));
    // A PR review makes no worker clone, so no committer identity is needed.
    let identity = Identity {
        name: "sbxm".into(),
        email: "sbxm@localhost".into(),
    };
    let ctx = Ctx {
        config_dir,
        repo: &repo_name,
        clone_source: &clone_source,
        base_branch: &base_branch,
        config,
        backend,
        github,
        identity: &identity,
        probe,
        host,
        sleep: &std::thread::sleep,
        // Empty in production while P8 (a) holds (slice 4).
        scoped_secrets: &[],
        disk: &opts.disk,
    };

    // A task that already exists is resumed when its review can be tried again (a failed
    // reviewer, failed gates); otherwise the refusal says what to do.
    let (mut prepared, _cloud_slot) = if finish::exists(&base_dir, &id) {
        let prepared = Prepared::open_locked(&base_dir, &id, probe)?;
        pipeline::check_can_review_pr(&prepared.record, probe)?;
        (prepared, slot::Slot::none())
    } else {
        let pr = match pr_info {
            Some(pr) => pr,
            None => github.pr(&repo_name, number)?,
        };
        // A new cloud task's cloud slot (issue 599): once the PR is known reviewable and the
        // reviewer's cloud preflight passed, before its folder and clone are made; the review
        // finds it held.
        let cloud_slot = match location {
            Location::Local => slot::Slot::none(),
            Location::Cloud => {
                pipeline::check_pr_reviewable(&pr, &repo_name)?;
                pipeline::take_cloud_slot_checked(
                    config_dir,
                    backend,
                    config,
                    pipeline::Makes {
                        worker: false,
                        reviewer: true,
                    },
                    &opts.disk,
                    Some(&id),
                    warn,
                )?
            }
        };
        let prepared = pipeline::prepare_pr_at(&ctx, &pr, location)?;
        for warning in prepared
            .warnings
            .iter()
            .filter(|w| !config.warnings.contains(w))
        {
            writeln!(warn, "warning: {warning}")?;
        }
        (prepared, cloud_slot)
    };

    let meta = record::task_dir(&base_dir, &id);
    let reviewed = task_log::live(out, |progress| {
        pipeline::review_pr(&ctx.env_with(progress), github, &mut prepared, opts.force)
    });
    print_said(out, warn, &mut prepared);
    let report = reviewed?;
    for warning in report
        .warnings
        .iter()
        .filter(|w| !config.warnings.contains(w))
    {
        writeln!(warn, "warning: {warning}")?;
    }
    if let Some(failed) = &report.gates_failed {
        writeln!(
            out,
            "{}",
            gates_failed_line(&id, failed, &meta.join("gates.log"))
        )?;
        bail!(
            "gates failed for {id}: `{}`; fix the PR, then run `sbxm task rm --pr {number}` and review it again",
            failed.command
        );
    }
    // A failed post (`report.post_error`) is returned below, after the round line and risk
    // warning print: a write failure here must not take its place (issue 179, M-1).
    let mut write_err: Option<anyhow::Error> = None;
    if let Some(reviewed) = &report.reviewed {
        match writeln!(
            out,
            "{id}: review round {}{}: {} must-fix finding(s){}",
            reviewed.round,
            reviewed_by(&prepared.record),
            reviewed.must_fix,
            review_file(&meta, reviewed.round)
        ) {
            Ok(()) => {
                write_err =
                    print_risk_warning(warn, reviewed.risk, reviewed.not_run.as_deref()).err()
            }
            Err(e) => write_err = Some(e.into()),
        }
    }
    if report.posted {
        writeln!(
            out,
            "{id}: the review was posted on PR #{number}; a copy is {}",
            meta.join("review.md").display()
        )?;
    }
    if let Some(post_error) = report.post_error {
        return Err(post_error);
    }
    if let Some(e) = write_err {
        return Err(e);
    }
    Ok(())
}
