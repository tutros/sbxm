//! Issue 792 (decision 374): a job that failed in its checkout step is a runner fault, never the
//! branch's. The loop re-runs its failed jobs (at most every 30 minutes, 4 attempts in all) and
//! never starts a log-fix for it nor pauses on `main`; only a run whose every failed job failed
//! at the checkout counts. After the 4th attempt it says so once and leaves the PR unarmed.

use crate::common;

use std::cell::{Cell, RefCell};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, anyhow};
use common::Env as TestEnv;
use common::task_fixture::{Probe, issue_text, ready_open_issue};
use sbxm::commands::task_loop::{self, Env, Options, Steps};
use sbxm::github::fake::{FakeGitHub, GhCall};
use sbxm::github::gh::{GhBackend, GhRunner};
use sbxm::github::{FailedJob, GitHubBackend, PrInfo, PrState, RunStatus, WorkflowRun};
use sbxm::task::loop_pause::{self, State};
use sbxm::task::record::{self, Kind, NewTask, Process, Record, ReviewResult, Stage, Status};
use sbxm::task::risk::Level;

const REPO: &str = "o/r";
const READY: &str = "ready-for-worker";
const START: u64 = 1_793_613_600;
const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const OTHER: &str = "2222222222222222222222222222222222222222";
const MAIN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const MERGE_1: &str = "cccccccccccccccccccccccccccccccccccccccc";
const GAVE_UP: &str = "checkout keeps failing: GitHub may be down";
const HALF_HOUR: u64 = 30 * 60;

type AfterRun<'a> = Box<dyn Fn(u32, &FakeGitHub) + 'a>;

/// Plays `task run` and `task finish` (a clean low-risk review of [`HEAD`]); a log-fix is recorded.
struct Script<'a> {
    base: PathBuf,
    gh: &'a FakeGitHub,
    calls: RefCell<Vec<String>>,
    clock: Cell<u64>,
    after_run: AfterRun<'a>,
    secs: u64,
}

impl<'a> Script<'a> {
    fn new(base: &Path, gh: &'a FakeGitHub) -> Self {
        Self {
            base: base.to_owned(),
            gh,
            calls: RefCell::default(),
            clock: Cell::new(START),
            after_run: Box::new(|_, _| {}),
            secs: 300,
        }
    }
}

fn write_task(base: &Path, number: u32, commit: &str) -> (PathBuf, Record) {
    let id = format!("issue-{number}");
    let dir = record::task_dir(base, &id);
    let mut rec = Record::new(
        &NewTask {
            kind: Kind::Issue,
            number,
            repo: REPO,
            title: &format!("Fix {number}"),
            base: "main",
            branch: &format!("sbxm/{id}"),
            config_hash: "h",
            id: None,
        },
        START,
        Process::new(1, 0),
    );
    rec.stage = Stage::Ready;
    rec.status = Status::Ok;
    rec.review = Some(ReviewResult {
        round: 1,
        commit: Some(commit.to_owned()),
        must_fix: 0,
        risk: Level::Low,
        not_run: Some(Vec::new()),
        ..ReviewResult::default()
    });
    record::write(&dir, &rec).unwrap();
    (dir, rec)
}

impl Steps for Script<'_> {
    fn run(&self, issue: u32, _out: &mut dyn Write, _warn: &mut dyn Write) -> Result<()> {
        self.calls.borrow_mut().push(format!("run {issue}"));
        self.clock.set(self.clock.get() + self.secs);
        write_task(&self.base, issue, HEAD);
        (self.after_run)(issue, self.gh);
        Ok(())
    }
    fn resume(&self, issue: u32, _: &mut dyn Write, _: &mut dyn Write) -> Result<()> {
        Err(anyhow!("unexpected resume of {issue}"))
    }
    fn finish(&self, issue: u32, _: &mut dyn Write, _: &mut dyn Write) -> Result<()> {
        let dir = record::task_dir(&self.base, &format!("issue-{issue}"));
        let mut rec = record::read(&dir.join("task.json")).unwrap();
        rec.stage = Stage::Finished;
        rec.pr = Some(format!("https://github.com/{REPO}/pull/{}", 100 + issue));
        record::write(&dir, &rec).unwrap();
        Ok(())
    }
    fn file_findings(&self, _: u32, _: &mut dyn Write, _: &mut dyn Write) -> Result<()> {
        Ok(())
    }
    fn fix_pr(&self, pr: u32, _: &mut dyn Write, _: &mut dyn Write) -> Result<()> {
        Err(anyhow!("unexpected resolve of PR #{pr}"))
    }
    fn fix_check(&self, pr: u32, run: u64, _: &mut dyn Write, _: &mut dyn Write) -> Result<()> {
        self.calls.borrow_mut().push(format!("log-fix {pr} {run}"));
        Err(anyhow!("no log-fix in this script"))
    }
    fn rm_merged(&self, _: &mut dyn Write, _: &mut dyn Write) -> Result<()> {
        Ok(())
    }
    fn room(&self) -> Result<()> {
        Ok(())
    }
}

