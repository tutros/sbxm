//! Issue 732, review M-1 (decision 373): a task the loop started, owned by a loop child that is
//! gone, is finished by hand through the real `task finish`. The hand command takes the task
//! (its loop owner goes), and the record keeps the start mark and has no claim mark, so the
//! loop's conflict resolve still takes its PR. (The queued spec is in
//! `tests/task_loop_started_mark_spec.rs`: it sets git's config for the whole process.)

use crate::common;

use std::cell::RefCell;
use std::fs;
use std::io::Write;
use std::time::Duration;

use anyhow::{Result, anyhow};
use common::task_fixture::{
    CLAUDE_DONE, Fixture, Play, Probe, backend, fixture, ok, play, worked_task,
};
use lathe::commands::task_loop::{self, Env, Options, Steps};
use lathe::github::fake::FakeGitHub;
use lathe::github::{Mergeable, PrInfo, PrState};
use lathe::task::finish::finish;
use lathe::task::queue::{LOOP_HOOK, LOOP_STARTED_HOOK, loop_prs, pr_number};
use lathe::task::record::{self, Process, Record, Stage, Status};
use serde_json::Value;

const REPO: &str = "o/r";

/// Issue 41 started in the loop's own process, worked and reviewed to `ready`, then left as a
/// killed loop child leaves it: owned by child 88 of loop 77, both gone.
fn left_by_a_dead_loop_child(f: &Fixture) {
    let b = backend()
        .with_exec_output_matching("claude", ok(CLAUDE_DONE))
        .with_exec_hook(play(
            &f.env.base_dir().join("tasks").join("issue-41"),
            "main",
            "issue-41",
            Play {
                commits: vec!["a.txt".to_owned()],
                result_md: Some(b"done\n".to_vec()),
                bundle_bytes: None,
            },
        ));
    let mut prepared = {
        let _step = record::loop_step();
        worked_task(f, &b)
    };
    let p = || Process::new(1, 0);
    let r = &mut prepared.record;
    r.begin_gating(1, p()).unwrap();
    r.finish(Status::Passed).unwrap();
    r.begin_review(2, p()).unwrap();
    r.finish(Status::Completed).unwrap();
    r.advance(Stage::Ready, 3, p()).unwrap();
    r.process = Some(Process::new(88, 5));
    r.loop_owner = Some(Process::new(77, 5));
    record::write(&prepared.meta, &prepared.record).unwrap();
    fs::write(
        prepared.meta.join("review.md"),
        "Reviewer: codex (default)\n\nMust-fix findings: 0\n\nNothing found.\n",
    )
    .unwrap();
}

fn saved(f: &Fixture, id: &str) -> Record {
    record::read(&record::task_dir(&f.env.base_dir(), id).join("task.json")).unwrap()
}

/// Cases 1 and 6, through `finish`: the hand finish takes the task and keeps only the start mark.
fn hand_finished(f: &Fixture) -> u32 {
    left_by_a_dead_loop_child(f);
    let before = saved(f, "issue-41");
    assert_eq!(before.loop_owner, Some(Process::new(77, 5)));
    assert_eq!(
        before.hooks.get(LOOP_STARTED_HOOK),
        Some(&Value::Bool(true))
    );

    assert!(!record::run_by_loop());
    let done = finish(
        &f.env.base_dir(),
        "issue-41",
        &FakeGitHub::default(),
        &Probe,
    )
    .unwrap();

    let after = saved(f, "issue-41");
    assert_eq!(after.stage, Stage::Finished);
    assert_eq!(after.loop_owner, None, "the hand command took the task");
    assert_eq!(after.hooks.get(LOOP_STARTED_HOOK), Some(&Value::Bool(true)));
    assert!(after.hooks.get(LOOP_HOOK).is_none(), "{:?}", after.hooks);
    let prs = loop_prs(&f.env.base_dir(), REPO).unwrap();
    assert_eq!(prs.len(), 1, "{prs:?}");
    pr_number(&done.url).unwrap()
}

