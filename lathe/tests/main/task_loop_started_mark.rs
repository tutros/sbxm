//! Issue 732 (decision 373): a task the loop started carries `LOOP_STARTED_HOOK` from its first
//! write, so its PR counts as the loop's even when a hand `task resume` or `task finish` took it
//! on. A task started by hand never has it. The child case (`SBXM_LOOP_PROCESS` set for the whole
//! process) is in `tests/task_loop_started_mark_child.rs`.

use crate::common;

use std::fs;
use std::path::Path;

use common::Env as TestEnv;
use lathe::run::results::format_timestamp;
use lathe::status::looping;
use lathe::status::tasks;
use lathe::task::queue::{
    LOOP_HOOK, LOOP_STARTED_HOOK, lock_path, loop_finished_prs, loop_prs, opened_by_loop,
};
use lathe::task::record::{
    self, Kind, NewTask, Process, ProcessProbe, Record, Stage, Stamp, Status,
};
use serde_json::{Value, json};

const REPO: &str = "o/r";
const START: u64 = 1_793_613_600;
const LOOP_START: u64 = START - 1_000;

fn new_record(number: u32) -> Record {
    Record::new(
        &NewTask {
            kind: Kind::Issue,
            number,
            repo: REPO,
            title: "Fix",
            base: "main",
            branch: "b",
            config_hash: "h",
            id: None,
        },
        START,
        Process::new(1, START),
    )
}

fn marked(rec: &Record, key: &str) -> bool {
    rec.hooks.get(key) == Some(&Value::Bool(true))
}

fn with_pr(mut rec: Record) -> Record {
    rec.stage = Stage::Finished;
    rec.status = Status::Ok;
    rec.process = None;
    rec.pr = Some(format!(
        "https://github.com/{REPO}/pull/{}",
        100 + rec.number
    ));
    rec
}

fn save(base: &Path, rec: &Record) {
    record::write(&record::task_dir(base, &rec.id), rec).unwrap();
}

/// Case 2 and 3: the loop's in-process step marks the record it creates, wherever it runs.
#[test]
fn a_task_created_in_the_loops_own_process_is_marked_at_start() {
    let _step = record::loop_step();

    let rec = new_record(1);

    assert!(marked(&rec, LOOP_STARTED_HOOK), "{:?}", rec.hooks);
    assert!(!marked(&rec, LOOP_HOOK), "{:?}", rec.hooks);
}

#[test]
fn a_task_loop_started_and_finished_by_hand_counts_as_the_loops_pr() {
    let env = TestEnv::new();
    let base = env.base_dir();
    let rec = {
        let _step = record::loop_step();
        with_pr(new_record(1))
    };
    save(&base, &rec);

    // A hand `task resume` / `task finish` takes the record and leaves its hooks alone.
    let mut again = record::read(&record::task_dir(&base, "issue-1").join("task.json")).unwrap();
    again.process = Some(Process::new(9, START));
    save(&base, &again);

    assert!(opened_by_loop(&again));
    let prs = loop_prs(&base, REPO).unwrap();
    assert_eq!(prs.len(), 1, "{prs:?}");
    assert_eq!(prs[0].number, Some(101));
    assert_eq!(loop_finished_prs(&base, REPO).unwrap().len(), 1);
}

/// Case 4: started by hand, finished by hand.
#[test]
fn a_task_started_by_hand_is_not_marked_and_its_pr_is_not_the_loops() {
    let env = TestEnv::new();
    let base = env.base_dir();
    let rec = with_pr(new_record(2));
    save(&base, &rec);

    assert!(!marked(&rec, LOOP_STARTED_HOOK));
    assert!(!opened_by_loop(&rec));
    assert!(loop_prs(&base, REPO).unwrap().is_empty());
    assert!(loop_finished_prs(&base, REPO).unwrap().is_empty());
}

