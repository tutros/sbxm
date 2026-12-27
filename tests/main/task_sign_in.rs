//! Issue 445: `sbx`'s sign-in is checked before each task's first sandbox (`task run`, each
//! target of a list), and a lapsed one stops cleanly, naming `sbx login` and the command that goes
//! on. A harness's own sign-in lapsing (a recorded message such as "OAuth session expired") is
//! reported as a sign-in failure with its fix, and the task stays resumable. Driven through
//! `commands::task_run::run_list`, as `tests/task_run_list.rs` does.

use crate::common;

use sbxm::backend::FakeBackend;

/// What the real backend's `list` fails with once signed out (the issue's real check, `sbx`
/// v0.46.0, stdin closed).
const SIGNED_OUT: &str = "`sbx ls --json` failed (exit status: 1): error: Not authenticated to \
                          Docker\n  try: sbx login";

// `doctor` reports the local sign-in the way it reports the cloud's.

fn doctor_host() -> sbxm::commands::doctor::Host {
    sbxm::commands::doctor::Host {
        free_space: |_| Ok(20 * 1024 * 1024 * 1024),
        writable: |_| Ok(()),
        temp_dirs: Vec::new(),
        sandbox_state_dir: None,
        now: || 1_800_000_000,
        current_dir: None,
        docker: crate::common::docker_ready,
    }
}

#[test]
fn doctor_says_signed_in_when_sbx_ls_answers() {
    let env = common::Env::new();

    let report =
        sbxm::commands::doctor::run(&env.config_dir(), &FakeBackend::default(), &doctor_host());

    let text = report.render();
    assert!(
        text.contains("ok   sbx daemon answers, signed in"),
        "{text}"
    );
}

#[test]
fn doctor_fails_signed_out_naming_sbx_login() {
    let env = common::Env::new();
    let b = FakeBackend::default().failing_list_with(SIGNED_OUT);

    let report = sbxm::commands::doctor::run(&env.config_dir(), &b, &doctor_host());

    assert!(report.failed());
    let text = report.render();
    assert!(
        text.contains("FAIL sbx is not signed in (`sbx ls --json` failed"),
        "{text}"
    );
    assert!(text.contains("; run `sbx login`"), "{text}");
    assert!(!text.contains("sbx daemon:"), "{text}");
}