struct Fixture {
    env: TestEnv,
    repo_root: PathBuf,
}

fn fixture() -> Fixture {
    let env = TestEnv::new();
    let repo_root = env.tmp.path().join("repo");
    fs::create_dir_all(&repo_root).unwrap();
    fs::write(
        repo_root.join("sbxm-task.toml"),
        "[sandbox]\nprofile = \"default\"\n\n[gates]\nsandbox = []\n",
    )
    .unwrap();
    Fixture { env, repo_root }
}

impl Fixture {
    fn base(&self) -> PathBuf {
        self.env.base_dir()
    }

    fn log_text(&self) -> String {
        fs::read_to_string(
            self.base()
                .join(".sbxm/loop-logs/2026-11-02-100000-loop.md"),
        )
        .unwrap_or_default()
    }

    /// A task of issue `issue` a loop finished into PR `100 + issue`.
    fn loop_pr(&self, issue: u32) {
        let (dir, mut rec) = write_task(&self.base(), issue, OTHER);
        rec.stage = Stage::Finished;
        rec.pr = Some(format!("https://github.com/{REPO}/pull/{}", 100 + issue));
        rec.hooks = serde_json::json!({ task_loop::LOOP_HOOK: true });
        record::write(&dir, &rec).unwrap();
    }
}

fn pr(number: u32, head: &str) -> PrInfo {
    PrInfo {
        number,
        head_ref: format!("b{number}"),
        head_oid: head.into(),
        is_cross_repository: false,
        head_repo: String::new(),
        state: PrState::Open,
        title: "t".into(),
        body: String::new(),
        closing_issues: Vec::new(),
        base_moved: false,
    }
}

fn run(id: u64, attempt: u32, status: RunStatus) -> WorkflowRun {
    WorkflowRun {
        id,
        workflow: "ci".into(),
        attempt,
        status,
        url: format!("https://github.com/o/r/actions/runs/{id}"),
        actor: "alice".into(),
    }
}

fn at_checkout(job: &str) -> FailedJob {
    FailedJob {
        job: job.into(),
        step: Some("Run actions/checkout@v4".into()),
    }
}

fn at_tests(job: &str) -> FailedJob {
    FailedJob {
        job: job.into(),
        step: Some("Run cargo test".into()),
    }
}

fn github(issues: &[u32], prs: &[u32]) -> FakeGitHub {
    let mut gh = FakeGitHub::default()
        .with_user("me")
        .with_default_branch("main")
        .with_branch_head("main", MAIN);
    let mut open = Vec::new();
    for &n in issues {
        gh = gh.with_issue_text(issue_text(n)).with_pr(pr(100 + n, HEAD));
        open.push(ready_open_issue(n, &[READY, "size:S"], ""));
    }
    for &n in prs {
        gh = gh.with_pr(pr(n, OTHER));
    }
    gh.with_open_issues(open)
}

struct Ran {
    out: String,
    warn: String,
}

