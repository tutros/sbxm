//! Issue 751, decisions 353 and 354: `[resources] sandbox_slots = 0` means this PC runs no local
//! sandboxes. Tasks go to the cloud, local-only commands are refused, and nothing waits for a
//! slot that can't exist.

use crate::common;

use common::Env;
use common::slot::set_slots;
use sbxm::backend::{FakeBackend, SandboxInfo};
use sbxm::commands::{config_show, doctor, list, open, rm, stop};
use sbxm::config::GlobalConfig;
use sbxm::harness::Harness;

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

// ---- M6 review M-3: `list` advises nothing that `open` would refuse ----

/// `list`'s table under `slots` local sandbox slots, for the project `demo` made before the
/// setting, after `profile` replaces its profile, with `sbx` showing `sandbox` as running (none:
/// no sandbox at all). Also the env, for its config path.
fn listed(slots: u32, profile: Option<&str>, sandbox: Option<&str>) -> (Env, String) {
    let env = Env::new();
    env.run("demo", &FakeBackend::default()).unwrap();
    if let Some(profile) = profile {
        env.write_profile("default", profile);
    }
    set_slots(&env, slots);
    let backend = FakeBackend::with_sandboxes(
        sandbox
            .map(|name| SandboxInfo {
                name: name.into(),
                agent: "claude".into(),
                status: "running".into(),
            })
            .into_iter()
            .collect(),
    );
    let table = list::render_table(&list::entries(&env.config_dir(), &backend).unwrap());
    (env, table)
}

const CHANGED_PROFILE: &str = "[network]\nallow = [\"github.com\"]\n";

#[test]
fn list_explains_a_missing_sandbox_it_cannot_recreate_without_local_slots() {
    let (env, none) = listed(0, None, None);
    let (_, one) = listed(1, None, None);

    let note = format!(
        "sandbox missing; sbxm can't recreate it: {}\n",
        refusal(&env)
    );
    assert!(none.ends_with(&note), "{none}");
    assert!(!none.contains("sbxm open"), "{none}");
    assert!(
        one.contains("sandbox missing; `sbxm open demo --harness claude` recreates it"),
        "{one}"
    );
}

#[test]
fn list_suggests_no_rebuild_of_a_changed_config_without_local_slots() {
    let (env, none) = listed(0, Some(CHANGED_PROFILE), Some("sbxm-demo-claude"));
    let (_, one) = listed(1, Some(CHANGED_PROFILE), Some("sbxm-demo-claude"));

    let note = format!(
        "config changed; keep it, sbxm can't recreate it: {}\n",
        refusal(&env)
    );
    assert!(none.ends_with(&note), "{none}");
    assert!(!none.contains("--rebuild"), "{none}");
    assert!(
        one.contains("`sbxm open demo --harness claude --rebuild` recreates it"),
        "{one}"
    );
}

#[test]
fn list_suggests_no_open_for_an_unreadable_profile_without_local_slots() {
    let unreadable = Some("no_such_key = 1\n");
    let (env, none) = listed(0, unreadable, Some("sbxm-demo-claude"));
    let (_, one) = listed(1, unreadable, Some("sbxm-demo-claude"));

    let note = format!(
        "its profile or sandbox.toml doesn't load; keep it, sbxm can't recreate it: {}\n",
        refusal(&env)
    );
    assert!(none.ends_with(&note), "{none}");
    assert!(!none.contains("sbxm open"), "{none}");
    assert!(
        one.contains("`sbxm open demo --harness claude` shows why"),
        "{one}"
    );
}

/// `list`'s table for a Pi project made while Pi still ran, whose profile has since become
/// unreadable, with `sbx` listing its sandbox as stopped and unable to make Pi again (issue 770).
fn listed_pi_with_a_bad_profile(slots: u32) -> (Env, String) {
    let env = Env::new();
    let options = sbxm::commands::new::Options {
        harness: Harness::Pi,
        ..Default::default()
    };
    let made = FakeBackend::default().with_deferred_features();
    env.run_with("demo", &options, &made).unwrap();
    env.write_profile("default", "bad_key = 1\n");
    set_slots(&env, slots);
    let backend = FakeBackend::with_sandboxes(vec![SandboxInfo {
        name: "sbxm-demo-pi".into(),
        agent: "pi".into(),
        status: "stopped".into(),
    }]);
    let table = list::render_table(&list::entries(&env.config_dir(), &backend).unwrap());
    (env, table)
}

#[test]
fn list_keeps_the_profile_diagnostic_of_an_unreadable_profile_when_local_sandboxes_run() {
    let (_, one) = listed_pi_with_a_bad_profile(1);
    assert!(
        one.contains(
            "its profile or sandbox.toml doesn't load; `sbxm open demo --harness pi` shows why"
        ),
        "{one}"
    );
    assert!(!one.contains("keep it"), "{one}");

    let (env, none) = listed_pi_with_a_bad_profile(0);
    let note = format!(
        "its profile or sandbox.toml doesn't load; keep it, sbxm can't recreate it: {}\n",
        refusal(&env)
    );
    assert!(none.ends_with(&note), "{none}");
    assert!(!none.contains("sbxm open"), "{none}");
}

