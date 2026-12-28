//! Issue 732, review M-1 (decision 373): the start mark through the real start commands, in each
//! mode, and through a hand takeover. A task the loop starts in its own process (an issue task, a
//! queued spec job, a cloud task) is marked in the record it writes first; a hand resume that
//! takes the task keeps the mark, so the loop still counts its PR.

use crate::common;

use common::cloud_task::{CLEAN, cloud_backend, spec, task_record, task_run};
use common::task_fixture::{
    CLAUDE_DONE, CODEX_DONE, Fixture, Play, ctx, fixture_with, issue_text, ok, play_reviews,
    play_tasks, source,
};
use lathe::github::fake::FakeGitHub;
use lathe::task::finish::finish;
use lathe::task::pipeline::{self, Prepared, TaskEnv};
use lathe::task::queue::{LOOP_HOOK, LOOP_STARTED_HOOK, loop_prs, pr_number};
use lathe::task::record::{self, Process, ProcessProbe, Record, Stage, Status};
use lathe::task::resume;
use sbxm::backend::{FakeBackend, Location};
use serde_json::Value;

const TOML: &str = "[sandbox]\nprofile = \"default\"\n\n[gates]\nsandbox = [\"cargo test\"]\n\n\
                    [reviewer]\nharness = \"codex\"\n";

fn started(rec: &Record) -> bool {
    rec.hooks.get(LOOP_STARTED_HOOK) == Some(&Value::Bool(true))
}

fn saved(f: &Fixture, id: &str) -> Record {
    record::read(&record::task_dir(&f.env.base_dir(), id).join("task.json")).unwrap()
}

fn backend(f: &Fixture) -> FakeBackend {
    let worker = play_tasks(
        &f.env.base_dir(),
        "main",
        Play {
            commits: vec!["a.txt".into()],
            result_md: Some(b"done\n".to_vec()),
            bundle_bytes: None,
        },
    );
    let reviewer = play_reviews(&f.env.base_dir(), "issue-41", vec![CLEAN_REVIEW.to_owned()]);
    FakeBackend::with_secrets(&["anthropic", "openai"])
        .with_exec_output_matching("claude", ok(CLAUDE_DONE))
        .with_exec_output_matching("codex", ok(CODEX_DONE))
        .with_exec_hook(move |sandbox, spec| {
            worker(sandbox, spec);
            reviewer(sandbox, spec);
        })
}

const CLEAN_REVIEW: &str = "Must-fix findings: 0\n\nNothing found.\n";

struct Gone;

impl ProcessProbe for Gone {
    fn start_time(&self, _pid: u32) -> Option<u64> {
        None
    }
}

