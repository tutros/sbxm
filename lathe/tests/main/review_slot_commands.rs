//! The review slot through the commands (issue 757, review of the first build): `task run` and
//! `task resume` with the provider's slot held, free, or the loop's stop asked.

use crate::common;

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use common::task_fixture::{
    CLAUDE_DONE, CODEX_DONE, Fixture, Play, Probe, fixture_with, issue_text, ok, open_issue,
    play_reviews, play_tasks, source,
};
use lathe::commands::task_resume;
use lathe::commands::task_run::{Options, run};
use lathe::github::fake::FakeGitHub;
use lathe::task::gates::FakeHostRunner;
use lathe::task::record::{self, Process, ProcessProbe, Stage, Status};
use lathe::task::repo::Identity;
use sbxm::backend::{ExecSpec, FakeBackend};
use sbxm::disk::Guard;
use sbxm::slot::{Gate, Holder, Registry, Stopped};

const A: u32 = 4_500_001;
const CLEAN: &str = "Must-fix findings: 0\n\nNothing found.\n";

/// This process started at 1000, the holder `A` at 2000; every other pid is gone.
struct Alive;

impl ProcessProbe for Alive {
    fn start_time(&self, pid: u32) -> Option<u64> {
        if pid == std::process::id() {
            Some(1000)
        } else if pid == A {
            Some(2000)
        } else {
            None
        }
    }
}

pub(crate) fn config() -> Fixture {
    fixture_with(
        "[sandbox]\nprofile = \"default\"\n\n[gates]\nsandbox = [\"cargo test\"]\n\n\
         [reviewer]\nharness = \"codex\"\n",
    )
}

fn pool(f: &Fixture) -> PathBuf {
    f.env
        .tmp
        .path()
        .join("local-data")
        .join("sbxm")
        .join("review-slots-openai")
}

fn slot_file(f: &Fixture) -> PathBuf {
    pool(f).join("slot-1.json")
}

fn tickets(f: &Fixture) -> usize {
    std::fs::read_dir(pool(f).join("queue")).map_or(0, |entries| entries.count())
}

pub(crate) fn hold(f: &Fixture) {
    let holder = Holder {
        process: Process::new(A, 2000),
        token: "other".to_owned(),
        command: "sbxm task run --issue 7".to_owned(),
        task: Some("issue-7".to_owned()),
        since: "2026-12-16T10:00:00Z".to_owned(),
    };
    std::fs::create_dir_all(pool(f)).unwrap();
    std::fs::write(slot_file(f), serde_json::to_string(&holder).unwrap()).unwrap();
}

/// A gate that takes review slots; `on_sleep` runs at each wait, given how many came before.
pub(crate) fn gate(f: &Fixture, on_sleep: impl Fn(usize) + Send + Sync + 'static) -> Gate {
    let waits = Arc::new(AtomicUsize::new(0));
    Gate {
        dir: Some(
            f.env
                .tmp
                .path()
                .join("local-data")
                .join("sbxm")
                .join("slots"),
        ),
        no_wait: false,
        review_slots: true,
        probe: Arc::new(Alive),
        sleep: Arc::new(move |_| {
            let n = waits.fetch_add(1, Ordering::SeqCst);
            assert!(n < 20, "waited too long");
            on_sleep(n);
        }),
        command: "sbxm under test".to_owned(),
        catch_ctrl_c: false,
        registry: Arc::new(Registry::default()),
        stop: None,
        review_stop: None,
    }
}

pub(crate) fn guard(gate: Gate) -> Guard {
    Guard {
        slot: gate,
        ..Default::default()
    }
}

/// The worker commits `a.txt`, the reviewer writes `CLEAN`; `also` runs at every headless run.
pub(crate) fn backend(
    f: &Fixture,
    also: impl Fn(&str, &ExecSpec) + Send + Sync + 'static,
) -> FakeBackend {
    let worker = play_tasks(
        &f.env.base_dir(),
        "main",
        Play {
            commits: vec!["a.txt".into()],
            result_md: Some(b"done\n".to_vec()),
            bundle_bytes: None,
        },
    );
    let reviewer = play_reviews(&f.env.base_dir(), "issue-41", vec![CLEAN.to_owned()]);
    FakeBackend::with_secrets(&["anthropic", "openai"])
        .with_exec_output_matching("claude", ok(CLAUDE_DONE))
        .with_exec_output_matching("codex", ok(CODEX_DONE))
        .with_exec_hook(move |sandbox, spec| {
            also(sandbox, spec);
            worker(sandbox, spec);
            reviewer(sandbox, spec);
        })
}

fn count(backend: &FakeBackend, needle: &str) -> usize {
    backend
        .execs()
        .iter()
        .filter(|(_, spec)| spec.argv.iter().any(|a| a.contains(needle)))
        .count()
}

fn github() -> FakeGitHub {
    FakeGitHub::default()
        .with_default_branch("main")
        .with_issue_text(issue_text(41))
        .with_open_issues(vec![open_issue(41, &["should-fix"], "")])
}

pub(crate) fn task_run(f: &Fixture, backend: &FakeBackend, disk: Guard) -> anyhow::Result<()> {
    run(
        f.env.dirs(),
        &Options {
            repo_root: f.env.tmp.path().join("target-repo"),
            issue: 41,
            worker_harness: None,
            worker_model: None,
            reviewer_harness: None,
            reviewer_model: None,
            time_limit: None,
            reviewer_time_limit: None,
            profile: None,
            base: None,
            repo: Some("o/r".into()),
            clone_source: Some(source(f)),
            identity: Some(Identity {
                name: "Dev".into(),
                email: "dev@example.com".into(),
            }),
            disk,
            location: None,
        },
        None,
        backend,
        &github(),
        &Probe,
        &FakeHostRunner::default(),
        &mut Vec::new(),
        &mut Vec::new(),
    )
}