fn run_loop(f: &Fixture, script: &Script, gh: &FakeGitHub) -> Ran {
    let sleeps = Cell::new(0usize);
    let now = || script.clock.get();
    let sleep = |d: Duration| {
        sleeps.set(sleeps.get() + 1);
        script.clock.set(script.clock.get() + d.as_secs());
    };
    let stop = || sleeps.get() > 0;
    let env = Env {
        now: &now,
        sleep: &sleep,
        stop_requested: &stop,
    };
    let (mut out, mut warn) = (Vec::new(), Vec::new());
    let opts = Options {
        repo_root: f.repo_root.clone(),
        issues: Vec::new(),
        cap: None,
        repo: Some(REPO.into()),
        wait: false,
    };
    task_loop::run(
        &f.env.config_dir(),
        &opts,
        script,
        gh,
        &Probe,
        &env,
        &mut out,
        &mut warn,
    )
    .unwrap();
    Ran {
        out: String::from_utf8(out).unwrap(),
        warn: String::from_utf8(warn).unwrap(),
    }
}

fn reruns(gh: &FakeGitHub) -> Vec<u64> {
    gh.calls()
        .into_iter()
        .filter_map(|c| match c {
            GhCall::RunRerunFailed(_, id) => Some(id),
            _ => None,
        })
        .collect()
}

fn disarms(gh: &FakeGitHub) -> Vec<u32> {
    gh.calls()
        .into_iter()
        .filter_map(|c| match c {
            GhCall::PrDisarmAutoMerge(_, n) => Some(n),
            _ => None,
        })
        .collect()
}

fn arms(gh: &FakeGitHub) -> Vec<u32> {
    gh.calls()
        .into_iter()
        .filter_map(|c| match c {
            GhCall::PrArmAutoMerge(_, n, _) => Some(n),
            _ => None,
        })
        .collect()
}

fn no_log_fix(script: &Script) {
    let calls = script.calls.borrow();
    assert!(
        !calls.iter().any(|c| c.starts_with("log-fix")),
        "a log-fix was started: {calls:?}"
    );
}

// --- A loop PR's runs ---

#[test]
fn a_checkout_failure_on_the_first_attempt_is_re_run_and_starts_no_log_fix() {
    let f = fixture();
    f.loop_pr(1);
    let gh = github(&[3], &[101])
        .with_runs(OTHER, vec![run(7, 1, RunStatus::Failed)])
        .with_run_steps(7, vec![at_checkout("pester")]);
    let script = Script::new(&f.base(), &gh);

    let ran = run_loop(&f, &script, &gh);

    assert_eq!(reruns(&gh), [7], "{}", ran.out);
    no_log_fix(&script);
    assert!(disarms(&gh).is_empty());
}

#[test]
fn a_checkout_failure_on_the_second_attempt_is_not_a_second_failure() {
    let f = fixture();
    f.loop_pr(1);
    let gh = github(&[3], &[101])
        .with_auto_merge(101)
        .with_runs(OTHER, vec![run(7, 2, RunStatus::Failed)])
        .with_run_steps(7, vec![at_checkout("pester")]);
    let script = Script::new(&f.base(), &gh);

    let ran = run_loop(&f, &script, &gh);

    no_log_fix(&script);
    assert!(disarms(&gh).is_empty(), "{}", ran.out);
    assert!(
        !ran.out.contains("awaits you: its ci failed again"),
        "{}",
        ran.out
    );
}

#[test]
fn after_the_last_attempt_no_log_fix_one_message_the_pr_disarmed() {
    let f = fixture();
    f.loop_pr(1);
    let gh = github(&[3], &[101])
        .with_auto_merge(101)
        .with_runs(OTHER, vec![run(7, 4, RunStatus::Failed)])
        .with_run_steps(7, vec![at_checkout("pester")]);
    let script = Script::new(&f.base(), &gh);

    let ran = run_loop(&f, &script, &gh);

    assert!(reruns(&gh).is_empty(), "{}", ran.out);
    no_log_fix(&script);
    assert_eq!(disarms(&gh), [101], "{}", ran.out);
    assert_eq!(ran.out.matches(GAVE_UP).count(), 1, "{}", ran.out);
    let log = f.log_text();
    assert_eq!(
        log.lines().filter(|l| l.contains("#101")).count(),
        1,
        "{log}"
    );
    assert!(log.contains(GAVE_UP), "{log}");
}

#[test]
fn after_the_last_attempt_the_pr_is_not_armed_again() {
    let f = fixture();
    f.loop_pr(1);
    let gh = github(&[3], &[101])
        .with_runs(OTHER, vec![run(7, 4, RunStatus::Failed)])
        .with_run_steps(7, vec![at_checkout("pester")]);
    let script = Script::new(&f.base(), &gh);

    run_loop(&f, &script, &gh);

    assert!(!arms(&gh).contains(&101));
}