/// An Antigravity project made while its harness still ran and its `google` secret was stored,
/// listed with one local slot after the secret is gone and its profile became unreadable (issue 770
/// review M-4): `open` reports the credential first, so the note must send the user elsewhere.
#[test]
fn list_points_an_unreadable_antigravity_profile_to_config_show() {
    let env = Env::new();
    let options = sbxm::commands::new::Options {
        harness: Harness::Antigravity,
        ..Default::default()
    };
    let made = FakeBackend::with_secrets(&["google"]).with_deferred_features();
    env.run_with("demo", &options, &made).unwrap();
    env.write_profile("default", "bad_key = 1\n");
    set_slots(&env, 1);
    let backend = FakeBackend::with_sandboxes(vec![SandboxInfo {
        name: "sbxm-demo-antigravity".into(),
        agent: "antigravity".into(),
        status: "stopped".into(),
    }]);

    let table = list::render_table(&list::entries(&env.config_dir(), &backend).unwrap());

    let command = "sbxm config show demo --harness antigravity";
    assert!(table.contains(&format!("`{command}` shows why")), "{table}");
    assert!(!table.contains("sbxm open"), "{table}");
    let shown = config_show::render(
        &env.config_dir(),
        Some("demo"),
        &config_show::Options {
            harness: Harness::Antigravity,
            ..Default::default()
        },
    );
    assert!(format!("{:#}", shown.unwrap_err()).contains("bad_key"));
}

#[test]
fn list_suggests_no_removal_of_a_sandbox_without_state_without_local_slots() {
    let (_, none) = listed(0, None, Some("sbxm-other-claude"));
    let (_, one) = listed(1, None, Some("sbxm-other-claude"));

    assert!(
        none.contains("no sbxm state under this base_dir; keep it, sbxm can't recreate it: "),
        "{none}"
    );
    assert!(!none.contains("sbx rm"), "{none}");
    assert!(
        one.contains("remove it with `sbx rm sbxm-other-claude`"),
        "{one}"
    );
}

#[test]
fn list_json_is_the_same_without_local_slots() {
    let env = Env::new();
    env.run("demo", &FakeBackend::default()).unwrap();
    let json =
        || list::render_json(&list::entries(&env.config_dir(), &FakeBackend::default()).unwrap());
    let with_slots = json();

    set_slots(&env, 0);

    assert_eq!(json(), with_slots);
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

// ---- doctor ----

/// `doctor`'s line for profile `sbxm-dev`, which needs the `anthropic` login, against `backend`.
fn doctor_profile_line(env: &Env, backend: &FakeBackend) -> String {
    doctor_profile_line_with(env, backend, &["anthropic"])
}

fn doctor_profile_line_with(env: &Env, backend: &FakeBackend, services: &[&str]) -> String {
    let list = services
        .iter()
        .map(|s| format!("\"{s}\""))
        .collect::<Vec<_>>()
        .join(", ");
    env.write_profile("sbxm-dev", &format!("[secrets]\nservices = [{list}]\n"));
    let host = doctor::Host {
        free_space: |_| Ok(20 * 1024 * 1024 * 1024),
        writable: |_| Ok(()),
        temp_dirs: Vec::new(),
        sandbox_state_dir: None,
        now: || 1_800_000_000,
        current_dir: None,
        docker: common::docker_ready,
    };
    let text = doctor::run(&env.config_dir(), backend, &host).render();
    text.lines()
        .find(|line| line.contains("profile 'sbxm-dev'"))
        .unwrap_or_else(|| panic!("no line for the profile in {text}"))
        .to_owned()
}

#[test]
fn doctor_finds_a_cloud_only_pcs_secrets_in_the_cloud() {
    let env = cloud_only();
    let backend = FakeBackend::default().with_cloud_logins(&["anthropic"]);
    assert_eq!(
        doctor_profile_line(&env, &backend),
        "ok   profile 'sbxm-dev'"
    );
}

/// A login stored only here doesn't count: it never reaches a cloud sandbox.
#[test]
fn doctor_fails_a_secret_the_cloud_lacks() {
    let env = cloud_only();
    for backend in [
        FakeBackend::default().with_cloud_logins(&[]),
        FakeBackend::with_secrets(&["anthropic"]).with_cloud_logins(&["openai"]),
    ] {
        assert_eq!(
            doctor_profile_line(&env, &backend),
            "FAIL profile 'sbxm-dev': the cloud has no global 'anthropic' secret \
             (secrets.services); store it with `sbx secret set anthropic --oauth --cloud`"
        );
    }
}

/// M-3: an unsupported service says so without suggesting `--oauth`.
#[test]
fn doctor_says_an_unsupported_service_cant_be_stored_in_the_cloud() {
    let env = cloud_only();
    let backend = FakeBackend::default().with_cloud_logins(&["anthropic"]);
    let line = doctor_profile_line_with(&env, &backend, &["google"]);
    assert!(line.starts_with("FAIL"), "{line}");
    assert!(line.contains("'google'"), "{line}");
    assert!(line.contains("only the anthropic and openai"), "{line}");
    assert!(!line.contains("--oauth"), "{line}");
}

/// With local sandboxes, the local list is what counts, as before.
#[test]
fn doctor_reads_the_local_secrets_on_a_pc_with_local_sandboxes() {
    let env = Env::new();
    let backend = FakeBackend::default().with_cloud_logins(&["anthropic"]);
    let line = doctor_profile_line(&env, &backend);
    assert!(line.starts_with("FAIL"), "{line}");
    assert!(line.contains("is not stored in sbx;"), "{line}");
}
