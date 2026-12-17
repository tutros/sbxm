//! Issue 751, decisions 353 and 354: `[resources] sandbox_slots = 0` means this PC runs no local
//! sandboxes. Tasks go to the cloud, local-only commands are refused, and nothing waits for a
//! slot that can't exist.

use crate::common;

use std::path::{Path, PathBuf};

use crate::task_loop_parallel::several;
use common::Env;
use common::cloud_task::{CLEAN, cloud_backend, identity, run_options, spec, task_record};
use common::slot::set_slots;
use common::task_fixture::{
    CLAUDE_DONE, CLEAN_REVIEW, Fixture, Play, Probe, ctx, fixture_with, issue_text, ok, open_issue,
    play, play_reviews, source, spec_file, worked_task,
};
use sbxm::backend::{ExecOutput, FakeBackend, Location, SandboxInfo};
use sbxm::commands::{
    config_show, doctor, list, open, rm, run, stop, task_fix, task_gates, task_loop,
    task_ready_check, task_resume, task_review, task_run, task_start, template_build,
};
use sbxm::config::GlobalConfig;
use sbxm::confirm::Confirm;
use sbxm::github::fake::FakeGitHub;
use sbxm::harness::Harness;
use sbxm::task::gates::FakeHostRunner;
use sbxm::task::pipeline;
use sbxm::task::record::{self, SystemProbe};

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
    // Templates are deferred on sbx 0.55 and refused for that first; this pins the refusal
    // that holds once they are back.
    let backend = FakeBackend::default()
        .with_version(sbxm::backend::SBX_MIN)
        .with_deferred_features();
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

// ---- tasks, reviews and fixes ----

const LOCAL_TOML: &str = "[sandbox]\nprofile = \"default\"\nlocation = \"local\"\n\n\
                          [gates]\nsandbox = [\"cargo test\"]\n";

/// A repo whose `sbxm-task.toml` says `location = "local"`, on a cloud-only PC.
fn task_fixture() -> Fixture {
    let f = fixture_with(LOCAL_TOML);
    set_slots(&f.env, 0);
    f
}

fn cloud_fs(f: &Fixture) -> PathBuf {
    f.env.tmp.path().join("cloud-fs")
}

fn repo_root(f: &Fixture) -> PathBuf {
    f.env.tmp.path().join("target-repo")
}

/// `result` is the refusal of `--local`, before any call or task folder.
fn assert_local_refused(f: &Fixture, backend: &FakeBackend, result: anyhow::Result<()>) {
    assert_eq!(format!("{:#}", result.unwrap_err()), refusal(&f.env));
    assert!(backend.log().is_empty(), "{:?}", backend.log());
    assert_eq!(backend.secret_service_calls(), 0);
    assert!(!record::tasks_root(&f.env.base_dir()).exists());
    assert!(!f.env.base_dir().join("tasks").exists());
}

/// `result` is the cloud slot's refusal: the command went to the cloud.
fn assert_went_to_the_cloud(result: anyhow::Result<()>) {
    let err = format!("{:#}", result.unwrap_err());
    assert!(err.starts_with(&common::cloud_slot::refusal()), "{err}");
}

fn start(
    f: &Fixture,
    location: Option<Location>,
    disk: sbxm::disk::Guard,
    backend: &FakeBackend,
) -> anyhow::Result<()> {
    task_start::run_with(
        &f.env.config_dir(),
        &task_start::Options {
            repo_root: repo_root(f),
            issues: vec![41],
            workers: None,
            worker_harness: None,
            reviewer_harness: None,
            worker_model: None,
            time_limit: None,
            reviewer_time_limit: None,
            profile: None,
            base: Some("main".into()),
            repo: Some("o/r".into()),
            clone_source: Some(source(f)),
            identity: Some(identity()),
            disk,
            location,
        },
        None,
        backend,
        &FakeGitHub::default().with_issue_text(issue_text(41)),
        &Probe,
        &mut Vec::new(),
        &mut Vec::new(),
    )
}

