//! Issue 751, decisions 353 and 354: `[resources] sandbox_slots = 0` means this PC runs no local
//! sandboxes. Tasks go to the cloud, local-only commands are refused, and nothing waits for a
//! slot that can't exist.

use crate::common;

use common::Env;
use common::slot::set_slots;
use sbxm::backend::{FakeBackend, SandboxInfo};
use sbxm::commands::{list, open, rm, run, stop, task_ready_check, template_build};
use sbxm::config::GlobalConfig;
use sbxm::github::fake::FakeGitHub;
use sbxm::harness::Harness;
use sbxm::task::record::SystemProbe;

/// A config with `sandbox_slots = 0`.
fn cloud_only() -> Env {
    let env = Env::new();
    set_slots(&env, 0);
    env
}

/// The one refusal every local-only path gives, naming `env`'s config file.
fn refusal(env: &Env) -> String {
    format!(
        "this PC runs no local sandboxes: sandbox_slots = 0 in {}",
        env.config_dir().join("config.toml").display()
    )
}

fn load(env: &Env) -> GlobalConfig {
    GlobalConfig::load(&env.config_dir()).unwrap()
}

#[test]
fn zero_sandbox_slots_loads_as_cloud_only() {
    let env = cloud_only();
    let config = load(&env);
    assert_eq!(config.resources.sandbox_slots, Some(0));
    assert!(config.cloud_only());
    let err = config.require_local().unwrap_err();
    assert_eq!(err.to_string(), refusal(&env));
}

#[test]
fn one_slot_or_none_set_runs_local_sandboxes() {
    let unset = Env::new();
    let one = Env::new();
    set_slots(&one, 1);
    for env in [&unset, &one] {
        let config = load(env);
        assert!(!config.cloud_only());
        config.require_local().unwrap();
    }
}

#[test]
fn a_local_slot_is_refused_at_once_never_waited_for() {
    let env = cloud_only();
    let mut gate = common::slot::gate(&env, false);
    gate.sleep = std::sync::Arc::new(|_| panic!("waited for a slot that can't exist"));

    let err = sbxm::slot::take(&load(&env), &gate, None, &mut Vec::new()).unwrap_err();

    assert_eq!(err.to_string(), refusal(&env));
    assert!(!common::slot::slots_dir(&env).exists());
}

/// A cloud task's host-tier gates run on this machine, in no sandbox: there is no slot to hold,
/// and nothing to refuse.
#[test]
fn a_cloud_tasks_host_gates_take_no_slot() {
    let env = cloud_only();
    let gate = common::slot::gate(&env, true);

    let slot = sbxm::slot::take_for_step(&load(&env), &gate, None, &mut Vec::new()).unwrap();

    assert_eq!(slot.path(), None);
}

// ---- local-only commands ----

/// `result` is the refusal, and nothing was asked of `sbx` or written under the base dir.
fn assert_refused<T: std::fmt::Debug>(env: &Env, backend: &FakeBackend, result: anyhow::Result<T>) {
    assert_eq!(format!("{:#}", result.unwrap_err()), refusal(env));
    assert!(backend.log().is_empty(), "{:?}", backend.log());
    assert_eq!(backend.secret_service_calls(), 0);
    assert_eq!(std::fs::read_dir(env.base_dir()).unwrap().count(), 0);
}

#[test]
fn new_is_refused() {
    let env = cloud_only();
    let backend = FakeBackend::default();
    let result = env.run("demo", &backend);
    assert_refused(&env, &backend, result);
}

#[test]
fn open_is_refused() {
    let env = cloud_only();
    let backend = FakeBackend::default();
    let result = open::run(
        &env.config_dir(),
        "demo",
        &open::Options::default(),
        &backend,
        &mut Vec::new(),
    );
    assert_refused(&env, &backend, result);
}

#[test]
fn a_comparison_run_is_refused() {
    let env = cloud_only();
    let backend = FakeBackend::with_secrets(&["anthropic"]);
    let config = env.tmp.path().join("run.toml");
    std::fs::write(
        &config,
        "[task]\nprompt = \"PONG\"\n\n[[contestants]]\nharness = \"claude\"\nmodel = \"one\"\n\n\
         [[contestants]]\nharness = \"claude\"\nmodel = \"two\"\n",
    )
    .unwrap();
    let result = run::run(
        &env.config_dir(),
        &config,
        &Default::default(),
        &backend,
        &mut Vec::new(),
        &mut Vec::new(),
    );
    assert_refused(&env, &backend, result);
}

#[test]
fn template_build_is_refused() {
    let env = cloud_only();
    env.write_profile("default", "[template]\nallow = []\n");
    let backend = FakeBackend::default().with_version(sbxm::backend::SBX_MIN);
    let result = template_build::run(
        &env.config_dir(),
        &template_build::Options {
            profile: "default".into(),
            harness: Harness::Claude,
            disk: Default::default(),
            now: None,
            warm: None,
        },
        &backend,
        &SystemProbe,
        &sbxm::task::TemplateTasks,
        &mut Vec::new(),
        &mut Vec::new(),
    );
    assert_refused(&env, &backend, result);
}

/// The ready-check's judge makes a local sandbox too; nothing is read from GitHub first.
#[test]
fn the_ready_check_judge_is_refused() {
    let env = cloud_only();
    let backend = FakeBackend::with_secrets(&["anthropic"]);
    let gh = FakeGitHub::default();
    let result = task_ready_check::run_judged(
        &task_ready_check::Options {
            repo_root: env.tmp.path().to_owned(),
            repo: Some("o/r".into()),
            issue: 7,
            json: false,
        },
        &task_ready_check::Judge {
            config_dir: env.config_dir(),
            guard: Default::default(),
            time_limit: std::time::Duration::from_secs(60),
            write_files: false,
            yes: false,
        },
        &backend,
        &gh,
        &mut Vec::new(),
        &mut Vec::new(),
    );
    assert_refused(&env, &backend, result);
}

/// A project made before the setting, so there is an old local sandbox to find and remove.
fn old_project() -> Env {
    let env = Env::new();
    env.run("demo", &FakeBackend::default()).unwrap();
    set_slots(&env, 0);
    env
}

#[test]
fn list_still_runs() {
    let env = old_project();
    let entries = list::entries(&env.config_dir(), &FakeBackend::default()).unwrap();
    assert_eq!(entries.len(), 1);
}

#[test]
fn stop_still_runs() {
    let env = old_project();
    let backend = FakeBackend::default();
    stop::run(&env.config_dir(), "demo", Harness::Claude, &backend).unwrap();
    assert_eq!(backend.stops(), ["sbxm-demo-claude"]);
}

#[test]
fn rm_still_runs() {
    let env = old_project();
    let backend = FakeBackend::with_sandboxes(vec![SandboxInfo {
        name: "sbxm-demo-claude".into(),
        agent: "claude".into(),
        status: "stopped".into(),
    }]);
    let confirm = sbxm::confirm::Terminal;
    rm::run(
        &env.config_dir(),
        "demo",
        &rm::Options::default(),
        &backend,
        &confirm,
    )
    .unwrap();
    assert_eq!(backend.removes(), ["sbxm-demo-claude"]);
}
