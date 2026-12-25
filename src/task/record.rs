//! The task record, `<base>/.sbxm/tasks/<id>/task.json` (spec §3, decisions 145, 146, 153):
//! the stage machine, atomic writes and the interrupted check. Never holds a secret value.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::backend::Location;
use crate::run::results::format_timestamp;
pub use crate::shared::gates::GateResult;
pub use crate::shared::kind::Kind;
pub use crate::shared::process::{Process, ProcessProbe, SystemProbe};

pub const SCHEMA: u32 = 1;

/// `[worker] fix_rounds` in `sbxm-task.toml` when the key is absent, and what an older record
/// (written before this field existed) reads as (issue 117, decision 173(a)).
pub const DEFAULT_FIX_ROUNDS: u32 = 3;

fn default_fix_rounds() -> u32 {
    DEFAULT_FIX_ROUNDS
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    Prepared,
    Working,
    Gating,
    Reviewing,
    Fixing,
    /// Held before its review while its changed files overlap other open work (decision
    /// 331(3), issue 727): waiting (`ok`), merging the base after its release (`running`, then
    /// `completed` or `timed-out`), or that merge failed (`failed`).
    Held,
    Ready,
    Finished,
}

impl Stage {
    pub fn name(self) -> &'static str {
        match self {
            Self::Prepared => "prepared",
            Self::Working => "working",
            Self::Gating => "gating",
            Self::Reviewing => "reviewing",
            Self::Fixing => "fixing",
            Self::Held => "held",
            Self::Ready => "ready",
            Self::Finished => "finished",
        }
    }

    /// The stages that may follow this one, for a task of `kind`: an issue or a spec task must
    /// pass through its worker, and a PR task (no worker, no fix round, never finished: spec
    /// section 5.2) never reaches `working`, `fixing` or `finished`. A failed gate feeds a fix
    /// round too, for a task with a worker and rounds left (issue 117, decision 173(d)); a PR
    /// task's gates have no such move since its `fix_rounds` is always 0. A spec task reaches
    /// `ready` and `finished` like an issue task; its `finish` goes through the `[finish] sink`
    /// instead of a PR (decision 174(e), issue 143). A PR task's `ready` goes back to `gating`
    /// for another review round once its head changes (issue 195).
    pub(crate) fn next(self, kind: Kind) -> &'static [Stage] {
        match (self, kind) {
            (Self::Prepared, Kind::Issue | Kind::Spec | Kind::Fix) => &[Self::Working],
            // A PR task has no worker: it goes to its gates (run in the reviewer's sandbox) or
            // straight to review when none are configured (decision 175, finding F3).
            (Self::Prepared, Kind::Pr) => &[Self::Gating, Self::Reviewing],
            (Self::Working | Self::Fixing, Kind::Issue | Kind::Spec | Kind::Fix) => &[Self::Gating],
            (Self::Working | Self::Fixing, Kind::Pr) => &[],
            // Only an issue or spec task is held before its review (issue 727): a fix task is the
            // work others wait on.
            (Self::Gating, Kind::Issue | Kind::Spec) => {
                &[Self::Reviewing, Self::Fixing, Self::Held]
            }
            (Self::Gating, Kind::Fix) => &[Self::Reviewing, Self::Fixing],
            (Self::Held, Kind::Issue | Kind::Spec) => &[Self::Gating],
            (Self::Held, Kind::Pr | Kind::Fix) => &[],
            (Self::Gating, Kind::Pr) => &[Self::Reviewing],
            (Self::Reviewing, Kind::Issue | Kind::Spec | Kind::Fix) => &[Self::Fixing, Self::Ready],
            (Self::Reviewing, Kind::Pr) => &[Self::Ready],
            // `task resume` reopens a task that stopped `ready` for another fix round (issue 118).
            (Self::Ready, Kind::Issue | Kind::Spec | Kind::Fix) => &[Self::Finished, Self::Fixing],
            (Self::Ready, Kind::Pr) => &[Self::Gating],
            (Self::Finished, _) => &[],
        }
    }

    /// The statuses this stage can be in (first: where it starts).
    pub(crate) fn statuses(self) -> &'static [Status] {
        use Status::*;
        match self {
            Self::Prepared => &[Running, Failed],
            Self::Working | Self::Fixing => &[Running, Completed, TimedOut, Failed],
            Self::Gating => &[Running, Passed, GatesFailed],
            Self::Held => &[Ok, Running, Completed, TimedOut, Failed],
            Self::Reviewing => &[Running, Completed, Failed],
            Self::Ready | Self::Finished => &[Ok],
        }
    }

    /// The statuses from which the task may move on to `to`: leaving `Gating` needs `Passed` for
    /// `Reviewing` but `GatesFailed` for `Fixing` (issue 117), so the two moves don't share a
    /// status set the way every other stage's moves do.
    pub(crate) fn done_for(self, to: Stage) -> &'static [Status] {
        use Status::*;
        match (self, to) {
            (Self::Gating, Self::Fixing) => &[GatesFailed],
            (Self::Gating, _) => &[Passed],
            (Self::Prepared, _) => &[Running],
            (Self::Working | Self::Fixing, _) => &[Completed, TimedOut],
            // Released with nothing to merge (`ok`), or once its merge of the base ended.
            (Self::Held, _) => &[Ok, Completed, TimedOut],
            (Self::Reviewing, _) => &[Completed],
            (Self::Ready, _) => &[Ok],
            (Self::Finished, _) => &[],
        }
    }
}

/// Why a task ended `ready` with something left unresolved (spec §5.1, decision 174(c)): recorded
/// once and read by `task finish` and `task resume`, never re-derived from `review.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Stopped {
    /// The round budget (`fix_rounds`) was used up with must-fix findings still open.
    RoundsExhausted,
    /// A review validly claimed `Repeat of: <id>` against an earlier must-fix finding: the same
    /// problem, in the same file, came back after a fix round (spec §5.3, decisions 174(b), 177(e),
    /// issue 119).
    RepeatFinding,
}

