//! `sbxm task loop [--cap N] [--issue N ...]` (issue 320, decision 245 (b) to (h)): works through
//! the open issues labeled `ready-for-worker` one task at a time (several at once with
//! `cloud_slots` set, [`parallel`], issue 615), end to end: `task run`, then
//! `task finish` (a draft PR for a work stop), then `task file-findings --create` for a clean
//! task; with `[loop] should_fix = "fix"` a clean task with should-fix findings sized S first gets
//! one fix round on them, `task resume --rounds 1 --should-fix` (decision 306, issue 510). It
//! pauses while 5 PRs await the user or the disk is low, resumes a task once after an
//! environment stop and parks it after a second, waits out a usage limit, and stops on an empty
//! queue (with a read-only report), two parked tasks in a row, `--cap`, the usage waits' total,
//! or a stop request between phases. One log row per task goes to the loop's own file under
//! `<base>/.sbxm/loop-logs/`, posted at the stop to the open `loop-log` issue (decision 305,
//! [`loop_log`]). Before each new issue it resolves the open PRs it opened that
//! GitHub reports conflicting with their base, with `task fix --pr N` (decision 298), then reads
//! the workflow runs of its PRs and of `main` (decision 299): a failed run is re-run once; a
//! second failure disarms the PR, or on `main` sets the pause that stops all arming until the
//! user runs `task loop --clear-pause`. A PR's second failure first gets one log-fix, ever, with
//! `task fix --pr N --check-run <id>` (decision 300).
//!
//! The phases go through [`Steps`] so the loop's rules are tested without sandboxes;
//! [`TaskSteps`] runs the real commands: an issue task's `task run` and `task resume` as child
//! `sbxm` processes ([`child`], issue 612), whose `outcome.json` and task record are all the loop
//! reads of how they ended (decision 321(2)); the other steps in this process, except that with
//! `cloud_slots` set the resolves, log-fixes and queued jobs run as children too
//! ([`job_children`], issue 633).

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};

use super::task_start::resolve_repo;
use super::{
    task_file_findings, task_finish, task_fix, task_log, task_resume, task_review, task_rm,
    task_run, template_build,
};
use crate::backend::{Location, SandboxBackend};
use crate::config::GlobalConfig;
use crate::disk;
use crate::github::{FailedJob, GitHubBackend, Issue, Mergeable, PrState, RunStatus, WorkflowRun};
use crate::harness::Harness;
use crate::notify::{self, Notification, Notifier, Shown};
use crate::run::results::format_timestamp;
use crate::settings::{Dirs, Placement};
use crate::slot;
use crate::task::config::{ShouldFix, TaskConfig};
use crate::task::finish::check_own_folder;
use crate::task::gates::HostRunner;
use crate::task::loop_pause::{self, Pause};
use crate::task::outcome;
use crate::task::queue::awaiting_rank;
use crate::task::queue::{self, Outcome, READY_LABEL, Report, Row, Skipped};
use crate::task::ready;
use crate::task::record::{self, Kind, Process, ProcessProbe, Record, Stage};
use crate::task::risk::Level;
use crate::task::runlog::{RunLog, Tee};
use crate::task::{
    findings, finish, location, lock, loop_log, medium, next, pipeline, pr_fix, real_check, resume,
    review, select, trial, window,
};

mod check;
pub mod child;
mod improvement;
mod job_children;
mod jobs;
mod parallel;
mod retro;
mod waiting;
pub use check::check;
pub(crate) use check::{reasons, skip_reason};

/// How many open PRs the loop opened may await the user before it pauses (decision 245(e)).
pub const PR_CAP: usize = 5;
pub use queue::LOOP_HOOK;
/// The key in a task record's `hooks` for a task a loop was running when it died (decision 310):
/// the dead process while its one resume is owed, `true` once the loop took it. One cut off again
/// after that is parked, never resumed a second time.
pub const RESUMED_HOOK: &str = "task_loop_resumed";

/// What a task record's [`RESUMED_HOOK`] says.
enum Owed {
    /// Nothing: no loop owes it a resume.
    None,
    /// Its resume is owed, for the cut-off process named.
    Due(Process),
    /// The loop took its resume already.
    Taken,
}

impl Owed {
    fn of(rec: &Record) -> Self {
        match rec.hooks.get(RESUMED_HOOK) {
            Some(serde_json::Value::Bool(true)) => Self::Taken,
            Some(value) => serde_json::from_value(value.clone()).map_or(Self::None, Self::Due),
            None => Self::None,
        }
    }
}
/// How often a pause looks again.
pub const PAUSE_POLL: Duration = Duration::from_secs(5 * 60);
/// How often a task's first phase is looked at for its record, to take its label off.
const LABEL_POLL: Duration = Duration::from_secs(2);

pub struct Options {
    /// The target repo's root, where `sbxm-task.toml` is (the loop writes nothing there).
    pub repo_root: PathBuf,
    /// `--issue N`, in the user's order; empty means the `ready-for-worker` queue.
    pub issues: Vec<u32>,
    /// `--cap N`: at most this many tasks.
    pub cap: Option<u32>,
    /// For tests: the GitHub repo, `owner/name`, instead of the checkout's origin.
    pub repo: Option<String>,
    /// `--wait` (issue 527, decision 310): on an empty queue, check again every [`PAUSE_POLL`]
    /// for a job file or a labelled issue instead of stopping, until a stop request.
    pub wait: bool,
}

/// One task's phases, as the loop runs them. Each writes its own screen output.
pub trait Steps {
    /// `task run --issue N`: start, gates, review and fix rounds, to `ready` or a stop.
    fn run(&self, issue: u32, out: &mut dyn Write, warn: &mut dyn Write) -> Result<()>;
    /// [`Self::run`] in `location`, as `--cloud` or `--local` would choose it; `None` leaves it to
    /// `[sandbox] location` (issue 600). A `Steps` that ignores the location needs no other.
    fn run_at(
        &self,
        issue: u32,
        location: Option<Location>,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Result<()> {
        let _ = location;
        self.run(issue, out, warn)
    }
    /// `task resume --issue N`: the task again from its recorded stage, to `ready`.
    fn resume(&self, issue: u32, out: &mut dyn Write, warn: &mut dyn Write) -> Result<()>;
    /// `task resume --issue N --rounds 1 --should-fix` (issue 510, decision 306): one fix round
    /// on a clean ready task's should-fix findings sized S, to `ready` again. Only called with
    /// `[loop] should_fix = "fix"`; a `Steps` that never runs with it needs no other.
    fn should_fix(&self, issue: u32, _out: &mut dyn Write, _warn: &mut dyn Write) -> Result<()> {
        bail!("no should-fix round for #{issue} here")
    }
    /// [`Self::run_at`] as the loop runs it (issue 612): how it ended, read from its outcome.
    /// [`TaskSteps`] runs it as a child `sbxm` process; this default runs it here and reads its
    /// result as the command's own `outcome.json` would say it, for a `Steps` that plays phases.
    fn run_task(
        &self,
        issue: u32,
        location: Option<Location>,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> PhaseEnd {
        PhaseEnd::here(out, warn, |out, warn| {
            self.run_at(issue, location, out, warn)
        })
    }
    /// [`Self::resume`] as the loop runs it: see [`Self::run_task`].
    fn resume_task(&self, issue: u32, out: &mut dyn Write, warn: &mut dyn Write) -> PhaseEnd {
        PhaseEnd::here(out, warn, |out, warn| self.resume(issue, out, warn))
    }
    /// [`Self::should_fix`] as the loop runs it: see [`Self::run_task`].
    fn should_fix_task(&self, issue: u32, out: &mut dyn Write, warn: &mut dyn Write) -> PhaseEnd {
        PhaseEnd::here(out, warn, |out, warn| self.should_fix(issue, out, warn))
    }
    /// A phase of task `issue` started and left running (issue 615), for a loop that runs several
    /// at once: polled for its end. [`TaskSteps`] starts it as a child `sbxm` process; this
    /// default runs it to its end here, through [`Self::run_task`] and its siblings.
    fn start_task(
        &self,
        issue: u32,
        phase: Phase,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Box<dyn Started + '_> {
        let ended = match phase {
            Phase::Run(location) => self.run_task(issue, location, out, warn),
            Phase::Resume => self.resume_task(issue, out, warn),
            Phase::ShouldFix => self.should_fix_task(issue, out, warn),
        };
        Box::new(Ended(Some(ended)))
    }
    /// A job's command started and left running (issue 633), for a loop that runs several
    /// children at once: a queued job's, a resolve's or a log-fix's; `slot` is where the loop
    /// expects it to run, for its window lines. [`TaskSteps`] starts it as a child `sbxm`
    /// process; this default runs it to its end here, through the step that runs it in-process.
    fn start_job(
        &self,
        job: &JobStep,
        slot: Location,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Box<dyn Started + '_> {
        let _ = slot;
        let ended = PhaseEnd::here(out, warn, |out, warn| match job {
            JobStep::Fix {
                pr,
                check_run: None,
            } => self.fix_pr(*pr, out, warn),
            JobStep::Fix {
                pr,
                check_run: Some(run),
            } => self.fix_check(*pr, *run, out, warn),
            JobStep::Review { pr } => self.review_pr(*pr, out, warn),
            JobStep::RunSpec(spec) => self.run_spec(spec, out, warn),
            JobStep::ShouldFixSpec(spec) => self.should_fix_spec(spec, out, warn),
            JobStep::ResumeSpec(spec) => self.resume_spec(spec, out, warn),
            JobStep::Template {
                profile,
                harness,
                warm,
            } => self
                .template_build(profile, *harness, warm.as_deref(), out, warn)
                .map(drop),
        });
        Box::new(Ended(Some(ended)))
    }
    /// `task finish --issue N`: its PR, a draft when something is left unresolved.
    fn finish(&self, issue: u32, out: &mut dyn Write, warn: &mut dyn Write) -> Result<()>;
    /// `task file-findings --issue N --create`: the review's should-fix findings as sized
    /// issues, without the loop's label; nothing when the review has none.
    fn file_findings(&self, issue: u32, out: &mut dyn Write, warn: &mut dyn Write) -> Result<()>;
    /// `task fix --pr N`: the base merged into the PR's branch in a sandbox, the gates and a
    /// narrow review, then the push (decisions 292, 298).
    fn fix_pr(&self, pr: u32, out: &mut dyn Write, warn: &mut dyn Write) -> Result<()>;
    /// `task fix --pr N --check-run <run>`: the PR's failed run fixed from its log in a sandbox,
    /// the gates and the in-task review, then the push (decision 300).
    fn fix_check(&self, pr: u32, run: u64, out: &mut dyn Write, warn: &mut dyn Write)
    -> Result<()>;
    /// `task rm --merged --yes`: removes the tasks whose PRs GitHub merged, archiving their text
    /// records first (decisions 195, 293).
    fn rm_merged(&self, out: &mut dyn Write, warn: &mut dyn Write) -> Result<()>;
    /// `task review --pr N --force`, for a queued `review` job (issues 525, 649). A
    /// `Steps` that never runs one needs no other.
    fn review_pr(&self, pr: u32, _out: &mut dyn Write, _warn: &mut dyn Write) -> Result<()> {
        bail!("no review of PR #{pr} here")
    }
    /// `template build <profile> --harness <harness>`, with `warm` `--warm <repo>`, for a queued
    /// `template` job (issue 524): the new template's tag. A `Steps` that never runs one needs no
    /// other.
    fn template_build(
        &self,
        profile: &str,
        _harness: Harness,
        _warm: Option<&Path>,
        _out: &mut dyn Write,
        _warn: &mut dyn Write,
    ) -> Result<String> {
        bail!("no template build of {profile} here")
    }
    /// `task run --spec FILE`, for a queued `spec` job (issue 524): to `ready` or a stop. A
    /// `Steps` that never runs one needs none of the spec steps.
    fn run_spec(&self, spec: &Path, _out: &mut dyn Write, _warn: &mut dyn Write) -> Result<()> {
        bail!("no spec task of {} here", spec.display())
    }
    /// `task resume --spec FILE --rounds 1 --should-fix`: a spec job's should-fix round
    /// (decision 306).
    fn should_fix_spec(
        &self,
        spec: &Path,
        _out: &mut dyn Write,
        _warn: &mut dyn Write,
    ) -> Result<()> {
        bail!("no should-fix round of {} here", spec.display())
    }
    /// `task resume --spec FILE`: a spec job's task released from its hold before review (issue
    /// 727) merges the base, runs its gates again and gets its review.
    fn resume_spec(&self, spec: &Path, _out: &mut dyn Write, _warn: &mut dyn Write) -> Result<()> {
        bail!("no resume of {} here", spec.display())
    }
    /// `task finish --spec FILE`: through the `[finish] sink` of the checkout's `sbxm-task.toml`.
    fn finish_spec(&self, spec: &Path, _out: &mut dyn Write, _warn: &mut dyn Write) -> Result<()> {
        bail!("no finish of {} here", spec.display())
    }
    /// Takes in `process`, a child of a dead loop the loop adopted (issue 643), so the loop's
    /// second Ctrl-C ends it with the children it started. [`TaskSteps`] hands it to its
    /// spawner; a `Steps` that only plays phases needs no other.
    fn adopted(&self, process: &Process) {
        let _ = process;
    }
    /// The free-disk check of `sbx`'s sandbox drive: an error while it is under `min_free_disk`.
    fn room(&self) -> Result<()>;
    /// [`Self::room`] for a step that runs in `location` (`None`: as `[sandbox] location` says):
    /// a cloud step needs no room on this machine (review M-1 of issue 600). The loop asks only
    /// this one, always with the step's own location. A `Steps` without a disk of its own needs
    /// no other.
    fn room_for(&self, location: Option<Location>) -> Result<()> {
        let _ = location;
        self.room()
    }
}

/// A phase of an issue task, as the loop starts it (issue 615).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// `task run`, in this location (`None`: as `[sandbox] location` says).
    Run(Option<Location>),
    /// `task resume`.
    Resume,
    /// `task resume --rounds 1 --should-fix` (decision 306).
    ShouldFix,
}

/// A job's command as the loop starts it as a child (issue 633): a queued job's, or the loop's
/// own resolve (decision 298) or log-fix (decision 300).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobStep {
    /// `task fix --pr N`, with `check_run` `--check-run <id>`.
    Fix { pr: u32, check_run: Option<u64> },
    /// `task review --pr N`.
    Review { pr: u32 },
    /// `task run --spec FILE`.
    RunSpec(PathBuf),
    /// `task resume --spec FILE --rounds 1 --should-fix` (decision 306).
    ShouldFixSpec(PathBuf),
    /// `task resume --spec FILE`: a spec task released from its hold before review (issue 727).
    ResumeSpec(PathBuf),
    /// `template build <profile> --harness <harness>`, with `warm` `--warm <checkout>`.
    Template {
        profile: String,
        harness: Harness,
        warm: Option<PathBuf>,
    },
}

/// A task's phase the loop started and supervises (issue 615).
pub trait Started {
    /// How it ended, once it has, given once; `None` while it runs. `out` is the loop's window.
    fn poll(&mut self, out: &mut dyn Write) -> Option<PhaseEnd>;
}

/// A phase that already ended: its end, given once.
pub struct Ended(pub Option<PhaseEnd>);

impl Started for Ended {
    fn poll(&mut self, _out: &mut dyn Write) -> Option<PhaseEnd> {
        self.0.take()
    }
}

/// How a task's phase ended, as the loop reads it (issue 612, decision 321(2)): the outcome its
/// command wrote, never its error type or its output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PhaseEnd {
    /// The `outcome.json` the phase's command wrote as it ended.
    Outcome(outcome::Outcome),
    /// No outcome once the child exited: it was killed or crashed, an interrupted run. What is
    /// known of its end.
    Missing(String),
    /// An `outcome.json` that doesn't parse or names an unknown kind: its text and why. Read as a
    /// failure, quoting the text, and trusted no further.
    Unreadable { text: String, why: String },
}

impl PhaseEnd {
    /// A phase run in this process, ended as its command's `outcome.json` would say.
    pub fn here(
        out: &mut dyn Write,
        warn: &mut dyn Write,
        step: impl FnOnce(&mut dyn Write, &mut dyn Write) -> Result<()>,
    ) -> Self {
        let mut out = Capture {
            inner: out,
            text: Vec::new(),
        };
        let mut warn = Capture {
            inner: warn,
            text: Vec::new(),
        };
        let result = step(&mut out, &mut warn);
        let mut text = out.text;
        text.extend(warn.text);
        Self::Outcome(outcome::Outcome::of(
            &result,
            &String::from_utf8_lossy(&text),
        ))
        .masked()
    }

    /// Every text it carries masked as `run.log` masks it (`runlog::redact`): what the loop
    /// says and logs of it never shows a secret value.
    fn masked(self) -> Self {
        let redact = |text: &str| crate::task::runlog::redact(text);
        match self {
            Self::Outcome(o) => Self::Outcome(outcome::Outcome {
                detail: redact(&o.detail),
                ..o
            }),
            Self::Missing(why) => Self::Missing(redact(&why)),
            Self::Unreadable { text, why } => Self::Unreadable {
                text: redact(&text),
                why: redact(&why),
            },
        }
    }

    /// What `outcome.json` in the task folder `dir` says, once the phase's child has exited, or
    /// for a task with no folder the file `elsewhere` the loop named to it; `exit` says how it
    /// exited, for one that left neither.
    pub fn read(dir: &Path, elsewhere: &Path, exit: &str) -> Self {
        let read = match outcome::read(dir) {
            outcome::Read::Missing => outcome::read_file(elsewhere),
            read => read,
        };
        match read {
            outcome::Read::Outcome(o) => Self::Outcome(o),
            outcome::Read::Missing => {
                Self::Missing(format!("the task's child sbxm {exit} and wrote no outcome"))
            }
            outcome::Read::Unreadable { text, why } => Self::Unreadable { text, why },
        }
        .masked()
    }

    /// The window's word for it: the outcome's kind, or why there is none.
    fn summary(&self) -> String {
        match self {
            Self::Outcome(o) => o.end.name().to_owned(),
            Self::Missing(why) => format!("no outcome: {why}"),
            Self::Unreadable { why, .. } => format!("an unreadable outcome: {why}"),
        }
    }

    /// As a command's result: `Ok` when ready.
    fn result(&self) -> Result<()> {
        match self.kind() {
            outcome::Kind::Ready => Ok(()),
            _ => Err(self.error()),
        }
    }

    /// The kind it is read as: a missing or unreadable outcome is a failure.
    fn kind(&self) -> outcome::Kind {
        match self {
            Self::Outcome(o) => o.end,
            Self::Missing(_) | Self::Unreadable { .. } => outcome::Kind::Failed,
        }
    }

    /// The error the loop's lines and rows quote. `sbx`'s lapsed sign-in is rebuilt from `sbx`'s
    /// words, so the loop's stop names the commands that go on, as before.
    fn error(&self) -> anyhow::Error {
        match self {
            Self::Outcome(o)
                if o.end == outcome::Kind::SignedOut
                    && o.provider.as_deref() == Some(outcome::SBX) =>
            {
                pipeline::NotSignedIn::new(o.detail.clone()).into()
            }
            Self::Outcome(o) if o.end == outcome::Kind::Ready => {
                anyhow!("the task did not reach ready")
            }
            Self::Outcome(o) => anyhow!("{}", o.detail),
            Self::Missing(why) => anyhow!("{why}"),
            Self::Unreadable { text, why } => anyhow!("{why}; it said {:?}", text.trim()),
        }
    }
}

/// The clock, the waiting and the user's stop request, injected so tests don't wait.
pub struct Env<'a> {
    /// Seconds since the epoch.
    pub now: &'a dyn Fn() -> u64,
    pub sleep: &'a dyn Fn(Duration),
    /// Asked between phases: `true` ends the loop there.
    pub stop_requested: &'a dyn Fn() -> bool,
}

/// What a Ctrl-C press means (the user's answer, 2026-11-02).
#[derive(Debug, PartialEq, Eq)]
pub enum Press {
    /// Stop after the current task.
    First,
    /// Stop now.
    Again,
}

/// The loop's stop request, set from the Ctrl-C handler `main` installs for `task loop`.
#[derive(Default)]
pub struct StopFlag(std::sync::atomic::AtomicU32);

impl StopFlag {
    /// Counts one press.
    pub fn press(&self) -> Press {
        use std::sync::atomic::Ordering;
        match self.0.fetch_add(1, Ordering::SeqCst) {
            0 => Press::First,
            _ => Press::Again,
        }
    }

    /// Whether a stop was asked: what `Env::stop_requested` reads.
    pub fn requested(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst) > 0
    }
}

/// `<base>/.sbxm/task-loop.lock`: held while a loop runs; dropping it removes the file while it
/// still names this process.
struct LoopLock {
    path: PathBuf,
    me: String,
    file: queue::LockFile,
}

impl LoopLock {
    /// Changes the progress a loop started with `--issue` records (issue 493) and rewrites the
    /// lock, through a temporary file renamed over it, since `sbxm status` reads it meanwhile.
    /// A labeled-queue loop records none, so nothing is written. A lock no longer this process's
    /// (removed by hand) is not written again.
    fn record(&mut self, change: impl FnOnce(&mut queue::Progress)) -> Result<()> {
        let Some(progress) = self.file.progress.as_mut() else {
            return Ok(());
        };
        change(progress);
        self.rewrite()
    }

    /// Names the issues whose children this loop adopted (issue 643) in its lock, for `sbxm
    /// status`, and drops the dead loops it kept since the take-over (issue 710): their cut-off
    /// tasks are marked owed by now. Unwritten, both stay as they were, so the lock is left on
    /// disk with the dead loops in it for the next loop.
    fn adopted(&mut self, children: Vec<queue::AdoptedChild>) -> Result<()> {
        if children.is_empty() && self.file.took_over.is_empty() {
            return Ok(());
        }
        let took_over = std::mem::take(&mut self.file.took_over);
        let before = std::mem::replace(&mut self.file.adopted, children);
        let written = self.rewrite();
        if written.is_err() {
            self.file.adopted = before;
            self.file.took_over = took_over;
        }
        written
    }

    /// Records in the lock when the loop began an idle wait (`Some`), or that it no longer waits
    /// (`None`), for `sbxm status` (issue 671); the lock is written only when this changes it.
    fn idle(&mut self, at: Option<u64>) -> Result<()> {
        let at = at.map(format_timestamp);
        if self.file.idle_check == at {
            return Ok(());
        }
        self.file.idle_check = at;
        self.rewrite()
    }

    /// Records in the lock the retro alert's line for `sbxm status` (`Some` while a retro is due,
    /// issue 714); the lock is written only when this changes it.
    fn retro(&mut self, line: Option<String>) -> Result<()> {
        if self.file.retro_due == line {
            return Ok(());
        }
        self.file.retro_due = line;
        self.rewrite()
    }

    /// Writes the lock again, through a temporary file renamed over it, since `sbxm status` reads
    /// it meanwhile; one no longer this process's (removed by hand) is not written again.
    fn rewrite(&mut self) -> Result<()> {
        if !fs::read_to_string(&self.path).is_ok_and(|text| text == self.me) {
            return Ok(());
        }
        let me = serde_json::to_string(&self.file)?;
        let tmp = self.path.with_extension("lock.tmp");
        fs::write(&tmp, &me).with_context(|| format!("cannot write {}", tmp.display()))?;
        if let Err(e) = fs::rename(&tmp, &self.path) {
            let _ = fs::remove_file(&tmp);
            return Err(e).with_context(|| format!("cannot write {}", self.path.display()));
        }
        self.me = me;
        Ok(())
    }
}

impl Drop for LoopLock {
    /// A lock that still holds the dead loops it took over (issue 710) is left: this loop
    /// stopped before it marked their tasks, so the next loop takes it over and does.
    fn drop(&mut self) {
        if self.file.took_over.is_empty()
            && fs::read_to_string(&self.path).is_ok_and(|text| text == self.me)
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Takes the loop's lock for this process, as `template build` takes its own (decision 212): a
/// lock whose process is alive refuses the second loop; one whose process is gone is taken over.
/// A loop started with `--issue` writes its list and its `--cap` into the lock too, for `sbxm
/// status` (issue 477); a labeled-queue loop writes its process alone, as before.
/// Returns the lock and, when it took over a lock whose process is gone, that dead loop's lock
/// (decision 310: the tasks it was running are resumed; issue 643: its live children, and the
/// ones it adopted, are adopted). The new lock names that loop, and the ones its lock still held,
/// in the same write, until [`LoopLock::adopted`] drops them (issue 710): a loop that stops
/// before then leaves them all to the next, in a list that stays flat however many loops fail.
fn take_lock(
    base_dir: &Path,
    opts: &Options,
    probe: &dyn ProcessProbe,
    warn: &mut dyn Write,
) -> Result<(LoopLock, Option<queue::LockFile>)> {
    let path = queue::lock_path(base_dir);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    let listed = !opts.issues.is_empty();
    let contents = queue::LockFile {
        process: Process::current(probe),
        issues: opts.issues.clone(),
        cap: opts.cap.filter(|_| listed),
        progress: listed.then(queue::Progress::default),
        adopted: Vec::new(),
        idle_check: None,
        took_over: Vec::new(),
        retro_due: None,
    };
    let mut dead: Option<queue::LockFile> = None;
    for _ in 0..3 {
        let contents = queue::LockFile {
            took_over: dead
                .as_ref()
                .map(queue::LockFile::taken_over)
                .unwrap_or_default(),
            ..contents.clone()
        };
        let me = serde_json::to_string(&contents)?;
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                let lock = LoopLock {
                    path,
                    me,
                    file: contents,
                };
                file.write_all(lock.me.as_bytes())
                    .with_context(|| format!("cannot write {}", lock.path.display()))?;
                return Ok((lock, dead));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e).with_context(|| format!("cannot create {}", path.display())),
        }
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
        };
        let held: queue::LockFile = serde_json::from_str(&text).with_context(|| {
            format!(
                "cannot read the loop lock {}; if no `sbxm task loop` is running, delete it",
                path.display()
            )
        })?;
        if held.process.alive(probe) {
            bail!(
                "a `sbxm task loop` is already running (process {}, started {}); wait for it to \
                 stop, or stop it",
                held.process.pid,
                held.process.started_at
            );
        }
        // Removed only if it is still the dead loop's: a loop that took over meanwhile is live.
        if fs::read_to_string(&path).is_ok_and(|again| again == text) {
            fs::remove_file(&path).with_context(|| format!("cannot remove {}", path.display()))?;
            writeln!(
                warn,
                "took over the lock of a loop that is no longer running (process {}, started {})",
                held.process.pid, held.process.started_at
            )?;
            dead = Some(held);
        }
    }
    bail!(
        "cannot take the loop lock {}; another `sbxm task loop` may have started, try again",
        path.display()
    )
}

/// Passes output on and keeps a copy, so a usage limit the harness printed is seen too.
struct Capture<'a> {
    inner: &'a mut dyn Write,
    text: Vec<u8>,
}

