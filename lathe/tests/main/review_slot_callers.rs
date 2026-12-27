//! The review slot's two callers (issue 757, decision 371): `run_reviewer` (an issue or spec
//! task's review and every fix round's) and `review_pr` (`task review --pr N`) both wait for a
//! free slot of the reviewer's provider before the reviewer runs, and give it back on success and
//! on failure. A worker takes none.

use crate::common;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use common::task_fixture::{
    CLAUDE_DONE, CODEX_DONE, Fixture, Play, add_pr_head, ctx, ctx_with_host, fixture_with,
    issue_text, ok, play_reviewer, play_reviews, play_tasks, source, worked_task,
};
use lathe::github::fake::FakeGitHub;
use lathe::github::{PrInfo, PrState};
use lathe::task::gates::FakeHostRunner;
use lathe::task::pipeline::{self, Prepared, Tiers};
use lathe::task::record::{Process, ProcessProbe, Status};
use sbxm::backend::{ExecSpec, FakeBackend};
use sbxm::slot::{Gate, Holder, Registry, Stopped};

const A: u32 = 4_400_001;
const CLEAN: &str = "Must-fix findings: 0\n\nNothing found.\n";

/// This process started at 1000, the holder `A` at 2000; every other pid is gone.
struct Probe;

impl ProcessProbe for Probe {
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

fn config(reviewer: &str) -> Fixture {
    fixture_with(&format!(
        "[sandbox]\nprofile = \"default\"\n\n[gates]\nsandbox = [\"cargo test\"]\n\n\
         [reviewer]\nharness = \"{reviewer}\"\n"
    ))
}

fn slots(f: &Fixture, provider: &str) -> PathBuf {
    f.env
        .tmp
        .path()
        .join("local-data")
        .join("sbxm")
        .join(format!("review-slots-{provider}"))
}

fn slot_file(f: &Fixture, provider: &str) -> PathBuf {
    slots(f, provider).join("slot-1.json")
}

fn queue(f: &Fixture, provider: &str) -> Vec<String> {
    match std::fs::read_dir(slots(f, provider).join("queue")) {
        Ok(entries) => entries
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// Another live command holds `provider`'s one slot.
fn hold(f: &Fixture, provider: &str) {
    let holder = Holder {
        process: Process::new(A, 2000),
        token: "other".to_owned(),
        command: "sbxm task run --issue 7".to_owned(),
        task: Some("issue-7".to_owned()),
        since: "2026-12-16T10:00:00Z".to_owned(),
    };
    std::fs::create_dir_all(slots(f, provider)).unwrap();
    std::fs::write(
        slot_file(f, provider),
        serde_json::to_string(&holder).unwrap(),
    )
    .unwrap();
}

type OnSleep = Box<dyn Fn(usize) + Send + Sync>;

/// A gate that takes review slots over `f`'s folder; `on_sleep` runs at each wait.
fn gate(f: &Fixture, on_sleep: OnSleep) -> (Gate, Arc<AtomicUsize>) {
    let waits = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&waits);
    let gate = Gate {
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
        probe: Arc::new(Probe),
        sleep: Arc::new(move |_| {
            let n = seen.fetch_add(1, Ordering::SeqCst);
            assert!(n < 20, "waited too long");
            on_sleep(n);
        }),
        command: "sbxm under test".to_owned(),
        catch_ctrl_c: false,
        registry: Arc::new(Registry::default()),
        stop: None,
        review_stop: None,
    };
    (gate, waits)
}

fn with_gate<'a>(mut context: pipeline::Ctx<'a>, gate: Gate) -> pipeline::Ctx<'a> {
    context.disk = Box::leak(Box::new(sbxm::disk::Guard {
        slot: gate,
        ..Default::default()
    }));
    context
}

fn is_reviewer_run(spec: &ExecSpec, harness: &str) -> bool {
    spec.argv.iter().any(|a| a == harness)
}

/// What each reviewer run found at the provider's slot file: held by this process or not.
type Seen = Arc<Mutex<Vec<bool>>>;