impl Stopped {
    pub fn name(self) -> &'static str {
        match self {
            Self::RoundsExhausted => "rounds-exhausted",
            Self::RepeatFinding => "repeat-finding",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    Running,
    Completed,
    TimedOut,
    Failed,
    Passed,
    GatesFailed,
    Ok,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::TimedOut => "timed-out",
            Self::Failed => "failed",
            Self::Passed => "passed",
            Self::GatesFailed => "gates-failed",
            Self::Ok => "ok",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    pub stage: Stage,
    pub at: String,
}

/// The environment variable in which `task loop` gives a child it starts the loop's own process,
/// as JSON (`{"pid": .., "started_at": ..}`, decision 322): `main` reads it once, into
/// [`started_by_loop`].
pub const LOOP_ENV: &str = "SBXM_LOOP_PROCESS";

/// The loop whose child this process is, if `main` was given one.
static THIS_LOOP: std::sync::OnceLock<Process> = std::sync::OnceLock::new();

/// Records that this process is a child of the loop `process` (decision 322): every task record
/// it takes from then on names that loop in [`Record::loop_owner`]. Set once; a later call is
/// ignored.
pub fn started_by_loop(process: Process) {
    let _ = THIS_LOOP.set(process);
}

/// Whether this process is a child of `task loop` ([`started_by_loop`]): the loop then takes its
/// issue's label off itself (issue 623).
pub fn in_loop() -> bool {
    THIS_LOOP.get().is_some()
}

thread_local! {
    /// Whether `task loop` runs the command on this thread in its own process ([`loop_step`]).
    static LOOP_STEP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// While it lives, the commands this thread runs are `task loop`'s own, run in its process
/// rather than as a child (review M-1 of PR 734): a spec job's with `cloud_slots` unset. It
/// ends with the step, so a command run after it is not the loop's.
pub struct LoopStep {
    was: bool,
}

/// Marks this thread's commands as the loop's until the returned [`LoopStep`] drops.
pub fn loop_step() -> LoopStep {
    LoopStep {
        was: LOOP_STEP.replace(true),
    }
}

impl Drop for LoopStep {
    fn drop(&mut self) {
        LOOP_STEP.set(self.was);
    }
}

/// Whether the running command is `task loop`'s: in a child of it ([`in_loop`]) or run by it in
/// its own process ([`loop_step`]). A loop's issue or spec task is held before its review while
/// its changed files overlap other open work (issue 727); one run by hand never is.
pub fn run_by_loop() -> bool {
    in_loop() || LOOP_STEP.get()
}

/// The loop's process from [`LOOP_ENV`]'s value; `None` for anything else.
pub fn parse_loop(value: &str) -> Option<Process> {
    serde_json::from_str(value).ok()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunInfo {
    pub status: String,
    #[serde(default)]
    pub usage: Value,
    pub duration_s: u64,
}

/// A worker or reviewer: names are stored, never re-derived (spec §3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Agent {
    pub harness: String,
    pub model: Option<String>,
    pub sandbox: String,
    pub workspace: String,
    /// The profile this sandbox was built with (issue 118, PR 163 review M-2): `task resume`
    /// rebuilds the worker's sandbox from this, never from `sbxm-task.toml` as it reads now, so a
    /// `--profile` flag at `task start` or a later edit of the file never silently changes what
    /// gets recreated. Always `None` on the reviewer's `Agent`, whose sandbox is rebuilt from the
    /// current config every round and is never resumed; `None` on the worker's `Agent` only in a
    /// record written before this field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// The resolved CPU and memory the first `CreateSpec` actually used (M-2, PR 163 review round
    /// 2), not the optional overrides `sbxm-task.toml` may have left unset. Together with the
    /// profile above, `task resume` hashes these again before rebuilding the sandbox and refuses
    /// if the result no longer matches `config_hash`; the rebuilt sandbox gets today's values,
    /// which then replace these (issue 410). `None` on the
    /// reviewer's `Agent`, and on the worker's `Agent` only in a record written before issue 118's
    /// resume fix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpus: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<String>,
    /// The template tag this sandbox was created from (decision 205): a template recorded here
    /// is in use and stays. `None` for a sandbox built from the install kit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    pub run: Option<RunInfo>,
    /// The worker's Claude session kept in the task's folder as `worker-session.jsonl` (issue
    /// 418), which its fix rounds resume; `None` when none was kept (the switch off, another
    /// harness, or a session that couldn't be), and always on the reviewer's `Agent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

/// What the latest *passed* gate run covered: which tiers passed, on which commit of the task
/// branch in `repo.git`. Review skips its own gate run only when this covers every configured tier
/// on the branch's current commit, and a host-only run needs the sandbox tier to have passed on the
/// same commit (decision 160, PR 57 review round 2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateRun {
    pub sandbox: bool,
    pub host: bool,
    /// The branch tip the gates ran against; `None` when it couldn't be read (never matches).
    pub commit: Option<String>,
}

/// The open PR an issue's task continues (decision 169): the issue names it (`PR: #n`), and the
/// task started from its branch head instead of the base branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrBranch {
    pub pr: u32,
    /// The PR's branch, which is also the task's branch.
    pub branch: String,
    /// The commit the PR's branch was at when the task started.
    pub base: String,
}

/// The accepted result of the last review of a task with a worker, recorded when its `review.md`
/// is parsed (part of spec §5.1's `review`; issue 118): `task resume` continues a task left at
/// `reviewing/completed` from this, never from `review.md` again.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewResult {
    /// The review round (its saved file is `review-<round>.md`).
    pub round: u32,
    /// The branch commit this review covered (issue 198): `task finish` posts the review as the
    /// PR's own when the PR's head is this commit, and `task review --pr` refuses to review that
    /// head again. Kept even when the review is clean, unlike `last_reviewed_commit`, which only
    /// narrows the next review. Also set on a PR task's own review (issue 195), which
    /// `task review --pr` compares the PR's current head against to refuse an unchanged one.
    /// Absent in older records, and in a PR task's review recorded before issue 195.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// The commit whose review `task finish` posted on the PR it opened (issue 198), written
    /// only after GitHub accepted the comment. `task review --pr` refuses a head on this proof
    /// alone, so a post that failed or never ran leaves the PR to be reviewed as usual.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posted: Option<String>,
    pub must_fix: u32,
    /// Whether it covered every commit since the base (`false`: only those since the last review).
    pub full: bool,
    /// Whether a must-fix finding validly repeated an earlier one (spec §5.3).
    pub repeat: bool,
    /// The risk level (decision 176(a, e)): the reviewer's own `Risk:` line, raised to the
    /// path-rule floor but never lowered. `Level::Unknown` (its default) for a record from before
    /// this field existed, and for a review whose `Risk:` line was missing or unparseable.
    #[serde(default)]
    pub risk: super::risk::Level,
    /// The reasons shown with `risk` (decision 176(e)): the reviewer's own `## Risk` bullets, plus
    /// the path rule's reason when it raised the level above what the reviewer wrote.
    #[serde(default)]
    pub risk_reasons: Vec<String>,
    /// The checks neither the reviewer nor CI could run (issue 545), from the review's `## Not
    /// run` section: empty for `- none`. `None`, unknown, for a review without a readable list
    /// and for a record from before this field existed; the loop arms auto-merge only on an
    /// empty list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_run: Option<Vec<String>>,
}