fn start_spec(
    f: &Fixture,
    location: Option<Location>,
    disk: sbxm::disk::Guard,
    backend: &FakeBackend,
) -> anyhow::Result<()> {
    let (path, _) = spec(f);
    let run = run_options(f, path, location);
    task_start::run_spec(
        &f.env.config_dir(),
        &task_start::SpecOptions {
            repo_root: run.repo_root,
            spec: run.spec,
            worker_harness: None,
            reviewer_harness: None,
            worker_model: None,
            time_limit: None,
            reviewer_time_limit: None,
            profile: None,
            base: run.base,
            repo: run.repo,
            clone_source: run.clone_source,
            identity: run.identity,
            disk,
            location,
        },
        backend,
        &FakeGitHub::default(),
        &Probe,
        &mut Vec::new(),
        &mut Vec::new(),
    )
}

fn run_list(
    f: &Fixture,
    location: Option<Location>,
    disk: sbxm::disk::Guard,
    backend: &FakeBackend,
) -> anyhow::Result<()> {
    let (path, _) = spec(f);
    let run = run_options(f, path.clone(), location);
    task_run::run_list(
        &f.env.config_dir(),
        &task_run::ListOptions {
            repo_root: run.repo_root,
            worker_harness: None,
            worker_model: None,
            reviewer_harness: None,
            reviewer_model: None,
            time_limit: None,
            reviewer_time_limit: None,
            profile: None,
            base: run.base,
            repo: run.repo,
            clone_source: run.clone_source,
            identity: run.identity,
            disk,
            location,
        },
        &[task_run::Target::Spec(path)],
        None,
        backend,
        &FakeGitHub::default(),
        &Probe,
        &FakeHostRunner::default(),
        &mut Vec::new(),
        &mut Vec::new(),
    )
}

fn review_pr(
    f: &Fixture,
    location: Option<Location>,
    disk: sbxm::disk::Guard,
    backend: &FakeBackend,
) -> anyhow::Result<()> {
    task_review::run(
        &f.env.config_dir(),
        &task_review::Options {
            repo_root: repo_root(f),
            target: task_review::Target::Pr(7),
            repo: Some("o/r".into()),
            base: Some("main".into()),
            clone_source: Some(source(f)),
            reviewer_harness: None,
            reviewer_model: None,
            reviewer_time_limit: None,
            time_limit: None,
            profile: None,
            resolved_spec_id: None,
            force: false,
            disk,
            location,
            identity: None,
        },
        backend,
        &FakeGitHub::default().with_pr(common::fix_task::pr7(&"a".repeat(40))),
        &Probe,
        &FakeHostRunner::default(),
        &mut Vec::new(),
        &mut Vec::new(),
    )
}

/// PR 7 closes #9, which is labeled `run-local`: a fix with no flag still goes to the cloud.
fn fix(
    f: &Fixture,
    location: Option<Location>,
    disk: sbxm::disk::Guard,
    backend: &FakeBackend,
) -> anyhow::Result<()> {
    let head = common::fix_task::new_head(f);
    let mut pr = common::fix_task::pr7(&head);
    pr.closing_issues = vec![9];
    let github = FakeGitHub::default()
        .with_user("tutros")
        .with_default_branch("main")
        .with_pr(pr)
        .with_pr_comments(7, vec![common::fix_task::posted_review(&head)])
        .with_open_issues(vec![open_issue(9, &["run-local"], "Why\n")]);
    task_fix::run(
        &f.env.config_dir(),
        &task_fix::Options {
            repo_root: repo_root(f),
            pr: 7,
            repo: Some("o/r".into()),
            base: None,
            clone_source: Some(source(f)),
            identity: Some(identity()),
            disk,
            check_run: None,
            location,
        },
        backend,
        &github,
        &Probe,
        &FakeHostRunner::default(),
        &mut Vec::new(),
        &mut Vec::new(),
    )
}