/// A backend whose worker commits `a.txt`, whose reviewer (`harness`) writes `CLEAN`, and that
/// notes at each reviewer run whether `provider`'s slot file is held by this process.
fn backend(f: &Fixture, harness: &'static str, provider: &str, task: &str) -> (FakeBackend, Seen) {
    let worker = play_tasks(
        &f.env.base_dir(),
        "main",
        Play {
            commits: vec!["a.txt".into()],
            result_md: Some(b"done\n".to_vec()),
            bundle_bytes: None,
        },
    );
    let reviewer = if task == "pr-7" {
        None
    } else {
        Some(play_reviewer(
            &f.env.base_dir(),
            task,
            Some(CLEAN.to_owned()),
        ))
    };
    let pr_reviewer = play_reviews(&f.env.base_dir(), task, vec![CLEAN.to_owned()]);
    let file = slot_file(f, provider);
    let seen: Seen = Arc::default();
    let noted = Arc::clone(&seen);
    let backend = FakeBackend::with_secrets(&["anthropic", "openai"])
        .with_exec_output_matching("claude", ok(CLAUDE_DONE))
        .with_exec_output_matching("codex", ok(CODEX_DONE))
        .with_exec_hook(move |sandbox, spec| {
            if is_reviewer_run(spec, harness) && sandbox.contains("-review-") {
                let mine = std::fs::read_to_string(&file)
                    .ok()
                    .and_then(|text| serde_json::from_str::<Holder>(&text).ok())
                    .is_some_and(|h| h.process.pid == std::process::id());
                noted.lock().unwrap().push(mine);
            }
            worker(sandbox, spec);
            if let Some(reviewer) = &reviewer {
                reviewer(sandbox, spec);
            }
            pr_reviewer(sandbox, spec);
        });
    (backend, seen)
}

fn gated(f: &Fixture, backend: &FakeBackend) -> Prepared {
    let mut prepared = worked_task(f, backend);
    let github = FakeGitHub::default();
    let source = source(f);
    let context = ctx(f, &source, backend, &github);
    let gated =
        pipeline::run_gates(&context.env(), &mut prepared, "after-worker", Tiers::ALL).unwrap();
    assert!(gated.passed);
    prepared
}

fn round(
    f: &Fixture,
    backend: &FakeBackend,
    prepared: &mut Prepared,
    gate: Gate,
) -> anyhow::Result<pipeline::Reviewed> {
    let github = FakeGitHub::default();
    let source = source(f);
    let context = with_gate(ctx(f, &source, backend, &github), gate);
    pipeline::run_reviewer(&context.env(), prepared, 1)
}

#[test]
fn a_task_review_waits_for_its_providers_slot_then_runs_holding_it_and_gives_it_back() {
    let f = config("codex");
    let (backend, seen) = backend(&f, "codex", "openai", "issue-41");
    let mut prepared = gated(&f, &backend);
    hold(&f, "openai");
    let file = slot_file(&f, "openai");
    let (gate, waits) = gate(
        &f,
        Box::new(move |n| {
            if n == 1 {
                std::fs::remove_file(&file).unwrap();
            }
        }),
    );

    round(&f, &backend, &mut prepared, gate).unwrap();

    assert_eq!(waits.load(Ordering::SeqCst), 2);
    assert_eq!(*seen.lock().unwrap(), vec![true], "held while it ran");
    assert!(!slot_file(&f, "openai").exists(), "given back");
    assert!(queue(&f, "openai").is_empty());
}

#[test]
fn a_claude_review_does_not_wait_for_the_openai_slot() {
    let f = config("claude");
    let (backend, seen) = backend(&f, "claude", "anthropic", "issue-41");
    let mut prepared = gated(&f, &backend);
    hold(&f, "openai");
    let (gate, waits) = gate(&f, Box::new(|_| panic!("a claude review waited")));

    let reviewed = {
        // The claude reviewer writes its review the way codex does in `play_reviewer`.
        let clone = f.env.base_dir().join("tasks").join("issue-41-review");
        let dir = clone.join(".sbxm-task");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("review.md"), CLEAN).unwrap();
        round(&f, &backend, &mut prepared, gate)
    };

    reviewed.unwrap();
    assert_eq!(waits.load(Ordering::SeqCst), 0);
    assert_eq!(*seen.lock().unwrap(), vec![true]);
    assert!(
        slot_file(&f, "openai").exists(),
        "the other holder is untouched"
    );
}

#[test]
fn a_failed_review_gives_its_slot_back() {
    let f = config("codex");
    let (backend, _) = backend(&f, "codex", "openai", "issue-41");
    let mut prepared = gated(&f, &backend);
    let failing = backend.with_failing_exec_matching("codex");
    let (gate, _) = gate(&f, Box::new(|_| panic!("a free slot doesn't wait")));

    let result = round(&f, &failing, &mut prepared, gate);

    assert!(result.is_err());
    assert_eq!(prepared.record.status, Status::Failed);
    assert!(!slot_file(&f, "openai").exists(), "given back");
    assert!(queue(&f, "openai").is_empty());
}