/// A must-fix finding still open, as the review that found it (or, for a repeat, last found it)
/// described it (decision 177(f, p)): recorded when the review is parsed, so `finish` never reads
/// a `review.md` that may have been edited since.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenFinding {
    /// The review round that found it.
    pub round: u32,
    pub id: String,
    pub title: String,
    /// Its `Where:`, as written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
}

/// A comment `task finish` posted on an issue (issue 430): recorded only once GitHub accepted
/// it, so a later finish edits this one rather than posting another. Only this record says which
/// comment is the task's, never a marker found in the issue's comments (decision 187(d)).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueComment {
    pub issue: u32,
    /// The id GitHub gave the comment.
    pub id: u64,
}

/// Whether a fix round resumed the worker's own session (issue 430; the session of issue 418)
/// or ran fresh, recorded once its run ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixRun {
    /// The fix round, counted from 1.
    pub round: u32,
    pub resumed: bool,
}

/// One run of a task's worker, fix round or reviewer (issue 419), kept in `Record::runs` in the
/// order they ran, so every round's model and cost stay readable (model-router data).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunEntry {
    pub role: SandboxRole,
    /// The fix round or the review round, counted from 1; 0 for the worker's own run.
    pub round: u32,
    /// The model the harness's output says the run used, or `unknown` when it names none.
    pub model: String,
    pub status: String,
    pub usage: Value,
    pub duration_s: u64,
}

/// What a cloud sandbox of a task was for (P7 (a)).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SandboxRole {
    Worker,
    Reviewer,
    Fix,
}

impl SandboxRole {
    pub fn name(self) -> &'static str {
        match self {
            Self::Worker => "worker",
            Self::Reviewer => "reviewer",
            Self::Fix => "fix",
        }
    }
}

/// One cloud sandbox's lifetime (P7 (a), decision 265).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxLife {
    pub name: String,
    pub role: SandboxRole,
    pub location: Location,
    pub created_at: String,
    /// The TTL it was created with, in seconds.
    pub ttl_s: u64,
    /// `null` while it exists, and when its removal failed.
    pub removed_at: Option<String>,
}

