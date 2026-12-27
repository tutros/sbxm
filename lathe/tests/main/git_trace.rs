//! Issue 468: a test that rebuilds a template runs in a child process with git's trace
//! (`GIT_TRACE2_EVENT`) going to a file of its own, and its failure ends with the trace's last
//! lines (`common::git_trace`). One test per boundary case.

use crate::common;
use std::path::Path;

use common::git_trace;

use common::git_trace::run_traced;

/// Runs a git call through sbxm, then fails or not: the child of the two tests below.
fn clone_through_sbxm(force_failure: bool) {
    let root = tempfile::tempdir().unwrap();
    let origin = common::git_origin(root.path());
    if force_failure {
        // A symlink among the source's objects: `git clone --local` refuses to copy it.
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            root.path().join("nowhere"),
            origin.join("objects").join("info").join("forced-failure"),
        )
        .unwrap();
    }
    let dest = root.path().join("checkout");

    lathe::task::repo::clean_checkout(&origin, "main", &dest).unwrap();
}

#[cfg(unix)]
#[test]
fn a_forced_clone_failure_fails_with_the_traces_last_lines() {
    if git_trace::in_traced_run() {
        clone_through_sbxm(true);
        return;
    }

    let failure = run_traced("git_trace::a_forced_clone_failure_fails_with_the_traces_last_lines")
        .expect_err("the forced clone failure fails");

    assert!(failure.contains("refusing to clone"), "{failure}");
    let (_, trace) = failure
        .split_once("the last lines of git's trace")
        .expect(&failure);
    assert!(trace.contains(r#""event":"start""#), "{trace}");
    assert!(trace.contains("clone"), "{trace}");
    assert!(!trace.contains("no trace written"), "{trace}");
}

#[test]
fn a_passing_traced_run_prints_no_trace() {
    if git_trace::in_traced_run() {
        clone_through_sbxm(false);
        return;
    }

    assert_eq!(
        run_traced("git_trace::a_passing_traced_run_prints_no_trace"),
        Ok(())
    );
}

#[test]
fn a_traced_run_gets_a_trace_file_of_its_own() {
    if git_trace::in_traced_run() {
        let trace = std::env::var_os("GIT_TRACE2_EVENT").expect("set for the child");
        assert!(Path::new(&trace).is_absolute(), "{trace:?}");
        clone_through_sbxm(false);
        assert!(Path::new(&trace).is_file(), "{trace:?}");
        return;
    }

    assert_eq!(
        run_traced("git_trace::a_traced_run_gets_a_trace_file_of_its_own"),
        Ok(())
    );
}