#[test]
fn the_loops_stop_request_while_a_review_waits_stops_the_task_and_a_resume_waits_again() {
    let f = config("codex");
    let (backend, seen) = backend(&f, "codex", "openai", "issue-41");
    let mut prepared = gated(&f, &backend);
    hold(&f, "openai");

    // The stop comes on the first look: the ticket is given up.
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let (mut stopping, _) = gate(&f, Box::new(move |_| flag.store(true, Ordering::SeqCst)));
    let asked = Arc::clone(&stop);
    stopping.review_stop = Some(Arc::new(move || asked.load(Ordering::SeqCst)));
    let err = round(&f, &backend, &mut prepared, stopping).unwrap_err();
    assert!(err.is::<Stopped>(), "{err:#}");
    assert!(queue(&f, "openai").is_empty(), "the ticket is given up");
    assert!(seen.lock().unwrap().is_empty(), "no reviewer ran");

    // The resume (a new run of the round) waits again, and holds one slot, not two.
    let file = slot_file(&f, "openai");
    let (gate, waits) = gate(
        &f,
        Box::new(move |n| {
            if n == 0 {
                std::fs::remove_file(&file).unwrap();
            }
        }),
    );
    round(&f, &backend, &mut prepared, gate).unwrap();
    assert_eq!(waits.load(Ordering::SeqCst), 1);
    assert_eq!(*seen.lock().unwrap(), vec![true]);
    assert!(!slot_file(&f, "openai").exists());
    assert!(queue(&f, "openai").is_empty());
}

#[test]
fn a_worker_and_its_gates_take_no_review_slot_though_every_pool_is_full() {
    let f = config("codex");
    for provider in ["openai", "google", "anthropic"] {
        hold(&f, provider);
    }
    let (backend, _) = backend(&f, "codex", "openai", "issue-41");
    let (gate, waits) = gate(
        &f,
        Box::new(|_| panic!("a worker waited for a review slot")),
    );
    let github = FakeGitHub::default();
    let source = source(&f);
    let context = with_gate(ctx(&f, &source, &backend, &github), gate);

    let mut prepared = pipeline::prepare(&context, &issue_text(41)).unwrap();
    pipeline::run_worker(&context, &mut prepared).unwrap();
    let gated =
        pipeline::run_gates(&context.env(), &mut prepared, "after-worker", Tiers::ALL).unwrap();

    assert!(gated.passed);
    assert_eq!(waits.load(Ordering::SeqCst), 0);
}

fn pr() -> PrInfo {
    PrInfo {
        number: 7,
        head_ref: "feature-x".into(),
        head_oid: "0000000000000000000000000000000000000000".into(),
        is_cross_repository: false,
        head_repo: String::new(),
        state: PrState::Open,
        title: "Add the x feature".into(),
        body: "Adds x.\n\nFixes #4".into(),
        closing_issues: vec![4],
        base_moved: false,
    }
}

#[test]
fn a_pr_review_waits_for_its_providers_slot_then_runs_holding_it_and_gives_it_back() {
    let f = config("codex");
    let github = FakeGitHub::default()
        .with_pr(pr())
        .with_issue_text(issue_text(4));
    let (backend, seen) = backend(&f, "codex", "openai", "pr-7");
    add_pr_head(&f, 7);
    let source = source(&f);
    let mut prepared = pipeline::prepare_pr(&ctx(&f, &source, &backend, &github), &pr()).unwrap();
    hold(&f, "openai");
    let file = slot_file(&f, "openai");
    let (gate, waits) = gate(
        &f,
        Box::new(move |n| {
            if n == 0 {
                std::fs::remove_file(&file).unwrap();
            }
        }),
    );
    let host = FakeHostRunner::default();
    let context = with_gate(ctx_with_host(&f, &source, &backend, &github, &host), gate);

    pipeline::review_pr(&context.env(), &github, &mut prepared, false).unwrap();

    assert_eq!(waits.load(Ordering::SeqCst), 1);
    assert_eq!(*seen.lock().unwrap(), vec![true], "held while it ran");
    assert!(!slot_file(&f, "openai").exists(), "given back");
    assert!(queue(&f, "openai").is_empty());
}