/// A cloud create the task started and hasn't heard back from (decision 268): saved before the
/// create (and before the secrets scoped to its name), and cleared by the write that appends the
/// sandbox's entry, or by the one that records the create's error. It is **not** ownership: a
/// run killed in between leaves it, and since names are deterministic sbxm can't tell whether a
/// sandbox of this name is the one it asked for or another caller's. Every recovery and removal
/// path then leaves that sandbox and its scoped secrets alone and refuses to delete the record
/// until `--forget-ambiguous` drops this ([`Record::forget_ambiguous`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxClaim {
    pub name: String,
    pub role: SandboxRole,
    pub since: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub schema: u32,
    pub id: String,
    pub kind: Kind,
    pub number: u32,
    pub repo: String,
    /// The issue's or PR's title from GitHub, or a spec task's first heading (issue 246): shown
    /// with the task wherever sbxm names it ([`crate::title`]). Empty in a record written without
    /// one, which then shows the number alone.
    #[serde(default)]
    pub title: String,
    pub base: String,
    pub branch: String,
    /// The checkout the task was started in, whose `sbxm-task.toml` its commands read (issue
    /// 574): named when one of them is run where there is none. Absent in older records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<String>,
    /// Where the task's sandboxes run (decisions 253, 265): chosen once at its start, and read by
    /// every later command of the task, whatever the config or a flag says then. A record from
    /// before milestone 4 has none and is local.
    #[serde(default)]
    pub location: Location,
    pub stage: Stage,
    pub status: Status,
    pub stages: Vec<Stamp>,
    /// When the current stage ended `failed` (issue 492): `sbxm status` shows a failed task's
    /// total run time up to it. Cleared whenever a stage starts (again); absent in older records,
    /// and while the task isn't failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    pub process: Option<Process>,
    /// The loop that started the command in `process` as its child (decision 322), which owns the
    /// task: `sbxm status` and the loop's restart recovery match a task to a loop by this when it
    /// is there, else by `process` ([`Record::owner`]). Absent for a task run by hand and in
    /// older records. It follows `process`: a command that takes the task sets it to its own loop,
    /// or drops it when it has none.
    #[serde(rename = "loop", default, skip_serializing_if = "Option::is_none")]
    pub loop_owner: Option<Process>,
    pub worker: Option<Agent>,
    pub reviewer: Option<Agent>,
    /// Fix rounds used so far (issue 117, decision 173(a)); an older record without this field
    /// reads as 0.
    #[serde(default)]
    pub round: u32,
    /// The budget: `[worker] fix_rounds` as it was when the task started (a later config change
    /// affects new tasks only); 0 for a PR task, which has no worker. An older record without
    /// this field reads as the default.
    #[serde(default = "default_fix_rounds")]
    pub fix_rounds: u32,
    /// Set when the task ends `ready` with something left unresolved (spec §5.1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped: Option<Stopped>,
    /// The branch commit the last review covered; `None` means the next review is full (spec
    /// §5.1, §5.2: a narrow review exists only once this is set).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_reviewed_commit: Option<String>,
    /// The last review's result (issue 118); absent in older records and until a review completes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<ReviewResult>,
    /// Every must-fix finding still open across the review rounds (decision 177(p)): a full
    /// review replaces the set, a narrow one adds its findings and keeps the older ones it didn't
    /// see. Absent in older records and until a review completes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_findings: Option<Vec<OpenFinding>>,
    pub gates: Vec<GateResult>,
    /// The latest gate run that passed, and what it covered; cleared when gates start again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate_run: Option<GateRun>,
    /// The PR's URL once `finish` opened it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<String>,
    /// The comments `task finish` posted on issues, one per issue (issue 430); absent in older
    /// records and until a post is accepted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issue_comments: Vec<IssueComment>,
    /// How each fix round ran (issue 430), in order; absent in older records, which recorded none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fix_runs: Vec<FixRun>,
    /// Every worker, fix-round and reviewer run, in order (issue 419); absent in older records,
    /// which kept only the latest run of each agent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<RunEntry>,
    /// Set when the task's should-fix round starts (`task resume --should-fix`, issue 510,
    /// decision 306): a task gets at most one. Absent in older records and until then.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub should_fix_round: bool,
    /// Set when the review rounds tolerated the task's first validated repeat with one more fix
    /// round (issue 647): a task gets at most one, so a later repeat stops it. Absent in older
    /// records and until then.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub repeat_tolerated: bool,
    /// How the loop armed the task's medium-risk PR, as the medium trial records it (issue 712):
    /// written when `task loop` arms it, dropped when the loop disarms it or is done with its
    /// merge (comment posted, merge commit no longer watched). A restarted loop rebuilds what it
    /// watches from it, and `task rm --merged` leaves the task alone while it is set. Absent for a PR the loop didn't arm (one armed by hand isn't counted) and
    /// in older records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub medium_armed: Option<crate::task::trial::Armed>,
    /// Every hold before review the task had (issue 727), in order: the last one is in effect
    /// while the task is `held` and not released. Absent in older records and for a task never
    /// held.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub holds: Vec<super::hold::Hold>,
    /// Set when the task continues an open PR's branch; absent in older records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continues: Option<PrBranch>,
    pub related: Vec<u32>,
    /// Things worth telling the user about how the task went (no commits, uncommitted changes,
    /// a missing `result.md`); never a secret.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// Every cloud sandbox the task created, in order, never rewritten except to stamp its
    /// removal (P7 (a), decision 265): what a retro sums for the task's sandbox hours. Absent in
    /// older records and for a task that never had a cloud sandbox.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sandboxes: Vec<SandboxLife>,
    /// The cloud create in flight, if any: at most one runs at a time. Absent once it returned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creating: Option<SandboxClaim>,
    /// Free-form; later stages attach here and M2b leaves it alone (decision 139).
    pub hooks: Value,
    pub sbxm_version: String,
    pub config_hash: String,
}

pub struct NewTask<'a> {
    pub kind: Kind,
    pub number: u32,
    pub repo: &'a str,
    pub title: &'a str,
    pub base: &'a str,
    pub branch: &'a str,
    pub config_hash: &'a str,
    /// The task id, for a kind (`Kind::Spec`) whose id isn't `<prefix>-<number>`; `None` for
    /// `Kind::Issue`/`Kind::Pr`, which derive it from `number`.
    pub id: Option<&'a str>,
}

impl Record {
    /// The task's own commits in `repo_git`: past the PR head it started from when it continues
    /// a PR (decision 169), else past its base branch.
    pub fn commits_ahead(&self, repo_git: &Path) -> Result<u32> {
        match &self.continues {
            Some(c) => super::repo::commits_since(repo_git, &c.base, &self.branch),
            None => super::repo::commits_ahead(repo_git, &self.base, &self.branch),
        }
    }

    /// The branch's tip when it has commits past where [`commits_ahead`](Self::commits_ahead)
    /// counts from, `None` when it has none: both from one git start (issue #444).
    pub fn tip_if_ahead(&self, repo_git: &Path) -> Result<Option<String>> {
        super::repo::tip_if_ahead(repo_git, &self.rewrite_start(), &self.branch)
    }

    /// The paths the task's own commits change: past the PR head it started from when it
    /// continues a PR, else past where it left its base branch.
    pub fn changed_paths(&self, repo_git: &Path) -> Result<Vec<String>> {
        match &self.continues {
            Some(c) => super::repo::changed_paths_since(repo_git, &c.base, &self.branch),
            None => super::repo::changed_paths(repo_git, &self.base, &self.branch),
        }
    }

    /// [`changed_paths`](Self::changed_paths) for `commit` (a full commit id) rather than for
    /// the branch's tip now.
    pub fn changed_paths_at(&self, repo_git: &Path, commit: &str) -> Result<Vec<String>> {
        super::repo::changed_paths_at(repo_git, &self.rewrite_start(), commit)
    }