type Command =
    fn(&Fixture, Option<Location>, sbxm::disk::Guard, &FakeBackend) -> anyhow::Result<()>;

const COMMANDS: [(&str, Command); 5] = [
    ("task start --issue", start),
    ("task start --spec", start_spec),
    ("task run", run_list),
    ("task review --pr", review_pr),
    ("task fix", fix),
];

fn cloud_ready() -> FakeBackend {
    FakeBackend::with_secrets(&["anthropic", "openai"]).with_version(common::cloud_task::CLOUD_MIN)
}

#[test]
fn local_is_refused_by_each_task_command() {
    for (name, command) in COMMANDS {
        println!("{name}");
        let f = task_fixture();
        let backend = cloud_ready();
        let result = command(&f, Some(Location::Local), Default::default(), &backend);
        assert_local_refused(&f, &backend, result);
    }
}

/// `--local` on a review of a task under review is the same refusal.
#[test]
fn local_is_refused_by_a_review_of_an_issue() {
    let f = task_fixture();
    let backend = cloud_ready();
    let result = task_review::run(
        &f.env.config_dir(),
        &task_review::Options {
            repo_root: repo_root(&f),
            target: task_review::Target::Issue(41),
            repo: None,
            base: None,
            clone_source: None,
            reviewer_harness: None,
            reviewer_model: None,
            reviewer_time_limit: None,
            time_limit: None,
            profile: None,
            resolved_spec_id: None,
            force: false,
            disk: Default::default(),
            location: Some(Location::Local),
            identity: None,
        },
        &backend,
        &FakeGitHub::default(),
        &Probe,
        &FakeHostRunner::default(),
        &mut Vec::new(),
        &mut Vec::new(),
    );
    assert_local_refused(&f, &backend, result);
}

/// M-2: `--local` on a spec start with a PR sink is refused before GitHub is called.
#[test]
fn a_local_spec_start_with_a_pr_sink_is_refused_before_github() {
    let f = fixture_with(
        "[sandbox]\nprofile = \"default\"\nlocation = \"local\"\n\n\
         [gates]\nsandbox = [\"cargo test\"]\n\n[finish]\nsink = \"pr\"\n",
    );
    set_slots(&f.env, 0);
    let backend = cloud_ready();
    let gh = FakeGitHub::default();
    let (path, _) = spec(&f);
    let run = run_options(&f, path, Some(Location::Local));
    let result = task_start::run_spec(
        &f.env.config_dir(),
        &task_start::SpecOptions {
            repo_root: run.repo_root,
            spec: run.spec,
            worker_harness: None,
            reviewer_harness: None,
            worker_model: None,
            time_limit: None,
            reviewer_time_limit: None,
            profile: None,
            base: run.base,
            repo: run.repo,
            clone_source: run.clone_source,
            identity: run.identity,
            disk: Default::default(),
            location: Some(Location::Local),
        },
        &backend,
        &gh,
        &Probe,
        &mut Vec::new(),
        &mut Vec::new(),
    );
    assert_local_refused(&f, &backend, result);
    assert!(gh.calls().is_empty(), "no GitHub calls: {:?}", gh.calls());
}

/// No flag, `location = "local"`: the cloud slot (held by another command) is what refuses.
#[test]
fn each_task_command_goes_to_the_cloud_whatever_the_config_says() {
    for (name, command) in COMMANDS {
        for flag in [None, Some(Location::Cloud)] {
            println!("{name} {flag:?}");
            let f = task_fixture();
            let disk = common::cloud_slot::full(&f.env, true);
            let backend = cloud_ready();
            assert_went_to_the_cloud(command(&f, flag, disk, &backend));
            assert!(backend.creates().is_empty(), "{:?}", backend.log());
        }
    }
}

