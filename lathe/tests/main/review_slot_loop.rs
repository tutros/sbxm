//! The loop's stop request reaches a review's slot wait (issue 757, review of the first build): in
//! the loop's own process through the guard its jobs run with, and in a child through the
//! environment the loop starts it with, whether or not the child's sandbox slot waits obey the stop.

use crate::common;

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

use anyhow::Result;
use common::Env as TestEnv;
use common::task_fixture::{Probe, issue_text, ready_open_issue};
use lathe::commands::task_loop::child::{Child, Exit, Spawner};
use lathe::commands::task_loop::{self, StopFlag, TaskSteps};
use lathe::github::fake::FakeGitHub;
use lathe::task::gates::FakeHostRunner;
use sbxm::backend::FakeBackend;
use sbxm::slot::REVIEW_STOP_FILE_ENV;

use task_loop::Steps;

struct Recording(Mutex<Vec<Child>>);

impl Spawner for Recording {
    fn run(&self, child: &Child, _tick: &dyn Fn()) -> Result<Exit> {
        self.0.lock().unwrap().push(child.clone());
        Ok(Exit {
            success: false,
            how: "exited with code 1".into(),
            errors: String::new(),
        })
    }

    fn stop(&self) {}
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

fn github() -> FakeGitHub {
    FakeGitHub::default()
        .with_user("me")
        .with_default_branch("main")
        .with_issue_text(issue_text(3))
        .with_open_issues(vec![ready_open_issue(
            3,
            &["ready-for-worker", "size:S"],
            "",
        )])
}

fn steps<'a>(
    f: &'a Fixture,
    config_dir: &'a lathe::settings::Dirs,
    gh: &'a FakeGitHub,
    backend: &'a FakeBackend,
    host: &'a FakeHostRunner,
    spawner: &'a dyn Spawner,
    stop: Option<Arc<StopFlag>>,
) -> TaskSteps<'a> {
    TaskSteps {
        config_dir,
        repo_root: f.repo_root.clone(),
        repo: Some("o/r".into()),
        backend,
        github: gh,
        probe: &Probe,
        host,
        disk: sbxm::disk::Guard::default(),
        stop,
        spawner,
    }
}

#[test]
fn a_job_run_in_the_loops_process_waits_on_the_loops_stop_request() {
    let f = fixture();
    let (gh, backend, host) = (github(), FakeBackend::default(), FakeHostRunner::default());
    let spawner = Recording(Mutex::default());
    let config_dir = f.env.dirs().clone();
    let flag = Arc::new(StopFlag::default());
    let steps = steps(
        &f,
        &config_dir,
        &gh,
        &backend,
        &host,
        &spawner,
        Some(Arc::clone(&flag)),
    );
    let stop_file = task_loop::stop_path(&f.env.base_dir());

    let asked = steps.job_disk().slot.review_stop.expect("a review stop");
    assert!(!asked(), "nothing asked yet");
    flag.press();
    assert!(asked(), "a Ctrl-C press");

    let flag = Arc::new(StopFlag::default());
    let steps = self::steps(&f, &config_dir, &gh, &backend, &host, &spawner, Some(flag));
    let asked = steps.job_disk().slot.review_stop.expect("a review stop");
    assert!(!asked());
    fs::create_dir_all(stop_file.parent().unwrap()).unwrap();
    fs::write(&stop_file, "").unwrap();
    assert!(asked(), "the stop file `task loop --stop` writes");
}

#[test]
fn every_child_the_loop_starts_gets_the_stop_file_for_its_review_wait() {
    let f = fixture();
    let (gh, backend, host) = (github(), FakeBackend::default(), FakeHostRunner::default());
    let spawner = Recording(Mutex::default());
    let config_dir = f.env.dirs().clone();
    let steps = steps(&f, &config_dir, &gh, &backend, &host, &spawner, None);

    steps.run_task(3, None, &mut Vec::new(), &mut Vec::new());
    steps.should_fix_task(3, &mut Vec::new(), &mut Vec::new());

    let stop_file = task_loop::stop_path(&f.env.base_dir())
        .display()
        .to_string();
    let started = spawner.0.lock().unwrap();
    assert_eq!(started.len(), 2);
    for child in started.iter() {
        assert!(
            child
                .env
                .contains(&(REVIEW_STOP_FILE_ENV.to_owned(), stop_file.clone().into())),
            "{:?}",
            child.env
        );
    }
    // The sandbox slot waits keep their own policy: a run's obeys the stop, a should-fix round's
    // doesn't.
    let obeys = |c: &Child| {
        c.env
            .iter()
            .any(|(k, _)| k == task_loop::child::STOP_FILE_ENV)
    };
    assert!(obeys(&started[0]));
    assert!(!obeys(&started[1]));
}

#[test]
fn a_first_ctrl_c_writes_the_stop_file_for_a_child_whose_sandbox_wait_does_not_obey_it() {
    struct Pressing<'a>(&'a StopFlag);
    impl Spawner for Pressing<'_> {
        fn run(&self, _child: &Child, tick: &dyn Fn()) -> Result<Exit> {
            self.0.press();
            tick();
            Ok(Exit {
                success: false,
                how: "exited with code 1".into(),
                errors: String::new(),
            })
        }
        fn stop(&self) {}
    }
    let f = fixture();
    let flag = Arc::new(StopFlag::default());
    let (gh, backend, host) = (github(), FakeBackend::default(), FakeHostRunner::default());
    let spawner = Pressing(&flag);
    let config_dir = f.env.dirs().clone();
    let steps = steps(
        &f,
        &config_dir,
        &gh,
        &backend,
        &host,
        &spawner,
        Some(Arc::clone(&flag)),
    );

    steps.should_fix_task(3, &mut Vec::new(), &mut Vec::new());

    assert!(task_loop::stop_path(&f.env.base_dir()).exists());
}