    /// What `git bundle create` excludes in the worker's clone: the commit a continued PR's
    /// branch started from, else the base branch's remote ref.
    pub fn bundle_exclusion(&self) -> String {
        match &self.continues {
            Some(c) => format!("^{}", c.base),
            None => format!("^origin/{}", self.base),
        }
    }

    /// Where the reviewer's scope starts, as a git revision: the commit a continued PR's branch
    /// started from, else the base branch's remote ref.
    pub fn scope_base(&self) -> String {
        match &self.continues {
            Some(c) => c.base.clone(),
            None => format!("origin/{}", self.base),
        }
    }

    /// Where the agent's own commits start, as a revision `repo_git` itself can resolve (issue
    /// 244, [`super::rewrite::rebuild`]): the commit a continued PR's branch started from, else
    /// the base branch's own ref there (`repo_git` has no `origin/<base>`; that remote-tracking
    /// ref only exists in the worker's clone of it, which [`scope_base`](Self::scope_base) names
    /// instead). Always the same starting point `commits_ahead` and `changed_paths` use.
    pub fn rewrite_start(&self) -> String {
        match &self.continues {
            Some(c) => c.base.clone(),
            None => format!("refs/heads/{}", self.base),
        }
    }

    /// Records that the create of the cloud sandbox `name` is about to be asked for (decision
    /// 268): not ownership. [`add_sandbox`](Self::add_sandbox) (it returned) or
    /// [`create_failed`](Self::create_failed) (it returned an error) clears it.
    pub fn create_started(&mut self, name: &str, role: SandboxRole, now: u64) {
        self.creating = Some(SandboxClaim {
            name: name.to_owned(),
            role,
            since: format_timestamp(now),
        });
    }

    /// The started create returned an error: the task owns nothing of that name.
    pub fn create_failed(&mut self) {
        self.creating = None;
    }

    /// Appends the entry of a cloud sandbox whose create just returned success, not yet removed,
    /// which makes it the task's own (decision 268), and clears its started create.
    pub fn add_sandbox(
        &mut self,
        name: &str,
        role: SandboxRole,
        location: Location,
        now: u64,
        ttl_s: u64,
    ) {
        self.sandboxes.push(SandboxLife {
            name: name.to_owned(),
            role,
            location,
            created_at: format_timestamp(now),
            ttl_s,
            removed_at: None,
        });
        if self.creating.as_ref().is_some_and(|c| c.name == name) {
            self.creating = None;
        }
    }

    /// The name of the cloud sandbox whose create was started and never recorded as returned
    /// (decision 268). Only a task whose process is gone has one: a running create clears it
    /// itself once it returns.
    pub fn ambiguous_create(&self) -> Option<&str> {
        self.creating.as_ref().map(|c| c.name.as_str())
    }

    /// `--forget-ambiguous` (decision 268): drops the ambiguous create from the record, nothing
    /// in the cloud touched; `true` if there was one.
    pub fn forget_ambiguous(&mut self) -> bool {
        self.creating.take().is_some()
    }

    /// Whether the sandbox `name` has an entry not yet stamped removed: one of the task's own
    /// creates made it, and no removal has been recorded since.
    pub fn has_open_sandbox(&self, name: &str) -> bool {
        self.sandboxes
            .iter()
            .any(|s| s.name == name && s.removed_at.is_none())
    }

    /// Every cloud sandbox the task owns and hasn't removed (decision 268: an entry still open,
    /// whose create returned), each name once, in entry order. An ambiguous create is never one.
    pub fn open_sandboxes(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for entry in self.sandboxes.iter().filter(|s| s.removed_at.is_none()) {
            if !names.contains(&entry.name) {
                names.push(entry.name.clone());
            }
        }
        names
    }

    /// Stamps the removal of the sandbox `name`'s latest entry still open; `false` if it has
    /// none.
    pub fn sandbox_removed(&mut self, name: &str, now: u64) -> bool {
        match self
            .sandboxes
            .iter_mut()
            .rev()
            .find(|s| s.name == name && s.removed_at.is_none())
        {
            Some(entry) => {
                entry.removed_at = Some(format_timestamp(now));
                true
            }
            None => false,
        }
    }

    /// A task that has just been created: stage `prepared`, running.
    pub fn new(task: &NewTask, now: u64, process: Process) -> Self {
        Self {
            schema: SCHEMA,
            id: task
                .id
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{}-{}", task.kind.prefix(), task.number)),
            kind: task.kind,
            number: task.number,
            repo: task.repo.to_owned(),
            title: task.title.to_owned(),
            base: task.base.to_owned(),
            branch: task.branch.to_owned(),
            checkout: None,
            location: Location::Local,
            stage: Stage::Prepared,
            status: Status::Running,
            stages: vec![Stamp {
                stage: Stage::Prepared,
                at: format_timestamp(now),
            }],
            ended_at: None,
            process: Some(process),
            loop_owner: THIS_LOOP.get().cloned(),
            worker: None,
            reviewer: None,
            round: 0,
            fix_rounds: DEFAULT_FIX_ROUNDS,
            stopped: None,
            last_reviewed_commit: None,
            review: None,
            open_findings: None,
            gates: Vec::new(),
            gate_run: None,
            pr: None,
            issue_comments: Vec::new(),
            fix_runs: Vec::new(),
            runs: Vec::new(),
            should_fix_round: false,
            repeat_tolerated: false,
            medium_armed: None,
            holds: Vec::new(),
            continues: None,
            related: Vec::new(),
            notes: Vec::new(),
            sandboxes: Vec::new(),
            creating: None,
            hooks: if run_by_loop() {
                serde_json::json!({ crate::task::queue::LOOP_STARTED_HOOK: true })
            } else {
                Value::Object(serde_json::Map::new())
            },
            sbxm_version: env!("CARGO_PKG_VERSION").to_owned(),
            config_hash: task.config_hash.to_owned(),
        }
    }