/// An implicit cloud run needs no `cloud_slots`; one set works as well.
#[test]
fn a_task_run_with_no_flag_finishes_in_the_cloud_with_or_without_cloud_slots() {
    for slots in [None, Some(1)] {
        let f = task_fixture();
        let disk = match slots {
            None => sbxm::disk::Guard::default(),
            Some(_) => common::cloud_slot::free(&f.env),
        };
        let (path, id) = spec(&f);
        let backend = cloud_backend(&cloud_fs(&f), &id, &[CLEAN]);
        let mut opts = run_options(&f, path, None);
        opts.disk = disk;

        task_run::run_spec(
            &f.env.config_dir(),
            &opts,
            None,
            &backend,
            &FakeGitHub::default(),
            &Probe,
            &FakeHostRunner::default(),
            &mut Vec::new(),
            &mut Vec::new(),
        )
        .unwrap();

        assert_eq!(task_record(&f, &id).location, Location::Cloud);
    }
}

// ---- M-1: config error during spec restart restores the old task ----

/// A `Confirm` that corrupts the config file (makes it unreadable TOML) before saying yes.
struct CorruptConfigThenYes<'a> {
    config_dir: &'a Path,
}

impl Confirm for CorruptConfigThenYes<'_> {
    fn is_interactive(&self) -> bool {
        true
    }

    fn confirm(&self, _prompt: &str) -> anyhow::Result<bool> {
        std::fs::write(self.config_dir.join("config.toml"), [0xff, 0xfe, 0xfd]).unwrap();
        Ok(true)
    }
}

#[test]
fn a_config_error_during_spec_restart_restores_the_old_task() {
    let f = fixture_with(
        "[sandbox]\nprofile = \"default\"\n\n[gates]\nsandbox = [\"cargo test\"]\n\n\
         [reviewer]\nharness = \"codex\"\n",
    );
    let s = spec_file(&f, "Build a thing.\n");
    let id = record::spec_id(&s).unwrap().0;
    let failing = FakeBackend::with_secrets(&["anthropic", "openai"]).with_exec_output_matching(
        "claude",
        ExecOutput {
            stdout: String::new(),
            stderr: "boom".into(),
            exit_code: Some(1),
        },
    );
    let opts = task_run::SpecOptions {
        repo_root: f.env.tmp.path().join("target-repo"),
        spec: s.clone(),
        worker_harness: None,
        worker_model: None,
        reviewer_harness: None,
        reviewer_model: None,
        time_limit: None,
        reviewer_time_limit: None,
        profile: None,
        base: Some("main".into()),
        repo: Some("o/r".into()),
        clone_source: Some(source(&f)),
        identity: Some(identity()),
        disk: Default::default(),
        location: None,
    };
    let first = task_run::run_spec(
        &f.env.config_dir(),
        &opts,
        None,
        &failing,
        &FakeGitHub::default(),
        &Probe,
        &FakeHostRunner::default(),
        &mut Vec::new(),
        &mut Vec::new(),
    );
    assert!(first.is_err());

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
        .with_exec_output_matching("codex", ok(common::task_fixture::CODEX_DONE))
        .with_exec_hook(move |sandbox, exec| {
            worker(sandbox, exec);
            reviewer(sandbox, exec);
        });

    let result = task_run::run_spec(
        &f.env.config_dir(),
        &opts,
        Some(&task_start::Restart {
            confirm: &CorruptConfigThenYes {
                config_dir: &f.env.config_dir(),
            },
            yes: false,
        }),
        &backend,
        &FakeGitHub::default(),
        &Probe,
        &FakeHostRunner::default(),
        &mut Vec::new(),
        &mut Vec::new(),
    );

    let message = format!("{:#}", result.unwrap_err());
    assert!(message.contains("the old task was discarded"), "{message}");
    assert!(message.contains("put back"), "{message}");
    assert!(backend.creates().is_empty(), "nothing started");
    assert!(
        record::task_dir(&f.env.base_dir(), &id)
            .join("repo.git")
            .is_dir(),
        "the old task was put back"
    );
    assert!(
        !sbxm::task::finish::has_leftover(&f.env.base_dir(), &id),
        "nothing left set aside"
    );
}