#[test]
fn a_loop_started_task_finished_by_hand_after_its_child_died_keeps_only_the_start_mark() {
    let f = fixture();

    hand_finished(&f);
}

/// Plays only `task fix --pr N`, recording the PRs it is asked to resolve.
struct Fixes(RefCell<Vec<u32>>);

impl Steps for Fixes {
    fn run(&self, issue: u32, _: &mut dyn Write, _: &mut dyn Write) -> Result<()> {
        Err(anyhow!("unexpected run of {issue}"))
    }
    fn resume(&self, issue: u32, _: &mut dyn Write, _: &mut dyn Write) -> Result<()> {
        Err(anyhow!("unexpected resume of {issue}"))
    }
    fn finish(&self, issue: u32, _: &mut dyn Write, _: &mut dyn Write) -> Result<()> {
        Err(anyhow!("unexpected finish of {issue}"))
    }
    fn file_findings(&self, _: u32, _: &mut dyn Write, _: &mut dyn Write) -> Result<()> {
        Ok(())
    }
    fn fix_pr(&self, pr: u32, _: &mut dyn Write, _: &mut dyn Write) -> Result<()> {
        self.0.borrow_mut().push(pr);
        Ok(())
    }
    fn fix_check(&self, pr: u32, run: u64, _: &mut dyn Write, _: &mut dyn Write) -> Result<()> {
        Err(anyhow!("unexpected log-fix of PR #{pr} from run {run}"))
    }
    fn rm_merged(&self, _: &mut dyn Write, _: &mut dyn Write) -> Result<()> {
        Ok(())
    }
    fn room(&self) -> Result<()> {
        Ok(())
    }
}

/// Acceptance 2 of the issue: after the hand finish, the loop's resolve takes the PR when GitHub
/// reports it `CONFLICTING`.
#[test]
fn the_loops_conflict_resolve_takes_the_pr_of_a_task_it_started_and_a_hand_finish_ended() {
    let f = fixture();
    let number = hand_finished(&f);
    let repo_root = f.env.tmp.path().join("repo");
    fs::create_dir_all(&repo_root).unwrap();
    fs::write(
        repo_root.join("sbxm-task.toml"),
        "[sandbox]\nprofile = \"default\"\n\n[gates]\nsandbox = []\n",
    )
    .unwrap();
    let head = "0123456789abcdef0123456789abcdef01234567";
    let gh = FakeGitHub::default()
        .with_user("me")
        .with_default_branch("main")
        .with_branch_head("main", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        .with_pr(PrInfo {
            number,
            head_ref: "issue-41".into(),
            head_oid: head.into(),
            is_cross_repository: false,
            head_repo: String::new(),
            state: PrState::Open,
            title: "t".into(),
            body: String::new(),
            closing_issues: Vec::new(),
            base_moved: false,
        })
        .with_mergeable(number, Mergeable::Conflicting)
        .with_open_issues(Vec::new());
    let steps = Fixes(RefCell::default());
    let sleeps = std::cell::Cell::new(0usize);
    let now = || 1_793_613_600u64;
    let sleep = |_: Duration| sleeps.set(sleeps.get() + 1);
    let stop = || sleeps.get() > 0;
    let env = Env {
        now: &now,
        sleep: &sleep,
        stop_requested: &stop,
    };
    let (mut out, mut warn) = (Vec::new(), Vec::new());

    task_loop::run(
        &f.env.config_dir(),
        &Options {
            repo_root,
            issues: Vec::new(),
            cap: None,
            repo: Some(REPO.into()),
            wait: false,
        },
        &steps,
        &gh,
        &Probe,
        &env,
        &mut out,
        &mut warn,
    )
    .unwrap();

    assert_eq!(
        *steps.0.borrow(),
        [number],
        "{}",
        String::from_utf8_lossy(&warn)
    );
}