    /// Enters the next stage (running, or `ok` for the last two). Refused, with nothing
    /// changed, unless the current stage is finished and the move is a legal one.
    pub fn advance(&mut self, stage: Stage, now: u64, process: Process) -> Result<()> {
        if !self.stage.next(self.kind).contains(&stage) {
            bail!(
                "task {} cannot go from {} to {}; see `sbxm task status`",
                self.id,
                self.stage.name(),
                stage.name()
            );
        }
        if !self.stage.done_for(stage).contains(&self.status) {
            bail!(
                "task {} is {} in stage {}, so it cannot move on; see `sbxm task status`",
                self.id,
                self.status.name(),
                self.stage.name()
            );
        }
        if stage == Stage::Gating {
            self.gate_run = None;
        }
        self.stage = stage;
        self.status = stage.statuses()[0];
        self.ended_at = None;
        self.stages.push(Stamp {
            stage,
            at: format_timestamp(now),
        });
        self.take(process);
        Ok(())
    }

    /// Starts the gates: after the worker or the fix round, or again after earlier gates passed or
    /// failed (the user changed something and wants them re-run). Refused while gates are running.
    pub fn begin_gating(&mut self, now: u64, process: Process) -> Result<()> {
        if self.stage != Stage::Gating {
            return self.advance(Stage::Gating, now, process);
        }
        if self.status == Status::Running {
            bail!(
                "task {} is already running its gates; wait for them, or see `sbxm task status`",
                self.id
            );
        }
        self.status = Status::Running;
        self.gate_run = None;
        self.ended_at = None;
        self.stages.push(Stamp {
            stage: Stage::Gating,
            at: format_timestamp(now),
        });
        self.take(process);
        Ok(())
    }

    /// Starts a review round: after the gates, after a review that failed, or again after a
    /// review that completed (a retry, or the confirmatory full review that follows a clean
    /// narrow one, spec §5.2, issue 117). Refused only while one is already running.
    pub fn begin_review(&mut self, now: u64, process: Process) -> Result<()> {
        if self.stage != Stage::Reviewing {
            return self.advance(Stage::Reviewing, now, process);
        }
        if self.status == Status::Running {
            bail!(
                "task {} is already running its review; wait for it, or see `sbxm task status`",
                self.id
            );
        }
        self.status = Status::Running;
        self.ended_at = None;
        self.stages.push(Stamp {
            stage: Stage::Reviewing,
            at: format_timestamp(now),
        });
        self.take(process);
        Ok(())
    }

    /// Starts the merge of the base into a task released from its hold before review (issue
    /// 727): `held` and running, owned by `process`. Refused for a task that isn't held, or whose
    /// merge is running already, with nothing changed.
    pub fn begin_merge(&mut self, now: u64, process: Process) -> Result<()> {
        if self.stage != Stage::Held {
            bail!(
                "task {} is {} in stage {}, so it has no hold to release; see `sbxm task status`",
                self.id,
                self.status.name(),
                self.stage.name()
            );
        }
        self.status = Status::Running;
        self.ended_at = None;
        self.stages.push(Stamp {
            stage: Stage::Held,
            at: format_timestamp(now),
        });
        self.take(process);
        Ok(())
    }

    /// Whether this is a PR task stuck where `task review --pr` starts its gates over (issue 379,
    /// decision 282): a preparation that failed, or gates or a review left `running`. Whether a
    /// `running` one's process is really gone is the caller's check (`check_can_review_pr`).
    pub fn restarts_pr_gating(&self) -> bool {
        self.kind == Kind::Pr
            && matches!(
                (self.stage, self.status),
                (Stage::Prepared, Status::Failed)
                    | (Stage::Gating | Stage::Reviewing, Status::Running)
            )
    }

    /// Starts a stuck PR task's gates over ([`Record::restarts_pr_gating`]), owned by `process`.
    /// Refused for any other task, with nothing changed.
    pub fn restart_pr_gating(&mut self, now: u64, process: Process) -> Result<()> {
        if !self.restarts_pr_gating() {
            bail!(
                "task {} is {} in stage {}, so its gates can't start over; see `sbxm task status`",
                self.id,
                self.status.name(),
                self.stage.name()
            );
        }
        self.stage = Stage::Gating;
        self.status = Status::Running;
        self.gate_run = None;
        self.ended_at = None;
        self.stages.push(Stamp {
            stage: Stage::Gating,
            at: format_timestamp(now),
        });
        self.take(process);
        Ok(())
    }

    /// Gates that were running but whose `sbxm` process is gone (a crash, Ctrl-C) never finished:
    /// restarts them in place, owned by `process`, so they stay `running` (never recorded as
    /// `gates-failed`, which would consume a fix round once #117 lands) and are re-runnable at
    /// once. Returns whether that happened.
    pub fn abandon_interrupted_gates(
        &mut self,
        now: u64,
        process: Process,
        probe: &dyn ProcessProbe,
    ) -> bool {
        if self.stage == Stage::Gating && self.is_interrupted(probe) {
            self.gate_run = None;
            self.ended_at = None;
            self.stages.push(Stamp {
                stage: Stage::Gating,
                at: format_timestamp(now),
            });
            self.take(process);
            return true;
        }
        false
    }

    /// Ends the current stage with `status`, which must belong to the stage, now:
    /// [`finish_at`](Self::finish_at) with the clock.
    pub fn finish(&mut self, status: Status) -> Result<()> {
        self.finish_at(status, crate::run::results::now())
    }

    /// Ends the current stage with `status`, which must belong to the stage; a `failed` one
    /// records `now` as the task's end (issue 492).
    pub fn finish_at(&mut self, status: Status, now: u64) -> Result<()> {
        if !self.stage.statuses().contains(&status) {
            bail!(
                "status {} doesn't belong to stage {} of task {}",
                status.name(),
                self.stage.name(),
                self.id
            );
        }
        self.status = status;
        self.ended_at = (status == Status::Failed).then(|| format_timestamp(now));
        Ok(())
    }