// ---- a task made here before the setting ----

/// What `task.json` holds now.
fn record_text(f: &Fixture, id: &str) -> String {
    std::fs::read_to_string(record::task_dir(&f.env.base_dir(), id).join("task.json")).unwrap()
}

/// `result` is the refusal, the task left as `before` and nothing asked of `sbx`.
fn assert_old_task_refused(
    f: &Fixture,
    id: &str,
    before: &str,
    backend: &FakeBackend,
    result: anyhow::Result<()>,
) {
    assert_eq!(format!("{:#}", result.unwrap_err()), refusal(&f.env));
    assert!(backend.log().is_empty(), "{:?}", backend.log());
    assert_eq!(record_text(f, id), before);
}

/// Task `issue-41`, worked in a local sandbox, on a PC that is cloud-only since.
fn old_local_task() -> (Fixture, &'static str) {
    let f = fixture_with(LOCAL_TOML);
    let worker = play(
        &f.env.base_dir().join("tasks").join("issue-41"),
        "main",
        "issue-41",
        Play {
            commits: vec!["a.txt".into()],
            result_md: Some(b"done".to_vec()),
            bundle_bytes: None,
        },
    );
    let backend = common::task_fixture::backend()
        .with_exec_output_matching("claude", ok(CLAUDE_DONE))
        .with_exec_hook(move |sandbox, exec| worker(sandbox, exec));
    worked_task(&f, &backend);
    set_slots(&f.env, 0);
    (f, "issue-41")
}

fn gates(f: &Fixture, dry_run: bool, backend: &FakeBackend) -> anyhow::Result<()> {
    task_gates::run(
        &f.env.config_dir(),
        &task_gates::Options {
            repo_root: repo_root(f),
            issue: 41,
            tiers: sbxm::task::pipeline::Tiers::ALL,
            dry_run,
            identity: None,
            disk: Default::default(),
        },
        backend,
        &Probe,
        &FakeHostRunner::default(),
        &mut Vec::new(),
    )
}

fn resume(f: &Fixture, target: task_resume::Target, backend: &FakeBackend) -> anyhow::Result<()> {
    task_resume::run(
        &f.env.config_dir(),
        &task_resume::Options {
            repo_root: repo_root(f),
            target,
            rounds: None,
            should_fix: false,
            disk: Default::default(),
            identity: Some(identity()),
            forget_ambiguous: false,
        },
        backend,
        &FakeGitHub::default(),
        &Probe,
        &FakeHostRunner::default(),
        &mut Vec::new(),
        &mut Vec::new(),
    )
}

#[test]
fn gates_of_a_local_task_are_refused() {
    let (f, id) = old_local_task();
    let before = record_text(&f, id);
    let backend = cloud_ready();
    let result = gates(&f, false, &backend);
    assert_old_task_refused(&f, id, &before, &backend, result);
}

#[test]
fn a_dry_run_of_a_local_tasks_gates_still_runs() {
    let (f, _) = old_local_task();
    gates(&f, true, &cloud_ready()).unwrap();
}

#[test]
fn resume_of_a_local_task_is_refused() {
    let (f, id) = old_local_task();
    let before = record_text(&f, id);
    let backend = cloud_ready();
    let result = resume(&f, task_resume::Target::Issue(41), &backend);
    assert_old_task_refused(&f, id, &before, &backend, result);
}

#[test]
fn a_review_of_a_local_task_is_refused() {
    let (f, id) = old_local_task();
    let before = record_text(&f, id);
    let backend = cloud_ready();
    let result = review_old_task(&f, task_review::Target::Issue(41), &backend);
    assert_old_task_refused(&f, id, &before, &backend, result);
}

