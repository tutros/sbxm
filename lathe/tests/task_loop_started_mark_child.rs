//! Issue 732 (decision 373), case 1: a task a child of `task loop` starts is marked, and a hand
//! command keeps the mark. This binary is such a child: it sets the loop for the whole process, as
//! `main` does from the loop's environment variable.

use lathe::task::queue::{LOOP_HOOK, LOOP_STARTED_HOOK, opened_by_loop};
use lathe::task::record::{self, Kind, NewTask, Process, Record};

const START: u64 = 1_793_613_600;

#[test]
fn a_task_a_loop_child_starts_is_marked_and_counts_as_the_loops() {
    record::started_by_loop(Process::new(77, START));

    let mut rec = Record::new(
        &NewTask {
            kind: Kind::Issue,
            number: 3,
            repo: "o/r",
            title: "Fix 3",
            base: "main",
            branch: "sbxm/issue-3",
            config_hash: "h",
            id: None,
        },
        START,
        Process::new(88, START),
    );

    assert_eq!(rec.hooks[LOOP_STARTED_HOOK], true);
    assert!(rec.hooks.get(LOOP_HOOK).is_none());
    assert!(opened_by_loop(&rec));
    rec.process = None;
    assert!(opened_by_loop(&rec));
}