    /// Whether the `sbxm` process the record names is still the one running (its pid with the
    /// same start time, as [`Record::is_interrupted`] decides), whatever the status: a task
    /// between two stages is not `running`, but the process driving it is alive.
    pub fn process_alive(&self, probe: &dyn ProcessProbe) -> bool {
        self.process
            .as_ref()
            .is_some_and(|process| process.alive(probe))
    }

    /// Runs the current stage again (`task resume`, issue 118): a stage that failed, or was left
    /// `running` by a process that is gone, starts over (running, owned by `process`). Refused
    /// for any other status, with nothing changed.
    pub fn rerun(&mut self, now: u64, process: Process) -> Result<()> {
        if !matches!(self.status, Status::Failed | Status::Running) {
            bail!(
                "task {} is {} in stage {}, so that stage has nothing to run again; see `sbxm task status`",
                self.id,
                self.status.name(),
                self.stage.name()
            );
        }
        self.status = self.stage.statuses()[0];
        self.ended_at = None;
        self.stages.push(Stamp {
            stage: self.stage,
            at: format_timestamp(now),
        });
        self.take(process);
        Ok(())
    }

    /// Records `process` as the one working on the task. One that takes it from another
    /// records its own loop with it, or none for a command run by hand (decision 322); the
    /// process already recorded keeps the loop it recorded.
    fn take(&mut self, process: Process) {
        if self.process.as_ref() != Some(&process) {
            self.loop_owner = THIS_LOOP.get().cloned();
        }
        self.process = Some(process);
    }

    /// The process a task belongs to (decision 322, amending 294(1) and 310(4)): the loop it
    /// records when there is one, else the process working on it.
    pub fn owner(&self) -> Option<&Process> {
        self.loop_owner.as_ref().or(self.process.as_ref())
    }

    /// `running` whose process is gone (no pid, or the pid now belongs to another process).
    pub fn is_interrupted(&self, probe: &dyn ProcessProbe) -> bool {
        if self.status != Status::Running {
            return false;
        }
        match &self.process {
            None => true,
            Some(process) => probe
                .start_time(process.pid)
                .is_none_or(|started| format_timestamp(started) != process.started_at),
        }
    }
}

/// `issue-<n>` or `pr-<n>`, with a plain positive number, a `spec-<name>-<hash>` id built by
/// [`spec_id`], or a `fix-<n>-<head>` id built by [`fix_id`]: the only ids that may become a path.
pub fn is_valid_id(id: &str) -> bool {
    if let Some(digits) = id.strip_prefix("issue-").or_else(|| id.strip_prefix("pr-")) {
        return is_plain_number(digits);
    }
    if let Some(rest) = id.strip_prefix("fix-") {
        return rest.split_once('-').is_some_and(|(digits, head)| {
            is_plain_number(digits)
                && head.len() == FIX_ID_HEAD
                && head
                    .bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
        });
    }
    is_valid_spec_id(id)
}

fn is_plain_number(digits: &str) -> bool {
    !digits.starts_with('0') && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

/// How many hex digits of the PR head a [`fix_id`] keeps.
const FIX_ID_HEAD: usize = 12;

/// `fix-<pr>-<head>` for `task fix --pr <pr>` (issue 313): `head` is the first 12 hex digits of
/// the commit the fixed review covered, so a fix of the PR's next head is a task of its own and
/// never meets the folder of an earlier one, whose result may still be kept there. `None` when
/// `head` isn't a full commit id.
pub fn fix_id(pr: u32, head: &str) -> Option<String> {
    let head = head.to_ascii_lowercase();
    let full = head.len() == 40 && head.bytes().all(|b| b.is_ascii_hexdigit());
    (pr > 0 && full).then(|| format!("fix-{pr}-{}", &head[..FIX_ID_HEAD]))
}

/// `spec-<name>-<hash>`: `name` passes [`crate::project::validate_name`] and `hash` is exactly 6
/// lowercase hex digits. Checked structurally, not by re-deriving it from a file (there is none
/// to read here), so it rejects anything [`spec_id`] could not have built, including a `name`
/// that smuggles a path separator.
fn is_valid_spec_id(id: &str) -> bool {
    let Some(rest) = id.strip_prefix("spec-") else {
        return false;
    };
    let Some((name, hash)) = rest.rsplit_once('-') else {
        return false;
    };
    hash.len() == 6
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
        && crate::project::validate_name(name).is_ok()
}

/// The sanitized file name for a spec task's id: lowercased, every run of characters that are not
/// `[a-z0-9]` collapsed to one `-`, and leading/trailing `-` trimmed (so `"My Spec v2.md"`'s stem
/// `"My Spec v2"` becomes `"my-spec-v2"`).
fn sanitize_spec_name(stem: &str) -> String {
    let mut out = String::with_capacity(stem.len());
    for c in stem.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out.trim_start_matches('-').to_owned()
}

/// `spec-<name>-<hash>` for `task start --spec <file>` (decision 174(d), issue 142, spec section
/// 5.1 "source"): `name` is the sanitized file name (its extension dropped, then validated like a
/// project name) and `hash` is the first 6 hex digits of the SHA-256 of the file's canonical path,
/// so two files named alike never collide. Returns the id and the file's name (for the record's
/// title); the file must exist, so the path is canonicalized before anything else reads it.
pub fn spec_id(path: &Path) -> Result<(String, String)> {
    let canonical =
        fs::canonicalize(path).with_context(|| format!("cannot read {}", path.display()))?;
    spec_id_for_canonical(&canonical)
}

/// The bytes a canonical path is hashed as. The id they produce names a task folder and branch, so
/// this is an on-disk format and must not change with the Rust version (`OsStr::as_encoded_bytes`
/// may): the path's raw bytes on Unix, its UTF-16 code units as little-endian bytes on Windows.
/// Neither goes through a lossy text conversion, so two paths that differ only in units that
/// aren't valid text never share an id.
fn path_hash_bytes(path: &Path) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str()
            .encode_wide()
            .flat_map(u16::to_le_bytes)
            .collect()
    }
    #[cfg(not(any(unix, windows)))]
    {
        path.to_string_lossy().into_owned().into_bytes()
    }
}