fn review_old_task(
    f: &Fixture,
    target: task_review::Target,
    backend: &FakeBackend,
) -> anyhow::Result<()> {
    task_review::run(
        &f.env.config_dir(),
        &task_review::Options {
            repo_root: repo_root(f),
            target,
            repo: None,
            base: None,
            clone_source: None,
            reviewer_harness: None,
            reviewer_model: None,
            reviewer_time_limit: None,
            time_limit: None,
            profile: None,
            resolved_spec_id: None,
            force: false,
            disk: Default::default(),
            location: None,
            identity: None,
        },
        backend,
        &FakeGitHub::default(),
        &Probe,
        &FakeHostRunner::default(),
        &mut Vec::new(),
        &mut Vec::new(),
    )
}

/// A fix that is ready and only needs its push makes no sandbox, so it is still resumed.
#[test]
fn resume_still_pushes_a_ready_local_fix() {
    let f = common::fix_task::config();
    let head = common::fix_task::new_head(&f);
    let id = common::fix_task::ready_fix(&f, &head);
    set_slots(&f.env, 0);
    let backend = cloud_ready().failing_list();

    task_resume::run(
        &f.env.config_dir(),
        &task_resume::Options {
            repo_root: repo_root(&f),
            target: task_resume::Target::Pr(7),
            rounds: None,
            should_fix: false,
            disk: Default::default(),
            identity: Some(identity()),
            forget_ambiguous: false,
        },
        &backend,
        &common::fix_task::github_at(&head),
        &Probe,
        &FakeHostRunner::default(),
        &mut Vec::new(),
        &mut Vec::new(),
    )
    .unwrap();

    assert!(backend.creates().is_empty(), "{:?}", backend.log());
    assert_ne!(common::fix_task::origin_head(&f), head, "{id} was pushed");
}

// ---- M6 review S-1: the local refusal comes before any question to the daemon ----

/// A local task whose worker finished, with no fix round left and no sandbox open, on a PC that
/// is cloud-only since. `issue`: `issue-41`, else a spec task. Returns its spec file and id.
fn finished_local_worker(issue: bool) -> (Fixture, PathBuf, String) {
    let f = fixture_with(&format!("{LOCAL_TOML}\n[worker]\nfix_rounds = 0\n"));
    let spec = spec_file(&f, "Build a thing.\n");
    let id = match issue {
        true => "issue-41".to_owned(),
        false => record::spec_id(&spec).unwrap().0,
    };
    let worker = play(
        &f.env.base_dir().join("tasks").join(&id),
        "main",
        &id,
        Play {
            commits: vec!["a.txt".into()],
            result_md: Some(b"done".to_vec()),
            bundle_bytes: None,
        },
    );
    let backend = common::task_fixture::backend()
        .with_exec_output_matching("claude", ok(CLAUDE_DONE))
        .with_exec_hook(move |sandbox, exec| worker(sandbox, exec));
    let github = FakeGitHub::default();
    let source = source(&f);
    let context = ctx(&f, &source, &backend, &github);
    let mut prepared = match issue {
        true => pipeline::prepare(&context, &issue_text(41)),
        false => pipeline::prepare_spec(&context, &spec),
    }
    .unwrap();
    pipeline::run_worker(&context, &mut prepared).unwrap();
    pipeline::release_local_worker(&backend, &mut prepared);
    let task = task_record(&f, &id);
    assert_eq!(
        (task.stage, task.status),
        (record::Stage::Working, record::Status::Completed)
    );
    assert_eq!(task.fix_rounds, 0);
    assert!(task.sandboxes.iter().all(|e| e.removed_at.is_some()));
    set_slots(&f.env, 0);
    (f, spec, id)
}

fn unreachable_daemon() -> FakeBackend {
    FakeBackend::default().failing_list()
}

#[test]
fn resume_of_a_local_task_is_refused_before_the_daemon_is_asked() {
    for issue in [true, false] {
        let (f, spec, id) = finished_local_worker(issue);
        let before = record_text(&f, &id);
        let backend = unreachable_daemon();
        let target = match issue {
            true => task_resume::Target::Issue(41),
            false => task_resume::Target::Spec(spec),
        };

        let result = resume(&f, target, &backend);

        assert_old_task_refused(&f, &id, &before, &backend, result);
    }
}

