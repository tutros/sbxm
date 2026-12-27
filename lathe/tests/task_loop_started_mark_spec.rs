//! Issue 732, review M-1 (decision 373): `TaskSteps::run_spec`, the loop's own step for a queued
//! spec job when `cloud_slots` is unset, marks the task it starts. The test doesn't mark the
//! thread as the loop's: the step must. The production steps clone `https://github.com/o/r.git`,
//! so this binary points the user's git config (whole-process state) at a local origin, and it
//! has a binary of its own.

mod common;

use std::fs;

use anyhow::Result;
use common::task_fixture::{
    CLAUDE_DONE, CLEAN_REVIEW, CODEX_DONE, Play, Probe, fixture, ok, play, play_reviews, spec_file,
};
use lathe::commands::task_loop::child::{Child, Exit, Spawner};
use lathe::commands::task_loop::{Steps, TaskSteps};
use lathe::github::fake::FakeGitHub;
use lathe::task::gates::FakeHostRunner;
use lathe::task::queue::{LOOP_HOOK, LOOP_STARTED_HOOK};
use lathe::task::record;
use sbxm::backend::FakeBackend;
use serde_json::Value;

struct NoSpawn;

impl Spawner for NoSpawn {
    fn run(&self, child: &Child, _tick: &dyn Fn()) -> Result<Exit> {
        panic!("a one-at-a-time spec job starts no child: {child:?}")
    }

    fn stop(&self) {}
}

#[test]
fn the_loops_own_run_spec_step_marks_the_spec_task_it_starts() {
    let f = fixture();
    let config = f.env.tmp.path().join("gitconfig");
    let origin = f
        .origin
        .to_str()
        .unwrap()
        .replace(std::path::MAIN_SEPARATOR, "/");
    fs::write(
        &config,
        format!(
            "[user]\n\tname = Dev\n\temail = dev@example.com\n[url \"{origin}\"]\n\tinsteadOf = \
             https://github.com/o/r.git\n"
        ),
    )
    .unwrap();
    // The only test of this binary sets it before any thread of its own starts.
    unsafe { std::env::set_var("GIT_CONFIG_GLOBAL", &config) };
    let spec = spec_file(&f, "Build a thing.\n");
    let id = record::spec_id(&spec).unwrap().0;
    let worker = play(
        &f.env.base_dir().join("tasks").join(&id),
        "main",
        &id,
        Play {
            commits: vec!["a.txt".into()],
            result_md: Some(b"done\n".to_vec()),
            bundle_bytes: None,
        },
    );
    let reviewer = play_reviews(&f.env.base_dir(), &id, vec![CLEAN_REVIEW.to_owned()]);
    let backend = FakeBackend::with_secrets(&["anthropic", "openai"])
        .with_exec_output_matching("claude", ok(CLAUDE_DONE))
        .with_exec_output_matching("codex", ok(CODEX_DONE))
        .with_exec_hook(move |sandbox, exec| {
            worker(sandbox, exec);
            reviewer(sandbox, exec);
        });
    let github = FakeGitHub::default();
    let host = FakeHostRunner::default();
    let config_dir = f.env.dirs().clone();
    // The loop's checkout: a clone of `o/r` whose `origin/HEAD` names `main`.
    let repo_root = f.env.tmp.path().join("target-repo");
    common::git(&repo_root, &["init", "-q", "-b", "main"]);
    common::git(
        &repo_root,
        &["remote", "add", "origin", "git@github.com:o/r.git"],
    );
    common::git(
        &repo_root,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
    let steps = TaskSteps {
        config_dir: &config_dir,
        repo_root: repo_root.clone(),
        repo: Some("o/r".into()),
        backend: &backend,
        github: &github,
        probe: &Probe,
        host: &host,
        disk: sbxm::disk::Guard::default(),
        stop: None,
        spawner: &NoSpawn,
    };
    assert!(!record::run_by_loop());

    let ran = steps.run_spec(&spec, &mut Vec::new(), &mut Vec::new());

    let rec = record::read(&record::task_dir(&f.env.base_dir(), &id).join("task.json"))
        .unwrap_or_else(|e| panic!("{e:#}\n{ran:?}"));
    assert_eq!(
        rec.hooks.get(LOOP_STARTED_HOOK),
        Some(&Value::Bool(true)),
        "{:?}",
        rec.hooks
    );
    assert!(rec.hooks.get(LOOP_HOOK).is_none());
}