/// Cases 1 and 6: an issue task the loop starts, cut off before its worker, is resumed by hand;
/// the saved record keeps the start mark, never gets the claim mark, and its PR is the loop's.
#[test]
fn a_loop_started_issue_task_resumed_by_hand_keeps_the_mark_and_its_pr_counts() {
    let f = fixture_with(TOML);
    let backend = backend(&f);
    let github = FakeGitHub::default();
    let source = source(&f);
    let mut prepared = {
        let _step = record::loop_step();
        pipeline::prepare(&ctx(&f, &source, &backend, &github), &issue_text(41)).unwrap()
    };
    assert!(started(&saved(&f, "issue-41")), "marked when first written");
    // Left as a killed loop child leaves it: owned by child 88 of loop 77, both gone, saved to
    // disk and read back, as a later hand command reads it.
    prepared.record.status = Status::Failed;
    prepared.record.process = Some(Process::new(88, 5));
    prepared.record.loop_owner = Some(Process::new(77, 5));
    record::write(&prepared.meta, &prepared.record).unwrap();
    let saved_owner = saved(&f, "issue-41");
    assert_eq!(saved_owner.loop_owner, Some(Process::new(77, 5)));
    assert!(started(&saved_owner), "{:?}", saved_owner.hooks);
    drop(prepared);
    let mut prepared = Prepared::open(&f.env.base_dir(), "issue-41").unwrap();

    // The hand command: outside the loop's step, it takes the task over (`Record::take`).
    assert!(!record::run_by_loop());
    let host: &'static lathe::task::gates::FakeHostRunner = Box::leak(Box::default());
    let env = TaskEnv {
        progress: &pipeline::quiet,
        config_dir: Box::leak(Box::new(f.env.dirs().clone())),
        config: &f.config,
        backend: &backend,
        probe: &Gone,
        host,
        sleep: &std::thread::sleep,
        scoped_secrets: &[],
        disk: Box::leak(Box::default()),
        identity: None,
        clone_source: None,
        hold: None,
    };
    resume::resume(&env, &mut prepared, None).unwrap();

    let mut rec = saved(&f, "issue-41");
    assert_eq!(rec.stage, Stage::Ready);
    assert!(started(&rec), "{:?}", rec.hooks);
    assert!(rec.hooks.get(LOOP_HOOK).is_none(), "{:?}", rec.hooks);
    assert_eq!(rec.loop_owner, None, "taken by hand");
    // Finished by hand through the real finish: the PR is still the loop's.
    let done = finish(&f.env.base_dir(), "issue-41", &FakeGitHub::default(), &Gone).unwrap();
    rec = saved(&f, "issue-41");
    assert_eq!(rec.stage, Stage::Finished);
    assert!(started(&rec), "{:?}", rec.hooks);
    assert!(rec.hooks.get(LOOP_HOOK).is_none(), "{:?}", rec.hooks);
    let prs = loop_prs(&f.env.base_dir(), "o/r").unwrap();
    assert_eq!(prs.len(), 1, "{prs:?}");
    assert_eq!(prs[0].number, pr_number(&done.url));
}

/// Case 2: a queued spec job run in the loop's own process (`cloud_slots` unset) is marked.
#[test]
fn a_spec_task_started_in_the_loops_own_process_is_marked() {
    let f = fixture_with(TOML);
    let backend = backend(&f);
    let github = FakeGitHub::default();
    let source = source(&f);
    let (spec_path, id) = spec(&f);
    {
        let _step = record::loop_step();
        pipeline::prepare_spec(&ctx(&f, &source, &backend, &github), &spec_path).unwrap();
    }

    let rec = saved(&f, &id);

    assert!(started(&rec), "{:?}", rec.hooks);
    assert!(rec.hooks.get(LOOP_HOOK).is_none());
}

/// Case 3: a cloud task, run through `task run --spec` in the loop's step, is marked before the
/// loop claims it.
#[test]
fn a_cloud_task_the_loop_starts_is_marked() {
    let f = fixture_with(TOML);
    let (spec_path, id) = spec(&f);
    let backend = cloud_backend(&f.env.tmp.path().join("cloud-fs"), &id, &[CLEAN]);
    let ran = {
        let _step = record::loop_step();
        task_run(&f, spec_path, Some(Location::Cloud), &backend)
    };
    assert!(ran.result.is_ok(), "{:?}\n{}", ran.result, ran.warn);

    let rec = task_record(&f, &id);

    assert_eq!(rec.location, Location::Cloud);
    assert!(started(&rec), "{:?}", rec.hooks);
    assert!(rec.hooks.get(LOOP_HOOK).is_none());
}

/// The contrast: the same cloud start by hand leaves no mark.
#[test]
fn a_cloud_task_started_by_hand_is_not_marked() {
    let f = fixture_with(TOML);
    let (spec_path, id) = spec(&f);
    let backend = cloud_backend(&f.env.tmp.path().join("cloud-fs"), &id, &[CLEAN]);
    let ran = task_run(&f, spec_path, Some(Location::Cloud), &backend);
    assert!(ran.result.is_ok(), "{:?}\n{}", ran.result, ran.warn);

    assert!(!started(&task_record(&f, &id)));
}