#[test]
fn a_test_failure_is_unchanged_one_re_run_then_the_log_fix() {
    let f = fixture();
    f.loop_pr(1);
    let gh = github(&[3], &[101])
        .with_runs(
            OTHER,
            vec![run(7, 1, RunStatus::Failed), run(8, 2, RunStatus::Failed)],
        )
        .with_run_steps(7, vec![at_tests("pester")])
        .with_run_steps(8, vec![at_tests("pester")]);
    let script = Script::new(&f.base(), &gh);

    run_loop(&f, &script, &gh);

    assert_eq!(reruns(&gh), [7]);
    assert!(
        script.calls.borrow().iter().any(|c| c == "log-fix 101 8"),
        "{:?}",
        script.calls.borrow()
    );
}

#[test]
fn a_mixed_run_takes_the_normal_path() {
    let f = fixture();
    f.loop_pr(1);
    let gh = github(&[3], &[101])
        .with_runs(OTHER, vec![run(8, 2, RunStatus::Failed)])
        .with_run_steps(8, vec![at_checkout("lint"), at_tests("pester")]);
    let script = Script::new(&f.base(), &gh);

    run_loop(&f, &script, &gh);

    assert!(reruns(&gh).is_empty());
    assert!(script.calls.borrow().iter().any(|c| c == "log-fix 101 8"));
}

#[test]
fn a_job_list_that_cannot_be_read_is_read_again_and_starts_no_fix() {
    let f = fixture();
    f.loop_pr(1);
    let gh = github(&[3], &[101])
        .with_runs(OTHER, vec![run(8, 2, RunStatus::Failed)])
        .with_run_steps_failure("gh is down");
    let script = Script::new(&f.base(), &gh);

    let ran = run_loop(&f, &script, &gh);

    no_log_fix(&script);
    assert!(reruns(&gh).is_empty());
    assert!(ran.warn.contains("gh is down"), "{}", ran.warn);
}

#[test]
fn attempts_two_and_three_are_re_run_half_an_hour_apart_and_not_sooner() {
    let f = fixture();
    f.loop_pr(1);
    let gh = github(&[3, 4, 5, 6, 7, 8, 9, 10], &[101])
        .with_runs(OTHER, vec![run(7, 1, RunStatus::Failed)])
        .with_run_steps(7, vec![at_checkout("pester")]);
    let counts = RefCell::new(Vec::new());
    let mut script = Script::new(&f.base(), &gh);
    // Each task takes ten minutes; after each, the re-run attempt has failed again.
    script.secs = HALF_HOUR / 3;
    script.after_run = Box::new(|_, gh| {
        counts.borrow_mut().push(reruns(gh).len());
        let mut runs = gh.commit_runs(REPO, OTHER).unwrap();
        runs[0].status = RunStatus::Failed;
        gh.set_runs(OTHER, runs);
    });

    run_loop(&f, &script, &gh);

    no_log_fix(&script);
    assert_eq!(reruns(&gh), [7, 7, 7], "3 re-runs make 4 attempts");
    // The count after each task: it rises only 3 tasks (30 minutes) after it last rose.
    let counts = counts.borrow();
    let rises: Vec<usize> = (1..counts.len())
        .filter(|&i| counts[i] > counts[i - 1])
        .collect();
    assert_eq!(rises.len(), 2, "{counts:?}");
    assert!(rises[1] - rises[0] >= 3, "{counts:?}");
}

// --- `main` ---

#[test]
fn a_checkout_failure_on_mains_tip_is_re_run_and_never_pauses() {
    let f = fixture();
    let gh = github(&[3], &[])
        .with_runs(MAIN, vec![run(9, 1, RunStatus::Failed)])
        .with_run_steps(9, vec![at_checkout("pester")]);
    let script = Script::new(&f.base(), &gh);

    run_loop(&f, &script, &gh);

    assert_eq!(reruns(&gh), [9]);
    assert!(loop_pause::read(&f.base()) == State::None);
}