/// Case 5: taken by the loop later, `claim` sets `LOOP_HOOK`, as today.
#[test]
fn a_hand_started_task_the_loop_claims_counts_through_the_claim_hook() {
    let env = TestEnv::new();
    let base = env.base_dir();
    let mut rec = with_pr(new_record(3));
    rec.hooks[LOOP_HOOK] = Value::Bool(true);
    save(&base, &rec);

    assert!(!marked(&rec, LOOP_STARTED_HOOK));
    assert!(opened_by_loop(&rec));
    assert_eq!(loop_prs(&base, REPO).unwrap().len(), 1);
}

/// Case 6: the hook is part of the written record, so a restart reads it back.
#[test]
fn the_start_mark_survives_a_write_and_read() {
    let env = TestEnv::new();
    let base = env.base_dir();
    let rec = {
        let _step = record::loop_step();
        new_record(4)
    };
    save(&base, &rec);

    let read = record::read(&record::task_dir(&base, "issue-4").join("task.json")).unwrap();

    assert!(marked(&read, LOOP_STARTED_HOOK));
}

/// Case 7: a task that continues an open PR is not the loop's own PR, but a finished one counts.
#[test]
fn a_continuing_loop_task_is_not_opened_by_the_loop_but_is_finished_by_it() {
    let env = TestEnv::new();
    let base = env.base_dir();
    let mut rec = {
        let _step = record::loop_step();
        with_pr(new_record(5))
    };
    rec.continues = Some(record::PrBranch {
        pr: 40,
        branch: "b".into(),
        base: "abc".into(),
    });
    save(&base, &rec);

    assert!(!opened_by_loop(&rec));
    assert!(loop_prs(&base, REPO).unwrap().is_empty());
    assert_eq!(loop_finished_prs(&base, REPO).unwrap().len(), 1);
}

struct Probe(Option<u64>);

impl ProcessProbe for Probe {
    fn start_time(&self, _pid: u32) -> Option<u64> {
        self.0
    }
}

/// Case 8, parked: only the claim hook parks a task at `ready`.
#[test]
fn a_task_with_only_the_start_mark_is_not_parked() {
    let env = TestEnv::new();
    let base = env.base_dir();
    let mut started = new_record(6);
    started.stage = Stage::Ready;
    started.status = Status::Ok;
    started.process = None;
    started.hooks = json!({ LOOP_STARTED_HOOK: true });
    let mut claimed = new_record(7);
    claimed.stage = Stage::Ready;
    claimed.status = Status::Ok;
    claimed.process = None;
    claimed.hooks = json!({ LOOP_HOOK: true });
    save(&base, &started);
    save(&base, &claimed);

    let rows = tasks::rows(&base, &Probe(None)).unwrap();

    let parked = |id: &str| rows.iter().find(|r| r.id == id).unwrap().parked.is_some();
    assert!(parked("issue-7"), "the claimed task is parked");
    assert!(!parked("issue-6"), "the started task is not");
}

/// Case 8, done: the loop's done list counts only the claim hook.
#[test]
fn the_loops_done_list_ignores_the_start_mark() {
    let env = TestEnv::new();
    let base = env.base_dir();
    let lock = lock_path(&base);
    fs::create_dir_all(lock.parent().unwrap()).unwrap();
    let process = Process::new(1, LOOP_START);
    fs::write(&lock, serde_json::to_string(&process).unwrap()).unwrap();
    let finish = |mut rec: Record, hook: &str| {
        rec.stages.push(Stamp {
            stage: Stage::Finished,
            at: format_timestamp(START - 10),
        });
        rec.hooks = json!({ hook: true });
        with_pr(rec)
    };
    save(&base, &finish(new_record(8), LOOP_STARTED_HOOK));
    save(&base, &finish(new_record(9), LOOP_HOOK));

    let work = looping::work(&base, &process, &Probe(Some(LOOP_START))).unwrap();

    assert_eq!(work.done, ["issue-9"]);
}

/// Case 9: a record from before the change has neither hook and reads as today.
#[test]
fn a_record_without_either_hook_is_not_counted() {
    let env = TestEnv::new();
    let base = env.base_dir();
    let mut rec = with_pr(new_record(10));
    rec.hooks = json!({});
    save(&base, &rec);

    assert!(!opened_by_loop(&rec));
    assert!(loop_finished_prs(&base, REPO).unwrap().is_empty());
}