#[test]
fn a_review_of_a_local_task_is_refused_before_the_daemon_is_asked() {
    for issue in [true, false] {
        let (f, spec, id) = finished_local_worker(issue);
        let before = record_text(&f, &id);
        let backend = unreachable_daemon();
        let target = match issue {
            true => task_review::Target::Issue(41),
            false => task_review::Target::Spec(spec),
        };

        let result = review_old_task(&f, target, &backend);

        assert_old_task_refused(&f, &id, &before, &backend, result);
    }
}

#[test]
fn a_dry_run_of_gates_needs_no_daemon() {
    let (f, _) = old_local_task();
    gates(&f, true, &unreachable_daemon()).unwrap();
}

// ---- the loop ----

/// The loop's fixture on a cloud-only PC.
fn loop_fixture(cloud_slots: Option<u32>) -> several::Fixture {
    let f = several::fixture(cloud_slots);
    set_slots(&f.env, 0);
    f
}

fn never() -> bool {
    false
}

/// Issues 1 (`run-local`), 2 (`run-cloud`) and 3 (no location label).
fn labelled() -> FakeGitHub {
    several::github(&[(1, &["run-local"]), (2, &["run-cloud"]), (3, &[])])
}

const SKIPPED: &str = "run-local, but this PC runs no local sandboxes: sandbox_slots = 0";

#[test]
fn the_loop_skips_run_local_issues_and_takes_the_others_to_the_cloud() {
    for cloud_slots in [1, 2] {
        let f = loop_fixture(Some(cloud_slots));
        let play = several::Play::new(&f.base());

        let run = several::run_loop(&f, &play, &labelled(), &never);

        run.result.unwrap();
        let mut starts: Vec<String> = play.events();
        starts.retain(|e| e.starts_with("start"));
        starts.sort();
        assert_eq!(
            starts,
            ["start 2 run cloud", "start 3 run cloud"],
            "{}",
            run.out
        );
        assert!(
            run.out.contains(&format!("skipped #1 Fix 1: {SKIPPED}")),
            "{}",
            run.out
        );
    }
}

/// The refusal of a loop with `cloud_slots` unset (decision 354).
fn needs_cloud_slots(env: &Env) -> String {
    format!(
        "{}, so the loop needs cloud_slots; set [resources] cloud_slots there",
        refusal(env)
    )
}

#[test]
fn the_loop_refuses_to_start_without_cloud_slots() {
    let f = loop_fixture(None);
    let play = several::Play::new(&f.base());

    let run = several::run_loop(&f, &play, &labelled(), &never);

    assert_eq!(
        format!("{:#}", run.result.unwrap_err()),
        needs_cloud_slots(&f.env)
    );
    assert!(play.events().is_empty(), "{:?}", play.events());
    assert!(!f.base().join(".sbxm").exists(), "no lock, no log");
}

fn loop_opts(f: &several::Fixture) -> task_loop::Options {
    task_loop::Options {
        repo_root: f.repo_root.clone(),
        issues: Vec::new(),
        cap: None,
        repo: Some("o/r".into()),
        wait: false,
    }
}

