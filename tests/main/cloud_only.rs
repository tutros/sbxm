//! Issue 751, decisions 353 and 354: `[resources] sandbox_slots = 0` means this PC runs no local
//! sandboxes. Tasks go to the cloud, local-only commands are refused, and nothing waits for a
//! slot that can't exist.

use crate::common;

use common::Env;
use common::slot::set_slots;
use sbxm::config::GlobalConfig;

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