/// The pure part of [`spec_id`]: no filesystem access, so the same canonical path always gives the
/// same id whether or not it exists. The hash covers [`path_hash_bytes`].
pub fn spec_id_for_canonical(canonical: &Path) -> Result<(String, String)> {
    let file_name = canonical
        .file_name()
        .and_then(|n| n.to_str())
        .with_context(|| format!("{} has no file name", canonical.display()))?
        .to_owned();
    let stem = Path::new(&file_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&file_name);
    let name = sanitize_spec_name(stem);
    crate::project::validate_name(&name).map_err(|e| {
        anyhow::anyhow!(
            "{}: its name sanitizes to {name:?}, which isn't a usable task id ({e:#})",
            canonical.display()
        )
    })?;
    let digest = Sha256::digest(path_hash_bytes(canonical));
    let id = format!(
        "spec-{name}-{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2]
    );
    Ok((id, file_name))
}

/// The start of every task sandbox's name.
const SANDBOX_STEM: &str = "sbxm-task-";

/// Task `id`'s sandbox for `role` (`claude`, `review-codex`): `sbxm-task-<id>-<role>`, capped at
/// 63 characters (issue 556). Made once, when the sandbox is created, and recorded: later commands
/// use the recorded name.
pub fn sandbox_name(id: &str, role: &str) -> String {
    crate::sandbox_name::capped(SANDBOX_STEM, id, &format!("-{role}"))
}

/// The role in `name` when it is one of task `id`'s sandbox names ([`sandbox_name`]): a
/// non-empty tail of `[a-z0-9-]`; `None` for any other name.
pub fn sandbox_role(name: &str, id: &str) -> Option<String> {
    let role = crate::sandbox_name::after_id(name, SANDBOX_STEM, id)?.strip_prefix('-')?;
    let plain = !role.is_empty()
        && role
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    plain.then(|| role.to_owned())
}

pub fn tasks_root(base: &Path) -> PathBuf {
    base.join(".sbxm").join("tasks")
}

pub fn task_dir(base: &Path, id: &str) -> PathBuf {
    tasks_root(base).join(id)
}

/// Writes `<dir>/task.json` through a temp file and a rename, creating `dir`.
pub fn write(dir: &Path, record: &Record) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let path = dir.join("task.json");
    let tmp = dir.join("task.json.tmp");
    let mut text = serde_json::to_string_pretty(record)?;
    text.push('\n');
    fs::write(&tmp, text).with_context(|| format!("cannot write {}", tmp.display()))?;
    fs::rename(&tmp, &path).with_context(|| format!("cannot write {}", path.display()))
}

/// Applies `change` to a copy of `record`, saves the copy, and only then makes it `record`: an
/// error leaves `record` as `task.json` still has it, so nothing read from it later trusts an
/// unsaved change (PR 322 round 2, M-1: ownership is a create that returned *and* its saved
/// lifetime entry, decision 268).
pub fn write_change(
    dir: &Path,
    record: &mut Record,
    change: impl FnOnce(&mut Record),
) -> Result<()> {
    let mut staged = record.clone();
    change(&mut staged);
    write(dir, &staged)?;
    *record = staged;
    Ok(())
}

pub fn read(path: &Path) -> Result<Record> {
    let text =
        fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    let value: Value = serde_json::from_str(&text).with_context(|| {
        format!(
            "{} isn't valid JSON; remove the task with `sbxm task rm`",
            path.display()
        )
    })?;
    let schema = value["schema"].as_u64().unwrap_or(0);
    if schema > u64::from(SCHEMA) {
        bail!(
            "{} has schema {schema}, newer than this sbxm understands ({SCHEMA}); upgrade sbxm",
            path.display()
        );
    }
    serde_json::from_value(value).with_context(|| {
        format!(
            "{} isn't a task record; remove the task with `sbxm task rm`",
            path.display()
        )
    })
}

/// Every task under `<base>/.sbxm/tasks/`, ordered by kind then number; a folder without a
/// `task.json` (a task that never got written) is skipped.
pub fn load_all(base: &Path) -> Result<Vec<Record>> {
    let mut records = Vec::new();
    for dir in task_folders(base)? {
        let path = dir.join("task.json");
        if path.is_file() {
            records.push(read(&path)?);
        }
    }
    sort(&mut records);
    Ok(records)
}

/// Every entry under `<base>/.sbxm/tasks/`, unread and unchecked: what [`load_all`] reads, for a
/// caller that must check each folder before reading anything in it (`task rm --merged`).
pub fn task_folders(base: &Path) -> Result<Vec<PathBuf>> {
    let root = tasks_root(base);
    let entries = match fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(e).with_context(|| format!("cannot read {}", root.display()));
        }
    };
    let mut folders = Vec::new();
    for entry in entries {
        folders.push(entry?.path());
    }
    Ok(folders)
}

/// [`load_all`]'s order: by kind, then number, then id.
pub fn sort(records: &mut [Record]) {
    records.sort_by(|a, b| {
        (a.kind.prefix(), a.number, &a.id).cmp(&(b.kind.prefix(), b.number, &b.id))
    });
}

/// The task branch's commits ahead of its base in the task's own `repo.git`; `None` while the
/// repo or the branch doesn't exist yet (or can't be read). Shared by `task_status` and `status`.
pub(crate) fn commits_ahead(base: &Path, record: &Record) -> Option<u32> {
    let repo_git = task_dir(base, &record.id).join("repo.git");
    if !repo_git.is_dir() {
        return None;
    }
    record.commits_ahead(&repo_git).ok()
}