fn resume(f: &Fixture, backend: &FakeBackend, disk: Guard) -> anyhow::Result<()> {
    task_resume::run(
        f.env.dirs(),
        &task_resume::Options {
            repo_root: f.env.tmp.path().join("target-repo"),
            target: task_resume::Target::Issue(41),
            rounds: None,
            should_fix: false,
            disk,
            identity: None,
            forget_ambiguous: false,
        },
        backend,
        &github(),
        &Probe,
        &FakeHostRunner::default(),
        &mut Vec::new(),
        &mut Vec::new(),
    )
}

fn stage(f: &Fixture) -> (Stage, Status) {
    let task =
        record::read(&record::task_dir(&f.env.base_dir(), "issue-41").join("task.json")).unwrap();
    (task.stage, task.status)
}

#[test]
fn a_stop_asked_while_the_worker_runs_still_lets_a_review_with_a_free_slot_reach_ready() {
    let f = config();
    let stop_file = f.env.tmp.path().join("task-loop.stop");
    let written = stop_file.clone();
    // The loop's stop arrives during the worker's run.
    let b = backend(&f, move |_, spec| {
        if spec.argv.iter().any(|a| a == "claude") {
            std::fs::write(&written, "").unwrap();
        }
    });
    let gate = gate(&f, |_| panic!("a free slot doesn't wait")).review_stopped_by_file(stop_file);

    task_run(&f, &b, guard(gate)).unwrap();

    assert!(
        std::fs::symlink_metadata(f.env.tmp.path().join("task-loop.stop")).is_ok(),
        "the stop was asked"
    );
    assert_eq!(stage(&f), (Stage::Ready, Status::Ok));
    assert_eq!(count(&b, "codex"), 1);
    assert!(!slot_file(&f).exists());
}

#[test]
fn a_review_refused_by_no_wait_names_the_resume_and_following_it_does_not_rerun_the_worker() {
    let f = config();
    hold(&f);
    let b = backend(&f, |_, _| {});
    let mut gate = gate(&f, |_| panic!("--no-wait waited"));
    gate.no_wait = true;

    let err = format!("{:#}", task_run(&f, &b, guard(gate)).unwrap_err());

    assert!(err.contains("held by sbxm task run --issue 7"), "{err}");
    assert!(err.contains("`sbxm task resume --issue 41`"), "{err}");
    assert_eq!(stage(&f), (Stage::Reviewing, Status::Failed));
    assert_eq!(count(&b, "claude"), 1, "the worker ran once");

    // The holder ends; the suggested command goes on from the saved task.
    std::fs::remove_file(slot_file(&f)).unwrap();
    resume(&f, &b, guard(gate_free(&f))).unwrap();

    assert_eq!(stage(&f), (Stage::Ready, Status::Ok));
    assert_eq!(count(&b, "claude"), 1, "no second worker");
    assert_eq!(count(&b, "codex"), 1);
}

fn gate_free(f: &Fixture) -> Gate {
    gate(f, |_| panic!("a free slot doesn't wait"))
}

#[test]
fn a_task_stopped_while_its_review_waits_is_resumed_through_task_resume_and_waits_again() {
    let f = config();
    hold(&f);
    let b = backend(&f, |_, _| {});
    // The stop comes at the first look.
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let mut stopping = gate(&f, move |_| flag.store(true, Ordering::SeqCst));
    let asked = Arc::clone(&stop);
    stopping.review_stop = Some(Arc::new(move || asked.load(Ordering::SeqCst)));

    let err = task_run(&f, &b, guard(stopping)).unwrap_err();

    assert!(err.is::<Stopped>(), "{err:#}");
    assert_eq!(tickets(&f), 0, "the ticket is given up");
    assert_eq!(stage(&f), (Stage::Reviewing, Status::Failed));
    assert_eq!(count(&b, "codex"), 0, "no reviewer ran");

    // `task resume` reloads the saved task, queues once, and runs the reviewer after release.
    let file = slot_file(&f);
    let queued = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&queued);
    let pool_dir = pool(&f);
    let waiting = gate(&f, move |n| {
        let waiting = std::fs::read_dir(pool_dir.join("queue")).map_or(0, |e| e.count());
        seen.lock().unwrap().push(waiting);
        if n == 1 {
            std::fs::remove_file(&file).unwrap();
        }
    });
    resume(&f, &b, guard(waiting)).unwrap();

    assert_eq!(*queued.lock().unwrap(), vec![1, 1], "queued exactly once");
    assert_eq!(count(&b, "codex"), 1, "the reviewer ran once");
    assert_eq!(stage(&f), (Stage::Ready, Status::Ok));
    assert!(!slot_file(&f).exists());
    assert_eq!(tickets(&f), 0);
}

#[test]
fn a_stop_during_a_review_wait_says_the_task_is_saved_and_how_to_resume_it() {
    let f = config();
    hold(&f);
    let b = backend(&f, |_, _| {});
    let mut stopping = gate(&f, |_| {});
    stopping.review_stop = Some(Arc::new(|| true));

    let err = task_run(&f, &b, guard(stopping)).unwrap_err();

    let text = format!("{err:#}");
    assert!(err.is::<Stopped>(), "{text}");
    assert!(text.contains("the task is saved"), "{text}");
    assert!(text.contains("`sbxm task resume --issue 41`"), "{text}");
    assert!(!text.contains("nothing was created"), "{text}");
}
