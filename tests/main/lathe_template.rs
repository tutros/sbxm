//! Issue 805: `lathe template build|ls|rm`, the factory's handling: the library's template
//! commands with the task check. The handling is called here with a fake backend, as `sbx` 0.55
//! refuses the commands from a binary.

use std::path::PathBuf;

use crate::common::{self, Env};

use sbxm::backend::{FakeBackend, SandboxBackend, TemplateImage};
use sbxm::cli::TemplateCommand;
use sbxm::factory;
use sbxm::harness::Harness;
use sbxm::template::Record;

const TAG: &str = "sbxm-default-claude:0123456789ab-20231114t2213";

fn image() -> TemplateImage {
    let (repository, tag) = TAG.split_once(':').unwrap();
    TemplateImage {
        id: "sha256:1".into(),
        repository: format!("docker.io/library/{repository}"),
        tag: tag.into(),
        created_at: "2023-11-14T22:13:20Z".into(),
        size: 1_500_000_000,
    }
}

fn backend() -> FakeBackend {
    FakeBackend::default()
        .with_deferred_features()
        .with_version(sbxm::backend::SBX_MIN)
        .with_templates(vec![image()])
}

fn env_with_record() -> Env {
    let env = Env::new();
    Record {
        tag: TAG.into(),
        template_hash: "0123456789ab".repeat(5) + "0123",
        warm: false,
        lock_files: Vec::new(),
        lock_hash: None,
        sbx_version: "0.55.2".into(),
        size_bytes: 1_500_000_000,
        created_at: "2023-11-14T22:13:20Z".into(),
        previous: Vec::new(),
    }
    .save(&env.base_dir(), "default-claude")
    .unwrap();
    env
}

/// What `lathe template ...` printed.
fn run(env: &Env, command: TemplateCommand, backend: &FakeBackend) -> anyhow::Result<String> {
    let mut out = Vec::new();
    factory::template::run(
        &env.config_dir(),
        command,
        backend,
        &mut out,
        &mut Vec::new(),
    )?;
    Ok(String::from_utf8(out).unwrap())
}

fn rm() -> TemplateCommand {
    TemplateCommand::Rm {
        profile: "default".into(),
        harness: Harness::Claude,
    }
}

#[test]
fn rm_is_refused_naming_the_task_that_uses_the_template() {
    let env = env_with_record();
    let id = common::template_task(&env, TAG);
    let backend = backend();

    let err = run(&env, rm(), &backend).unwrap_err();

    assert!(
        format!("{err:#}").contains(&format!("template {TAG} is in use by task {id}")),
        "{err:#}"
    );
    assert!(backend.log().is_empty(), "{:?}", backend.log());
}

#[test]
fn rm_is_not_refused_by_a_task_that_uses_another_template() {
    let env = env_with_record();
    common::template_task(&env, "sbxm-other-claude:0123456789ab-20231114t2213");
    let backend = backend();

    let out = run(&env, rm(), &backend).unwrap();

    assert_eq!(out, format!("removed template {TAG}\n"));
    assert!(backend.template_ls().unwrap().is_empty());
}

#[test]
fn ls_counts_the_tasks() {
    let env = env_with_record();
    common::template_task(&env, TAG);

    let out = run(&env, TemplateCommand::Ls, &backend()).unwrap();

    assert!(out.contains("used by 1"), "{out}");
    assert!(!out.contains("aren't counted"), "{out}");
}

#[test]
fn build_keeps_a_previous_template_a_task_uses_and_removes_an_unused_one() {
    for (used, removed) in [(TAG, false), ("another:tag", true)] {
        let env = env_with_record();
        env.write_profile("default", "[template]\nallow = []\n");
        let id = common::template_task(&env, used);
        let backend = backend();

        let out = run(
            &env,
            TemplateCommand::Build {
                profile: "default".into(),
                harness: Harness::Claude,
                warm: None,
                ignore_disk: true,
                no_wait: true,
            },
            &backend,
        )
        .unwrap();

        if removed {
            assert!(
                out.contains(&format!("removed previous template {TAG}")),
                "{out}"
            );
        } else {
            assert!(out.contains(&format!("still used by task {id};")), "{out}");
        }
    }
}

// What the handler hands on to the library (review S-1): each test fails if its value is dropped.

fn build(harness: Harness, warm: Option<PathBuf>, ignore_disk: bool) -> TemplateCommand {
    TemplateCommand::Build {
        profile: "default".into(),
        harness,
        warm,
        ignore_disk,
        no_wait: true,
    }
}

/// An env whose `default` opts in to templates, with no template yet.
fn env_to_build() -> Env {
    let env = Env::new();
    env.write_profile("default", "[template]\nallow = []\n");
    env
}

fn built_record(env: &Env, key: &str) -> Record {
    Record::load(&env.base_dir(), key).unwrap().unwrap()
}

#[test]
fn build_hands_on_the_repo_to_warm_from() {
    let env = env_to_build();
    let repo = env.tmp.path().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::write(
        repo.join("sbxm-task.toml"),
        "[warm]\ncommands = [\"npm ci\"]\nlock_files = [\"package-lock.json\"]\n",
    )
    .unwrap();
    std::fs::write(repo.join("package-lock.json"), "{}").unwrap();
    let backend = backend();

    run(&env, build(Harness::Claude, Some(repo), true), &backend).unwrap();

    let execs = backend.execs();
    assert_eq!(execs.len(), 1, "{execs:?}");
    let command = execs[0].1.argv.last().unwrap();
    assert!(command.ends_with("npm ci"), "{command}");
    let record = built_record(&env, "default-claude");
    assert!(record.warm);
    assert_eq!(record.lock_files, ["package-lock.json"]);
}

#[test]
fn build_hands_on_the_harness() {
    let env = env_to_build();

    run(&env, build(Harness::Codex, None, true), &backend()).unwrap();

    built_record(&env, "default-codex");
}

#[test]
fn build_hands_on_ignore_disk() {
    let env = env_to_build();
    let state = env.tmp.path().join("state");
    std::fs::create_dir(&state).unwrap();
    env.set_config(&format!(
        "sandbox_state_dir = {}\nmin_free_disk = \"1000000g\"",
        common::toml_path(&state)
    ));

    let err = run(&env, build(Harness::Claude, None, false), &backend()).unwrap_err();
    assert!(format!("{err:#}").contains("free on "), "{err:#}");

    run(&env, build(Harness::Claude, None, true), &backend()).unwrap();
}

#[test]
fn rm_hands_on_the_harness() {
    let env = env_with_record();
    let record = built_record(&env, "default-claude");
    record.save(&env.base_dir(), "default-codex").unwrap();

    run(
        &env,
        TemplateCommand::Rm {
            profile: "default".into(),
            harness: Harness::Codex,
        },
        &backend(),
    )
    .unwrap();

    assert!(
        Record::load(&env.base_dir(), "default-codex")
            .unwrap()
            .is_none()
    );
    built_record(&env, "default-claude");
}