fn check(f: &several::Fixture, gh: &FakeGitHub) -> anyhow::Result<String> {
    let mut out = Vec::new();
    task_loop::check(&f.env.config_dir(), &loop_opts(f), gh, &Probe, &mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

#[test]
fn check_says_what_the_loop_would_do() {
    let unset = loop_fixture(None);
    let err = check(&unset, &labelled()).unwrap_err();
    assert_eq!(format!("{err:#}"), needs_cloud_slots(&unset.env));

    let out = check(&loop_fixture(Some(1)), &labelled()).unwrap();
    assert!(out.contains(&format!("#1 Fix 1: skip: {SKIPPED}")), "{out}");
    assert!(
        out.contains("command: sbxm task loop --issue 2 --issue 3"),
        "{out}"
    );
}

/// PR 110 was opened by a task that ran here before the setting: its queued fix runs in the
/// cloud, never waiting for a local slot.
#[test]
fn a_queued_fix_of_a_pr_made_locally_runs() {
    let f = loop_fixture(Some(1));
    several::loop_pr(&f.base(), 10, 110, Location::Local);
    let queue = sbxm::task::jobs::queue_dir(&f.base());
    std::fs::create_dir_all(&queue).unwrap();
    std::fs::write(queue.join("fix.json"), r#"{"kind": "fix", "pr": 110}"#).unwrap();
    let play = several::Play::new(&f.base());
    let gh = several::github(&[]).with_pr(several::pr(110));

    let run = several::run_loop(&f, &play, &gh, &never);

    run.result.unwrap();
    assert!(
        play.events().contains(&"resolve 110".to_owned()),
        "{:?} {}",
        play.events(),
        run.out
    );
}

/// A queued job that needs a local sandbox ends with its command's own refusal: a pool with no
/// slot is never waited for.
#[test]
fn a_queued_template_job_ends_instead_of_waiting_for_a_local_slot() {
    let f = loop_fixture(Some(1));
    f.env.write_profile("default", "[template]\nallow = []\n");
    let queue = sbxm::task::jobs::queue_dir(&f.base());
    std::fs::create_dir_all(&queue).unwrap();
    std::fs::write(
        queue.join("template.json"),
        r#"{"kind": "template", "profile": "default"}"#,
    )
    .unwrap();
    let play = several::Play::new(&f.base());

    let run = several::run_loop(&f, &play, &several::github(&[]), &never);

    run.result.unwrap();
    let done = sbxm::task::jobs::done_dir(&f.base()).join("template.json");
    let result = std::fs::read_to_string(&done)
        .unwrap_or_else(|e| panic!("the job didn't end ({e}): {}", run.out));
    // The fake steps build no template; the real ones refuse as `template build` does.
    assert!(
        result.contains("no template build of default here"),
        "{result}"
    );
}

// ---- status ----

/// The plan's done check: `sbxm status` says why the loop passes a `run-local` issue over, and
/// that there are no local slots to hold.
#[test]
fn status_says_why_a_run_local_issue_waits() {
    let f = loop_fixture(Some(1));
    let config = load(&f.env);
    let mut env = sbxm::commands::status::Env::real(&config);
    env.terminal = false;
    let gh = labelled();
    let source = sbxm::commands::status::LoopSource {
        github: &gh,
        repo: Ok("o/r".into()),
    };
    let mut out = Vec::new();

    sbxm::commands::status::run_with(
        &f.base(),
        &FakeBackend::default(),
        &Probe,
        &env,
        None,
        Some(&source),
        &mut out,
    )
    .unwrap();

    let out = String::from_utf8(out).unwrap();
    assert!(out.contains(&format!("blocked: {SKIPPED}")), "{out}");
    assert!(
        out.contains("sandbox slots: none, sandbox_slots = 0 (this PC runs no local sandboxes)"),
        "{out}"
    );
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

// ---- M-4: cloud preflight errors on a cloud-only PC never suggest --local ----

/// Every cloud preflight refusal on a PC with `sandbox_slots = 0` omits the `--local` hint,
/// because `--local` is itself refused there (decision 353).
#[test]
fn cloud_only_preflight_errors_never_suggest_local() {
    let f = task_fixture();
    let old_sbx = FakeBackend::with_secrets(&["anthropic"]).with_version("0.55.1");
    let result = start_spec(&f, None, Default::default(), &old_sbx);
    let message = format!("{:#}", result.unwrap_err());
    assert!(
        message.contains("sbx 0.55.1 is older than"),
        "got the version error: {message}"
    );
    assert!(
        !message.contains("--local"),
        "cloud-only PC must not suggest --local: {message}"
    );
}