impl Write for Capture<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let written = self.inner.write(buf)?;
        self.text.extend_from_slice(&buf[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// How one task ended, for its log row and the loop's stop rules.
enum End {
    /// Finished into a PR, a draft for a work stop.
    Done { ready: u64, outcome: String },
    /// Stopped short of `ready` twice, or its finish failed: left as it is for the user. `ready`:
    /// when it reached ready, for one whose finish failed.
    Parked { ready: Option<u64>, outcome: String },
    /// Refused before anything was written: not a task.
    Refused(String),
    /// Its lock is held by a live command run by hand (issue 409): left as it is, nothing
    /// written, and tried again after the loop's next task.
    Held(Retry),
    /// Finished or removed by a command run by hand while its lock was held (review M-1 of issue
    /// 409): that command's, so no row, not counted and not parked. The line saying why.
    Taken(String),
    /// Cut short by a stop request after one of its phases ran: logged, never counted as parked
    /// (a requested stop exits 0, decision 310; review M-1 of issue 570).
    Stopped(String),
    /// Held before its review while its changed files overlap other open work (issue 727): no
    /// row yet, not counted; the loop releases it at a later pass ([`Loop::release_holds`]). The
    /// line saying so.
    OnHold(String),
}

/// A child of a dead loop that outlived it, adopted by this loop (issue 643).
struct Adopted {
    issue: u32,
    title: String,
    /// When its task started: its log row's start.
    started: u64,
    /// Where it runs, as its record says.
    slot: Location,
    /// Its process, as its record names it: none for one that ended normally, which clears it
    /// (issue 680).
    process: Option<Process>,
    /// The failures in a row it had already: 1 when it is the one resume a loop took after a
    /// cut-off ([`RESUMED_HOOK`], decision 310), so a failure of it parks it.
    failures: u32,
    /// The owner its record names: the loop that started it.
    owner: Process,
    /// Whether its process had ended, with its `outcome.json`, before this loop started (issue
    /// 657): the loop acts on that outcome at once.
    ended: bool,
    /// Its issue's size, from its `size:` label as a fresh start reads it (issue 687).
    size: Option<String>,
}

/// What became of an adopted child that ended with no outcome.
enum CutOff {
    /// Its resume is owed: it is resumed once, as a task cut off at a restart.
    Owed,
    /// Its resume was taken already: parked, with this outcome for its row.
    Parked(String),
    /// A live command run by hand holds its lock: left to it, with this line.
    Left(String),
}

/// What a claim found under the task's lock.
enum Claimed {
    /// Marked as the loop's.
    Marked,
    /// Already finished, by a command run by hand: not marked. Its PR, when one is recorded.
    Finished(Option<String>),
}

/// The line for a task a command run by hand finished, into `pr` when one is recorded; `named`
/// is its issue with the title (issue 246).
fn finished_by_hand(named: &str, pr: Option<&str>) -> String {
    let into = pr.map_or_else(String::new, |url| format!(" into {url}"));
    format!("{named}: finished by a command run by hand{into}; the loop leaves it to that command")
}

/// Where a task whose lock was held goes on from when it is tried again.
#[derive(Clone, Copy)]
enum Retry {
    /// Its claim and `task finish`; `ready`: when it reached ready.
    Finish { ready: u64 },
    /// Its `task resume`, after this many failures in a row.
    Resume { failures: u32 },
}

/// A task left for a lock held by hand, with what its log row needs once it ends.
struct Held {
    issue: u32,
    title: String,
    size: Option<String>,
    started: u64,
    stops: Vec<(String, u64)>,
    retry: Retry,
    /// Cut off when a loop died (decision 310): marked as taken when the loop takes it.
    cut_off: bool,
}

impl Held {
    /// The line naming what is left when the loop stops before trying it again.
    fn left(&self) -> String {
        let issue = self.issue;
        if self.cut_off {
            return format!(
                "{} was cut off when a loop stopped and not resumed yet; the next loop resumes it, \
                 or continue it with `sbxm task resume --issue {issue}`",
                crate::title::named(&format!("#{issue}"), &self.title)
            );
        }
        let command = match self.retry {
            Retry::Finish { .. } => "finish",
            Retry::Resume { .. } => "resume",
        };
        format!(
            "{} was not tried again after its lock was held; continue it with `sbxm task \
             {command} --issue {issue}`",
            crate::title::named(&format!("#{issue}"), &self.title)
        )
    }
}

/// The line for a task whose `phase` was skipped because a live command holds its lock; `named`
/// is its issue with the title (issue 246).
fn held_line(named: &str, phase: &str, e: &anyhow::Error) -> String {
    let why = e
        .downcast_ref::<lock::InUse>()
        .map_or_else(|| format!("{e:#}"), lock::InUse::describe);
    format!(
        "{named}: its `task {phase}` is skipped for now: {why}; the loop tries it again after \
         its next task"
    )
}

/// Why the whole loop stops early.
enum Halt {
    /// A stop was asked before the task started: nothing to log.
    Stopped,
    UsageLimit(Duration),
    /// A lapsed sign-in, `sbx`'s or a harness's (issue 445): it never fixes itself.
    SignIn(anyhow::Error),
    Error(anyhow::Error),
}

struct Loop<'a> {
    config_dir: &'a Dirs,
    /// The checkout the loop runs from: a queued warm template build warms from it (issue 524).
    repo_root: PathBuf,
    base_dir: PathBuf,
    repo: String,
    settings: crate::task::config::Loop,
    steps: &'a dyn Steps,
    github: &'a dyn GitHubBackend,
    probe: &'a dyn ProcessProbe,
    env: &'a Env<'a>,
    /// The waits in a row for a usage limit (decision 6).
    usage_waited: Duration,
    /// Warnings already given, so a pause's polls don't repeat them.
    warned: HashSet<String>,
    /// Lines already said, so a skip seen again on the next pick isn't repeated.
    said: HashSet<String>,
    /// The (PR, base tip) pairs a resolve was tried for (decision 298): at most one each.
    resolves: HashSet<(u32, String)>,
    /// The PRs whose resolve failed: left to the user for the rest of the run.
    unresolved: HashSet<u32>,
    /// The PRs this run armed, watched for their merge commit (decision 299, answer 4).
    armed: HashSet<u32>,
    /// The commits of `main` watched until each of their runs is over and acted on (review M-1
    /// to M-3): merge commits of PRs this run armed, and every tip seen.
    watched: Vec<Watched>,
    /// The runs whose failed jobs this run re-ran, so a lagging answer isn't re-run twice.
    reruns: HashSet<u64>,
    /// When each run that failed at its checkout was last re-run, or first seen failed after an
    /// earlier attempt (decision 374): the next re-run is 30 minutes later at the earliest.
    checkout_reruns: HashMap<u64, u64>,
    /// The runs whose exhausted checkout failure was reported on `main` (decision 374): once per
    /// run, whatever commit or watch entry found it.
    checkout_reported: HashSet<u64>,
    /// The (PR, run) exhausted checkout failures reported on the PR (decision 374), once each.
    /// Apart from [`failed_twice`](Self::failed_twice): a run reported here that later fails in
    /// its tests still takes the ordinary path.
    checkout_pr_reported: HashSet<(u32, u64)>,
    /// The PRs whose disarm for an exhausted checkout failed, with the head it was for: tried
    /// again at a later pass that confirms an exhausted checkout run on that head, whichever run
    /// it is. Kept across a pass that confirms none (a job list that can't be read, a re-run
    /// going); dropped only by a successful disarm, a PR seen unarmed or a new head.
    checkout_disarm_pending: HashMap<u32, String>,
    /// The (PR, run) second failures already acted on: said once.
    failed_twice: HashSet<(u32, u64)>,
    /// The PRs a log-fix was tried for in this run (decision 300), whether or not it got as far
    /// as a task record: one per PR, ever, with the records counting across runs.
    log_fixed: HashSet<u32>,
    /// The PRs disarmed on a second failure whose log-fix is still to come (review M-1): they
    /// count as armed for its re-arm (decision 298).
    disarmed_for_log_fix: HashSet<u32>,
    /// The PRs whose `go` label couldn't be taken off (or whose labels couldn't be read) before a
    /// resolve or log-fix pushed onto them (issue 548): their `go` counts as absent, for the
    /// window #550 arms by ([`window::decide`]'s `go_ignored`).
    go_unremoved: HashSet<u32>,
    /// The (commit, run) second failures on `main` already paused for (or found paused): a pause
    /// the user cleared isn't set again for the same run.
    paused_for: HashSet<(String, u64)>,
    /// The (PR, head) pairs this run armed (issue 550): the step that re-checks waiting PRs
    /// doesn't arm the same head again after the user disarmed it.
    armed_heads: HashSet<(u32, String)>,
    /// The (PR, head) pairs whose run failed again after a re-run (decision 299): left to the
    /// user, never armed by the step that re-checks waiting PRs (issue 550).
    ci_left: HashSet<(u32, String)>,
    /// The medium-risk PRs this run armed, with what the trial records of them, until their
    /// merge is recorded on the trial's issue (issue 550, answer 2); at the start, those an
    /// earlier loop armed, from their task records (issue 712), which are in [`armed`](Self::armed)
    /// too.
    medium_armed: HashMap<u32, trial::Armed>,
    /// The medium-risk PRs this run armed that merged: a red `main` on their merge commit is a
    /// break of the trial (answer 3).
    medium_merged: HashSet<u32>,
    /// The trial comments still to post, tried again at each pass until they are (review M-4).
    trial_pending: Vec<waiting::Pending>,
    log: PathBuf,
    /// Whether this loop wrote a row to [`log`](Self::log): only then is it posted.
    logged: bool,
    /// The notifier and the keys shown (issue 530); `None` with `[notify] toasts = false` or no
    /// notifier wired: nothing shown, nothing written.
    notify: Option<(&'a dyn Notifier, Shown)>,
    /// `cloud_slots`: unset, the loop runs no issue in the cloud by its label (decision
    /// 317(3), issue 600).
    cloud_slots: Option<u32>,
    /// `sandbox_slots = 0`: nothing runs locally (decision 353).
    cloud_only: bool,
    /// Where each issue taken runs, from its labels when it was taken (issue 600): read by its
    /// `task run`; `None` (or absent) leaves it to `[sandbox] location`.
    locations: HashMap<u32, Option<Location>>,
    /// With `cloud_slots` set, how many children run at once in each place (issue 615); `None`:
    /// one task at a time.
    slots: Option<parallel::Slots>,
    /// Where each running child runs, for the loop's own steps that wait for a free slot.
    children: Vec<Location>,
    /// Where `[sandbox] location` runs a step that names no location.
    default_location: Location,
    /// Whether the loop waits for its running children to end before it stops (issue 615).
    draining: bool,
    /// The running children that wait out a usage limit: no step of the loop's own that would use
    /// a provider one holds starts meanwhile (317(10)).
    usage_holds: Vec<parallel::Hold>,
    /// `sbxm-task.toml` as the loop read it: the worker and reviewer harnesses whose providers a
    /// step uses (317(10)).
    roles: TaskConfig,
    /// The job children running (issue 633): resolves, log-fixes and queued jobs.
    jobs: Vec<job_children::JobChild<'a>>,
    /// The queued `run` jobs taken in this pass, started as task children before any new issue
    /// (issue 633).
    run_jobs: Vec<jobs::RunJob>,
    /// The issues of the running task children (issue 633): a queued `run` job of one waits.
    running_issues: Vec<u32>,
    /// When the retro alert last checked (issue 714): it checks again an hour later at the
    /// earliest, a failed check too.
    retro_checked: Option<u64>,
    /// What the retro alerts this run commented on are about ([`retro::Due::about`]).
    retro_commented: HashSet<String>,
    /// When the improvement review's check last ran (issue 715): again an hour later at the
    /// earliest, a failed check too.
    improvement_checked: Option<u64>,
    /// The lines of the improvement review's check this run logged that are said once a run (an
    /// `areas.md` that can't be used, say), not once an hour.
    improvement_noted: HashSet<String>,
}

impl Loop<'_> {
    fn now(&self) -> u64 {
        (self.env.now)()
    }

    /// Shows `note` unless its key was shown before (issue 530, answer 4). A notification that
    /// fails to show is one warning, and its key is recorded all the same (answer 5).
    fn notify(
        &mut self,
        note: Notification,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Result<()> {
        let Some((notifier, shown)) = self.notify.as_mut() else {
            return Ok(());
        };
        if shown.contains(&note.key) {
            return Ok(());
        }
        if let Err(e) = notifier.show(&note, out) {
            writeln!(
                warn,
                "warning: the notification \"{}\" could not be shown: {e:#}; the loop goes on",
                note.title
            )?;
        }
        if let Err(e) = shown.record(&note.key) {
            self.warn_once(
                warn,
                format!("{e:#}; a notification may be shown again after a restart"),
            )?;
        }
        Ok(())
    }

    /// What a notification's click opens when it has no URL: the loop's log file.
    fn log_click(&self) -> String {
        notify::file_url(&self.log)
    }

    fn say_once(&mut self, out: &mut dyn Write, text: String) -> Result<()> {
        if self.said.insert(text.clone()) {
            writeln!(out, "{text}")?;
        }
        Ok(())
    }

    /// The first phase of a task whose issue still has the loop's label, with the label taken off
    /// as soon as the task's record exists (decision 4, review M-2): the record is written before
    /// the worker's sandbox is made, so the label is gone while the worker runs. A run refused
    /// before any write leaves the issue in the queue. Returns the phase's result and, if the
    /// label was taken off meanwhile, how that went.
    fn run_unlabeling<T>(&self, issue: u32, step: impl FnOnce() -> T) -> (T, Option<Result<()>>) {
        let task_json = self.task_dir(issue).join("task.json");
        let (github, repo) = (self.github, self.repo.as_str());
        let (done, ended) = mpsc::channel::<()>();
        std::thread::scope(|scope| {
            let watcher = scope.spawn(move || {
                loop {
                    if task_json.is_file() {
                        return Some(github.issue_labels(
                            repo,
                            issue,
                            &[],
                            &[READY_LABEL.to_owned()],
                        ));
                    }
                    if !matches!(
                        ended.recv_timeout(LABEL_POLL),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        return None;
                    }
                }
            });
            let result = step();
            drop(done);
            (result, watcher.join().unwrap_or(None))
        })
    }

    /// After a phase: the label's removal reported, or done now if the watcher didn't see the
    /// record in time. `true` once the label is no longer the loop's to take off.
    fn unlabeled(
        &mut self,
        issue: u32,
        removed: Option<Result<()>>,
        warn: &mut dyn Write,
    ) -> Result<bool> {
        let removed = match removed {
            Some(removed) => removed,
            None if self.record(issue).is_some() => {
                self.github
                    .issue_labels(&self.repo, issue, &[], &[READY_LABEL.to_owned()])
            }
            None => return Ok(false),
        };
        if let Err(e) = removed {
            self.warn_once(
                warn,
                format!(
                    "{issue_named}'s {READY_LABEL} label could not be removed: {e:#}",
                    issue_named = self.issue_named(issue)
                ),
            )?;
        }
        Ok(true)
    }

    fn warn_once(&mut self, warn: &mut dyn Write, text: String) -> Result<()> {
        if self.warned.insert(text.clone()) {
            writeln!(warn, "warning: {text}")?;
        }
        Ok(())
    }

    /// The open PRs a loop opened that await the user (decision 3): every issue task of this repo
    /// a loop finished ([`LOOP_HOOK`]) whose record names a PR that is open and has no auto-merge
    /// armed, each PR once. A PR that can't be read (gone, or `gh` failing) is left out with a
    /// warning.
    fn awaiting_prs(&mut self, warn: &mut dyn Write) -> Result<Vec<u32>> {
        let mut awaiting = Vec::new();
        for pr in queue::loop_prs(&self.base_dir, &self.repo)? {
            let Some(number) = pr.number else {
                self.warn_once(
                    warn,
                    format!(
                        "task {} names a PR this loop can't read the number of ({}); not \
                         counted among the PRs awaiting you",
                        pr.task, pr.url
                    ),
                )?;
                continue;
            };
            match self.github.pr_merge_state(&self.repo, number) {
                Ok(state) if queue::awaits_user(state) => awaiting.push(number),
                Ok(_) => {}
                Err(e) => self.warn_once(
                    warn,
                    format!(
                        "task {} names {pr_named}, which can't be read ({e:#}); not counted \
                         among the PRs awaiting you",
                        pr.task,
                        pr_named = self.pr_named(number)
                    ),
                )?,
            }
        }
        awaiting.sort_unstable();
        awaiting.dedup();
        Ok(awaiting)
    }

    /// (a) of issue 530: a notification for each PR a loop opened or continued that awaits the
    /// user's merge because the loop won't arm it: a draft, a risk above low after the path
    /// rules, or a low risk whose review left checks not run or an unknown not-run list (issue
    /// 555). Keyed by the PR and its head, so a new push after a fix round notifies again. A PR
    /// that can't be read is left for the next step ([`awaiting_prs`](Self::awaiting_prs) warns
    /// about it).
    fn notify_awaiting(&mut self, out: &mut dyn Write, warn: &mut dyn Write) -> Result<()> {
        if self.notify.is_none() {
            return Ok(());
        }
        for pr in queue::loop_finished_prs(&self.base_dir, &self.repo)? {
            let Some(number) = pr.number else {
                continue;
            };
            let Ok(state) = self.github.pr_merge_state(&self.repo, number) else {
                continue;
            };
            if !queue::awaits_user(state) {
                continue;
            }
            let Some(own) = self.record_of(&pr.task) else {
                continue;
            };
            let head = match self.github.pr(&self.repo, number) {
                Ok(info) => info.head_oid,
                Err(e) => {
                    self.warn_once(
                        warn,
                        format!(
                            "{pr_named}'s head can't be read ({e:#}); its notification waits for \
                             the next step",
                            pr_named = self.pr_named(number)
                        ),
                    )?;
                    continue;
                }
            };
            // The PR's draft state is that of the task whose review covered its head (review M-1
            // of issue 530): a resolve or log-fix pushed onto it, else the task that opened it.
            // Its risk is the highest of its whole review history, the task that opened it and
            // every fix pushed onto it: a later narrow review doesn't clear the risk an earlier
            // one left (decision 298(3), second review of issue 530).
            let risk = self.history_risk(number, Some(&own));
            let check = real_check_of(&self.base_dir, Some(&own)).ok().flatten();
            let source = medium_source(&own);
            // A medium PR's real check, when its issue names one, held as the arm paths hold it.
            let real_held = risk == Some(Level::Medium)
                && check.is_some()
                && self
                    .real_check_refusal(Some(&own), number, &head, warn)?
                    .is_some();
            let rec = self
                .fixes_of(number)
                .into_iter()
                .find(|fix| {
                    fix.review
                        .as_ref()
                        .is_some_and(|r| r.commit.as_deref() == Some(head.as_str()))
                })
                .unwrap_or(own);
            let Some(review) = rec.review.as_ref() else {
                continue;
            };
            let risk = risk
                .into_iter()
                .chain([review.risk])
                .max_by_key(|&risk| awaiting_rank(risk))
                .unwrap_or(review.risk);
            let (what, reason, next) = if state.draft
                || rec.stopped.is_some()
                || review.must_fix > 0
            {
                let reason = match rec.stopped {
                    Some(stopped) => format!("a draft: work stop {}", stopped.name()),
                    None => format!("a draft with {} must-fix left", review.must_fix),
                };
                let next = format!("see `sbxm task status {}`", next::record_flag(&rec));
                ("draft", reason, next)
            } else if risk == Level::Low {
                // Issue 555: held back only by its not-run list, through the arm paths'
                // own check so the toast and the arming can't disagree. Only a review of the
                // PR's head speaks for it (review M-1): a head no review covered stays quiet.
                let covers_head = review.commit.as_deref() == Some(head.as_str());
                if covers_head && not_run_reason(review).is_some() {
                    let (reason, next) = match review.not_run.as_deref() {
                        Some(checks @ [first, ..]) => (
                            format!("{} check(s) not run: {first}", checks.len()),
                            "run them, then merge",
                        ),
                        _ => (
                            "the review's not-run list is unknown".to_owned(),
                            "read the review, then merge",
                        ),
                    };
                    ("checks not run", reason, next.to_owned())
                } else {
                    // Held for its real check (issue 547): one named, and no `success` on
                    // the head.
                    let Some(check) = check else {
                        continue;
                    };
                    match self
                        .github
                        .commit_status_state(&self.repo, &head, real_check::CONTEXT)
                    {
                        Ok(Some(state)) if state == "success" => continue,
                        Ok(_) => {}
                        // Read again at the next step.
                        Err(_) => continue,
                    }
                    let next =
                        format!("run it, then sbxm task real-check --pr {number} --pass \"...\"");
                    ("real check", format!("real check: {check}"), next)
                }
            } else if risk == Level::Medium
                && !real_held
                && review.commit.as_deref() == Some(head.as_str())
                && not_run_reason(review).is_none()
            {
                // Issue 550: a medium PR the loop arms by its window says why it isn't armed,
                // and none while its window runs (the window's own notice speaks then).
                let reason = if self.paused(warn)? {
                    "the loop is paused on a red main, so it arms nothing".to_owned()
                } else {
                    let verdict = self.medium_verdict(number, &head, source, warn)?;
                    if matches!(
                        verdict,
                        waiting::Medium::Window(window::Window::Waiting { .. }, _)
                    ) {
                        continue;
                    }
                    match verdict.reason(&waiting::zone()) {
                        Some(reason) => format!("risk medium; {reason}"),
                        None => continue,
                    }
                };
                (
                    "medium",
                    reason,
                    "review it, then merge or close it".to_owned(),
                )
            } else {
                let word = risk.word();
                let reason =
                    format!("risk {word} after the path rules, so the loop doesn't arm it");
                (word, reason, "review it, then merge or close it".to_owned())
            };
            let note = Notification {
                key: format!("pr:{number}:{head}"),
                title: format!("PR #{number} awaits your merge ({what})"),
                body: format!("{reason}; next: {next}"),
                click: pr.url.clone(),
            };
            self.notify(note, out, warn)?;
        }
        Ok(())
    }

    /// The highest risk of PR `number`'s review history after the path rules: its own task's
    /// review (`own`) and every finished fix pushed onto it ([`queue::history_risk`], decision
    /// 298(3), the rule `sbxm status` shows too); `None` with no review.
    fn history_risk(&self, number: u32, own: Option<&Record>) -> Option<Level> {
        queue::history_risk(&self.base_dir, &self.repo, number, own)
    }

    /// The fix tasks of PR `number` of this repo ([`queue::fixes_of`]).
    fn fixes_of(&self, number: u32) -> Vec<Record> {
        queue::fixes_of(&self.base_dir, &self.repo, number)
    }

    /// (e) of issue 530: a notification for each question task `id` hands the user, once per
    /// task and question: its worker's "Needs a decision" in `result.md`, and each question
    /// finding of its reviewer's `review.md` (review M-2). The click opens its PR, else its issue.
    fn notify_question(
        &mut self,
        id: &str,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Result<()> {
        if self.notify.is_none() {
            return Ok(());
        }
        let dir = record::task_dir(&self.base_dir, id);
        // (what hashes into the key, the body's line, where to answer it)
        let mut questions: Vec<(String, String, &str)> = Vec::new();
        if let Some(question) = fs::read_to_string(dir.join("result.md"))
            .ok()
            .and_then(|text| finish::handed_back(&text))
        {
            let first = question
                .lines()
                .map(|line| line.trim().trim_start_matches(['-', '*']).trim())
                .find(|line| !line.is_empty())
                .unwrap_or_default()
                .to_owned();
            questions.push((question, first, "the PR's \"Needs a decision\""));
        }
        if let Ok(text) = fs::read_to_string(dir.join("review.md")) {
            for finding in findings::parse(&text).findings {
                if finding.label == "question" {
                    let line = format!("{} {}", finding.id, finding.title);
                    questions.push((format!("review: {line}"), line, "the PR's review"));
                }
            }
        }
        if questions.is_empty() {
            return Ok(());
        }
        let click = match self.record_of(id) {
            Some(Record { pr: Some(url), .. }) => url,
            Some(rec) if matches!(rec.kind, Kind::Pr | Kind::Fix) => {
                format!("https://github.com/{}/pull/{}", rec.repo, rec.number)
            }
            Some(rec) if rec.kind == Kind::Issue => {
                format!("https://github.com/{}/issues/{}", rec.repo, rec.number)
            }
            _ => self.log_click(),
        };
        for (keyed, line, place) in questions {
            let hash = crate::config::sha256_hex(keyed.as_bytes());
            let note = Notification {
                key: format!("question:{id}:{}", &hash[..16]),
                title: format!("Task {id} has a question for you"),
                body: format!("{line}; next: answer it in {place}"),
                click: click.clone(),
            };
            self.notify(note, out, warn)?;
        }
        Ok(())
    }

    /// Waits while [`PR_CAP`] PRs await the user, checking the runs and the waiting PRs at each
    /// poll. `false`: the user asked to stop meanwhile.
    fn wait_for_prs(&mut self, out: &mut dyn Write, warn: &mut dyn Write) -> Result<bool> {
        let mut since = None;
        loop {
            let awaiting = self.awaiting_prs(warn)?;
            if awaiting.len() < PR_CAP {
                if let Some(since) = since {
                    let waited = self.now().saturating_sub(since);
                    writeln!(out, "resumed after {}", queue::span(waited))?;
                }
                return Ok(true);
            }
            if since.is_none() {
                since = Some(self.now());
                let list: Vec<String> = awaiting.iter().map(|n| format!("#{n}")).collect();
                writeln!(
                    out,
                    "paused: {} PRs await you ({}); merge or close one, or arm its auto-merge; \
                     checking again every {}",
                    awaiting.len(),
                    list.join(", "),
                    queue::span(PAUSE_POLL.as_secs())
                )?;
            }
            (self.env.sleep)(PAUSE_POLL);
            if (self.env.stop_requested)() {
                return Ok(false);
            }
            // Issue 550 (review M-2): no task runs while the loop waits here, so each poll is a
            // check between tasks: the runs first (a red `main` pauses), then the waiting PRs,
            // whose windows and real checks may arm some and end the wait.
            self.check_runs(out, warn)?;
            self.recheck_waiting(out, warn)?;
            // A log-fix that started as a child (issue 633): the loop goes back to supervising.
            if !self.jobs.is_empty() {
                return Ok(false);
            }
        }
    }

    /// Waits while the disk is low for a step in `location` (decision 245(g)); returns how long
    /// it waited, or `None` when a stop was asked meanwhile.
    fn wait_for_room(
        &mut self,
        location: Option<Location>,
        out: &mut dyn Write,
    ) -> Result<Option<u64>> {
        let start = self.now();
        let mut said = false;
        while let Err(e) = self.steps.room_for(location) {
            if !said {
                writeln!(
                    out,
                    "paused: {e:#}; checking again every {}",
                    queue::span(PAUSE_POLL.as_secs())
                )?;
                said = true;
            }
            (self.env.sleep)(PAUSE_POLL);
            if (self.env.stop_requested)() {
                return Ok(None);
            }
        }
        Ok(Some(self.now().saturating_sub(start)))
    }

    /// The usage-limit wait, slept in `PAUSE_POLL` steps so a stop request is seen within one
    /// (the user's Ctrl-C answer, 2026-11-02). Returns how long it slept and whether a stop was
    /// asked.
    fn usage_sleep(&self, wait: Duration) -> (Duration, bool) {
        let mut slept = Duration::ZERO;
        while slept < wait {
            let step = (wait - slept).min(PAUSE_POLL);
            (self.env.sleep)(step);
            slept += step;
            if (self.env.stop_requested)() {
                return (slept, true);
            }
        }
        (slept, false)
    }

    /// A task cut short by a stop request: says how to continue it.
    fn stopped(&self, issue: u32, out: &mut dyn Write) -> std::io::Result<End> {
        writeln!(out, "{}", self.stopped_line(issue))?;
        Ok(End::Stopped(
            "stopped on request before its resume".to_owned(),
        ))
    }

    fn stopped_line(&self, issue: u32) -> String {
        format!(
            "{}: stopped on request; continue it with `sbxm task resume --issue {issue}`",
            self.issue_named(issue)
        )
    }

    fn task_dir(&self, issue: u32) -> PathBuf {
        record::task_dir(&self.base_dir, &format!("issue-{issue}"))
    }

    /// `PR #9 (Add titles)`: the PR with the title of the task record that names it (issue 246),
    /// or its number alone once that record is gone.
    fn pr_named(&self, number: u32) -> String {
        crate::title::pr_named(&self.base_dir, &self.repo, number)
    }

    /// `#41 (Add titles)`: the issue with its task's title (issue 246), or its number alone
    /// without a task record.
    fn issue_named(&self, issue: u32) -> String {
        let title = self.record(issue).map(|r| r.title).unwrap_or_default();
        crate::title::named(&format!("#{issue}"), &title)
    }

    /// A PR's log row text (the row shows `#<number>` before it): `what`, after the PR's title
    /// in brackets when a task record still names it (issue 246), as [`Self::pr_named`] shows it.
    fn pr_row(&self, number: u32, what: String) -> String {
        match crate::title::pr_title(&self.base_dir, &self.repo, number) {
            Some(title) => format!("({title}) {what}"),
            None => what,
        }
    }

    fn record(&self, issue: u32) -> Option<Record> {
        record::read(&self.task_dir(issue).join("task.json")).ok()
    }

    /// Where an issue's task runs, for its log row's "Slot" (issue 615): as its record says, else
    /// as the loop chose it when it took the issue; `None` when neither says.
    fn slot_of(&self, issue: u32) -> Option<Location> {
        self.record(issue)
            .map(|r| r.location)
            .or_else(|| self.locations.get(&issue).copied().flatten())
    }

    /// Whether the task's next phase is its should-fix round (issue 510, decision 306): `[loop]
    /// should_fix = "fix"`, and `task resume --rounds 1 --should-fix` would take it (it is
    /// `ready` with a clean review that has should-fix findings sized S, and had no such round).
    fn should_fix_due(&self, issue: u32) -> bool {
        self.should_fix_due_of(&format!("issue-{issue}"))
    }

    /// [`Self::should_fix_due`] of task `id`, an issue's or a queued spec job's (issue 524).
    fn should_fix_due_of(&self, id: &str) -> bool {
        self.settings.should_fix == ShouldFix::Fix
            && self.record_of(id).is_some_and(|rec| {
                let dir = record::task_dir(&self.base_dir, id);
                resume::check_should_fix(&rec, &dir, Some(1)).is_ok()
            })
    }

    /// The next issue to start (decision 2, 245(e)), and the labeled ones waiting on an unmerged
    /// `Depends on:` issue or PR, looked at again on every call: a dependency merged meanwhile
    /// frees its issue. One that `task run` would refuse before any write is reported into
    /// `refused` and not tried again. `None` when nothing is left.
    fn next(
        &mut self,
        open: &[Issue],
        named: &[u32],
        tried: &mut HashSet<u32>,
        refused: &mut Vec<Skipped>,
        out: &mut dyn Write,
    ) -> Result<(Option<u32>, Vec<Skipped>)> {
        self.next_fitting(open, named, tried, refused, None, out)
    }

    /// [`Self::next`] for a loop with several children (issue 615): with `fit`, only an issue
    /// that fits a free slot, and placed in it.
    fn next_fitting(
        &mut self,
        open: &[Issue],
        named: &[u32],
        tried: &mut HashSet<u32>,
        refused: &mut Vec<Skipped>,
        fit: Option<parallel::Free>,
        out: &mut dyn Write,
    ) -> Result<(Option<u32>, Vec<Skipped>)> {
        let order = |largest: bool| match (named.is_empty(), largest) {
            (false, _) => named.to_vec(),
            (true, false) => queue::queue_order(open),
            (true, true) => queue::largest_first(open),
        };
        let cloud_first = self
            .slots
            .is_some_and(|s| s.placement == Placement::CloudFirst);
        let Some(free) = fit.filter(|_| cloud_first) else {
            return self.next_in(order(false), open, tried, refused, fit, out);
        };
        // Cloud first (issue 648): a free cloud slot takes the largest issue that may run
        // there; only then a free local slot the first in the queue's order.
        let mut waiting = Vec::new();
        if free.cloud {
            let cloud = parallel::Free {
                local: false,
                cloud: true,
            };
            let next;
            (next, waiting) = self.next_in(order(true), open, tried, refused, Some(cloud), out)?;
            if next.is_some() {
                return Ok((next, waiting));
            }
        }
        if !free.local {
            return Ok((None, waiting));
        }
        let local = parallel::Free {
            local: true,
            cloud: false,
        };
        let (next, more) = self.next_in(order(false), open, tried, refused, Some(local), out)?;
        // An issue that waits is said once, whichever pass met it.
        for skipped in more {
            if !waiting.iter().any(|w| w.issue == skipped.issue) {
                waiting.push(skipped);
            }
        }
        Ok((next, waiting))
    }

    /// [`Self::next_fitting`] over `candidates`, in their order.
    fn next_in(
        &mut self,
        candidates: Vec<u32>,
        open: &[Issue],
        tried: &mut HashSet<u32>,
        refused: &mut Vec<Skipped>,
        fit: Option<parallel::Free>,
        out: &mut dyn Write,
    ) -> Result<(Option<u32>, Vec<Skipped>)> {
        let mut waiting = Vec::new();
        for number in candidates {
            if tried.contains(&number) {
                continue;
            }
            let found = open.iter().find(|i| i.number == number);
            let title = found.map_or_else(String::new, |i| format!(" {}", i.title));
            let body = found.map_or("", |i| i.body.as_str());
            // The label alone isn't enough (issues 511, 709, 725): a worker can't answer open
            // points or guess a size, so an issue that fails a readiness rule is the issue's to
            // fix. A named issue that isn't open is refused below, as before.
            let failures = found.map(ready::failures).unwrap_or_default();
            if !failures.is_empty() {
                tried.insert(number);
                let reason = failures.join("; also: ");
                writeln!(out, "skipped #{number}{title}: {reason}")?;
                refused.push(Skipped {
                    issue: number,
                    reason,
                });
                continue;
            }
            let labels = found.map_or(&[][..], |i| i.labels.as_slice());
            // Its location's labels (issue 600): a refusal is the issue's to fix, as above.
            let location = match location::for_loop(labels, self.cloud_slots, self.cloud_only) {
                Ok(location) => location,
                Err(reason) => {
                    tried.insert(number);
                    writeln!(out, "skipped #{number}{title}: {reason}")?;
                    refused.push(Skipped {
                        issue: number,
                        reason,
                    });
                    continue;
                }
            };
            // With several children (issue 615): the place it starts in now, the first free slot
            // its labels allow; one that fits none keeps its place for a later pick.
            let location = match fit {
                None => location,
                Some(free) => match free.place(location) {
                    Some(at) => Some(at),
                    None => continue,
                },
            };
            let unmerged = self.unmerged_dependencies(open, body);
            if !unmerged.is_empty() {
                let reason = waiting_reason(&unmerged);
                self.say_once(out, format!("skipped #{number}{title}: {reason}"))?;
                waiting.push(Skipped {
                    issue: number,
                    reason,
                });
                continue;
            }
            // A Related partner with a task (decision 317(9)): it waits until that task's record
            // is gone, as for a dependency, rather than being refused for the run.
            let related = self.related_tasks(open, number)?;
            if !related.is_empty() {
                let reason = related_reason(&related);
                self.say_once(out, format!("skipped #{number}{title}: {reason}"))?;
                waiting.push(Skipped {
                    issue: number,
                    reason,
                });
                continue;
            }
            tried.insert(number);
            let problems =
                pipeline::preflight_issues(self.config_dir, &self.repo, self.github, &[number])?;
            if let Some(reason) = problems.get(&number) {
                let reason = refused_reason(reason);
                writeln!(out, "skipped #{number}{title}: {reason}")?;
                refused.push(Skipped {
                    issue: number,
                    reason,
                });
                continue;
            }
            // The readiness rules' warns, said before the start and never holding it back
            // (issue 725, review M-2): the paths and the PRs merged since the label among them.
            if let Some(issue) = found {
                for warn in ready::warnings(&self.repo, self.github, issue) {
                    writeln!(out, "#{number}{title}: warn {}: {}", warn.rule, warn.reason)?;
                }
            }
            self.locations.insert(number, location);
            return Ok((Some(number), waiting));
        }
        Ok((None, waiting))
    }

    /// Where `task fix --pr N` runs PR `pr`'s resolve or log-fix: as the task that opened it
    /// recorded (issue 600), else as `[sandbox] location` says; on a cloud-only PC in the cloud.
    fn fix_location(&self, pr: u32) -> Option<Location> {
        if self.cloud_only {
            return Some(Location::Cloud);
        }
        location::recorded(&self.base_dir, &self.repo, pr)
    }

    fn unmerged_dependencies(&self, open: &[Issue], body: &str) -> Vec<String> {
        unmerged_dependencies(self.github, &self.repo, open, body)
    }

    /// The issues with a task that issue `number` is related to: a task record, or a running
    /// child whose record may not be written yet.
    fn related_tasks(&self, open: &[Issue], number: u32) -> Result<Vec<u32>> {
        let mut related = pipeline::related_tasks_in(&self.base_dir, open, number)?;
        for n in select::related_among(open, number, &self.running_issues) {
            if !related.contains(&n) {
                related.push(n);
            }
        }
        Ok(related)
    }

    /// One task, to its PR or its parking (decision 245(d)). `label`: its issue has the loop's
    /// label, taken off once the task exists.
    /// `failures`: the failures in a row it already had, for one tried again after its lock was
    /// held. `first`: how its first phase ended, for an adopted child's task (issue 643), whose
    /// phase a dead loop started.
    #[allow(clippy::too_many_arguments)]
    fn task(
        &mut self,
        issue: u32,
        mut label: bool,
        mut failures: u32,
        mut first: Option<PhaseEnd>,
        stops: &mut Vec<(String, u64)>,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> std::result::Result<End, Halt> {
        let io = |e: std::io::Error| Halt::Error(e.into());
        let mut pending: Option<(String, u64)> = None;
        // Whether this call already ran the task's should-fix round (issue 510): once it ended
        // `ready`, never again, whatever its record says. One that failed is tried again while
        // it is still due, as any failed phase is (once, then parked).
        let mut should_fix_ran = false;
        // Whether a phase of this call ran. A stop before the first one leaves the task as it
        // was, for the loop to say what is left (review M-2 of issue 570); after it, the task is
        // cut short and logged.
        let mut ran = false;
        loop {
            // Where its next phase runs: its record's location once it exists, else the one its
            // labels chose (issue 600).
            let location = match self.record(issue) {
                Some(rec) => Some(rec.location),
                None => self.locations.get(&issue).copied().flatten(),
            };
            let adopted = first.take();
            let paused = match adopted {
                Some(_) => Some(0),
                None => self.wait_for_room(location, out).map_err(Halt::Error)?,
            };
            let Some(paused) = paused else {
                if !ran {
                    return Err(Halt::Stopped);
                }
                return self.stopped(issue, out).map_err(io);
            };
            if paused > 0 {
                stops.push(("disk".to_owned(), paused));
            }
            if let Some((cause, since)) = pending.take() {
                stops.push((cause, self.now().saturating_sub(since)));
            }
            let resuming = self.record(issue).is_some();
            let should_fix = adopted.is_none() && self.should_fix_due(issue);
            should_fix_ran |= should_fix;
            let (ended, removed) = if let Some(ended) = adopted {
                (ended, None)
            } else if should_fix {
                (self.steps.should_fix_task(issue, out, warn), None)
            } else if let Some(ready) = resuming.then(|| self.ready_already(issue)).flatten() {
                (ready, None)
            } else if resuming {
                (self.steps.resume_task(issue, out, warn), None)
            } else {
                let mut run = || self.steps.run_task(issue, location, out, warn);
                if label {
                    self.run_unlabeling(issue, run)
                } else {
                    (run(), None)
                }
            };
            if label && self.unlabeled(issue, removed, warn).map_err(Halt::Error)? {
                label = false;
            }
            // The loop decides from the outcome and the record alone (decision 321(2)), and
            // shows and logs its text masked, whatever `Steps` gave it.
            let ended = ended.masked();
            let kind = ended.kind();
            // A stop asked while the phase waited for the machine's sandbox slot (issue 570):
            // it created nothing, so the task stands as it was before the phase.
            if kind == outcome::Kind::Stopped {
                if !ran {
                    return Err(Halt::Stopped);
                }
                return self.stopped(issue, out).map_err(io);
            }
            ran = true;
            if let Some(line) = self.on_hold(issue, kind) {
                self.usage_waited = Duration::ZERO;
                return Ok(End::OnHold(line));
            }
            let ready = self.record(issue).filter(|r| r.stage == Stage::Ready);
            if kind == outcome::Kind::Ready && ready.is_some() {
                self.usage_waited = Duration::ZERO;
                // A clean task with should-fix findings sized S gets its one should-fix
                // round first (decision 306), as the next phase of this loop.
                if !should_fix_ran && self.should_fix_due(issue) {
                    continue;
                }
                return self.finish(issue, None, out, warn).map_err(Halt::Error);
            }
            let e = ended.error();
            // A live command run by hand holds the task (issue 409): its resume is skipped, not
            // failed, and the loop moves on.
            if resuming && kind == outcome::Kind::Held {
                writeln!(out, "{}", held_line(&self.issue_named(issue), "resume", &e))
                    .map_err(io)?;
                return Ok(End::Held(Retry::Resume { failures }));
            }
            if kind == outcome::Kind::MissingSecret {
                return Err(Halt::Error(needs_user(Cause::Secret, e)));
            }
            if kind == outcome::Kind::SignedOut {
                stops.push(("sign-in".to_owned(), 0));
                return Err(Halt::SignIn(e));
            }
            if kind == outcome::Kind::UsageLimit {
                let total = self.settings.usage_wait_total;
                if self.usage_waited >= total {
                    return Err(Halt::UsageLimit(total));
                }
                let wait = self.settings.usage_wait;
                writeln!(
                    out,
                    "{issue_named}: usage limit; waiting {} before `task resume` ({} of {} waited in a \
                     row)",
                    queue::span(wait.as_secs()),
                    queue::span(self.usage_waited.as_secs()),
                    queue::span(total.as_secs()), issue_named = self.issue_named(issue))
                .map_err(io)?;
                let (slept, asked) = self.usage_sleep(wait);
                self.usage_waited += slept;
                stops.push(("usage limit".to_owned(), slept.as_secs()));
                if asked {
                    return self.stopped(issue, out).map_err(io);
                }
                continue;
            }
            self.usage_waited = Duration::ZERO;
            // Only a command that said how it ended can have refused: a child that wrote no
            // outcome, or one that can't be read, was interrupted (decision 321(2)), and is run
            // again once like an environment stop.
            let environment = kind == outcome::Kind::Environment;
            let said = matches!(ended, PhaseEnd::Outcome(_));
            if self.record(issue).is_none() && said && !environment {
                return Ok(End::Refused(format!("{e:#}")));
            }
            failures += 1;
            let cause = first_line(&format!("{e:#}"));
            if failures >= 2 {
                stops.push((cause, 0));
                let stage = self
                    .record(issue)
                    .map_or("no record".to_owned(), |r| r.stage.name().to_owned());
                writeln!(
                    out,
                    "{issue_named}: parked at {stage} after a second failure: {e:#}; see `sbxm task \
                     status --issue {issue}`", issue_named = self.issue_named(issue))
                .map_err(io)?;
                return Ok(End::Parked {
                    ready: None,
                    outcome: format!("parked at {stage}"),
                });
            }
            writeln!(
                out,
                "{issue_named}: stopped ({e:#}); resuming it once",
                issue_named = self.issue_named(issue)
            )
            .map_err(io)?;
            pending = Some((cause, self.now()));
            if (self.env.stop_requested)() {
                return self.stopped(issue, out).map_err(io);
            }
        }
    }

    /// The tasks a loop was running when it died (decision 310), to be continued once, as the
    /// loop's one resume after an environment stop: this repo's issue tasks not finished and
    /// interrupted as `task status` decides it, that are either owned by `dead`, the loop whose
    /// lock this loop took over ([`queue::LockFile::owns`]), or still owed their resume from an
    /// earlier start ([`Owed`]). A newly found one is marked as owed, under its lock, before the
    /// adopted children are named, so a loop that stops or fails before the resume leaves it to
    /// the next loop. One whose resume was taken already, and
    /// was cut off again, is parked with its log row instead.
    fn cut_off(
        &mut self,
        dead: Option<&queue::LockFile>,
        ended: &[u32],
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Result<VecDeque<Held>> {
        let mut found = Vec::new();
        for dir in record::task_folders(&self.base_dir)? {
            if check_own_folder(&self.base_dir, &dir).is_err() {
                continue;
            }
            let Ok(rec) = record::read(&dir.join("task.json")) else {
                continue;
            };
            let ours = rec.kind == Kind::Issue
                && rec.repo == self.repo
                && rec.id == format!("issue-{}", rec.number)
                && rec.stage != Stage::Finished
                && rec.pr.is_none()
                && rec.is_interrupted(self.probe);
            let owed = Owed::of(&rec);
            // Owned by `dead`: the loop its child recorded, else the process (decision 322), or a
            // child `dead` had adopted (issue 643).
            let by_dead = dead.is_some_and(|dead| dead.owns(&rec));
            // Owed for the process still recorded: a command run by hand since then took it.
            let owed_here = matches!(&owed, Owed::Due(p) if rec.process.as_ref() == Some(p));
            // One that ended with its outcome is adopted instead (issue 657).
            let ended = by_dead && ended.contains(&rec.number);
            if ours && (by_dead || owed_here) && !ended {
                found.push((rec, owed));
            }
        }
        found.sort_by_key(|(rec, _)| rec.number);
        let mut due = VecDeque::new();
        for (rec, owed) in found {
            let issue = rec.number;
            let named = crate::title::named(&format!("#{issue}"), &rec.title);
            let stage = rec.stage.name();
            match owed {
                Owed::Taken => {
                    writeln!(
                        out,
                        "{named}: cut off at {stage} again after the loop resumed it once; \
                         parked, see `sbxm task status --issue {issue}`"
                    )?;
                    let row = self.task_row(
                        &TaskRun {
                            issue,
                            title: &rec.title,
                            size: None,
                            slot: Some(rec.location),
                            started: self.now(),
                            stops: &[],
                            idle_before: None,
                        },
                        format!("parked at {stage}: cut off again after its resume"),
                        None,
                    );
                    self.append(&row, warn)?;
                    continue;
                }
                Owed::Due(_) => {}
                Owed::None => {
                    let Some(process) = rec.process.as_ref() else {
                        continue;
                    };
                    let owe = serde_json::to_value(process)?;
                    if let Err(e) = self.mark_resume(issue, owe) {
                        let Some(in_use) = e.downcast_ref::<lock::InUse>() else {
                            return Err(e);
                        };
                        writeln!(out, "{named}: {}; the loop leaves it", in_use.describe())?;
                        continue;
                    }
                }
            }
            writeln!(
                out,
                "{named}: cut off at {stage} when a loop stopped; resuming it once"
            )?;
            due.push_back(Held {
                issue,
                title: rec.title,
                size: None,
                started: self.now(),
                stops: vec![("loop stopped".to_owned(), 0)],
                retry: Retry::Resume { failures: 1 },
                cut_off: true,
            });
        }
        Ok(due)
    }

    /// The issues of `dead`'s children that ended with an `outcome.json` `dead` never acted on
    /// (issue 657): this repo's issue tasks, not finished and with no PR, that `dead` owns
    /// ([`queue::LockFile::owns`]), whose recorded process has ended, or that record none (issue
    /// 680: a child that ends normally clears it), and that have an `outcome.json`, whose
    /// issue has no row in a log `dead` wrote: one with a row there was acted on (parked, say)
    /// before `dead` died. None taken over: none. Read only, before anything is written.
    fn ended_under(
        &mut self,
        dead: Option<&queue::LockFile>,
        warn: &mut dyn Write,
    ) -> Result<Vec<u32>> {
        let Some(dead) = dead else {
            return Ok(Vec::new());
        };
        let mut found = Vec::new();
        for dir in record::task_folders(&self.base_dir)? {
            if check_own_folder(&self.base_dir, &dir).is_err() {
                continue;
            }
            let Ok(rec) = record::read(&dir.join("task.json")) else {
                continue;
            };
            let ours = rec.kind == Kind::Issue
                && rec.repo == self.repo
                && rec.id == format!("issue-{}", rec.number)
                && rec.stage != Stage::Finished
                && rec.pr.is_none()
                && dead.owns(&rec)
                && rec.process.as_ref().is_none_or(|p| !p.alive(self.probe))
                && !matches!(outcome::read(&dir), outcome::Read::Missing);
            if ours {
                found.push(rec.number);
            }
        }
        if !found.is_empty() {
            self.unlogged(dead, &mut found, warn);
        }
        Ok(found)
    }

    /// Keeps in `issues` those with no row in a log `dead` wrote (issue 657). A log that can't be
    /// listed or read is a warning, as at the start's late posting (issue 594), and counts as
    /// having no rows: it never stops the start's recovery before the cut-off tasks are marked
    /// owed and the adopted ones named in the lock (review M-1).
    fn unlogged(&mut self, dead: &queue::LockFile, issues: &mut Vec<u32>, warn: &mut dyn Write) {
        // From the first loop of the chain `dead` took over (issue 710): each since wrote logs.
        let started = crate::run::results::parse_timestamp(&dead.first().started_at).unwrap_or(0);
        let logs = match loop_log::since(&self.base_dir, started, &self.log) {
            Ok(logs) => logs,
            Err(e) => {
                let _ = self.warn_once(
                    warn,
                    format!(
                        "{e:#}; the dead loop's logs were not checked for the tasks it acted on"
                    ),
                );
                return;
            }
        };
        for log in logs {
            match fs::read_to_string(&log) {
                Ok(text) => issues.retain(|&issue| !queue::has_row(&text, issue)),
                Err(e) => {
                    let _ = self.warn_once(
                        warn,
                        format!(
                            "cannot read {}: {e}; the dead loop's rows in it were not checked",
                            log.display()
                        ),
                    );
                }
            }
        }
    }

    /// The children that outlived `dead`, the loop whose lock this loop took over (issue 643):
    /// this repo's issue tasks, not finished and with no PR, that `dead` owns
    /// ([`queue::LockFile::owns`]) and whose recorded process is alive, by its identity (decision
    /// 322), not its bare pid. The loop adopts each as its own child: it holds its slot and counts
    /// toward [`PR_CAP`] while it runs, and the loop acts on its end. The issues in `ended`
    /// ([`Self::ended_under`]) too, whose children ended already: the loop acts on their outcome
    /// at once, as on any adopted child's end (issue 657). A task run by hand, or none taken
    /// over: nothing.
    fn adopt(
        &mut self,
        dead: Option<&queue::LockFile>,
        ended: &[u32],
        out: &mut dyn Write,
    ) -> Result<Vec<Adopted>> {
        let Some(dead) = dead else {
            return Ok(Vec::new());
        };
        let mut found = Vec::new();
        for dir in record::task_folders(&self.base_dir)? {
            if check_own_folder(&self.base_dir, &dir).is_err() {
                continue;
            }
            let Ok(rec) = record::read(&dir.join("task.json")) else {
                continue;
            };
            let ours = rec.kind == Kind::Issue
                && rec.repo == self.repo
                && rec.id == format!("issue-{}", rec.number)
                && rec.stage != Stage::Finished
                && rec.pr.is_none()
                && dead.owns(&rec);
            let gone = ended.contains(&rec.number);
            let alive = rec.process.as_ref().is_some_and(|p| p.alive(self.probe));
            if !ours || !(gone || alive) {
                continue;
            }
            let Some(owner) = rec.owner().cloned() else {
                continue;
            };
            found.push(Adopted {
                issue: rec.number,
                started: rec
                    .stages
                    .first()
                    .and_then(|s| crate::run::results::parse_timestamp(&s.at))
                    .unwrap_or_else(|| self.now()),
                slot: rec.location,
                failures: u32::from(matches!(Owed::of(&rec), Owed::Taken)),
                owner,
                title: rec.title,
                process: rec.process,
                ended: gone,
                size: None,
            });
        }
        found.sort_by_key(|a| a.issue);
        for a in &found {
            let named = crate::title::named(&format!("#{}", a.issue), &a.title);
            let child = a.process.as_ref().map_or("its child".to_owned(), |p| {
                format!("its child (process {})", p.pid)
            });
            if a.ended {
                writeln!(
                    out,
                    "{named}: {child} ended and the loop that started it never acted on its \
                     outcome; adopted, to act on it now"
                )?;
                continue;
            }
            writeln!(
                out,
                "{named}: {child} outlived the loop that started it; adopted, in its {} slot \
                 until it ends",
                a.slot.as_str()
            )?;
        }
        Ok(found)
    }

    /// Gives the cut-off tasks in `due` and the children in `adopted` their issues' sizes, from
    /// the open issues' `size:` labels as a fresh start reads them (issue 687): one listing,
    /// none when there are no such tasks. A listing that fails is one warning, and leaves them
    /// unknown.
    fn sizes(
        &mut self,
        due: &mut VecDeque<Held>,
        adopted: &mut [Adopted],
        warn: &mut dyn Write,
    ) -> Result<()> {
        if due.is_empty() && adopted.is_empty() {
            return Ok(());
        }
        let open = match self.github.issues_open(&self.repo) {
            Ok(open) => open,
            Err(e) => {
                return self.warn_once(
                    warn,
                    format!(
                        "the open issues could not be listed ({e:#}); the sizes of the tasks the \
                         loop took over from the loop that stopped are unknown"
                    ),
                );
            }
        };
        let size = |issue: u32| {
            open.iter()
                .find(|i| i.number == issue)
                .and_then(|i| queue::size(&i.labels).ok())
                .map(str::to_owned)
        };
        for h in due.iter_mut() {
            h.size = size(h.issue);
        }
        for a in adopted {
            a.size = size(a.issue);
        }
        Ok(())
    }

    /// Whether the end `ended` of task `issue`'s adopted child cut the task off: no outcome
    /// (issue 643, answer 3), or an outcome that says `failed` while its record is at `ready`
    /// (issue 667, answer 3): a write to the dead loop's closed output pipe failed it after its
    /// work was done.
    fn adopted_was_cut_off(&self, issue: u32, ended: &PhaseEnd) -> bool {
        match ended {
            PhaseEnd::Missing(_) => true,
            PhaseEnd::Outcome(o) => {
                o.end == outcome::Kind::Failed
                    && self.record(issue).is_some_and(|r| r.stage == Stage::Ready)
            }
            PhaseEnd::Unreadable { .. } => false,
        }
    }

    /// The end of task `issue`'s resume when its record is at `ready` (issue 667, answer 3): the
    /// resume finishes it, so the phase ends `ready` without a child, as a `task resume` that
    /// can't continue a ready task would otherwise fail it.
    fn ready_already(&self, issue: u32) -> Option<PhaseEnd> {
        self.record(issue)
            .filter(|r| r.stage == Stage::Ready)
            .map(|_| PhaseEnd::Outcome(outcome::Outcome::new(outcome::Kind::Ready, None, "")))
    }

    /// An adopted child that cut its task off ([`Self::adopted_was_cut_off`]): interrupted, under
    /// the rule [`Self::cut_off`] applies at a restart. One whose resume a loop took already is
    /// parked; otherwise its resume is marked as owed, for `process` (none recorded: unmarked),
    /// before anything else runs.
    fn adopted_cut_off(
        &mut self,
        issue: u32,
        process: Option<&Process>,
        ended: &PhaseEnd,
        out: &mut dyn Write,
    ) -> Result<CutOff> {
        let named = self.issue_named(issue);
        let stage = self
            .record(issue)
            .map_or("no record".to_owned(), |r| r.stage.name().to_owned());
        if self
            .record(issue)
            .is_some_and(|r| matches!(Owed::of(&r), Owed::Taken))
        {
            writeln!(
                out,
                "{named}: cut off at {stage} again after the loop resumed it once; parked, see \
                 `sbxm task status --issue {issue}`"
            )?;
            return Ok(CutOff::Parked(format!(
                "parked at {stage}: cut off again after its resume"
            )));
        }
        // None recorded (issue 680): no process to owe it for; its resume is taken as any other's.
        if let Some(process) = process
            && let Err(e) = self.mark_resume(issue, serde_json::to_value(process)?)
        {
            let Some(in_use) = e.downcast_ref::<lock::InUse>() else {
                return Err(e);
            };
            return Ok(CutOff::Left(format!(
                "{named}: {}; the loop leaves it",
                in_use.describe()
            )));
        }
        let how = match ended {
            PhaseEnd::Missing(_) => "with no outcome".to_owned(),
            _ => format!("but its outcome says {}", ended.summary()),
        };
        writeln!(
            out,
            "{named}: its adopted child ended at {stage} {how}; resuming it once"
        )?;
        Ok(CutOff::Owed)
    }

    /// Sets the task's [`RESUMED_HOOK`] to `value` under the task's lock, as [`Self::claim`]
    /// marks one: the process its resume is owed for, or `true` once the loop takes it.
    fn mark_resume(&self, issue: u32, value: serde_json::Value) -> Result<()> {
        let _lock = pipeline::lock_task(&self.base_dir, &format!("issue-{issue}"), self.probe)?;
        let dir = self.task_dir(issue);
        let mut rec = record::read(&dir.join("task.json"))?;
        record::write_change(&dir, &mut rec, |r| {
            if !r.hooks.is_object() {
                r.hooks = serde_json::Value::Object(serde_json::Map::new());
            }
            r.hooks[RESUMED_HOOK] = value;
        })?;
        Ok(())
    }

    /// Marks a ready task as the loop's before its `task finish`, so a PR that finish opens counts
    /// toward [`PR_CAP`], after a restart too ([`opened_by_loop`]).
    /// Holds the task's lock (issue 58) around the read and the write, and gives it up before
    /// `task finish` takes its own (issue 409); a live holder refuses with [`lock::InUse`].
    /// A task already finished, by a command run by hand that held the lock, is left unmarked
    /// (review M-1 of issue 409).
    /// `id`: the task's id, `issue-<n>` or a queued spec job's (issue 524).
    fn claim(&self, id: &str) -> Result<Claimed> {
        let _lock = pipeline::lock_task(&self.base_dir, id, self.probe)?;
        let dir = record::task_dir(&self.base_dir, id);
        let mut rec = record::read(&dir.join("task.json"))?;
        if rec.pr.is_some() || rec.stage == Stage::Finished {
            return Ok(Claimed::Finished(rec.pr));
        }
        record::write_change(&dir, &mut rec, |r| {
            if !r.hooks.is_object() {
                r.hooks = serde_json::Value::Object(serde_json::Map::new());
            }
            r.hooks[LOOP_HOOK] = serde_json::Value::Bool(true);
        })?;
        Ok(Claimed::Marked)
    }

    /// The line for task `issue` whose phase ended with `kind`, when that end held it before its
    /// review (issue 727): its record at `held`, naming what it waits on.
    fn on_hold(&self, issue: u32, kind: outcome::Kind) -> Option<String> {
        if kind != outcome::Kind::OnHold {
            return None;
        }
        let rec = self.record(issue)?;
        let hold = crate::task::hold::waiting(&rec)?;
        Some(format!(
            "{}: held before its review: {}; the loop releases it once that work has merged or \
             ended",
            self.issue_named(issue),
            crate::task::hold::waits_line(&hold.on)
        ))
    }

    /// The held tasks of this repo the loop may release now (issue 727), from their records
    /// alone, so a restarted loop finds them too: issue tasks at `held` that wait (`ok`), or were
    /// released and not resumed yet, or whose merge of the base ended before their process went
    /// (`completed`, `timed-out`), with no live process, none of them `due` or running already.
    /// One whose merge failed (`failed`) is the user's. In the order they were held, so the one
    /// held first goes first.
    fn held_tasks(&self, due: &VecDeque<Held>) -> Result<Vec<Record>> {
        let mut found = Vec::new();
        for dir in record::task_folders(&self.base_dir)? {
            if check_own_folder(&self.base_dir, &dir).is_err() {
                continue;
            }
            let Ok(rec) = record::read(&dir.join("task.json")) else {
                continue;
            };
            // An issue task, or a queued spec job's (issue 727): its job is queued again once
            // released.
            let kind_ours = match rec.kind {
                Kind::Issue => rec.id == format!("issue-{}", rec.number),
                Kind::Spec => record::is_valid_id(&rec.id),
                Kind::Pr | Kind::Fix => false,
            };
            let ours = kind_ours
                && rec.repo == self.repo
                && rec.stage == Stage::Held
                && matches!(
                    rec.status,
                    record::Status::Ok | record::Status::Completed | record::Status::TimedOut
                )
                && !rec.process_alive(self.probe)
                && (rec.kind == Kind::Spec
                    || (!due.iter().any(|h| h.issue == rec.number)
                        && !self.running_issues.contains(&rec.number)))
                && !(rec.kind == Kind::Spec && self.jobs.iter().any(|j| j.runs_spec_task(&rec.id)));
            if ours {
                found.push(rec);
            }
        }
        found.sort_by_key(|r| {
            let since = r.holds.last().map(|h| h.since.clone()).unwrap_or_default();
            (since, r.number)
        });
        Ok(found)
    }

    /// Decision 331(3), issue 727: each held task is checked again, the one held first first;
    /// one that no longer overlaps any open work is released (stamped in its record, under its
    /// lock) and put at the end of `due`, so its `task resume` merges the base, runs its gates
    /// again and gets its review; a spec task's job is queued again instead (`true` then). Each released one counts for those checked after it. A check
    /// that can't be made leaves the task held, with a warning; a task a live command holds is
    /// left for the next pass.
    fn release_holds(
        &mut self,
        due: &mut VecDeque<Held>,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Result<bool> {
        let mut queued = false;
        for rec in self.held_tasks(due)? {
            let issue = rec.number;
            let named = held_named(&rec);
            if crate::task::hold::waiting(&rec).is_some() {
                let paths =
                    rec.changed_paths(&record::task_dir(&self.base_dir, &rec.id).join("repo.git"));
                let checker = crate::task::hold::Checker {
                    base_dir: &self.base_dir,
                    repo: &self.repo,
                    github: self.github,
                    probe: self.probe,
                };
                use crate::task::hold::Check;
                // Held until the release is recorded, so a task's check after its gates never
                // runs in between and misses it.
                let _decision = checker.decide()?;
                let waits = paths.and_then(|paths| checker.waits(&rec, &paths));
                let waits = match waits {
                    Ok(waits) => waits,
                    Err(e) => {
                        self.warn_once(
                            warn,
                            format!("{named} stays held: its overlap could not be checked ({e:#})"),
                        )?;
                        continue;
                    }
                };
                if !waits.is_empty() {
                    // What it waits on now, for `sbxm status` and the log row: the work it
                    // waited on may have ended while other work came to overlap it.
                    let changed = crate::task::hold::waiting(&rec).is_some_and(|h| h.on != waits);
                    if changed {
                        match self.mark_waits(&rec.id, waits) {
                            Err(e) if !e.is::<lock::InUse>() => return Err(e),
                            _ => {}
                        }
                    }
                    continue;
                }
                match self.mark_released(&rec.id) {
                    Ok(true) => {}
                    Ok(false) => continue,
                    Err(e) if e.is::<lock::InUse>() => continue,
                    Err(e) => return Err(e),
                }
                let minutes = self
                    .record_of(&rec.id)
                    .map_or(0, |r| crate::task::hold::minutes(&r, self.now()));
                writeln!(
                    out,
                    "{named}: released from its hold after {minutes} min; it merges {} in, runs \
                     its gates again, then gets its review",
                    rec.base
                )?;
            }
            if rec.kind == Kind::Spec {
                queued |= self.queue_released_spec(&rec, warn)?;
                continue;
            }
            let started = rec
                .stages
                .first()
                .and_then(|s| crate::run::results::parse_timestamp(&s.at))
                .unwrap_or_else(|| self.now());
            due.push_back(Held {
                issue,
                title: rec.title.clone(),
                size: None,
                started,
                stops: Vec::new(),
                // A release whose merge fails stops for the user (decision 298), not resumed again.
                retry: Retry::Resume { failures: 1 },
                cut_off: false,
            });
        }
        Ok(queued)
    }

    /// A released spec task (issue 727): its spec job is queued again, its file found in
    /// `specs_dir` by the task's id (a spec task's id is its file's), so the job resumes it (merges the
    /// base, gates, review) and finishes it as any spec job. One whose file isn't there any more
    /// is left, with a warning naming the command that continues it.
    fn queue_released_spec(&mut self, rec: &Record, warn: &mut dyn Write) -> Result<bool> {
        GlobalConfig::load(self.config_dir)?;
        match crate::task::jobs::spec_of(&self.config_dir.settings()?, &rec.id) {
            Some(file) => {
                // `false` when its job is queued or running already: nothing new to run.
                return crate::task::jobs::queue_release(&self.base_dir, &rec.id, &file);
            }
            None => self.warn_once(
                warn,
                format!(
                    "{} was released from its hold, but no file in specs_dir is its spec any \
                     more; continue it with `sbxm task resume --spec <file>`",
                    rec.id
                ),
            )?,
        }
        Ok(false)
    }

    /// Stamps the release of task `id`'s hold in its record, under its lock: `false` when it
    /// has no hold waiting any more (a command run by hand released it).
    fn mark_released(&self, id: &str) -> Result<bool> {
        let _lock = pipeline::lock_task(&self.base_dir, id, self.probe)?;
        let dir = record::task_dir(&self.base_dir, id);
        let mut rec = record::read(&dir.join("task.json"))?;
        if crate::task::hold::waiting(&rec).is_none() {
            return Ok(false);
        }
        let now = self.now();
        record::write_change(&dir, &mut rec, |r| {
            crate::task::hold::release(r, now);
        })?;
        Ok(true)
    }

    /// Saves `waits` as what task `id`'s hold waits on now, under its lock; its start stays.
    /// Nothing when it has no hold waiting any more.
    fn mark_waits(&self, id: &str, waits: Vec<crate::task::hold::Wait>) -> Result<()> {
        let _lock = pipeline::lock_task(&self.base_dir, id, self.probe)?;
        let dir = record::task_dir(&self.base_dir, id);
        let mut rec = record::read(&dir.join("task.json"))?;
        if crate::task::hold::waiting(&rec).is_none() {
            return Ok(());
        }
        record::write_change(&dir, &mut rec, |r| {
            if let Some(hold) = r.holds.last_mut() {
                hold.on = waits;
            }
        })
    }

    /// The line for each task still held as the loop stops (issue 727): the next loop checks it
    /// again.
    fn holds_left(&self, out: &mut dyn Write) -> Result<()> {
        for rec in self.held_tasks(&VecDeque::new())? {
            if let Some(hold) = crate::task::hold::waiting(&rec) {
                let command = match rec.kind {
                    Kind::Spec => "sbxm task resume --spec <file>".to_owned(),
                    _ => format!("sbxm task resume --issue {}", rec.number),
                };
                writeln!(
                    out,
                    "{} is held before its review ({}); the next loop checks it again, or \
                     continue it with `{command}`",
                    held_named(&rec),
                    crate::task::hold::waits_line(&hold.on),
                )?;
            }
        }
        Ok(())
    }

    /// A task whose lock was held, tried again (issue 409): it goes on from what its record says
    /// now, not from where the loop left it, since the command that held it may have moved it on
    /// (review M-1). Removed or finished: left to that command. Ready: its finish. Otherwise its
    /// resume.
    fn again(
        &mut self,
        issue: u32,
        retry: Retry,
        stops: &mut Vec<(String, u64)>,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> std::result::Result<End, Halt> {
        let Some(rec) = self.record(issue) else {
            return Ok(End::Taken(format!(
                "{issue_named}: its task was removed by a command run by hand; the loop leaves it",
                issue_named = self.issue_named(issue)
            )));
        };
        if rec.pr.is_some() || rec.stage == Stage::Finished {
            return Ok(End::Taken(finished_by_hand(
                &self.issue_named(issue),
                rec.pr.as_deref(),
            )));
        }
        match (rec.stage, retry) {
            // Its should-fix round comes before its finish (issue 510).
            (Stage::Ready, Retry::Finish { .. }) if self.should_fix_due(issue) => {
                self.task(issue, false, 0, None, stops, out, warn)
            }
            (Stage::Ready, Retry::Resume { failures }) if self.should_fix_due(issue) => {
                self.task(issue, false, failures, None, stops, out, warn)
            }
            (Stage::Ready, Retry::Finish { ready }) => self
                .finish(issue, Some(ready), out, warn)
                .map_err(Halt::Error),
            (Stage::Ready, Retry::Resume { .. }) => {
                self.finish(issue, None, out, warn).map_err(Halt::Error)
            }
            (_, Retry::Finish { .. }) => self.task(issue, false, 0, None, stops, out, warn),
            (_, Retry::Resume { failures }) => {
                self.task(issue, false, failures, None, stops, out, warn)
            }
        }
    }

    /// A ready task: `task finish`, then for a clean one its findings filed. `ready`: when it
    /// reached ready, for one tried again after its lock was held; now otherwise.
    fn finish(
        &mut self,
        issue: u32,
        ready: Option<u64>,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Result<End> {
        let ready = ready.unwrap_or_else(|| self.now());
        let rec = self.record(issue);
        let must_fix = rec
            .as_ref()
            .and_then(|r| r.review.as_ref())
            .map_or(0, |r| r.must_fix);
        let stopped = rec.as_ref().and_then(|r| r.stopped);
        let clean = must_fix == 0 && stopped.is_none();
        match self.claim(&format!("issue-{issue}")) {
            Ok(Claimed::Marked) => {}
            Ok(Claimed::Finished(pr)) => {
                return Ok(End::Taken(finished_by_hand(
                    &self.issue_named(issue),
                    pr.as_deref(),
                )));
            }
            Err(e) if e.is::<lock::InUse>() => {
                writeln!(out, "{}", held_line(&self.issue_named(issue), "finish", &e))?;
                return Ok(End::Held(Retry::Finish { ready }));
            }
            Err(e) => self.warn_once(
                warn,
                format!(
                    "{issue_named} could not be marked as the loop's ({e:#}); its PR won't count \
                     among the PRs awaiting you",
                    issue_named = self.issue_named(issue)
                ),
            )?,
        }
        if let Err(e) = self.steps.finish(issue, out, warn) {
            writeln!(
                out,
                "{issue_named}: parked at ready, its finish failed: {e:#}; run `sbxm task finish \
                 --issue {issue}`",
                issue_named = self.issue_named(issue)
            )?;
            return Ok(End::Parked {
                ready: Some(ready),
                outcome: format!(
                    "parked at ready: finish failed ({})",
                    first_line(&format!("{e:#}"))
                ),
            });
        }
        let pr = self
            .record(issue)
            .and_then(|r| r.pr)
            .and_then(|url| queue::pr_number(&url))
            .map_or_else(|| "PR".to_owned(), |n| format!("PR #{n}"));
        let armed = self.arm(&format!("issue-{issue}"), out, warn)?;
        self.notify_question(&format!("issue-{issue}"), out, warn)?;
        let outcome = if clean {
            if let Err(e) = self.steps.file_findings(issue, out, warn) {
                writeln!(
                    warn,
                    "warning: {issue_named}'s findings were not filed: {e:#}; run `sbxm task \
                     file-findings --issue {issue} --create`",
                    issue_named = self.issue_named(issue)
                )?;
            }
            match armed {
                Some(note) => format!("{pr}, clean, {note}"),
                None => format!("{pr}, clean"),
            }
        } else {
            let why = match stopped {
                Some(stopped) => format!("work stop: {}", stopped.name()),
                None => "work stop".to_owned(),
            };
            format!("draft {pr}, {why}, must-fix {must_fix}")
        };
        Ok(End::Done { ready, outcome })
    }

    /// Removes the tasks whose PRs GitHub merged (decision 293), before the loop's next step. A
    /// failure is a warning: the tasks stay, and the next step tries again.
    fn clean_merged(&mut self, out: &mut dyn Write, warn: &mut dyn Write) -> Result<()> {
        if let Err(e) = self.steps.rm_merged(out, warn) {
            self.warn_once(
                warn,
                format!("merged tasks could not be removed: {e:#}; the loop goes on"),
            )?;
        }
        Ok(())
    }

    /// Arms GitHub's auto-merge on the PR a loop task just opened, under decisions 266, 280 and
    /// 293: the review's risk (after the path-rule floor) is low, it found 0 must-fix, the task
    /// ended without a work stop (so its PR isn't a draft), and the PR's head is still the commit
    /// the review covered. A medium-risk PR's note also gives [`medium::refusals`] (issue 549).
    /// Nothing is checked on CI: GitHub's `--auto` waits for the required
    /// checks. A PR not armed stays among those awaiting the user, so every refusal is only a
    /// note. Returns the note for the loop's log row, when there is one. `id`: the task's id,
    /// `issue-<n>` or a queued spec job's (issue 524).
    fn arm(
        &mut self,
        id: &str,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Result<Option<String>> {
        let Some(rec) = self.record_of(id) else {
            return Ok(None);
        };
        let Some(number) = rec.pr.as_deref().and_then(queue::pr_number) else {
            return Ok(None);
        };
        // A task that continued an open PR only pushed to it; the PR isn't the loop's own.
        if !queue::opened_by_loop(&rec) {
            return Ok(None);
        }
        let Some(review) = rec.review.as_ref() else {
            return Ok(None);
        };
        // Worked out first, so a refusal that comes before its own check still names it (review
        // S-1 of issues 545 and 547): the checks not run, then the real check.
        let not_run = not_run_reason(review);
        let real = self.real_check_now(Some(&rec), number, warn)?;
        let leading = leading_reasons(not_run.as_deref(), real.as_deref());
        let waits = |why: String, out: &mut dyn Write| -> Result<Option<String>> {
            let note = leading.as_deref().map(|n| not_armed(n, Some(&why)));
            writeln!(
                out,
                "{pr_named} awaits you: {}",
                note.as_deref().unwrap_or(&why),
                pr_named = self.pr_named(number)
            )?;
            Ok(note)
        };
        if rec.stopped.is_some() || review.must_fix > 0 {
            return waits("a draft with must-fix left".to_owned(), out);
        }
        if review.risk == Level::Medium && leading.is_none() {
            return self.arm_medium_pr(&rec, number, review.commit.as_deref(), out, warn);
        }
        if review.risk != Level::Low {
            let reasons = self.medium_reasons(review.risk, medium_source(&rec), number);
            return waits(
                with_reasons(format!("risk {}", review.risk.word()), &reasons),
                out,
            );
        }
        if let (Some(_), Some(leading)) = (&not_run, leading.as_deref()) {
            let note = not_armed(leading, None);
            writeln!(
                out,
                "{pr_named} awaits you: {note}",
                pr_named = self.pr_named(number)
            )?;
            return Ok(Some(note));
        }
        let Some(reviewed) = review.commit.as_deref() else {
            return waits("the commit the review covered is unknown".to_owned(), out);
        };
        if self.paused(warn)? {
            // Only a low-risk PR gets here: nothing else but its real check keeps it unarmed.
            let also: Vec<String> = real.iter().cloned().collect();
            let note = self.not_armed_paused(number, &also, out)?;
            return Ok(Some(with_reasons(note, &also)));
        }
        let state = match self.github.pr_merge_state(&self.repo, number) {
            Ok(state) => state,
            Err(e) => return self.arming_failed(number, &e, out, warn),
        };
        if !queue::awaits_user(state) {
            // Merged, closed, or armed already (by the user, say): left alone.
            return Ok(None);
        }
        let head = match self.github.pr(&self.repo, number) {
            Ok(pr) => pr.head_oid,
            Err(e) => return self.arming_failed(number, &e, out, warn),
        };
        if head != reviewed {
            let note = with_reasons(
                "auto-merge not armed: the PR's head moved after the review".to_owned(),
                &real.iter().cloned().collect::<Vec<_>>(),
            );
            writeln!(
                out,
                "{pr_named}: {note} (reviewed {reviewed}, head {head}); it awaits you",
                pr_named = self.pr_named(number)
            )?;
            return Ok(Some(note));
        }
        if let Some(why) = self.real_check_refusal(Some(&rec), number, &head, warn)? {
            let note = not_armed(&why, None);
            writeln!(
                out,
                "{pr_named} awaits you: {note}",
                pr_named = self.pr_named(number)
            )?;
            return Ok(Some(note));
        }
        match self.github.pr_arm_auto_merge(&self.repo, number, reviewed) {
            Ok(()) => {
                self.armed.insert(number);
                self.armed_heads.insert((number, reviewed.to_owned()));
                writeln!(
                    out,
                    "{pr_named}: auto-merge armed on {reviewed}",
                    pr_named = self.pr_named(number)
                )?;
                Ok(Some("auto-merge armed".to_owned()))
            }
            Err(e) => self.arming_failed(number, &e, out, warn),
        }
    }

    /// [`Self::arm`] for a medium-risk PR `number` of task `rec`, clean and with no checks left
    /// not run nor a real check missing (issue 550): not while paused on a red `main`, and only
    /// while its head is still `reviewed`; then as its [`waiting::Medium`] verdict says, armed at
    /// once only for `go` (its window starts with this review).
    fn arm_medium_pr(
        &mut self,
        rec: &Record,
        number: u32,
        reviewed: Option<&str>,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Result<Option<String>> {
        let pr_named = self.pr_named(number);
        let Some(reviewed) = reviewed else {
            let why = "risk medium; the commit the review covered is unknown";
            writeln!(out, "{pr_named} awaits you: {why}")?;
            return Ok(Some(not_armed(why, None)));
        };
        if self.paused(warn)? {
            let note = self.not_armed_paused(number, &["risk medium".to_owned()], out)?;
            return Ok(Some(with_reasons(note, &["risk medium".to_owned()])));
        }
        let state = match self.github.pr_merge_state(&self.repo, number) {
            Ok(state) => state,
            Err(e) => return self.arming_failed(number, &e, out, warn),
        };
        if !queue::awaits_user(state) {
            return Ok(None);
        }
        let head = match self.github.pr(&self.repo, number) {
            Ok(pr) => pr.head_oid,
            Err(e) => return self.arming_failed(number, &e, out, warn),
        };
        if head != reviewed {
            let note = not_armed("risk medium; the PR's head moved after the review", None);
            writeln!(
                out,
                "{pr_named}: {note} (reviewed {reviewed}, head {head}); it awaits you"
            )?;
            return Ok(Some(note));
        }
        let verdict = self.medium_verdict(number, &head, medium_source(rec), warn)?;
        let url = rec.pr.clone().unwrap_or_default();
        self.act_on_medium(number, &head, &url, verdict, out, warn)
    }

    /// For a PR of `risk` medium, every reason of [`medium::refusals`] not to arm it besides its
    /// risk (issue 549); none for any other risk. For the lines of a medium PR left to the user
    /// for another reason; the arming itself reads them through its window (issue 550).
    fn medium_reasons(&self, risk: Level, source: medium::Source, number: u32) -> Vec<String> {
        if risk == Level::Medium {
            medium::refusals(self.github, &self.repo, source, number)
        } else {
            Vec::new()
        }
    }

    /// [`Self::real_check_refusal`] on PR `number`'s head as GitHub has it now, read only when the
    /// issue of its own task `own` names a real check: for the refusals that come before arming
    /// reads the head itself (review S-1 of issue 547), so they name it too.
    fn real_check_now(
        &mut self,
        own: Option<&Record>,
        number: u32,
        warn: &mut dyn Write,
    ) -> Result<Option<String>> {
        match real_check_of(&self.base_dir, own) {
            Ok(None) => return Ok(None),
            Ok(Some(_)) => {}
            Err(why) => return Ok(Some(why)),
        }
        match self.github.pr(&self.repo, number) {
            Ok(pr) => self.real_check_refusal(own, number, &pr.head_oid, warn),
            Err(e) => {
                self.warn_once(
                    warn,
                    format!(
                        "{pr_named}'s head can't be read for its real check: {e:#}; it awaits you",
                        pr_named = self.pr_named(number)
                    ),
                )?;
                Ok(Some("real check status unreadable".to_owned()))
            }
        }
    }

    /// Why PR `number`'s real check keeps it unarmed, at any risk (issue 547): the issue of its
    /// own task `own` names one ([`real_check::required`]) and its head `head` hasn't
    /// [`real_check::CONTEXT`] = `success` as its latest status of that context. `None` when it
    /// may be armed as far as the real check goes.
    fn real_check_refusal(
        &mut self,
        own: Option<&Record>,
        number: u32,
        head: &str,
        warn: &mut dyn Write,
    ) -> Result<Option<String>> {
        match real_check_of(&self.base_dir, own) {
            Ok(None) => return Ok(None),
            Ok(Some(_)) => {}
            Err(why) => return Ok(Some(why)),
        }
        match self
            .github
            .commit_status_state(&self.repo, head, real_check::CONTEXT)
        {
            Ok(Some(state)) if state == "success" => Ok(None),
            Ok(Some(state)) if state == "failure" || state == "error" => {
                Ok(Some("real check failed".to_owned()))
            }
            Ok(_) => Ok(Some("real check not recorded".to_owned())),
            Err(e) => {
                self.warn_once(
                    warn,
                    format!(
                        "{pr_named}'s {} status can't be read: {e:#}; it awaits you",
                        real_check::CONTEXT,
                        pr_named = self.pr_named(number)
                    ),
                )?;
                Ok(Some("real check status unreadable".to_owned()))
            }
        }
    }

    fn arming_failed(
        &mut self,
        number: u32,
        e: &anyhow::Error,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Result<Option<String>> {
        self.warn_once(
            warn,
            format!(
                "auto-merge could not be armed on {pr_named}: {e:#}; it awaits you",
                pr_named = self.pr_named(number)
            ),
        )?;
        writeln!(
            out,
            "{pr_named}: auto-merge not armed: arming failed",
            pr_named = self.pr_named(number)
        )?;
        Ok(Some("auto-merge not armed: arming failed".to_owned()))
    }

    /// Resolves the open PRs a loop opened that GitHub reports conflicting with their base
    /// (decision 298), one at a time in PR-number order, before the next issue: at most once per
    /// (PR, base tip), never a draft, and never again in this run after a failed one. A PR only
    /// behind is left (it still merges), and one GitHub is still computing is read again at the
    /// next step. `false`: the user asked to stop meanwhile.
    fn resolve_conflicts(&mut self, out: &mut dyn Write, warn: &mut dyn Write) -> Result<bool> {
        let mut prs: Vec<(u32, String)> = queue::loop_prs(&self.base_dir, &self.repo)?
            .into_iter()
            .filter_map(|pr| Some((pr.number?, pr.task)))
            .collect();
        prs.sort();
        prs.dedup_by_key(|(number, _)| *number);
        let mut base: Option<(String, String)> = None;
        for (number, task) in prs {
            if self.unresolved.contains(&number) {
                continue;
            }
            // A PR that can't be read is warned about among the PRs awaiting the user.
            let Ok(state) = self.github.pr_merge_state(&self.repo, number) else {
                continue;
            };
            if state.state != PrState::Open || state.mergeable != Mergeable::Conflicting {
                continue;
            }
            if state.draft {
                self.say_once(
                    out,
                    format!(
                        "{pr_named} conflicts with its base but is a draft; it awaits you, and \
                         the loop leaves it",
                        pr_named = self.pr_named(number)
                    ),
                )?;
                continue;
            }
            let (branch, tip) = match &base {
                Some(base) => base.clone(),
                None => match self.base_tip() {
                    Ok(found) => base.insert(found).clone(),
                    Err(e) => {
                        self.warn_once(
                            warn,
                            format!(
                                "the base's head could not be read ({e:#}); conflicting PRs are \
                                 not resolved at this step"
                            ),
                        )?;
                        return Ok(true);
                    }
                },
            };
            if self.resolves.contains(&(number, tip.clone())) {
                continue;
            }
            // One child per PR at a time (issue 633): a job running on it goes first, and the
            // resolve is decided again once it ends, against the PR's new head.
            if self.pr_busy(number) {
                let line = format!(
                    "{pr_named}: its resolve waits for the job running on it; tried again at a \
                     later pass",
                    pr_named = self.pr_named(number)
                );
                self.say_once(out, line)?;
                continue;
            }
            // A resolve whose slot a child holds, or that a child's usage limit holds back, waits
            // for a later pass (issue 615): the loop never waits while it supervises children.
            if let Some(waits) = self.wait_reason(self.fix_slot(number), &self.task_providers()) {
                let line = format!(
                    "{pr_named}: its resolve waits for {waits}; tried again at a later pass",
                    pr_named = self.pr_named(number)
                );
                self.say_once(out, line)?;
                continue;
            }
            // `task fix` would refuse on a low disk: the PR waits for a later step, not failed.
            // It runs where the PR's task ran (issue 600).
            if self.steps.room_for(self.fix_location(number)).is_err() {
                return Ok(true);
            }
            self.resolves.insert((number, tip));
            if (self.env.stop_requested)() {
                return Ok(false);
            }
            if self.slots.is_some() {
                self.start_resolve(number, &task, state.auto_merge, &branch, out, warn)?;
            } else {
                self.resolve(number, &task, state.auto_merge, &branch, out, warn)?;
            }
        }
        Ok(true)
    }

    /// The repo's default branch, which `task fix` merges in, and the commit it is at.
    fn base_tip(&self) -> Result<(String, String)> {
        let branch = self.github.default_branch(&self.repo)?;
        let tip = self.github.branch_head(&self.repo, &branch)?;
        Ok((branch, tip))
    }

    /// One resolve (decision 298): auto-merge disarmed if `armed`, `task fix --pr N`, then armed
    /// again on the same checks as [`Self::arm`], read from the fix task's record, for a PR that
    /// was armed or whose own task and earlier resolves passed them. A failed one is said once and left to the user,
    /// its fix task too. One log row either way.
    fn resolve(
        &mut self,
        number: u32,
        task: &str,
        armed: bool,
        branch: &str,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Result<()> {
        let started = self.now();
        let Some(head) = self.resolve_begin(number, armed, branch, out, warn)? else {
            return Ok(());
        };
        let result = self.steps.fix_pr(number, out, warn);
        self.resolve_end(
            number, task, armed, branch, &head, started, result, out, warn,
        )
    }

    /// A resolve's steps before its `task fix`: the PR's head read, its line, auto-merge disarmed
    /// if `armed`, its `go` label dropped. `None` when it can't go on (said once): it is not
    /// resolved until the base moves.
    fn resolve_begin(
        &mut self,
        number: u32,
        armed: bool,
        branch: &str,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Result<Option<String>> {
        let head = match self.github.pr(&self.repo, number) {
            Ok(pr) => pr.head_oid,
            Err(e) => {
                self.warn_once(
                    warn,
                    format!(
                        "{pr_named} can't be read ({e:#}); it is not resolved until {branch} \
                         moves",
                        pr_named = self.pr_named(number)
                    ),
                )?;
                return Ok(None);
            }
        };
        writeln!(
            out,
            "{pr_named} conflicts with {branch}; resolving it with `sbxm task fix --pr {number}`",
            pr_named = self.pr_named(number)
        )?;
        if armed {
            if let Err(e) = self.disarm(number, warn) {
                self.warn_once(
                    warn,
                    format!(
                        "auto-merge could not be disarmed on {pr_named} ({e:#}); it is not \
                         resolved until {branch} moves",
                        pr_named = self.pr_named(number)
                    ),
                )?;
                return Ok(None);
            }
            writeln!(
                out,
                "{pr_named}: auto-merge disarmed for the resolve",
                pr_named = self.pr_named(number)
            )?;
        }
        self.drop_go(number, warn)?;
        Ok(Some(head))
    }

    /// A resolve's steps after its `task fix` of `head` ended with `result`: armed again or left
    /// to the user, and its log row.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn resolve_end(
        &mut self,
        number: u32,
        task: &str,
        armed: bool,
        branch: &str,
        head: &str,
        started: u64,
        result: Result<()>,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Result<()> {
        if let Some(id) = record::fix_id(number, head) {
            self.notify_question(&id, out, warn)?;
        }
        let fix = record::fix_id(number, head).and_then(|id| {
            record::read(&record::task_dir(&self.base_dir, &id).join("task.json")).ok()
        });
        let review = fix.as_ref().and_then(|r| r.review.clone());
        let outcome = match (&result, &review) {
            (Err(e), _) => self.left_to_user(
                number,
                &format!("its resolve failed: {}", first_line(&format!("{e:#}"))),
                out,
            )?,
            (Ok(()), Some(review)) if review.must_fix > 0 => self.left_to_user(
                number,
                &format!("its resolve's review left {} must-fix", review.must_fix),
                out,
            )?,
            (Ok(()), None) => self.left_to_user(number, "its resolve's review is unknown", out)?,
            (Ok(()), Some(review)) => {
                let own = self
                    .record_of(task)
                    .is_some_and(|rec| passes_arm_checks(&rec));
                let current = record::fix_id(number, head).unwrap_or_default();
                let eligible = armed || (own && self.earlier_resolves_pass(number, &current));
                match self.rearm(number, task, "resolve", eligible, review, out, warn)? {
                    Some(note) => format!("resolved, {note}"),
                    None => "resolved".to_owned(),
                }
            }
        };
        let duration = |agent: Option<&record::Agent>| agent?.run.as_ref().map(|r| r.duration_s);
        let row = Row {
            issue: number,
            title: self.pr_row(
                number,
                format!("resolve: conflicts with {branch} (task {task})"),
            ),
            size: None,
            slot: fix.as_ref().map(|r| r.location),
            started,
            ready: None,
            worker_s: fix.as_ref().and_then(|r| duration(r.worker.as_ref())),
            reviewer_s: fix.as_ref().and_then(|r| duration(r.reviewer.as_ref())),
            rounds: review.as_ref().map(|r| r.round),
            must_fix: record::fix_id(number, head).map_or_else(Vec::new, |id| {
                review::saved_must_fix(&record::task_dir(&self.base_dir, &id))
            }),
            outcome: outcome.clone(),
            stops: Vec::new(),
            idle_before: None,
        };
        writeln!(
            out,
            "{pr_named}: {outcome}",
            pr_named = self.pr_named(number)
        )?;
        self.log_row(&row, false, warn)?;
        Ok(())
    }

    /// Takes PR `number`'s `go` label off, in whatever case it has it, before a resolve or a
    /// log-fix pushes onto the PR (issue 548, answer 3): new code gets the full veto window unless
    /// the user says `go` again; `hold` stays. Labels that can't be read or a `go` that can't be
    /// removed is a warning, and the PR's `go` counts as absent.
    fn drop_go(&mut self, number: u32, warn: &mut dyn Write) -> Result<()> {
        let removed = self
            .github
            .pr_labels(&self.repo, number)
            .and_then(
                |labels| match window::find_label(&labels, window::GO_LABEL) {
                    Some(go) => self.github.pr_remove_label(&self.repo, number, go),
                    None => Ok(()),
                },
            );
        let Err(e) = removed else {
            self.go_unremoved.remove(&number);
            return Ok(());
        };
        self.go_unremoved.insert(number);
        self.warn_once(
            warn,
            format!(
                "{pr_named}'s `{go}` label could not be removed before the push ({}); it counts \
                 as not `{go}`",
                first_line(&format!("{e:#}")),
                go = window::GO_LABEL,
                pr_named = self.pr_named(number)
            ),
        )
    }

    /// A failed resolve: said once, and the PR left to the user for the rest of the run.
    fn left_to_user(&mut self, number: u32, why: &str, out: &mut dyn Write) -> Result<String> {
        self.unresolved.insert(number);
        self.say_once(
            out,
            format!(
                "{pr_named} awaits you: {why}; its fix task is kept (see `sbxm task status`), \
                 and the loop leaves the PR",
                pr_named = self.pr_named(number)
            ),
        )?;
        Ok(format!("not resolved: {why}"))
    }

    /// Whether every resolve already pushed onto PR `number` (a finished fix task of it other
    /// than `current`) passed [`Self::arm`]'s checks, as its own task must: a narrow review of a
    /// later merge doesn't clear the risk an earlier one left (review M-1). Read from the fix
    /// tasks' records by [`queue::fixes_pass`]'s rule, so a restarted loop sees them too; one that
    /// can't be read counts as not passing.
    fn earlier_resolves_pass(&self, number: u32, current: &str) -> bool {
        queue::fixes_pass(
            &self.base_dir,
            &self.repo,
            number,
            Some(current),
            passes_arm_checks,
        )
    }

    /// Disarms PR `number`'s auto-merge for one of the loop's own reasons (a push, a pause, a
    /// failed run, `hold`), and forgets what this run kept of its arming (issue 550, review M-1
    /// and M-3): its trial record (in its task's `task.json` too, issue 712), and the head the
    /// step that re-checks waiting PRs won't arm again, so a later guarded arming starts afresh.
    /// Every disarm of the loop goes through it.
    fn disarm(&mut self, number: u32, warn: &mut dyn Write) -> Result<()> {
        self.github.pr_disarm_auto_merge(&self.repo, number)?;
        self.armed.remove(&number);
        self.armed_heads.retain(|(n, _)| *n != number);
        // Its record too (issue 712), so a later loop doesn't count a merge the loop didn't arm.
        if self.medium_armed.remove(&number).is_some() {
            self.record_arming(number, None, warn)?;
        }
        Ok(())
    }

    /// A task's record by its id.
    fn record_of(&self, id: &str) -> Option<Record> {
        record::read(&record::task_dir(&self.base_dir, id).join("task.json")).ok()
    }

    /// Arms auto-merge again after a clean resolve (decision 298) or log-fix (decision 300; `what`
    /// names which in its lines): only for a PR that `eligible`
    /// (armed before, or its own task and every earlier resolve pushed onto it passed
    /// [`Self::arm`]'s checks), when the fix's review is
    /// low risk with 0 must-fix and covered the PR's new head. Returns the log row's note. `task`:
    /// the PR's own task, whose issue gives a medium PR's size (issue 549).
    #[allow(clippy::too_many_arguments)]
    fn rearm(
        &mut self,
        number: u32,
        task: &str,
        what: &str,
        eligible: bool,
        review: &record::ReviewResult,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Result<Option<String>> {
        // Worked out first, so a refusal that comes before its own check still names it (review
        // S-1 of issues 545 and 547): said on a line of its own, and first in the log row's note.
        let own = self.record_of(task);
        let not_run = not_run_reason(review);
        let real = self.real_check_now(own.as_ref(), number, warn)?;
        let leading = leading_reasons(not_run.as_deref(), real.as_deref());
        let refused = |this: &Self, why: Option<&str>, out: &mut dyn Write| {
            let Some(leading) = leading.as_deref() else {
                return Ok(why.map(|w| not_armed(w, None)));
            };
            writeln!(
                out,
                "{pr_named} awaits you after its {what}: {}",
                not_armed(leading, None),
                pr_named = this.pr_named(number)
            )?;
            Ok::<_, anyhow::Error>(Some(not_armed(leading, why)))
        };
        // A medium PR's reasons go into every line below that leaves it to the user (review S-1
        // of issue 549), for its risk over its whole review history, this fix's included.
        let source = own.as_ref().map_or(medium::Source::Unknown, medium_source);
        let risk = self
            .history_risk(number, own.as_ref())
            .into_iter()
            .chain([review.risk])
            .max_by_key(|&risk| awaiting_rank(risk))
            .unwrap_or(review.risk);
        if !eligible {
            let why = with_reasons(
                "its own review didn't allow auto-merge".to_owned(),
                &self.medium_reasons(risk, source, number),
            );
            writeln!(
                out,
                "{pr_named} awaits you: {why}",
                pr_named = self.pr_named(number)
            )?;
            return refused(self, None, out);
        }
        if self.paused(warn)? {
            let reasons = self.medium_reasons(risk, source, number);
            let also: Vec<String> = if reasons.is_empty() {
                Vec::new()
            } else {
                std::iter::once(format!("risk {}", risk.word()))
                    .chain(reasons)
                    .collect()
            };
            self.not_armed_paused(number, &also, out)?;
            return refused(self, Some(PAUSED_REASON), out);
        }
        if review.risk != Level::Low {
            let why = with_reasons(
                format!("its {what}'s review is risk {}", review.risk.word()),
                &self.medium_reasons(risk, source, number),
            );
            writeln!(
                out,
                "{pr_named} awaits you: {why}",
                pr_named = self.pr_named(number)
            )?;
            return refused(self, Some(&format!("risk {}", review.risk.word())), out);
        }
        // Issue 550 (review M-1): a low-risk fix doesn't clear the medium risk its PR's history
        // left; only its veto window arms it, from this review of the new head, under every
        // medium rule (the step that re-checks waiting PRs, later in this pass).
        if risk == Level::Medium {
            let why = "risk medium; only its veto window arms it, from this review";
            writeln!(
                out,
                "{pr_named} awaits you after its {what}: {why}",
                pr_named = self.pr_named(number)
            )?;
            return refused(self, Some(why), out);
        }
        if not_run.is_some() {
            return refused(self, None, out);
        }
        let Some(reviewed) = review.commit.as_deref() else {
            writeln!(
                out,
                "{pr_named} awaits you: the commit its {what}'s review covered is unknown",
                pr_named = self.pr_named(number)
            )?;
            return Ok(Some(with_reasons(
                "auto-merge not armed: reviewed commit unknown".to_owned(),
                &real.iter().cloned().collect::<Vec<_>>(),
            )));
        };
        let head = match self.github.pr(&self.repo, number) {
            Ok(pr) => pr.head_oid,
            Err(e) => return self.arming_failed(number, &e, out, warn),
        };
        if head != reviewed {
            let note = with_reasons(
                format!(
                    "auto-merge not armed: the PR's head isn't the commit the {what}'s review \
                     covered"
                ),
                &real.iter().cloned().collect::<Vec<_>>(),
            );
            writeln!(
                out,
                "{pr_named}: {note} (reviewed {reviewed}, head {head}); it awaits you",
                pr_named = self.pr_named(number)
            )?;
            return Ok(Some(note));
        }
        if let Some(why) = self.real_check_refusal(own.as_ref(), number, &head, warn)? {
            let note = not_armed(&why, None);
            writeln!(
                out,
                "{pr_named} awaits you: {note}",
                pr_named = self.pr_named(number)
            )?;
            return Ok(Some(note));
        }
        match self.github.pr_arm_auto_merge(&self.repo, number, reviewed) {
            Ok(()) => {
                self.armed.insert(number);
                self.armed_heads.insert((number, reviewed.to_owned()));
                writeln!(
                    out,
                    "{pr_named}: auto-merge armed again on {reviewed}",
                    pr_named = self.pr_named(number)
                )?;
                Ok(Some("auto-merge armed".to_owned()))
            }
            Err(e) => self.arming_failed(number, &e, out, warn),
        }
    }

    /// Whether the loop is paused on a red `main` (decision 299), read from the pause file each
    /// time, so the user's `--clear-pause` counts at once. A file that can't be read counts as a
    /// pause, with a warning naming it.
    fn paused(&mut self, warn: &mut dyn Write) -> Result<bool> {
        match loop_pause::read(&self.base_dir) {
            loop_pause::State::None => Ok(false),
            loop_pause::State::Set(_) => Ok(true),
            loop_pause::State::Unreadable(why) => {
                self.warn_once(
                    warn,
                    format!(
                        "{why}; counted as a pause on a red main: nothing is armed until you run \
                         `sbxm task loop --clear-pause`"
                    ),
                )?;
                Ok(true)
            }
        }
    }

    /// A PR not armed because of the pause: said, and the log row's note.
    /// `also`: what else keeps the PR from being armed, said after the pause (issue 549).
    fn not_armed_paused(
        &self,
        number: u32,
        also: &[String],
        out: &mut dyn Write,
    ) -> Result<String> {
        let why = with_reasons(
            "the loop is paused on a red main and arms nothing until you run `sbxm task loop \
             --clear-pause`"
                .to_owned(),
            also,
        );
        writeln!(out, "{} awaits you: {why}", self.pr_named(number))?;
        Ok(not_armed(PAUSED_REASON, None))
    }

    /// The pass over workflow runs (decision 299), after the resolves and before the wait for
    /// PRs: `main` first, so a pause set now disarms the PRs in the same pass.
    fn check_runs(&mut self, out: &mut dyn Write, warn: &mut dyn Write) -> Result<()> {
        self.check_main(out, warn)?;
        if let loop_pause::State::Set(pause) = loop_pause::read(&self.base_dir) {
            self.paused_for.insert((pause.commit.clone(), pause.run_id));
            self.say_once(out, paused_line(&pause))?;
        }
        self.check_prs(out, warn)
    }

    /// Reads `commit`'s runs (`what` names it in messages): the failed jobs of a run's first
    /// failure are re-run once. `None` when the runs can't be read.
    fn read_runs(
        &mut self,
        commit: &str,
        what: &str,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Result<Option<RunsRead>> {
        let runs = match self.github.commit_runs(&self.repo, commit) {
            Ok(runs) => runs,
            Err(e) => {
                self.warn_once(
                    warn,
                    format!(
                        "the workflow runs of {what} ({commit}) can't be read ({e:#}); they are \
                         read again at the next pass"
                    ),
                )?;
                return Ok(None);
            }
        };
        let mut failed = Vec::new();
        let mut checkout_gave_up = Vec::new();
        let listed = !runs.is_empty();
        let mut over = listed;
        for run in runs {
            match run.status {
                RunStatus::Passed => {}
                RunStatus::Going => over = false,
                RunStatus::Failed => {
                    // A failure at the checkout step is a runner fault (decision 374).
                    match self.github.run_failed_steps(&self.repo, run.id) {
                        Ok(jobs) if checkout_only(&jobs) => {
                            if !self.rerun_checkout(&run, what, out, warn)? {
                                over = false;
                            }
                            if run.attempt >= CHECKOUT_ATTEMPTS {
                                checkout_gave_up.push(run);
                            }
                            continue;
                        }
                        Ok(_) => {}
                        Err(e) => {
                            // Never a fix on a guess: read again at the next pass.
                            over = false;
                            self.warn_once(
                                warn,
                                format!(
                                    "the failed jobs of {what}'s run {} can't be read ({e:#}); \
                                     they are read again at the next pass",
                                    run.url
                                ),
                            )?;
                            continue;
                        }
                    }
                    if run.attempt > 1 {
                        failed.push(run);
                        continue;
                    }
                    over = false;
                    if self.reruns.contains(&run.id) {
                        continue;
                    }
                    match self.github.run_rerun_failed(&self.repo, run.id) {
                        Ok(()) => {
                            self.reruns.insert(run.id);
                            writeln!(
                                out,
                                "{what}: {} failed ({}); its failed jobs are re-run once",
                                run.workflow, run.url
                            )?;
                        }
                        Err(e) => self.warn_once(
                            warn,
                            format!(
                                "the failed jobs of {what}'s run {} could not be re-run ({e:#}); \
                                 tried again at the next pass",
                                run.url
                            ),
                        )?,
                    }
                }
            }
        }
        Ok(Some(RunsRead {
            failed,
            checkout_gave_up,
            over,
            listed,
        }))
    }

    /// Re-runs the failed jobs of `run`, which failed at its checkout step only (decision 374),
    /// at most once every [`CHECKOUT_SPACING`] seconds and up to [`CHECKOUT_ATTEMPTS`] attempts
    /// in all. A run first seen after its first attempt (a restarted loop) waits that spacing
    /// from now, as the last re-run's time isn't known. Returns whether the run is over for now:
    /// `false` while a re-run is made or waited for.
    fn rerun_checkout(
        &mut self,
        run: &WorkflowRun,
        what: &str,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Result<bool> {
        if run.attempt >= CHECKOUT_ATTEMPTS {
            return Ok(true);
        }
        let now = self.now();
        let last = match self.checkout_reruns.get(&run.id) {
            Some(last) => Some(*last),
            None if run.attempt > 1 => {
                self.checkout_reruns.insert(run.id, now);
                Some(now)
            }
            None => None,
        };
        if last.is_some_and(|last| now < last + CHECKOUT_SPACING) {
            return Ok(false);
        }
        match self.github.run_rerun_failed(&self.repo, run.id) {
            Ok(()) => {
                self.checkout_reruns.insert(run.id, now);
                writeln!(
                    out,
                    "{what}: {} failed at its checkout step ({}), a runner fault; its failed \
                     jobs are re-run (attempt {} of {CHECKOUT_ATTEMPTS})",
                    run.workflow,
                    run.url,
                    run.attempt + 1
                )?;
            }
            Err(e) => self.warn_once(
                warn,
                format!(
                    "the failed jobs of {what}'s run {} could not be re-run ({e:#}); tried again \
                     at the next pass",
                    run.url
                ),
            )?,
        }
        Ok(false)
    }

    /// `main`'s side of the pass (decision 299, answer 4): the merge commits of the PRs this run
    /// armed that merged since, and `main`'s tip whoever merged it. A second failure sets the
    /// pause. Each such commit stays watched, after `main` moves on too, until every run on it is
    /// over and each second failure got its pause (review M-1 to M-3).
    fn check_main(&mut self, out: &mut dyn Write, warn: &mut dyn Write) -> Result<()> {
        let mut armed: Vec<u32> = self.armed.iter().copied().collect();
        armed.sort_unstable();
        for number in armed {
            match self.github.pr_merge_commit(&self.repo, number) {
                Ok(Some(commit)) => {
                    self.armed.remove(&number);
                    self.watch(commit, Some(number));
                    if let Some(armed) = self.medium_armed.remove(&number) {
                        self.record_trial_merge(number, armed);
                    }
                }
                Ok(None) => {}
                Err(e) => self.warn_once(
                    warn,
                    format!(
                        "{pr_named}'s merge can't be read ({e:#}); it is read again at the next \
                         pass",
                        pr_named = self.pr_named(number)
                    ),
                )?,
            }
        }
        match self.base_tip() {
            Ok((_, tip)) => self.watch(tip, None),
            Err(e) => self.warn_once(
                warn,
                format!(
                    "the base's head could not be read ({e:#}); its workflow runs are read at a \
                     later pass"
                ),
            )?,
        }
        let commits: Vec<(String, Option<u32>)> = self
            .watched
            .iter()
            .map(|w| (w.commit.clone(), w.pr))
            .collect();
        for (commit, pr) in commits {
            let what = match pr {
                Some(number) => format!(
                    "{pr_named}'s merge commit",
                    pr_named = self.pr_named(number)
                ),
                None => format!("main's commit {commit}"),
            };
            let Some(read) = self.read_runs(&commit, &what, out, warn)? else {
                continue;
            };
            for run in &read.failed {
                self.pause(&commit, pr, run, out, warn)?;
            }
            // A checkout that keeps failing is no break of `main` (decision 374): said, no pause.
            for run in &read.checkout_gave_up {
                if self.checkout_reported.insert(run.id) {
                    let text = format!(
                        "{what}: {} ({}): {CHECKOUT_GAVE_UP}; this run sets no pause",
                        run.workflow, run.url
                    );
                    writeln!(out, "{text}")?;
                    if let Err(e) = queue::append_note(&self.log, &self.repo, &text) {
                        self.warn_once(
                            warn,
                            format!("{e:#}; the loop goes on without that log note"),
                        )?;
                    }
                }
            }
            let acted = read
                .failed
                .iter()
                .all(|run| self.paused_for.contains(&(commit.clone(), run.id)));
            self.note_listing(&commit, read.listed, out)?;
            if read.over && acted {
                self.watched.retain(|w| w.commit != commit);
            }
        }
        // The trial's comments these merges and pauses made, and any a failure left (M-4).
        self.post_trial_pending(warn)?;
        self.drop_done_trial_records(warn)
    }

    /// Adds `commit` to the commits of `main` read at every pass, once; `pr`: the PR this run
    /// armed that merged into it.
    fn watch(&mut self, commit: String, pr: Option<u32>) {
        match self.watched.iter_mut().find(|w| w.commit == commit) {
            Some(watched) => watched.pr = watched.pr.or(pr),
            None => {
                let since = self.now();
                self.watched.push(Watched {
                    commit,
                    pr,
                    since,
                    runs_seen: false,
                    said_no_runs: false,
                });
            }
        }
    }

    /// Notes whether a read listed runs for the watched `commit`; one with none listed ever,
    /// [`NO_RUNS_AFTER`] after the loop first watched it, is said once and stays watched.
    fn note_listing(&mut self, commit: &str, listed: bool, out: &mut dyn Write) -> Result<()> {
        let now = self.now();
        let Some(watched) = self.watched.iter_mut().find(|w| w.commit == commit) else {
            return Ok(());
        };
        if listed {
            watched.runs_seen = true;
            return Ok(());
        }
        if watched.runs_seen
            || watched.said_no_runs
            || now.saturating_sub(watched.since) < NO_RUNS_AFTER
        {
            return Ok(());
        }
        watched.said_no_runs = true;
        writeln!(
            out,
            "no CI runs seen for {commit} after 1 h; still watching"
        )?;
        Ok(())
    }

    /// Sets the pause for `run`, which failed again on `main`'s `commit` (`pr`: the PR this run
    /// armed that merged into it), unless a pause is there already or the user cleared one for
    /// this run. A pause that can't be written stops the loop, so nothing more is armed.
    fn pause(
        &mut self,
        commit: &str,
        pr: Option<u32>,
        run: &WorkflowRun,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Result<()> {
        // Only the run a pause is for is marked (review M-3): another run's failure seen while a
        // pause stands gets its own pause once the user clears this one.
        if self.paused_for.contains(&(commit.to_owned(), run.id))
            || loop_pause::read(&self.base_dir).paused()
        {
            return Ok(());
        }
        let merged_by = match pr {
            Some(number) => format!(
                "the loop's auto-merge of {pr_named}",
                pr_named = self.pr_named(number)
            ),
            None if run.actor.is_empty() => "someone unknown".to_owned(),
            None => run.actor.clone(),
        };
        let pause = Pause {
            commit: commit.to_owned(),
            run_id: run.id,
            run_url: run.url.clone(),
            workflow: run.workflow.clone(),
            merged_by,
            at: format_timestamp(self.now()),
        };
        loop_pause::write(&self.base_dir, &pause).context(
            "main failed again after a re-run but the loop can't record its pause; the loop \
             stops so that nothing more is armed",
        )?;
        self.paused_for.insert((commit.to_owned(), run.id));
        self.say_once(out, paused_line(&pause))?;
        if let Some(number) = pr.filter(|n| self.medium_merged.contains(n)) {
            self.record_trial_break(number, &pause.describe());
        }
        // (d) of issue 530: once per commit of `main`.
        let note = Notification {
            key: format!("main:{commit}"),
            title: "main is red: auto-merge paused".to_owned(),
            body: format!(
                "{} failed again after a re-run; next: fix main, then run `sbxm task loop \
                 --clear-pause`",
                pause.describe()
            ),
            click: if run.url.is_empty() {
                self.log_click()
            } else {
                run.url.clone()
            },
        };
        self.notify(note, out, warn)
    }

    /// The PRs' side of the pass (decision 299): every open PR the loop opened, drafts included.
    /// While paused, armed ones are disarmed. A run that failed again after its re-run disarms
    /// the PR if armed; the PR then awaits the user, said once with a log row.
    fn check_prs(&mut self, out: &mut dyn Write, warn: &mut dyn Write) -> Result<()> {
        let paused = self.paused(warn)?;
        let mut prs: Vec<(u32, String)> = queue::loop_prs(&self.base_dir, &self.repo)?
            .into_iter()
            .filter_map(|pr| Some((pr.number?, pr.task)))
            .collect();
        prs.sort();
        prs.dedup_by_key(|(number, _)| *number);
        for (number, task) in prs {
            // A PR that can't be read is warned about among the PRs awaiting the user.
            let Ok(state) = self.github.pr_merge_state(&self.repo, number) else {
                continue;
            };
            if state.state != PrState::Open {
                continue;
            }
            let mut armed = state.auto_merge;
            if armed && paused {
                match self.disarm(number, warn) {
                    Ok(()) => {
                        armed = false;
                        writeln!(
                            out,
                            "{pr_named}: auto-merge disarmed while the loop is paused on a red \
                             main",
                            pr_named = self.pr_named(number)
                        )?;
                    }
                    Err(e) => self.warn_once(
                        warn,
                        format!(
                            "auto-merge could not be disarmed on {pr_named} while the loop is \
                             paused ({e:#}); tried again at the next pass",
                            pr_named = self.pr_named(number)
                        ),
                    )?,
                }
            }
            let head = match self.github.pr(&self.repo, number) {
                Ok(pr) => pr.head_oid,
                Err(e) => {
                    self.warn_once(
                        warn,
                        format!(
                            "{pr_named} can't be read ({e:#}); its workflow runs are read at a \
                             later pass",
                            pr_named = self.pr_named(number)
                        ),
                    )?;
                    continue;
                }
            };
            let what = self.pr_named(number);
            let Some(read) = self.read_runs(&head, &what, out, warn)? else {
                continue;
            };
            let checkout =
                self.checkout_gave_up_pr(number, &head, armed, &read.checkout_gave_up, out, warn)?;
            // Each second failure once (review M-3): one already said doesn't hide a newer one.
            let new: Vec<WorkflowRun> = read
                .failed
                .into_iter()
                .filter(|run| !self.failed_twice.contains(&(number, run.id)))
                .collect();
            let Some(run) = new.first().cloned() else {
                continue;
            };
            self.ci_left.insert((number, head.clone()));
            // One log-fix per PR, ever (decision 300): tried before the PR is left to the user.
            let log_fix = !self.log_fixed.contains(&number) && !self.has_log_fix(number);
            if armed {
                // The checkout step above tried the disarm already, once for the PR this pass.
                if checkout.failed {
                    continue;
                }
                if !checkout.disarmed
                    && let Err(e) = self.disarm(number, warn)
                {
                    self.warn_once(
                        warn,
                        format!(
                            "auto-merge could not be disarmed on {pr_named}, whose {} failed \
                             again after a re-run ({e:#}); tried again at the next pass",
                            run.workflow,
                            pr_named = self.pr_named(number)
                        ),
                    )?;
                    continue;
                }
                if log_fix {
                    self.disarmed_for_log_fix.insert(number);
                }
            }
            // A low disk or a stop request leaves the log-fix for a later pass, never the disarm
            // (review M-1).
            if log_fix {
                let waits = if self.steps.room_for(self.fix_location(number)).is_err() {
                    Some("room on the disk".to_owned())
                } else if self.pr_busy(number) {
                    // One child per PR at a time (issue 633).
                    Some("the job running on it".to_owned())
                } else if let Some(waits) =
                    self.wait_reason(self.fix_slot(number), &self.task_providers())
                {
                    // A child holds its slot or its usage limit holds it back (issue 615): a
                    // later pass, never a wait.
                    Some(waits)
                } else if (self.env.stop_requested)() {
                    Some("the next loop (this one is stopping)".to_owned())
                } else {
                    None
                };
                if let Some(waits) = waits {
                    self.say_once(
                        out,
                        format!(
                            "{pr_named}: its {} failed twice ({}){}; its log-fix waits for {waits}",
                            run.workflow,
                            run.url,
                            if self.disarmed_for_log_fix.contains(&number) {
                                "; auto-merge disarmed"
                            } else {
                                ""
                            },
                            pr_named = self.pr_named(number)
                        ),
                    )?;
                    continue;
                }
            }
            if log_fix {
                let armed = armed || self.disarmed_for_log_fix.remove(&number);
                for run in &new {
                    self.failed_twice.insert((number, run.id));
                }
                if self.slots.is_some() {
                    self.start_log_fix(number, &task, armed, &head, &run, out, warn)?;
                } else {
                    self.log_fix(number, &task, armed, &head, &run, out, warn)?;
                }
                continue;
            }
            for (i, run) in new.iter().enumerate() {
                // The disarm goes with the first new failure's line and row.
                let disarmed = armed && i == 0;
                self.failed_twice.insert((number, run.id));
                writeln!(
                    out,
                    "{pr_named} awaits you: its {} failed again after a re-run ({}){}",
                    run.workflow,
                    run.url,
                    if disarmed {
                        "; auto-merge disarmed"
                    } else {
                        ""
                    },
                    pr_named = self.pr_named(number)
                )?;
                let row = Row {
                    issue: number,
                    title: self.pr_row(
                        number,
                        format!("checks: {} failed again after a re-run", run.workflow),
                    ),
                    size: None,
                    slot: None,
                    started: self.now(),
                    ready: None,
                    worker_s: None,
                    reviewer_s: None,
                    rounds: None,
                    must_fix: Vec::new(),
                    outcome: if disarmed {
                        "auto-merge disarmed; awaits you"
                    } else {
                        "awaits you"
                    }
                    .to_owned(),
                    stops: Vec::new(),
                    idle_before: None,
                };
                self.log_row(&row, false, warn)?;
            }
        }
        Ok(())
    }

    /// The runs of PR `number` that failed at their checkout on every allowed attempt (decision
    /// 374): no log-fix, the PR disarmed if armed and left to the user, each run said once with a
    /// log row. The disarm is made once for the PR whenever a run is new or an earlier disarm
    /// failed, and tried again at the next pass while any such run is still on the head.
    fn checkout_gave_up_pr(
        &mut self,
        number: u32,
        head: &str,
        armed: bool,
        runs: &[WorkflowRun],
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Result<CheckoutDisarm> {
        let mut result = CheckoutDisarm::default();
        // The pending disarm ends here, and only here, unless the disarm below ends it.
        if !armed
            || self
                .checkout_disarm_pending
                .get(&number)
                .is_some_and(|pending| pending != head)
        {
            self.checkout_disarm_pending.remove(&number);
        }
        if runs.is_empty() {
            return Ok(result);
        }
        self.ci_left.insert((number, head.to_owned()));
        let new: Vec<&WorkflowRun> = runs
            .iter()
            .filter(|run| !self.checkout_pr_reported.contains(&(number, run.id)))
            .collect();
        if armed && (!new.is_empty() || self.checkout_disarm_pending.contains_key(&number)) {
            match self.disarm(number, warn) {
                Ok(()) => {
                    result.disarmed = true;
                    self.checkout_disarm_pending.remove(&number);
                }
                Err(e) => {
                    result.failed = true;
                    self.checkout_disarm_pending.insert(number, head.to_owned());
                    self.warn_once(
                        warn,
                        format!(
                            "auto-merge could not be disarmed on {pr_named}, whose {} keeps \
                             failing at its checkout ({e:#}); tried again at the next pass",
                            runs[0].workflow,
                            pr_named = self.pr_named(number)
                        ),
                    )?;
                }
            }
        }
        for run in new {
            self.checkout_pr_reported.insert((number, run.id));
            let disarmed = if result.disarmed {
                "; auto-merge disarmed"
            } else if result.failed {
                "; auto-merge could not be disarmed yet"
            } else {
                ""
            };
            writeln!(
                out,
                "{pr_named} awaits you: its {} ({}): {CHECKOUT_GAVE_UP}{disarmed}",
                run.workflow,
                run.url,
                pr_named = self.pr_named(number)
            )?;
            let row = Row {
                issue: number,
                title: self.pr_row(number, format!("checks: {CHECKOUT_GAVE_UP}")),
                size: None,
                slot: None,
                started: self.now(),
                ready: None,
                worker_s: None,
                reviewer_s: None,
                rounds: None,
                must_fix: Vec::new(),
                outcome: if result.disarmed {
                    "auto-merge disarmed; awaits you"
                } else {
                    "awaits you"
                }
                .to_owned(),
                stops: Vec::new(),
                idle_before: None,
            };
            self.log_row(&row, false, warn)?;
        }
        Ok(result)
    }

    /// Whether PR `number` had its log-fix (decision 300): a fix task of it whose folder holds
    /// `check-log.md`, read from the task folders so a restarted loop sees it too. A folder that
    /// isn't sbxm's own doesn't count; one whose record can't be read does, so a PR is never tried
    /// twice.
    fn has_log_fix(&self, number: u32) -> bool {
        let Ok(folders) = record::task_folders(&self.base_dir) else {
            return true;
        };
        let prefix = format!("fix-{number}-");
        folders.iter().any(|dir| {
            let named = dir
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|id| id.starts_with(&prefix));
            if !named
                || check_own_folder(&self.base_dir, dir).is_err()
                || !dir.join(pr_fix::CHECK_LOG).is_file()
            {
                return false;
            }
            match record::read(&dir.join("task.json")) {
                Ok(rec) => rec.kind == Kind::Fix && rec.repo == self.repo,
                Err(_) => true,
            }
        })
    }

    /// The one log-fix of PR `number` (decision 300), after its `run` of `head` failed again
    /// after a re-run (auto-merge already disarmed if `armed`): `task fix --pr N --check-run
    /// <id>`, then armed again on [`Self::resolve`]'s rules, read from the fix task's record. One
    /// that doesn't end clean (an error, a stop, must-fix left, a question handed back) leaves the
    /// PR to the user. One log row either way.
    #[allow(clippy::too_many_arguments)]
    fn log_fix(
        &mut self,
        number: u32,
        task: &str,
        armed: bool,
        head: &str,
        run: &WorkflowRun,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Result<()> {
        let started = self.now();
        self.log_fix_begin(number, armed, run, out, warn)?;
        let result = self.steps.fix_check(number, run.id, out, warn);
        self.log_fix_end(number, task, armed, head, run, started, result, out, warn)
    }

    /// A log-fix's steps before its `task fix`: counted as tried, its line, its `go` label
    /// dropped.
    fn log_fix_begin(
        &mut self,
        number: u32,
        armed: bool,
        run: &WorkflowRun,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Result<()> {
        self.log_fixed.insert(number);
        writeln!(
            out,
            "{pr_named}: its {} failed twice ({}){}; fixing it once from the run's log with \
             `sbxm task fix --pr {number} --check-run {}`",
            run.workflow,
            run.url,
            if armed { "; auto-merge disarmed" } else { "" },
            run.id,
            pr_named = self.pr_named(number)
        )?;
        self.drop_go(number, warn)
    }

    /// A log-fix's steps after its `task fix` of `head` ended with `result`: armed again or left
    /// to the user, and its log row.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn log_fix_end(
        &mut self,
        number: u32,
        task: &str,
        armed: bool,
        head: &str,
        run: &WorkflowRun,
        started: u64,
        result: Result<()>,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Result<()> {
        let id = record::fix_id(number, head);
        if let Some(id) = id.as_deref() {
            self.notify_question(id, out, warn)?;
        }
        let dir = id.as_deref().map(|id| record::task_dir(&self.base_dir, id));
        let fix = dir
            .as_ref()
            .and_then(|dir| record::read(&dir.join("task.json")).ok());
        let review = fix.as_ref().and_then(|r| r.review.clone());
        let clean = match (&result, &dir) {
            (Err(e), _) => Err(format!("failed: {}", first_line(&format!("{e:#}")))),
            (Ok(()), None) => Err("has no task folder".to_owned()),
            (Ok(()), Some(dir)) => match queue::log_fix_left(dir, fix.as_ref()) {
                Some(why) => Err(why),
                None => review
                    .as_ref()
                    .ok_or_else(|| "has no review result".to_owned()),
            },
        };
        let outcome = match clean {
            Err(why) => {
                // Left to the user for the rest of the run: no resolve of it either (review M-2).
                self.unresolved.insert(number);
                writeln!(
                    out,
                    "{pr_named} awaits you: its {} failed again after a re-run ({}) and its \
                     log-fix {why}; its fix task is kept (see `sbxm task status`)",
                    run.workflow,
                    run.url,
                    pr_named = self.pr_named(number)
                )?;
                format!("log-fix {why}; awaits you")
            }
            Ok(review) => {
                let own = self
                    .record_of(task)
                    .is_some_and(|rec| passes_arm_checks(&rec));
                let current = id.clone().unwrap_or_default();
                let eligible = armed || (own && self.earlier_resolves_pass(number, &current));
                let outcome =
                    match self.rearm(number, task, "log-fix", eligible, review, out, warn)? {
                        Some(note) => format!("fixed from its log, {note}"),
                        None => "fixed from its log".to_owned(),
                    };
                writeln!(
                    out,
                    "{pr_named}: {outcome}",
                    pr_named = self.pr_named(number)
                )?;
                outcome
            }
        };
        let duration = |agent: Option<&record::Agent>| agent?.run.as_ref().map(|r| r.duration_s);
        let row = Row {
            issue: number,
            title: self.pr_row(
                number,
                format!(
                    "checks: {} failed again after a re-run; log-fix (task {task})",
                    run.workflow
                ),
            ),
            size: None,
            slot: fix.as_ref().map(|r| r.location),
            started,
            ready: None,
            worker_s: fix.as_ref().and_then(|r| duration(r.worker.as_ref())),
            reviewer_s: fix.as_ref().and_then(|r| duration(r.reviewer.as_ref())),
            rounds: review.as_ref().map(|r| r.round),
            must_fix: dir.as_deref().map_or_else(Vec::new, review::saved_must_fix),
            outcome,
            stops: Vec::new(),
            idle_before: None,
        };
        self.log_row(&row, false, warn)?;
        Ok(())
    }

    fn append(&mut self, row: &Row, warn: &mut dyn Write) -> Result<()> {
        self.log_row(row, true, warn)
    }

    /// Every row of the loop's log is written here, so [`logged`](Self::logged) says whether this
    /// loop wrote one. `once`: a task's row, skipped when its issue has one already; a resolve's
    /// or a log-fix's row is written each time.
    fn log_row(&mut self, row: &Row, once: bool, warn: &mut dyn Write) -> Result<()> {
        let written = if once {
            queue::append_row(&self.log, &self.repo, row)
        } else {
            queue::append_resolve_row(&self.log, &self.repo, row).map(|()| true)
        };
        match written {
            Ok(written) => self.logged |= written,
            Err(e) => self.warn_once(
                warn,
                format!("{e:#}; the loop goes on without that log row"),
            )?,
        }
        Ok(())
    }
}

/// A commit of `main` the loop reads at every pass until it is done with it (decision 299).
struct Watched {
    commit: String,
    /// The PR this run armed that merged into it.
    pr: Option<u32>,
    /// When the loop first watched it, kept while it stays watched, after `main` moves on too.
    since: u64,
    /// Whether any read listed a run for it.
    runs_seen: bool,
    /// Whether [`NO_RUNS_AFTER`]'s line was said for it.
    said_no_runs: bool,
}

/// How long a watched commit may go without any run listed before the loop says so, once, and
/// goes on watching (the user's answer on issue 442, 2026-11-05).
const NO_RUNS_AFTER: u64 = 60 * 60;

/// How many attempts a run that fails at its checkout gets in all (decision 374).
const CHECKOUT_ATTEMPTS: u32 = 4;

/// The least time between two re-runs of a run that failed at its checkout, in seconds.
const CHECKOUT_SPACING: u64 = 30 * 60;

/// What [`Loop::checkout_gave_up_pr`] did about the PR's auto-merge in this pass.
#[derive(Default)]
struct CheckoutDisarm {
    /// The PR was disarmed.
    disarmed: bool,
    /// The disarm failed: the pass leaves the PR to the next one.
    failed: bool,
}

/// Whether `run` failed at its checkout on the last allowed attempt (decision 374): what the
/// loop gives up on and `status` says. `Err` when its job list can't be read.
pub fn checkout_exhausted(
    github: &dyn GitHubBackend,
    repo: &str,
    run: &WorkflowRun,
) -> Result<bool> {
    if run.status != RunStatus::Failed || run.attempt < CHECKOUT_ATTEMPTS {
        return Ok(false);
    }
    Ok(checkout_only(&github.run_failed_steps(repo, run.id)?))
}

/// Said once, in the log and in the PR's row, when a checkout failure outlasts its attempts.
pub const CHECKOUT_GAVE_UP: &str = "checkout keeps failing: GitHub may be down";

/// Whether every failed job of a run failed at its checkout step, so the run is a runner fault
/// (decision 374). No failed job listed isn't one.
fn checkout_only(jobs: &[FailedJob]) -> bool {
    !jobs.is_empty() && jobs.iter().all(FailedJob::failed_at_checkout)
}

/// What one read of a commit's runs found.
struct RunsRead {
    /// The runs that failed again after a re-run.
    failed: Vec<WorkflowRun>,
    /// The runs that failed at their checkout on the last attempt (decision 374): never a fix
    /// task, never a pause.
    checkout_gave_up: Vec<WorkflowRun>,
    /// At least one run listed, none going and none just re-run. A commit with no runs listed
    /// isn't over: GitHub lists them some time after the push (review M-2), so its watch goes on.
    over: bool,
    /// At least one run listed.
    listed: bool,
}

/// The loop's last words on a sign-in stop (issue 445, answer 3): sign in, then `task resume` for
/// the stopped task when it exists (its label is gone, so a new loop wouldn't pick it up), then
/// `task loop` for the rest. A task refused before its record keeps its label.
fn sign_in_stop(e: anyhow::Error, resume: Option<String>) -> anyhow::Error {
    let mut then = Vec::new();
    if let Some(resume) = resume {
        then.push(resume);
    }
    then.push("sbxm task loop".to_owned());
    match e.downcast_ref::<pipeline::NotSignedIn>() {
        Some(stop) => anyhow!("the loop stops: {}", stop.then(then)),
        None => anyhow!(
            "the loop stops: {e:#}; once signed in again, run `{}`",
            then.join("`, then `")
        ),
    }
}

/// A stop of the loop that needs the user (decision 310): a lapsed sign-in, a missing secret, two
/// parked tasks in a row or the usage waits' total. `task loop` exits [`NEEDS_USER`] for it, so
/// the scheduled start doesn't restart it. It reads as the error it wraps.
#[derive(Debug)]
pub struct NeedsUser(Cause, anyhow::Error);

/// What a [`NeedsUser`] stop is for, named in its toast's title (issue 530).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    SignIn,
    Secret,
    Parked,
    UsageLimit,
}

impl Cause {
    /// The key's word for it.
    fn key(self) -> &'static str {
        match self {
            Self::SignIn => "sign-in",
            Self::Secret => "secret",
            Self::Parked => "parked",
            Self::UsageLimit => "usage-limit",
        }
    }

    /// The toast's title.
    fn title(self) -> &'static str {
        match self {
            Self::SignIn => "Loop stopped: sbx sign-in lapsed",
            Self::Secret => "Loop stopped: a secret is missing",
            Self::Parked => "Loop stopped: two tasks parked in a row",
            Self::UsageLimit => "Loop stopped: the usage limit held",
        }
    }
}

impl std::fmt::Display for NeedsUser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.1, f)
    }
}

impl std::error::Error for NeedsUser {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.1.source()
    }
}

/// The exit code of a loop that stopped on [`NeedsUser`] (decision 310).
pub const NEEDS_USER: i32 = 3;

/// `e` marked as a stop that needs the user, for `cause`.
fn needs_user(cause: Cause, e: anyhow::Error) -> anyhow::Error {
    if e.is::<NeedsUser>() {
        e
    } else {
        anyhow::Error::new(NeedsUser(cause, e))
    }
}

/// The exit code of `task loop` for its result (decision 310): 0 when it stopped as asked or on an
/// empty queue, [`NEEDS_USER`] for a stop that needs the user, 1 for any other error.
pub fn exit_code(result: &Result<()>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(e) if e.is::<NeedsUser>() => NEEDS_USER,
        Err(_) => 1,
    }
}

/// `why`, then each of `reasons`, separated by `; `.
fn with_reasons(why: String, reasons: &[String]) -> String {
    std::iter::once(why)
        .chain(reasons.iter().cloned())
        .collect::<Vec<_>>()
        .join("; ")
}

/// The refusals that every "not armed" note of a PR starts with, worked out before the other
/// checks (review S-1 of issues 545 and 547): its checks not run, then its real check; `None`
/// with neither.
fn leading_reasons(not_run: Option<&str>, real: Option<&str>) -> Option<String> {
    let parts: Vec<&str> = not_run.into_iter().chain(real).collect();
    (!parts.is_empty()).then(|| parts.join("; "))
}

/// The real check the issue of a PR's own task `own` names (issue 547), from the issue text its
/// start saved (`issue.md`), as `task finish` reads `**Closes on merge:**`: `None` for a task of
/// another kind or without the file. `Err` with the refusal when it can't be known: no readable
/// task, or a file that can't be read.
fn real_check_of(
    base_dir: &Path,
    own: Option<&Record>,
) -> std::result::Result<Option<String>, String> {
    let Some(own) = own else {
        return Err("real check unknown: the PR's task can't be read".to_owned());
    };
    if own.kind != Kind::Issue {
        return Ok(None);
    }
    match fs::read_to_string(record::task_dir(base_dir, &own.id).join("issue.md")) {
        Ok(text) => Ok(real_check::required(&text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err("real check unknown: its issue text can't be read".to_owned()),
    }
}

/// Where the task `rec` came from, for the size [`medium::refusals`] reads.
fn medium_source(rec: &Record) -> medium::Source {
    match rec.kind {
        Kind::Issue => medium::Source::Issue(rec.number),
        Kind::Spec => medium::Source::Spec,
        Kind::Pr | Kind::Fix => medium::Source::Unknown,
    }
}

/// [`Loop::arm`]'s checks on a task's record: no work stop, a review with 0 must-fix, low risk
/// after the path-rule floor and no check left not run.
fn passes_arm_checks(rec: &Record) -> bool {
    rec.stopped.is_none()
        && rec
            .review
            .as_ref()
            .is_some_and(|r| r.must_fix == 0 && r.risk == Level::Low && not_run_reason(r).is_none())
}

/// Why `review`'s `## Not run` list keeps auto-merge unarmed (issue 545), at any risk: a check
/// neither the reviewer nor CI ran, or a list that is unknown (missing, empty, or a record from
/// before the list). `None` for the empty list, `- none`.
fn not_run_reason(review: &record::ReviewResult) -> Option<String> {
    match review.not_run.as_deref() {
        None => Some("not-run list unknown".to_owned()),
        Some([]) => None,
        Some([_]) => Some("1 check not run".to_owned()),
        Some(checks) => Some(format!("{} checks not run", checks.len())),
    }
}

/// The log row's note for a PR not armed for `reason`, then `also` when another refusal holds too
/// (review S-1 of issue 545): `auto-merge not armed: 1 check not run; risk medium`.
fn not_armed(reason: &str, also: Option<&str>) -> String {
    match also {
        Some(also) => format!("auto-merge not armed: {reason}; {also}"),
        None => format!("auto-merge not armed: {reason}"),
    }
}

/// Why a PR isn't armed while the loop is paused on a red `main` (decision 299).
const PAUSED_REASON: &str = "paused on a red main";

/// The line saying the loop is paused on a red `main`.
fn paused_line(pause: &Pause) -> String {
    format!(
        "paused on a red main: {}; the loop arms nothing until you run `sbxm task loop \
         --clear-pause`",
        pause.describe()
    )
}

/// Why an issue waiting on [`unmerged_dependencies`] is passed over.
fn waiting_reason(unmerged: &[String]) -> String {
    format!("depends on {}, not merged", unmerged.join(", "))
}

/// Why an issue related to issues with a task waits (decision 317(9)).
fn related_reason(related: &[u32]) -> String {
    let list: Vec<String> = related.iter().map(|n| format!("#{n} (related)")).collect();
    format!("waits for {}", list.join(", "))
}

/// Why an issue `task run` would refuse before any write is passed over.
fn refused_reason(reason: &str) -> String {
    format!("refused before any write: {reason}")
}

/// The `Depends on:` numbers that are an open issue or a PR not merged. A number that is
/// neither an open issue nor a readable PR is taken for a closed issue.
fn unmerged_dependencies(
    github: &dyn GitHubBackend,
    repo: &str,
    open: &[Issue],
    body: &str,
) -> Vec<String> {
    queue::depends_on(body)
        .into_iter()
        .filter_map(|n| {
            if open.iter().any(|i| i.number == n) {
                return Some(format!("#{n} (an open issue)"));
            }
            match github.pr(repo, n) {
                Ok(pr) if pr.state == PrState::Merged => None,
                Ok(pr) => Some(format!(
                    "#{n} (a {} PR)",
                    if pr.state == PrState::Open {
                        "open"
                    } else {
                        "closed"
                    }
                )),
                Err(_) => None,
            }
        })
        .collect()
}

/// `<base>/.sbxm/task-loop.stop`, next to the loop lock: a stop request `task loop --stop` writes
/// for the running loop (issue 527, decision 310), which treats it as a first Ctrl-C press and
/// removes it when it stops. One left from before, when no loop ran, is removed at the next start.
pub fn stop_path(base_dir: &Path) -> PathBuf {
    base_dir.join(".sbxm").join("task-loop.stop")
}

/// Whether `task loop --stop` left its request at `path` ([`stop_path`]).
fn stop_file_left(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// `sbxm task loop --stop` (issue 527, decision 310): asks the running loop to stop, by writing
/// [`stop_path`]. With no loop running (no lock, or one whose process is gone) it says so and
/// writes nothing.
pub fn stop(config_dir: &Path, probe: &dyn ProcessProbe, out: &mut dyn Write) -> Result<()> {
    let base_dir = GlobalConfig::load(config_dir)?.base_dir;
    let lock = queue::lock_path(&base_dir);
    let text = match fs::read_to_string(&lock) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            writeln!(out, "no `sbxm task loop` is running; nothing to stop")?;
            return Ok(());
        }
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", lock.display())),
    };
    let held: Process = serde_json::from_str(&text).with_context(|| {
        format!(
            "cannot read the loop lock {}; if no `sbxm task loop` is running, delete it",
            lock.display()
        )
    })?;
    if !held.alive(probe) {
        writeln!(
            out,
            "no `sbxm task loop` is running (its lock names process {}, which is gone); nothing \
             to stop",
            held.pid
        )?;
        return Ok(());
    }
    let path = stop_path(&base_dir);
    fs::write(&path, "").with_context(|| format!("cannot write {}", path.display()))?;
    writeln!(
        out,
        "asked the `sbxm task loop` of process {} to stop: it stops after its current task, or \
         within {} while it waits or is paused",
        held.pid,
        queue::span(PAUSE_POLL.as_secs())
    )?;
    Ok(())
}

/// `sbxm task loop --clear-pause` (decision 299): lifts the pause a red `main` set, saying what
/// it removed, or that there was none.
pub fn clear_pause(config_dir: &Path, out: &mut dyn Write) -> Result<()> {
    let base_dir = GlobalConfig::load(config_dir)?.base_dir;
    loop_pause::clear(&base_dir, out)
}

/// `sbxm task loop --pause-medium "<why>"` (issue 550, answer 3): records a break after a medium
/// auto-merge that the loop can't see. Sets the medium pause, which stops the arming of
/// medium-risk PRs only until `--clear-pause` (replacing one already set, and saying so), then
/// posts a break comment on the open `medium-trial` issue; a comment that can't be posted, or no
/// such issue, is a warning. The reason, the config and the repo are checked before the write.
#[allow(clippy::too_many_arguments)]
pub fn pause_medium(
    config_dir: &Path,
    repo_root: &Path,
    repo: Option<&str>,
    why: &str,
    github: &dyn GitHubBackend,
    now: &dyn Fn() -> u64,
    out: &mut dyn Write,
    warn: &mut dyn Write,
) -> Result<()> {
    let why = why.trim();
    if why.is_empty() {
        bail!(
            "--pause-medium needs the break it records, as in --pause-medium \"PR #9 needed a fix\""
        );
    }
    let base_dir = GlobalConfig::load(config_dir)?.base_dir;
    let repo = resolve_repo(repo, repo_root)?;
    if let loop_pause::MediumState::Set(old) = loop_pause::read_medium(&base_dir) {
        writeln!(out, "this replaces the medium pause: {}", old.why)?;
    }
    let pause = loop_pause::MediumPause {
        why: why.to_owned(),
        at: format_timestamp(now()),
    };
    loop_pause::write_medium(&base_dir, &pause)?;
    writeln!(
        out,
        "medium auto-merge paused: {why}; low-risk PRs still arm; lift it with `sbxm task loop \
         --clear-pause`"
    )?;
    match trial::post(github, &repo, &trial::break_comment(why)) {
        Ok(Some(issue)) => writeln!(out, "the break is recorded on #{issue}")?,
        Ok(None) => writeln!(
            warn,
            "warning: no open issue is labelled {}, so the break isn't recorded there",
            trial::LABEL
        )?,
        Err(e) => writeln!(
            warn,
            "warning: the break comment could not be posted on the medium trial's issue: {}",
            first_line(&format!("{e:#}"))
        )?,
    }
    Ok(())
}

fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().to_owned()
}

/// Runs the loop (issue 320) with no notifications. Everything is checked before the first
/// write: the config, the repo, the task folders, then the lock is taken.
#[allow(clippy::too_many_arguments)]
pub fn run(
    config_dir: &Dirs,
    opts: &Options,
    steps: &dyn Steps,
    github: &dyn GitHubBackend,
    probe: &dyn ProcessProbe,
    env: &Env,
    out: &mut dyn Write,
    warn: &mut dyn Write,
) -> Result<()> {
    run_loop(config_dir, opts, steps, github, probe, env, None, out, warn)
}

/// [`run`], showing the user what needs them through `notifier` (issue 530, decision 311) unless
/// lathe's config sets `[notify] toasts = false`. Only `main` passes the real one.
#[allow(clippy::too_many_arguments)]
pub fn run_notifying(
    config_dir: &Dirs,
    opts: &Options,
    steps: &dyn Steps,
    github: &dyn GitHubBackend,
    probe: &dyn ProcessProbe,
    env: &Env,
    notifier: &dyn Notifier,
    out: &mut dyn Write,
    warn: &mut dyn Write,
) -> Result<()> {
    run_loop(
        config_dir,
        opts,
        steps,
        github,
        probe,
        env,
        Some(notifier),
        out,
        warn,
    )
}

/// Whether a loop with this `--cap` has nothing to do, saying so when it is so. Such a loop
/// reads nothing, so the binary asks before it looks for a config (issue 812).
pub fn runs_nothing(cap: Option<u32>, out: &mut dyn Write) -> Result<bool> {
    if cap != Some(0) {
        return Ok(false);
    }
    writeln!(out, "--cap 0: no task runs")?;
    Ok(true)
}

#[allow(clippy::too_many_arguments)]
fn run_loop(
    config_dir: &Dirs,
    opts: &Options,
    steps: &dyn Steps,
    github: &dyn GitHubBackend,
    probe: &dyn ProcessProbe,
    env: &Env,
    notifier: Option<&dyn Notifier>,
    out: &mut dyn Write,
    warn: &mut dyn Write,
) -> Result<()> {
    if runs_nothing(opts.cap, out)? {
        return Ok(());
    }
    if opts.issues.contains(&0) {
        bail!("issue numbers start at 1; pass --issue <n>");
    }
    if opts.wait && !opts.issues.is_empty() {
        bail!("--wait can't be used with --issue: a list of issues has an end");
    }
    let task_config = TaskConfig::load(&opts.repo_root)?;
    let global = GlobalConfig::load(config_dir)?;
    let lathe = config_dir.settings()?;
    check::needs_cloud_slots(&global, &lathe)?;
    let cloud_only = global.cloud_only();
    let default_location = pipeline::location_here(&global, None, &task_config)?;
    let roles = task_config.clone();
    let settings = task_config.task_loop;
    // Several children at once only with `cloud_slots` set (decision 321(5)); the local ones as
    // `sandbox_slots` allows, one when it is unset.
    let slots = lathe.cloud_slots.map(|cloud| parallel::Slots {
        local: global.resources.sandbox_slots.unwrap_or(1),
        cloud,
        placement: lathe.placement,
    });
    let notifier = notifier.filter(|_| lathe.notify.toasts);
    let cloud_slots = lathe.cloud_slots;
    let base_dir = global.base_dir;
    let repo = resolve_repo(opts.repo.as_deref(), &opts.repo_root)?;
    // As `task rm --merged` refuses it (decision 195): every task folder is read through it.
    let tasks = record::tasks_root(&base_dir);
    if fs::symlink_metadata(&tasks).is_ok() {
        check_own_folder(&base_dir, &tasks)?;
    }
    // The job queue's folders too (issue 525): every job file is read through them.
    crate::task::jobs::check_queue(&base_dir)?;
    let (mut lock, dead) = take_lock(&base_dir, opts, probe, warn)?;
    // Under the lock, so no loop is running that a request left here could be for.
    let stop_file = stop_path(&base_dir);
    match fs::remove_file(&stop_file) {
        Ok(()) => writeln!(
            out,
            "removed a stop request left from before, when no loop was running ({}); not obeyed",
            stop_file.display()
        )?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("cannot remove {}", stop_file.display())),
    }
    // `task loop --stop`'s request counts as a first Ctrl-C press.
    let asked = || (env.stop_requested)() || stop_file_left(&stop_file);
    let env = &Env {
        now: env.now,
        sleep: env.sleep,
        stop_requested: &asked,
    };

    let (started_at, log) = free_log(&base_dir, env)?;
    let notify = match notifier {
        Some(notifier) => Some((notifier, Shown::load(&base_dir, warn)?)),
        None => None,
    };
    // Before any work, the logs of earlier loops that ended without their stop (issue 594).
    let late = loop_log::post_late(github, &repo, &base_dir, &log, started_at);
    for e in late.failed {
        let _ = writeln!(
            warn,
            "warning: an earlier loop's log was not posted: {e:#}; the next loop tries again"
        );
    }
    // Logs from before they named their repository (issue 602): which repository's they are is
    // unknown, so none is published anywhere.
    if !late.skipped.is_empty() {
        let names: Vec<String> = late
            .skipped
            .iter()
            .map(|l| l.display().to_string())
            .collect();
        let _ = writeln!(
            warn,
            "warning: earlier loop logs that name no repository were skipped, not posted to any \
             repository, and marked so no loop looks at them again: {}",
            names.join(", ")
        );
    }
    let mut lp = Loop {
        config_dir,
        repo_root: opts.repo_root.clone(),
        base_dir,
        repo,
        settings,
        steps,
        github,
        probe,
        env,
        usage_waited: Duration::ZERO,
        warned: HashSet::new(),
        said: HashSet::new(),
        resolves: HashSet::new(),
        unresolved: HashSet::new(),
        armed: HashSet::new(),
        watched: Vec::new(),
        reruns: HashSet::new(),
        checkout_reruns: HashMap::new(),
        checkout_reported: HashSet::new(),
        checkout_pr_reported: HashSet::new(),
        checkout_disarm_pending: HashMap::new(),
        failed_twice: HashSet::new(),
        log_fixed: HashSet::new(),
        disarmed_for_log_fix: HashSet::new(),
        go_unremoved: HashSet::new(),
        paused_for: HashSet::new(),
        armed_heads: HashSet::new(),
        ci_left: HashSet::new(),
        medium_armed: HashMap::new(),
        medium_merged: HashSet::new(),
        trial_pending: Vec::new(),
        log,
        logged: false,
        notify,
        cloud_slots,
        cloud_only,
        locations: HashMap::new(),
        slots,
        children: Vec::new(),
        default_location,
        draining: false,
        usage_holds: Vec::new(),
        roles,
        jobs: Vec::new(),
        run_jobs: Vec::new(),
        running_issues: Vec::new(),
        retro_checked: None,
        retro_commented: HashSet::new(),
        improvement_checked: None,
        improvement_noted: HashSet::new(),
    };

    // The dead loop's children that ended with an outcome it never acted on (issue 657), read
    // first; then the cut-off tasks, marked owed, and the adopted children, named in the lock. The
    // steps above can fail first: the lock keeps the dead loops until `lock.adopted` drops them
    // (issue 710), so a loop that fails or is killed before then leaves both to the next loop.
    let result = lp.ended_under(dead.as_ref(), warn).and_then(|ended| {
        let mut due = lp.cut_off(dead.as_ref(), &ended, out, warn)?;
        // The medium PRs an earlier loop armed (issue 712), before a first `rm_merged` removes a
        // merged one's task.
        lp.rebuild_trial(warn)?;
        // The children that outlived the dead loop, adopted (issue 643), and those that ended
        // with an outcome (issue 657).
        let mut adopted = lp.adopt(dead.as_ref(), &ended, out)?;
        lp.sizes(&mut due, &mut adopted, warn)?;
        for a in adopted.iter().filter(|a| !a.ended) {
            if let Some(process) = &a.process {
                lp.steps.adopted(process);
            }
        }
        let named = adopted.iter().map(|a| queue::AdoptedChild {
            issue: a.issue,
            owner: a.owner.clone(),
        });
        if let Err(e) = lock.adopted(named.collect()) {
            lp.warn_once(
                warn,
                format!(
                    "the adopted tasks could not be written into the loop's lock ({e:#}); `sbxm \
                     status` may not list them"
                ),
            )?;
        }
        lp.interrupted_jobs(out, warn)?;
        if lp.slots.is_some() {
            parallel::work(&mut lp, &mut lock, opts, due, adopted, out, warn)
        } else {
            work(&mut lp, &mut lock, opts, due, adopted, out, warn)
        }
    });
    // What waits for the user as the loop stops (issue 530): a PR it left, the stop itself.
    if let Err(e) = lp.notify_awaiting(out, warn) {
        let _ = writeln!(
            warn,
            "warning: the PRs awaiting you were not checked for notifications: {e:#}"
        );
    }
    if let Err(e) = &result
        && let Some(NeedsUser(cause, _)) = e.downcast_ref::<NeedsUser>()
    {
        let note = Notification {
            key: format!("stop:{started_at}:{}", cause.key()),
            title: cause.title().to_owned(),
            body: first_line(&format!("{e:#}")),
            click: lp.log_click(),
        };
        let _ = lp.notify(note, out, warn);
    }
    // Only rows this loop wrote are posted: a loop that ran no task posts nothing (decision 305).
    if lp.logged {
        let stop = match &result {
            Ok(stop) => stop.clone(),
            Err(e) => first_line(&format!("{e:#}")),
        };
        match loop_log::post(github, &lp.repo, &lp.log, started_at, &stop) {
            // Never in place of the loop's own result: its exit code stays as it was. Unmarked,
            // the next loop posts it late (issue 594).
            Err(e) => {
                let _ = writeln!(
                    warn,
                    "could not post the loop's log to GitHub: {e:#}; it stays at {}",
                    lp.log.display()
                );
            }
            Ok(()) => {
                if let Err(e) = loop_log::mark_posted(&lp.log) {
                    let _ = writeln!(
                        warn,
                        "warning: the loop's log was posted but not marked so: {e:#}; the next \
                         loop posts it again"
                    );
                }
            }
        }
    }
    // The request is the loop's to remove once it stops (decision 310), whatever stopped it.
    if let Err(e) = fs::remove_file(&stop_file)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        let _ = writeln!(
            warn,
            "warning: cannot remove the stop request {}: {e}; the next loop removes it at its \
             start",
            stop_file.display()
        );
    }
    result.map(drop)
}

/// How many seconds the loop waits at most for a log name no earlier loop took.
const LOG_NAME_TRIES: u32 = 5;

/// The loop's start and its own log file (decision 305): a name an earlier loop that started in
/// the same second took is never shared, the loop waits for the next second instead (review M-2
/// of issue 463). Called under the loop lock, so no other loop takes the name meanwhile.
fn free_log(base_dir: &Path, env: &Env) -> Result<(u64, PathBuf)> {
    for _ in 0..LOG_NAME_TRIES {
        let started_at = (env.now)();
        let log = loop_log::path(base_dir, started_at);
        if fs::symlink_metadata(&log).is_err() {
            return Ok((started_at, log));
        }
        (env.sleep)(Duration::from_secs(1));
    }
    bail!(
        "every log name of the last {LOG_NAME_TRIES} seconds under {} is taken by an earlier \
         loop; try again",
        base_dir.join(".sbxm").join("loop-logs").display()
    )
}

/// The loop itself, from its first task to its stop; returns the stop's message.
/// `due`: the tasks a dead loop was running, resumed first (decision 310). `adopted`: the
/// children that outlived it (issue 643), each waited for and acted on before anything else, a
/// stop request too, as the loop's own running task is.
fn work(
    lp: &mut Loop,
    lock: &mut LoopLock,
    opts: &Options,
    mut due: VecDeque<Held>,
    adopted: Vec<Adopted>,
    out: &mut dyn Write,
    warn: &mut dyn Write,
) -> Result<String> {
    let mut adopted = VecDeque::from(adopted);
    let (github, env) = (lp.github, lp.env);
    let mut tried = HashSet::new();
    let mut refused = Vec::new();
    let mut tasks_run = 0u32;
    let mut parked_in_row = 0;
    let mut idle_from: Option<u64> = None;
    // Whether a `--wait` loop has said it waits on an empty queue since its last task.
    let mut idle = false;
    // Tasks whose lock a command run by hand held (issue 409): `held` waits for the loop's next
    // task, then moves to `due`, tried before the next new issue. A task held again goes back to
    // `held`, so the loop never tries one twice with nothing run in between.
    let mut held: Vec<Held> = Vec::new();
    let left =
        |lp: &Loop, held: &[Held], due: &VecDeque<Held>, out: &mut dyn Write| -> Result<()> {
            for h in due.iter().chain(held) {
                writeln!(out, "{}", h.left())?;
            }
            lp.holds_left(out)
        };
    loop {
        let (issue, title, size, started, stops, ended, retried) = if let Some(a) =
            adopted.pop_front()
        {
            tried.insert(a.issue);
            note(lock, lp, warn, |p| p.start(a.issue))?;
            let mut phase = lp.watch_adopted(&a);
            let ended = loop {
                if let Some(ended) = phase.poll(out) {
                    break ended.masked();
                }
                (env.sleep)(parallel::TICK);
            };
            let mut stops = Vec::new();
            let ended = if lp.adopted_was_cut_off(a.issue, &ended) {
                match lp.adopted_cut_off(a.issue, a.process.as_ref(), &ended, out)? {
                    CutOff::Owed => {
                        note(lock, lp, warn, |p| {
                            if p.current == Some(a.issue) {
                                p.current = None;
                            }
                        })?;
                        due.push_front(Held {
                            issue: a.issue,
                            title: a.title,
                            size: a.size,
                            started: a.started,
                            stops: vec![("loop stopped".to_owned(), 0)],
                            retry: Retry::Resume { failures: 1 },
                            cut_off: true,
                        });
                        continue;
                    }
                    CutOff::Parked(outcome) => Ok(End::Parked {
                        ready: None,
                        outcome,
                    }),
                    CutOff::Left(line) => Ok(End::Taken(line)),
                }
            } else {
                lp.task(
                    a.issue,
                    false,
                    a.failures,
                    Some(ended),
                    &mut stops,
                    out,
                    warn,
                )
            };
            (a.issue, a.title, a.size, a.started, stops, ended, None)
        } else {
            if (env.stop_requested)() {
                writeln!(out, "stopped on request")?;
                left(&*lp, &held, &due, out)?;
                return Ok("stopped on request".to_owned());
            }
            if opts.cap.is_some_and(|cap| tasks_run >= cap) {
                let stop = format!("--cap {} reached", opts.cap.unwrap_or_default());
                writeln!(out, "{stop}")?;
                left(&*lp, &held, &due, out)?;
                return Ok(stop);
            }
            lp.clean_merged(out, warn)?;
            // The queued jobs run after the resolves and the checks of the runs, before the pause
            // for PRs awaiting the user, so a queued review or fix isn't held up by it (issue 525).
            let go_on = lp.resolve_conflicts(out, warn)? && {
                lp.check_runs(out, warn)?;
                lp.recheck_waiting(out, warn)?;
                lp.drain_jobs(out, warn)? && {
                    lp.notify_awaiting(out, warn)?;
                    lp.wait_for_prs(out, warn)?
                }
            };
            if !go_on {
                writeln!(out, "stopped on request")?;
                left(&*lp, &held, &due, out)?;
                return Ok("stopped on request".to_owned());
            }
            // A released spec's job, queued again, runs at the next pass, before the next issue.
            if lp.release_holds(&mut due, out, warn)? {
                continue;
            }
            if let Some(again) = due.pop_front() {
                let Held {
                    issue,
                    title,
                    size,
                    started,
                    mut stops,
                    retry,
                    cut_off,
                } = again;
                // What it owed before it is taken, put back if a stop comes before its resume runs.
                let owed = cut_off
                    .then(|| lp.record(issue)?.hooks.get(RESUMED_HOOK).cloned())
                    .flatten();
                // Taken only now: a loop that stops before this leaves the resume owed, for the next.
                if cut_off && let Err(e) = lp.mark_resume(issue, serde_json::Value::Bool(true)) {
                    let Some(in_use) = e.downcast_ref::<lock::InUse>() else {
                        return Err(e);
                    };
                    writeln!(
                        out,
                        "{}: its resume is skipped: {}; the loop leaves it to that command",
                        crate::title::named(&format!("#{issue}"), &title),
                        in_use.describe()
                    )?;
                    continue;
                }
                writeln!(
                    out,
                    "task {}: #{issue} {title} (size {}), tried again",
                    tasks_run + 1,
                    size.as_deref().unwrap_or("unknown")
                )?;
                note(lock, lp, warn, |p| p.start(issue))?;
                let ended = lp.again(issue, retry, &mut stops, out, warn);
                let retried = Some((retry, cut_off, owed));
                (issue, title, size, started, stops, ended, retried)
            } else {
                let open = github.issues_open(&lp.repo)?;
                let (next, waiting) =
                    lp.next(&open, &opts.issues, &mut tried, &mut refused, out)?;
                let Some(issue) = next else {
                    if opts.wait {
                        wait_idle(lock, lp, &mut idle, out, warn)?;
                        continue;
                    }
                    let skipped: Vec<Skipped> = refused.iter().chain(&waiting).cloned().collect();
                    let stop = if opts.issues.is_empty() {
                        "the queue is empty; the loop stops"
                    } else {
                        "every named issue was taken or skipped; the loop stops"
                    };
                    writeln!(out, "{stop}")?;
                    if opts.issues.is_empty() {
                        write!(
                            out,
                            "{}",
                            queue::report(&Report {
                                open: &open,
                                skipped: &skipped,
                            })
                        )?;
                    }
                    left(&*lp, &held, &due, out)?;
                    return Ok(stop.to_owned());
                };
                idle = false;
                let found = open.iter().find(|i| i.number == issue);
                let title = found.map_or_else(|| format!("issue {issue}"), |i| i.title.clone());
                let size = found
                    .and_then(|i| queue::size(&i.labels).ok())
                    .map(str::to_owned);
                let labeled = found.is_some_and(|i| i.labels.iter().any(|l| l == READY_LABEL));

                let started = lp.now();
                writeln!(
                    out,
                    "task {}: #{issue} {title} (size {})",
                    tasks_run + 1,
                    size.as_deref().unwrap_or("unknown")
                )?;
                note(lock, lp, warn, |p| {
                    for skipped in refused.iter().chain(&waiting) {
                        p.set(skipped.issue, Outcome::Skipped);
                    }
                    p.start(issue);
                })?;
                let mut stops = Vec::new();
                let ended = lp.task(issue, labeled, 0, None, &mut stops, out, warn);
                (issue, title, size, started, stops, ended, None)
            }
        };
        let task = TaskRun {
            issue,
            title: &title,
            size: size.as_deref(),
            slot: lp.slot_of(issue),
            started,
            stops: &stops,
            idle_before: idle_from.map(|end| started.saturating_sub(end)),
        };
        let next = lp.task_end(
            lock,
            ended,
            &task,
            retried.as_ref(),
            "",
            &mut parked_in_row,
            out,
            warn,
        )?;
        match next {
            Next::Logged {
                idle_from: from,
                stop,
            } => {
                due.extend(held.drain(..));
                tasks_run += 1;
                idle_from = Some(from);
                if let Some(stop) = stop {
                    return Err(stop);
                }
            }
            Next::Skipped(skipped) => refused.push(skipped),
            Next::Taken => {}
            Next::Held(retry) => held.push(Held {
                issue,
                title,
                size,
                started,
                stops,
                retry,
                cut_off: false,
            }),
            Next::Stopped(again) => {
                if let Some((retry, cut_off)) = again {
                    due.push_front(Held {
                        issue,
                        title,
                        size,
                        started,
                        stops,
                        retry,
                        cut_off,
                    });
                }
                writeln!(out, "stopped on request")?;
                left(&*lp, &held, &due, out)?;
                return Ok("stopped on request".to_owned());
            }
            Next::NeedsUser(cause, e) => {
                if cause == Cause::SignIn {
                    left(&*lp, &held, &due, out)?;
                }
                return Err(e);
            }
            Next::Error(e) => return Err(e),
        }
    }
}

/// What an issue task's log row takes from the loop that ran it (issue 708); the rest comes from
/// its record and its saved reviews.
struct TaskRun<'a> {
    issue: u32,
    title: &'a str,
    size: Option<&'a str>,
    slot: Option<Location>,
    started: u64,
    stops: &'a [(String, u64)],
    idle_before: Option<u64>,
}

/// A retried task's retry, whether it was cut off, and the resume it owed before it was taken
/// (put back if a stop comes before its resume runs).
type Retried = (Retry, bool, Option<serde_json::Value>);

/// What the loop does after a task's end (issue 708), [`Loop::task_end`]'s answer to either
/// scheduler.
enum Next {
    /// Its row written and counted. Idle runs from `idle_from` to the next start (decision 249,
    /// review S-1); `stop`: the second task parked in a row.
    Logged {
        idle_from: u64,
        stop: Option<anyhow::Error>,
    },
    /// Refused before any write: skipped, kept for the queue's report.
    Skipped(Skipped),
    /// Taken by a command run by hand: nothing more to do.
    Taken,
    /// Its lock held by a command run by hand: tried again after the loop's next task.
    Held(Retry),
    /// Stopped on request before any phase of it ran: no row. `Some`: a retried task, put back
    /// first among the due tasks.
    Stopped(Option<(Retry, bool)>),
    /// A stop that needs the user, its row written.
    NeedsUser(Cause, anyhow::Error),
    /// Any other error: nothing written.
    Error(anyhow::Error),
}

impl Loop<'_> {
    /// Acts on a task's end in either scheduler (issue 708): says it, records the loop's progress,
    /// writes its one row, and applies the stop rules; what the caller's own bookkeeping does next
    /// is the answer. `tag`: what the line saying its outcome starts with.
    #[allow(clippy::too_many_arguments)]
    fn task_end(
        &mut self,
        lock: &mut LoopLock,
        ended: std::result::Result<End, Halt>,
        task: &TaskRun,
        retried: Option<&Retried>,
        tag: &str,
        parked_in_row: &mut u32,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Result<Next> {
        let issue = task.issue;
        let end = match ended {
            Ok(end) => end,
            Err(Halt::Error(e)) => return Ok(Next::Error(e)),
            // Stopped before any phase of it ran (review M-2 of issue 570): no row, and it is left
            // as it was, a cut-off task's resume still owed to the next loop.
            Err(Halt::Stopped) => {
                match retried {
                    Some((retry, cut_off, owed)) => {
                        if let Some(owed) = owed
                            && let Err(e) = self.mark_resume(issue, owed.clone())
                        {
                            writeln!(
                                warn,
                                "warning: {}'s resume could not be marked as owed again ({e:#}); \
                                 continue it with `sbxm task resume --issue {issue}`",
                                self.issue_named(issue)
                            )?;
                        }
                        return Ok(Next::Stopped(Some((*retry, *cut_off))));
                    }
                    None if self.record(issue).is_some() => {
                        writeln!(out, "{}", self.stopped_line(issue))?;
                    }
                    None => {}
                }
                return Ok(Next::Stopped(None));
            }
            Err(Halt::SignIn(e)) => {
                let rec = self.record(issue);
                let stage = rec
                    .as_ref()
                    .map_or("no record".to_owned(), |r| r.stage.name().to_owned());
                let row = self.task_row(task, format!("stopped at {stage}: sign-in"), None);
                self.append(&row, warn)?;
                return Ok(Next::NeedsUser(
                    Cause::SignIn,
                    needs_user(
                        Cause::SignIn,
                        sign_in_stop(
                            e,
                            rec.is_some()
                                .then(|| format!("sbxm task resume --issue {issue}")),
                        ),
                    ),
                ));
            }
            Err(Halt::UsageLimit(total)) => {
                let stage = self
                    .record(issue)
                    .map_or("no record".to_owned(), |r| r.stage.name().to_owned());
                let row = self.task_row(task, format!("stopped at {stage}: usage limit"), None);
                self.append(&row, warn)?;
                return Ok(Next::NeedsUser(
                    Cause::UsageLimit,
                    needs_user(
                        Cause::UsageLimit,
                        anyhow!(
                            "the usage limit held through {} of waits in a row; the loop stops; \
                             continue with `sbxm task resume --issue {issue}` once it resets",
                            queue::span(total.as_secs())
                        ),
                    ),
                ));
            }
        };
        let recorded = match &end {
            End::Done { .. } => Outcome::Done,
            End::Parked { .. } | End::Stopped(_) => Outcome::Parked,
            End::Refused(_) | End::Taken(_) => Outcome::Skipped,
            End::Held(_) | End::OnHold(_) => Outcome::Held,
        };
        note(lock, self, warn, |p| {
            if p.current == Some(issue) {
                p.current = None;
            }
            p.set(issue, recorded);
            if matches!(recorded, Outcome::Done | Outcome::Parked) {
                p.counted += 1;
            }
        })?;
        let (ready, outcome, parked) = match end {
            End::Refused(reason) => {
                // The line before named the issue with its title already.
                writeln!(out, "skipped #{issue}: refused before any write: {reason}")?;
                return Ok(Next::Skipped(Skipped {
                    issue,
                    reason: format!("refused before any write: {reason}"),
                }));
            }
            End::Taken(line) => {
                writeln!(out, "{line}")?;
                return Ok(Next::Taken);
            }
            End::Held(retry) => return Ok(Next::Held(retry)),
            End::OnHold(line) => {
                writeln!(out, "{tag}{line}")?;
                return Ok(Next::Taken);
            }
            End::Done { ready, outcome } => (Some(ready), outcome, false),
            End::Parked { ready, outcome } => (ready, outcome, true),
            End::Stopped(outcome) => (None, outcome, false),
        };
        let row = self.task_row(task, outcome.clone(), ready);
        writeln!(out, "{tag}{}: {outcome}", self.issue_named(issue))?;
        self.append(&row, warn)?;
        // A task that never got ready idles the loop from its end; one that did, from its ready,
        // so the loop's own finish and findings filing count, a failed finish too.
        let idle_from = ready.unwrap_or_else(|| self.now());
        *parked_in_row = if parked { *parked_in_row + 1 } else { 0 };
        let stop = (*parked_in_row >= 2).then(|| {
            needs_user(
                Cause::Parked,
                anyhow!(
                    "two tasks parked in a row; the loop stops; see `sbxm task status` for what \
                     each left"
                ),
            )
        });
        Ok(Next::Logged { idle_from, stop })
    }

    /// An issue task's log row (issue 708): every such row is built here, its times and rounds
    /// read from the task's record and its must-fix counts from its saved reviews.
    fn task_row(&self, task: &TaskRun, outcome: String, ready: Option<u64>) -> Row {
        let issue = task.issue;
        let rec = self.record(issue);
        let duration = |agent: Option<&record::Agent>| agent?.run.as_ref().map(|r| r.duration_s);
        Row {
            issue,
            title: task.title.to_owned(),
            size: task.size.map(str::to_owned),
            slot: task.slot,
            started: task.started,
            ready,
            worker_s: rec.as_ref().and_then(|r| duration(r.worker.as_ref())),
            reviewer_s: rec.as_ref().and_then(|r| duration(r.reviewer.as_ref())),
            rounds: rec
                .as_ref()
                .and_then(|r| r.review.as_ref())
                .map(|r| r.round),
            must_fix: review::saved_must_fix(&self.task_dir(issue)),
            outcome,
            stops: self.stops_with_holds(task.stops, rec.as_ref()),
            idle_before: task.idle_before,
        }
    }

    /// A row's stops, then each hold before review its record keeps (issue 727), with the
    /// minutes it waited and what it waited on.
    fn stops_with_holds(
        &self,
        stops: &[(String, u64)],
        rec: Option<&Record>,
    ) -> Vec<(String, u64)> {
        let mut all = stops.to_vec();
        let now = self.now();
        for hold in rec.map(|r| r.holds.as_slice()).unwrap_or_default() {
            all.push((
                format!(
                    "held before review, {}",
                    crate::task::hold::waits_line(&hold.on)
                ),
                hold.seconds(now),
            ));
        }
        all
    }
}

/// Records the loop's progress in its lock (issue 493). A lock that can't be written is a warning,
/// not a stop: it only keeps `sbxm status` up to date.
fn note(
    lock: &mut LoopLock,
    lp: &mut Loop,
    warn: &mut dyn Write,
    change: impl FnOnce(&mut queue::Progress),
) -> Result<()> {
    if let Err(e) = lock.record(change) {
        lp.warn_once(
            warn,
            format!(
                "the loop's progress could not be written into its lock ({e:#}); `sbxm status` \
                 may show it behind"
            ),
        )?;
    }
    Ok(())
}

/// The wait of a `--wait` loop on an empty queue, in either scheduler: says so once per idle
/// spell (`said`; the next task, or the next stop, ends it), records in the lock when the wait
/// began for `sbxm status` (issue 671), sleeps a [`PAUSE_POLL`], and clears the record on waking,
/// before the loop looks for work again. Each wait first checks whether a retro is due (issue
/// 714) and whether an improvement review is (issue 715), each at most once an hour.
fn wait_idle(
    lock: &mut LoopLock,
    lp: &mut Loop,
    said: &mut bool,
    out: &mut dyn Write,
    warn: &mut dyn Write,
) -> Result<()> {
    if !*said {
        writeln!(
            out,
            "the queue is empty; checking again every {} for a job file or a labelled issue",
            queue::span(PAUSE_POLL.as_secs())
        )?;
        *said = true;
    }
    lp.check_retro(lock, out, warn)?;
    lp.check_improvement(out, warn)?;
    idle_note(lock, lp, warn, Some(lp.now()))?;
    (lp.env.sleep)(PAUSE_POLL);
    idle_note(lock, lp, warn, None)
}

/// [`LoopLock::idle`], a lock that can't be written being a warning, as for [`note`].
fn idle_note(
    lock: &mut LoopLock,
    lp: &mut Loop,
    warn: &mut dyn Write,
    at: Option<u64>,
) -> Result<()> {
    if let Err(e) = lock.idle(at) {
        lp.warn_once(
            warn,
            format!(
                "the loop's idle wait could not be written into its lock ({e:#}); `sbxm status` \
                 may show it behind"
            ),
        )?;
    }
    Ok(())
}

/// The real phases: the `task` commands themselves, each teeing its output into its task's
/// `run.log` as when run by hand.
pub struct TaskSteps<'a> {
    pub config_dir: &'a Dirs,
    pub repo_root: PathBuf,
    pub repo: Option<String>,
    pub backend: &'a dyn SandboxBackend,
    pub github: &'a dyn GitHubBackend,
    pub probe: &'a dyn ProcessProbe,
    pub host: &'a dyn HostRunner,
    /// The free-space check of the sandbox drive (decision 194).
    pub disk: disk::Guard,
    /// The loop's Ctrl-C presses (issue 570): with them, a task's slot wait polls the loop's stop
    /// request, these and the stop file `task loop --stop` writes, as the loop does between tasks.
    /// A child's slot wait polls the stop file alone, which the loop writes on a first press.
    pub stop: Option<Arc<StopFlag>>,
    /// Starts an issue task's `task run` and `task resume` as child `sbxm` processes (issue 612).
    pub spawner: &'a dyn child::Spawner,
}

impl TaskSteps<'_> {
    /// The disk guard of a step the loop runs in its own process, whose review wait (and only
    /// that wait: a running task finishes, decision 317(12)) ends on the loop's stop request:
    /// the Ctrl-C presses and the stop file `task loop --stop` writes (issue 757).
    pub fn job_disk(&self) -> disk::Guard {
        let mut guard = self.disk.clone();
        let flag = self.stop.clone();
        let file = GlobalConfig::load(self.config_dir)
            .ok()
            .map(|global| stop_path(&global.base_dir));
        guard.slot.review_stop = Some(Arc::new(move || {
            flag.as_ref().is_some_and(|flag| flag.requested())
                || file.as_deref().is_some_and(stop_file_left)
        }));
        guard
    }

    /// `out` and `warn` teed into `issue-<n>`'s `run.log`, as `main` does for a `task` command.
    fn logged(
        &self,
        issue: u32,
        out: &mut dyn Write,
        warn: &mut dyn Write,
        step: &dyn Fn(&mut dyn Write, &mut dyn Write) -> Result<()>,
    ) -> Result<()> {
        self.logged_as(format!("issue-{issue}"), out, warn, step)
    }

    /// `out` and `warn` teed into task `id`'s `run.log`.
    fn logged_as(
        &self,
        id: String,
        out: &mut dyn Write,
        warn: &mut dyn Write,
        step: &dyn Fn(&mut dyn Write, &mut dyn Write) -> Result<()>,
    ) -> Result<()> {
        let log: Arc<Mutex<RunLog>> =
            task_log::open(self.config_dir, vec![id], None).unwrap_or_else(|_| task_log::none());
        // The step's `sbx` lines go to the task's log after its header (issue 114).
        let _route = crate::task::runlog::route(&log);
        // The step is the loop's, as a child's would be: a spec task is held before its review.
        let _step = record::loop_step();
        let mut out = Tee::new(out, Arc::clone(&log));
        let mut warn = Tee::new(warn, log);
        let result = step(&mut out, &mut warn);
        match &result {
            // Not a failure: the loop says it stopped on request.
            Err(e) if e.is::<slot::Stopped>() => {
                let _ = writeln!(warn, "{e:#}");
            }
            Err(e) => {
                let _ = writeln!(warn, "Error: {e:#}");
            }
            Ok(()) => {}
        }
        result
    }

    /// `task fix --pr N`, from the review or with `check_run` a failed run's log, teed into the
    /// fix task's `run.log`. Its id names the PR's head, so the log is named before `task fix`
    /// runs.
    fn task_fix(
        &self,
        pr: u32,
        check_run: Option<u64>,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Result<()> {
        let repo = resolve_repo(self.repo.as_deref(), &self.repo_root)?;
        let head = self.github.pr(&repo, pr)?.head_oid;
        let Some(id) = record::fix_id(pr, &head) else {
            bail!("PR #{pr}'s head {head:?} isn't a full commit id; see `gh pr view {pr}`");
        };
        self.logged_as(id, out, warn, &|out, warn| {
            task_fix::run(
                self.config_dir,
                &task_fix::Options {
                    repo_root: self.repo_root.clone(),
                    pr,
                    repo: self.repo.clone(),
                    base: None,
                    clone_source: None,
                    identity: None,
                    disk: self.job_disk(),
                    check_run,
                    // Where the PR's task ran (issue 600).
                    location: None,
                },
                self.backend,
                self.github,
                self.probe,
                self.host,
                out,
                warn,
            )
        })
    }

    /// Gives up this process's own claim on `issue-<n>`'s record before `task resume` (review
    /// M-1): the phase that left it ran here and has returned, so the loop being alive doesn't
    /// mean the task is running. A task another process owns keeps its owner, and `task resume`
    /// refuses it while that process lives. The task's lock (issue 58) is held around the read
    /// and the write and given up before `task resume` takes its own (issue 409); a live holder
    /// refuses with [`lock::InUse`], writing nothing. Since issue 597 the phase's own lock clears
    /// that claim when the phase returns, so this only finds one in a record written otherwise.
    fn release(&self, id: &str) -> Result<()> {
        let base_dir = GlobalConfig::load(self.config_dir)?.base_dir;
        let _lock = pipeline::lock_task(&base_dir, id, self.probe)?;
        let dir = record::task_dir(&base_dir, id);
        let Ok(mut rec) = record::read(&dir.join("task.json")) else {
            return Ok(());
        };
        if rec.process.as_ref() == Some(&Process::current(self.probe)) {
            record::write_change(&dir, &mut rec, |r| r.process = None)?;
        }
        Ok(())
    }

    /// `task resume --issue N` as a child, or with `should_fix` its should-fix round, `--rounds 1
    /// --should-fix` (issue 510). A should-fix round, part of the task the loop finishes before it
    /// stops, waits for its slot whatever the loop's stop request says.
    fn resume_child(
        &self,
        issue: u32,
        should_fix: bool,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> PhaseEnd {
        let (what, args) = match self.resume_args(issue, should_fix) {
            Ok(command) => command,
            Err(ended) => return ended,
        };
        self.child(
            format!("issue-{issue}"),
            None,
            what,
            args,
            !should_fix,
            out,
            warn,
        )
    }

    /// `task resume`'s words for the window and its arguments, after this process's own claim on
    /// the task is given up ([`Self::release`]); `Err`: how it ended when that failed.
    fn resume_args(
        &self,
        issue: u32,
        should_fix: bool,
    ) -> std::result::Result<(&'static str, Vec<String>), PhaseEnd> {
        if let Err(e) = self.release(&format!("issue-{issue}")) {
            return Err(PhaseEnd::Outcome(outcome::Outcome::of(&Err(e), "")));
        }
        let mut args = vec!["task".to_owned(), "resume".to_owned()];
        args.extend(["--issue".to_owned(), issue.to_string()]);
        if should_fix {
            args.extend(["--rounds", "1", "--should-fix"].map(str::to_owned));
        }
        let what = if should_fix {
            "should-fix round"
        } else {
            "task resume"
        };
        Ok((what, args))
    }

    /// `task run`'s arguments, and where it runs, as `task run` chooses it, for the window.
    fn run_args(&self, issue: u32, location: Option<Location>) -> (Vec<String>, Location) {
        let mut args = vec!["task".to_owned(), "run".to_owned()];
        args.extend(["--issue".to_owned(), issue.to_string()]);
        match location {
            Some(Location::Cloud) => args.push("--cloud".to_owned()),
            Some(Location::Local) => args.push("--local".to_owned()),
            None => {}
        }
        if let Some(repo) = &self.repo {
            args.extend(["--repo".to_owned(), repo.clone()]);
        }
        let cloud_only = GlobalConfig::load(self.config_dir).is_ok_and(|g| g.cloud_only());
        let slot = match TaskConfig::load(&self.repo_root) {
            _ if cloud_only => location.unwrap_or(Location::Cloud),
            Ok(config) => pipeline::choose_location(location, &config),
            Err(_) => location.unwrap_or_default(),
        };
        (args, slot)
    }

    /// Runs a task's phase, `sbxm <args>`, as a child (issue 612) and reads how it ended from the
    /// `outcome.json` it wrote: an earlier run's is removed first, so it is never read as this
    /// one's. `location`: where a `task run` runs (`None`: its record says, for a resume).
    /// `obey_stop`: its slot wait ends on the loop's stop request.
    #[allow(clippy::too_many_arguments)]
    fn child(
        &self,
        id: String,
        location: Option<Location>,
        what: &str,
        args: Vec<String>,
        obey_stop: bool,
        out: &mut dyn Write,
        _warn: &mut dyn Write,
    ) -> PhaseEnd {
        let prepared = match self.prepare(id, location, what, args, obey_stop) {
            Ok(prepared) => prepared,
            Err(ended) => return ended,
        };
        let _ = writeln!(out, "{} {what} started", prepared.label);
        // A first Ctrl-C reaches the child's slot wait through the stop file.
        let tick = || prepared.tick(self.stop.as_deref());
        let exit = self.spawner.run(&prepared.spec, &tick);
        prepared.ended(exit, out)
    }

    /// [`Self::child`], started and left running (issue 615): the loop polls it.
    #[allow(clippy::too_many_arguments)]
    fn start_child(
        &self,
        id: String,
        location: Option<Location>,
        what: &str,
        args: Vec<String>,
        obey_stop: bool,
        out: &mut dyn Write,
    ) -> Box<dyn Started + '_> {
        let prepared = match self.prepare(id, location, what, args, obey_stop) {
            Ok(prepared) => prepared,
            Err(ended) => return Box::new(Ended(Some(ended))),
        };
        let _ = writeln!(out, "{} {what} started", prepared.label);
        match self.spawner.start(&prepared.spec) {
            Ok(running) => Box::new(ChildPhase {
                prepared,
                running,
                stop: self.stop.clone(),
            }),
            Err(e) => Box::new(Ended(Some(prepared.ended(Err(e), out)))),
        }
    }

    /// A job's child command (issue 633): the task whose folder gets its outcome, the window's
    /// words for it, its arguments, and whether its slot wait obeys the loop's stop. `Err`: how
    /// it ended without starting.
    fn job_command(
        &self,
        job: &JobStep,
    ) -> std::result::Result<(String, &'static str, Vec<String>, bool), PhaseEnd> {
        let here = |e: anyhow::Error| PhaseEnd::Outcome(outcome::Outcome::of(&Err(e), ""));
        let words = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
        let repo = self
            .repo
            .iter()
            .flat_map(|repo| ["--repo".to_owned(), repo.clone()]);
        Ok(match job {
            JobStep::Fix { pr, check_run } => {
                let name = resolve_repo(self.repo.as_deref(), &self.repo_root).map_err(here)?;
                let head = self.github.pr(&name, *pr).map_err(here)?.head_oid;
                let Some(id) = record::fix_id(*pr, &head) else {
                    return Err(here(anyhow!(
                        "PR #{pr}'s head {head:?} isn't a full commit id; see `gh pr view {pr}`"
                    )));
                };
                let mut args = words(&["task", "fix", "--pr"]);
                args.push(pr.to_string());
                if let Some(run) = check_run {
                    args.extend(["--check-run".to_owned(), run.to_string()]);
                }
                args.extend(repo);
                (id, "task fix", args, false)
            }
            JobStep::Review { pr } => {
                // A queued review is a deliberate request: it reviews a head already reviewed too
                // (issue 649).
                let mut args = words(&["task", "review", "--pr"]);
                args.push(pr.to_string());
                args.push("--force".to_owned());
                args.extend(repo);
                (format!("pr-{pr}"), "task review", args, false)
            }
            JobStep::RunSpec(spec) => {
                let id = record::spec_id(spec).map_err(here)?.0;
                let mut args = words(&["task", "run", "--spec"]);
                args.push(spec.display().to_string());
                args.extend(repo);
                (id, "task run", args, true)
            }
            JobStep::ShouldFixSpec(spec) => {
                let id = record::spec_id(spec).map_err(here)?.0;
                self.release(&id).map_err(here)?;
                let mut args = words(&["task", "resume", "--spec"]);
                args.push(spec.display().to_string());
                args.extend(words(&["--rounds", "1", "--should-fix"]));
                (id, "should-fix round", args, false)
            }
            JobStep::ResumeSpec(spec) => {
                let id = record::spec_id(spec).map_err(here)?.0;
                self.release(&id).map_err(here)?;
                let mut args = words(&["task", "resume", "--spec"]);
                args.push(spec.display().to_string());
                (id, "task resume", args, false)
            }
            JobStep::Template {
                profile,
                harness,
                warm,
            } => {
                // The name becomes the outcome file's: a profile's own, checked before any path.
                crate::config::validate_profile_name(profile).map_err(here)?;
                let mut args = words(&["template", "build"]);
                args.extend([
                    profile.clone(),
                    "--harness".to_owned(),
                    harness.as_str().to_owned(),
                ]);
                if let Some(warm) = warm {
                    args.extend(["--warm".to_owned(), warm.display().to_string()]);
                }
                let id = format!("template-{}", crate::template::key(profile, *harness));
                (id, "template build", args, false)
            }
        })
    }

    /// What a phase's child needs before it starts: an earlier run's outcome removed, its
    /// command, and where it writes its outcome. `id`: the task it works on, whose folder holds
    /// its outcome, or for a template build a name for its outcome file alone. `Err`: how it
    /// ended without starting.
    fn prepare(
        &self,
        id: String,
        location: Option<Location>,
        what: &str,
        args: Vec<String>,
        obey_stop: bool,
    ) -> std::result::Result<Prepared, PhaseEnd> {
        let here = |e: anyhow::Error| PhaseEnd::Outcome(outcome::Outcome::of(&Err(e), ""));
        let base_dir = GlobalConfig::load(self.config_dir).map_err(here)?.base_dir;
        // A child would stop at its start check, writing no outcome, so a config of lathe's
        // that broke ends the phase here, as sbxm's does.
        self.config_dir.settings().map_err(here)?;
        let dir = record::task_dir(&base_dir, &id);
        // Where a child whose task has no folder writes its outcome.
        let elsewhere = outcome::loop_file(&base_dir, &id);
        let cleared = || -> Result<()> {
            if fs::symlink_metadata(&dir).is_ok() {
                check_own_folder(&base_dir, &dir)?;
                outcome::remove(&dir)?;
            }
            if let Some(parent) = elsewhere.parent() {
                fs::create_dir_all(parent)
                    .with_context(|| format!("cannot create {}", parent.display()))?;
            }
            outcome::remove_file(&elsewhere)
        };
        cleared().map_err(here)?;
        let slot = match location {
            Some(location) => location,
            None => record::read(&dir.join("task.json")).map_or(Location::Local, |r| r.location),
        };
        let loop_process =
            serde_json::to_string(&Process::current(self.probe)).map_err(|e| here(e.into()))?;
        let label = format!("[{id} {}]", slot.as_str());
        let stop_file = stop_path(&base_dir);
        let mut env = vec![
            (
                "SBXM_CONFIG_DIR".to_owned(),
                self.config_dir.as_os_str().to_owned(),
            ),
            // Always, also when the loop found both folders by default: a child with only
            // sbxm's variable is refused.
            (
                crate::settings::DIR_ENV.to_owned(),
                self.config_dir.lathe.as_os_str().to_owned(),
            ),
            (
                outcome::LOOP_FILE_ENV.to_owned(),
                elsewhere.as_os_str().to_owned(),
            ),
            // The loop that owns the task, for the child to record (decision 322).
            (record::LOOP_ENV.to_owned(), loop_process.into()),
        ];
        // Every child's review wait ends on the stop request, whether or not its sandbox and
        // cloud slot waits do (issue 757).
        env.push((
            slot::REVIEW_STOP_FILE_ENV.to_owned(),
            stop_file.as_os_str().to_owned(),
        ));
        if obey_stop {
            env.push((
                child::STOP_FILE_ENV.to_owned(),
                stop_file.as_os_str().to_owned(),
            ));
        }
        let spec = child::Child {
            args,
            dir: self.repo_root.clone(),
            env,
            log: child::log_path(&base_dir, &id),
        };
        Ok(Prepared {
            dir,
            elsewhere,
            label,
            what: what.to_owned(),
            spec,
            stop_file,
        })
    }
}

/// A phase's child as [`TaskSteps::prepare`] made it ready to start.
struct Prepared {
    /// Its task folder, where it writes its outcome.
    dir: PathBuf,
    /// Where it writes its outcome when its task has no folder.
    elsewhere: PathBuf,
    /// `[issue-3 local]`: the window's prefix for its lines.
    label: String,
    /// `task run`, `task resume` or `should-fix round`.
    what: String,
    spec: child::Child,
    stop_file: PathBuf,
}

impl Prepared {
    /// While the child runs: a first Ctrl-C reaches its slot wait through the stop file.
    fn tick(&self, stop: Option<&StopFlag>) {
        if stop.is_some_and(StopFlag::requested) && !stop_file_left(&self.stop_file) {
            let _ = fs::write(&self.stop_file, "");
        }
    }

    /// How the child ended, from the outcome it wrote, once it exited (`exit`).
    fn ended(&self, exit: Result<child::Exit>, out: &mut dyn Write) -> PhaseEnd {
        let ended = match exit {
            Ok(exit) => {
                let mut ended = PhaseEnd::read(&self.dir, &self.elsewhere, &exit.how);
                // Only quoted, for a child that couldn't say how it ended.
                if let (PhaseEnd::Missing(why), Some(error)) =
                    (&mut ended, child::last_error(&exit.errors))
                {
                    why.push_str(&format!(" (it said: {error})"));
                }
                let _ = outcome::remove_file(&self.elsewhere);
                ended
            }
            Err(e) => PhaseEnd::Outcome(outcome::Outcome::of(&Err(e), "")),
        }
        .masked();
        let _ = writeln!(
            out,
            "{} {} ended: {}",
            self.label,
            self.what,
            ended.summary()
        );
        ended
    }
}

/// A phase's child left running by [`TaskSteps::start_child`].
struct ChildPhase<'a> {
    prepared: Prepared,
    running: Box<dyn child::Running + 'a>,
    stop: Option<Arc<StopFlag>>,
}

impl Started for ChildPhase<'_> {
    fn poll(&mut self, out: &mut dyn Write) -> Option<PhaseEnd> {
        match self.running.poll() {
            Ok(None) => {
                self.prepared.tick(self.stop.as_deref());
                None
            }
            Ok(Some(exit)) => Some(self.prepared.ended(Ok(exit), out)),
            Err(e) => Some(self.prepared.ended(Err(e), out)),
        }
    }
}

impl Steps for TaskSteps<'_> {
    fn adopted(&self, process: &Process) {
        self.spawner.adopt(process);
    }

    fn run(&self, issue: u32, out: &mut dyn Write, warn: &mut dyn Write) -> Result<()> {
        self.run_at(issue, None, out, warn)
    }

    fn run_at(
        &self,
        issue: u32,
        location: Option<Location>,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Result<()> {
        self.run_task(issue, location, out, warn).result()
    }

    fn resume(&self, issue: u32, out: &mut dyn Write, warn: &mut dyn Write) -> Result<()> {
        self.resume_task(issue, out, warn).result()
    }

    fn should_fix(&self, issue: u32, out: &mut dyn Write, warn: &mut dyn Write) -> Result<()> {
        self.should_fix_task(issue, out, warn).result()
    }

    fn run_task(
        &self,
        issue: u32,
        location: Option<Location>,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> PhaseEnd {
        let (args, slot) = self.run_args(issue, location);
        let id = format!("issue-{issue}");
        self.child(id, Some(slot), "task run", args, true, out, warn)
    }

    fn start_task(
        &self,
        issue: u32,
        phase: Phase,
        out: &mut dyn Write,
        _warn: &mut dyn Write,
    ) -> Box<dyn Started + '_> {
        match phase {
            Phase::Run(location) => {
                let (args, slot) = self.run_args(issue, location);
                let id = format!("issue-{issue}");
                self.start_child(id, Some(slot), "task run", args, true, out)
            }
            Phase::Resume | Phase::ShouldFix => {
                let should_fix = phase == Phase::ShouldFix;
                match self.resume_args(issue, should_fix) {
                    Ok((what, args)) => {
                        let id = format!("issue-{issue}");
                        self.start_child(id, None, what, args, !should_fix, out)
                    }
                    Err(ended) => Box::new(Ended(Some(ended))),
                }
            }
        }
    }

    fn start_job(
        &self,
        job: &JobStep,
        slot: Location,
        out: &mut dyn Write,
        _warn: &mut dyn Write,
    ) -> Box<dyn Started + '_> {
        match self.job_command(job) {
            Ok((id, what, args, obey_stop)) => {
                self.start_child(id, Some(slot), what, args, obey_stop, out)
            }
            Err(ended) => Box::new(Ended(Some(ended))),
        }
    }

    fn resume_task(&self, issue: u32, out: &mut dyn Write, warn: &mut dyn Write) -> PhaseEnd {
        self.resume_child(issue, false, out, warn)
    }

    fn should_fix_task(&self, issue: u32, out: &mut dyn Write, warn: &mut dyn Write) -> PhaseEnd {
        self.resume_child(issue, true, out, warn)
    }

    fn finish(&self, issue: u32, out: &mut dyn Write, warn: &mut dyn Write) -> Result<()> {
        self.logged(issue, out, warn, &|out, _warn| {
            task_finish::run(
                self.config_dir,
                &task_finish::Options {
                    target: task_finish::Target::Issue(issue),
                    repo_root: self.repo_root.clone(),
                    push_unresolved: false,
                },
                self.backend,
                self.github,
                self.probe,
                out,
            )
        })
    }

    fn file_findings(&self, issue: u32, out: &mut dyn Write, warn: &mut dyn Write) -> Result<()> {
        let base_dir = GlobalConfig::load(self.config_dir)?.base_dir;
        let review = record::task_dir(&base_dir, &format!("issue-{issue}")).join("review.md");
        let text = fs::read_to_string(&review)
            .with_context(|| format!("cannot read {}", review.display()))?;
        // Should-fix findings alone (decision 245(d)): a clean review has no must-fix, and its
        // questions stay in the PR's review text for the user.
        let only: Vec<String> = findings::parse(&text)
            .findings
            .into_iter()
            .filter(|f| f.label == "should-fix")
            .map(|f| f.id)
            .collect();
        if only.is_empty() {
            return Ok(());
        }
        self.logged(issue, out, warn, &|out, warn| {
            task_file_findings::run(
                &task_file_findings::Options {
                    source: task_file_findings::Source::Task {
                        base_dir: base_dir.clone(),
                        kind: Kind::Issue,
                        number: issue,
                    },
                    repo_root: self.repo_root.clone(),
                    repo: self.repo.clone(),
                    create: true,
                    pr: None,
                    standard_criteria: false,
                    keep_paths: false,
                    only: only.clone(),
                },
                self.github,
                out,
                warn,
            )
        })
    }

    fn fix_pr(&self, pr: u32, out: &mut dyn Write, warn: &mut dyn Write) -> Result<()> {
        self.task_fix(pr, None, out, warn)
    }

    fn fix_check(
        &self,
        pr: u32,
        run: u64,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Result<()> {
        self.task_fix(pr, Some(run), out, warn)
    }

    fn rm_merged(&self, out: &mut dyn Write, _warn: &mut dyn Write) -> Result<()> {
        task_rm::run(
            self.config_dir,
            &task_rm::Options {
                target: task_rm::Target::Merged,
                yes: true,
                force: false,
                repo_root: self.repo_root.clone(),
                dry_run: false,
                forget_ambiguous: false,
            },
            self.backend,
            self.github,
            self.probe,
            &crate::confirm::Terminal,
            out,
        )
    }

    fn review_pr(&self, pr: u32, out: &mut dyn Write, warn: &mut dyn Write) -> Result<()> {
        self.logged_as(format!("pr-{pr}"), out, warn, &|out, warn| {
            task_review::run(
                self.config_dir,
                &task_review::Options {
                    repo_root: self.repo_root.clone(),
                    target: task_review::Target::Pr(pr),
                    repo: self.repo.clone(),
                    base: None,
                    clone_source: None,
                    reviewer_harness: None,
                    reviewer_model: None,
                    reviewer_time_limit: None,
                    time_limit: None,
                    profile: None,
                    resolved_spec_id: None,
                    // A queued review reviews a head already reviewed too (issue 649).
                    force: true,
                    disk: self.job_disk(),
                    location: None,
                    identity: None,
                },
                self.backend,
                self.github,
                self.probe,
                self.host,
                out,
                warn,
            )
        })
    }

    fn run_spec(&self, spec: &Path, out: &mut dyn Write, warn: &mut dyn Write) -> Result<()> {
        let id = record::spec_id(spec)?.0;
        self.logged_as(id, out, warn, &|out, warn| {
            task_run::run_spec(
                self.config_dir,
                &task_run::SpecOptions {
                    repo_root: self.repo_root.clone(),
                    spec: spec.to_owned(),
                    worker_harness: None,
                    worker_model: None,
                    reviewer_harness: None,
                    reviewer_model: None,
                    time_limit: None,
                    reviewer_time_limit: None,
                    profile: None,
                    base: None,
                    repo: self.repo.clone(),
                    clone_source: None,
                    identity: None,
                    disk: self.job_disk(),
                    location: None,
                },
                None,
                self.backend,
                self.github,
                self.probe,
                self.host,
                out,
                warn,
            )
        })
    }

    fn should_fix_spec(
        &self,
        spec: &Path,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Result<()> {
        let id = record::spec_id(spec)?.0;
        self.release(&id)?;
        self.logged_as(id, out, warn, &|out, warn| {
            task_resume::run(
                self.config_dir,
                &task_resume::Options {
                    repo_root: self.repo_root.clone(),
                    target: task_resume::Target::Spec(spec.to_owned()),
                    rounds: Some(1),
                    should_fix: true,
                    disk: self.job_disk(),
                    identity: None,
                    forget_ambiguous: false,
                },
                self.backend,
                self.github,
                self.probe,
                self.host,
                out,
                warn,
            )
        })
    }

    fn resume_spec(&self, spec: &Path, out: &mut dyn Write, warn: &mut dyn Write) -> Result<()> {
        let id = record::spec_id(spec)?.0;
        self.release(&id)?;
        self.logged_as(id, out, warn, &|out, warn| {
            task_resume::run(
                self.config_dir,
                &task_resume::Options {
                    repo_root: self.repo_root.clone(),
                    target: task_resume::Target::Spec(spec.to_owned()),
                    rounds: None,
                    should_fix: false,
                    disk: self.job_disk(),
                    identity: None,
                    forget_ambiguous: false,
                },
                self.backend,
                self.github,
                self.probe,
                self.host,
                out,
                warn,
            )
        })
    }

    fn finish_spec(&self, spec: &Path, out: &mut dyn Write, warn: &mut dyn Write) -> Result<()> {
        let id = record::spec_id(spec)?.0;
        self.logged_as(id, out, warn, &|out, _warn| {
            task_finish::run(
                self.config_dir,
                &task_finish::Options {
                    target: task_finish::Target::Spec(spec.to_owned()),
                    repo_root: self.repo_root.clone(),
                    push_unresolved: false,
                },
                self.backend,
                self.github,
                self.probe,
                out,
            )
        })
    }

    fn template_build(
        &self,
        profile: &str,
        harness: Harness,
        warm: Option<&Path>,
        out: &mut dyn Write,
        warn: &mut dyn Write,
    ) -> Result<String> {
        template_build::build_tag(
            self.config_dir,
            &template_build::Options {
                profile: profile.to_owned(),
                harness,
                disk: self.disk.clone(),
                now: None,
                warm: warm.map(Path::to_path_buf),
            },
            self.backend,
            self.probe,
            &crate::task::TemplateTasks,
            out,
            warn,
        )
    }

    fn room(&self) -> Result<()> {
        self.room_for(None)
    }

    fn room_for(&self, location: Option<Location>) -> Result<()> {
        let config = TaskConfig::load(&self.repo_root)?;
        let global = GlobalConfig::load(self.config_dir)?;
        // A cloud-only PC makes no local sandbox, so there is no room to wait for.
        if global.cloud_only() || pipeline::choose_location(location, &config) == Location::Cloud {
            return Ok(());
        }
        disk::require(&global, self.config_dir, &self.disk)
    }
}

/// A held task as the loop names it: `#41 (title)`, or a spec task's id with its file.
fn held_named(rec: &Record) -> String {
    crate::title::named(&crate::title::reference(rec), &rec.title)
}