#[test]
fn a_checkout_failure_on_mains_tip_after_a_re_run_does_not_pause() {
    let f = fixture();
    let gh = github(&[3], &[])
        .with_runs(MAIN, vec![run(9, 2, RunStatus::Failed)])
        .with_run_steps(9, vec![at_checkout("pester")]);
    let script = Script::new(&f.base(), &gh);

    let ran = run_loop(&f, &script, &gh);

    assert!(loop_pause::read(&f.base()) == State::None, "{}", ran.out);
    assert_eq!(arms(&gh), [103], "{}", ran.out);
}

#[test]
fn after_the_last_attempt_mains_tip_says_it_once_and_never_pauses() {
    let f = fixture();
    let gh = github(&[3], &[])
        .with_runs(MAIN, vec![run(9, 4, RunStatus::Failed)])
        .with_run_steps(9, vec![at_checkout("pester")]);
    let script = Script::new(&f.base(), &gh);

    let ran = run_loop(&f, &script, &gh);

    assert!(loop_pause::read(&f.base()) == State::None, "{}", ran.out);
    assert_eq!(ran.out.matches(GAVE_UP).count(), 1, "{}", ran.out);
    assert!(reruns(&gh).is_empty());
    assert_eq!(arms(&gh), [103]);
}

#[test]
fn a_merge_commit_with_a_checkout_failure_after_the_last_attempt_does_not_pause() {
    let f = fixture();
    let gh = github(&[1, 2, 3], &[]);
    let mut script = Script::new(&f.base(), &gh);
    script.after_run = Box::new(|issue, gh| {
        if issue == 2 {
            gh.set_merged(101, MERGE_1);
            gh.set_runs(MERGE_1, vec![run(11, 4, RunStatus::Failed)]);
            gh.set_run_steps(11, vec![at_checkout("pester")]);
        }
    });

    let ran = run_loop(&f, &script, &gh);

    assert!(loop_pause::read(&f.base()) == State::None, "{}", ran.out);
}

#[test]
fn a_test_failure_on_mains_tip_pauses_as_before() {
    let f = fixture();
    let gh = github(&[3], &[])
        .with_runs(MAIN, vec![run(9, 2, RunStatus::Failed)])
        .with_run_steps(9, vec![at_tests("pester")]);
    let script = Script::new(&f.base(), &gh);

    run_loop(&f, &script, &gh);

    assert!(matches!(loop_pause::read(&f.base()), State::Set(_)));
}

#[test]
fn a_mixed_run_on_mains_tip_pauses_as_before() {
    let f = fixture();
    let gh = github(&[3], &[])
        .with_runs(MAIN, vec![run(9, 2, RunStatus::Failed)])
        .with_run_steps(9, vec![at_checkout("lint"), at_tests("pester")]);
    let script = Script::new(&f.base(), &gh);

    run_loop(&f, &script, &gh);

    assert!(matches!(loop_pause::read(&f.base()), State::Set(_)));
}

// --- `gh` ---

struct Scripted(&'static str);

impl GhRunner for Scripted {
    fn run(&self, _args: &[String], _stdin: Option<&str>) -> Result<String> {
        Ok(self.0.to_owned())
    }
}

#[test]
fn gh_names_the_step_each_failed_job_failed_in() {
    let json = r#"{"jobs":[
      {"name":"pester","status":"completed","conclusion":"failure","steps":[
        {"name":"Set up job","status":"completed","conclusion":"success"},
        {"name":"Run actions/checkout@v4","status":"completed","conclusion":"failure"},
        {"name":"Run tests","status":"completed","conclusion":"skipped"}]},
      {"name":"lint","status":"completed","conclusion":"failure","steps":[
        {"name":"Run actions/checkout@v4","status":"completed","conclusion":"success"},
        {"name":"Run clippy","status":"completed","conclusion":"failure"}]},
      {"name":"ok","status":"completed","conclusion":"success","steps":[]}]}"#;
    let gh = GhBackend::with_runner(Box::new(Scripted(json)));

    let jobs = gh.run_failed_steps(REPO, 7).unwrap();

    assert_eq!(jobs.len(), 2);
    assert!(jobs[0].failed_at_checkout());
    assert_eq!(jobs[1].step.as_deref(), Some("Run clippy"));
    assert!(!jobs[1].failed_at_checkout());
}
