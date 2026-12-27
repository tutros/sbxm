//! Milestone 3 slice 7: `sbxm template ls` and `sbxm template rm` (decisions 205, 206).

use crate::common;

use assert_cmd::Command;
use common::Env;
use sbxm::backend::{FakeBackend, SandboxBackend, TemplateImage};
use sbxm::commands::template_rm;
use sbxm::harness::Harness;
use sbxm::template::{Record, UnreadTasks};

pub(crate) const NOW: u64 = 1_700_000_000;
pub(crate) const TAG: &str = "sbxm-default-claude:0123456789ab-20231114t2213";
const OLD: &str = "sbxm-default-claude:0123456789ab-20231113t1000";

pub(crate) fn image(reference: &str) -> TemplateImage {
    let (repository, tag) = reference.split_once(':').unwrap();
    TemplateImage {
        id: "sha256:1".into(),
        repository: format!("docker.io/library/{repository}"),
        tag: tag.into(),
        created_at: "2023-11-14T22:13:20Z".into(),
        size: 1_500_000_000,
    }
}

pub(crate) fn record_path(env: &Env, key: &str) -> std::path::PathBuf {
    env.base_dir()
        .join(".sbxm")
        .join("templates")
        .join(format!("{key}.json"))
}

/// Writes the record of `default-<harness>` naming `tag` and `previous`.
pub(crate) fn write_record(env: &Env, harness: Harness, tag: &str, previous: &[&str]) {
    Record {
        tag: tag.into(),
        template_hash: "0123456789ab".repeat(5) + "0123",
        warm: false,
        lock_files: Vec::new(),
        lock_hash: None,
        sbx_version: "0.46.0".into(),
        size_bytes: 1_500_000_000,
        created_at: "2023-11-14T22:13:20Z".into(),
        previous: previous.iter().map(|t| (*t).to_owned()).collect(),
    }
    .save(&env.base_dir(), &format!("default-{}", harness.as_str()))
    .unwrap();
}

pub(crate) fn backend_with(tags: &[&str]) -> FakeBackend {
    FakeBackend::default()
        .with_deferred_features()
        .with_templates(tags.iter().map(|t| image(t)).collect())
}

fn options(harness: Harness) -> template_rm::Options {
    template_rm::Options {
        profile: "default".into(),
        harness,
    }
}

fn rm(env: &Env, options: &template_rm::Options, backend: &FakeBackend) -> anyhow::Result<String> {
    let mut out = Vec::new();
    template_rm::run(&env.config_dir(), options, backend, &UnreadTasks, &mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

/// The refusal, after checking that no template was removed and the record is still there.
fn refused(env: &Env, options: &template_rm::Options, backend: &FakeBackend) -> String {
    let before = backend.template_ls().unwrap();
    let err = rm(env, options, backend).unwrap_err();
    assert!(
        !backend.log().iter().any(|l| l.starts_with("template-rm")),
        "{:?}",
        backend.log()
    );
    assert_eq!(backend.template_ls().unwrap(), before);
    format!("{err:#}")
}

/// Records `tag` as the template of project `demo`'s Claude sandbox.
pub(crate) fn sandbox_uses(env: &Env, tag: &str) {
    harness_sandbox_uses(env, Harness::Claude, tag);
}

/// Records `tag` as the template of project `demo`'s `harness` sandbox.
fn harness_sandbox_uses(env: &Env, harness: Harness, tag: &str) {
    let mut state = sbxm::state::State::default();
    state.sandboxes.insert(
        harness.as_str().into(),
        sbxm::state::SandboxState {
            sandbox: format!("sbxm-demo-{}", harness.as_str()),
            workspace: env.base_dir().join("demo"),
            created_at: NOW,
            profile: Some("default".into()),
            config_hash: None,
            template: Some(tag.into()),
        },
    );
    state
        .save(&env.base_dir().join(".sbxm").join("demo"))
        .unwrap();
}

/// Writes a task's record naming `tag`: `sbxm` reads none, so any entry counts.
pub(crate) fn task_uses(env: &Env, tag: &str) {
    let dir = env.base_dir().join(".sbxm").join("tasks").join("issue-7");
    std::fs::create_dir_all(&dir).unwrap();
    let record = serde_json::json!({ "reviewer": { "template": tag } });
    std::fs::write(dir.join("task.json"), record.to_string()).unwrap();
}

#[test]
fn removes_the_template_and_its_record() {
    let env = Env::new();
    write_record(&env, Harness::Claude, TAG, &[]);
    let backend = backend_with(&[TAG]);

    let out = rm(&env, &options(Harness::Claude), &backend).unwrap();

    assert_eq!(backend.log(), vec![format!("template-rm {TAG}")]);
    assert!(backend.template_ls().unwrap().is_empty());
    assert!(!record_path(&env, "default-claude").exists());
    assert_eq!(out, format!("removed template {TAG}\n"));
}

#[test]
fn removes_the_previous_tags_the_record_kept() {
    let env = Env::new();
    write_record(&env, Harness::Claude, TAG, &[OLD]);
    let backend = backend_with(&[OLD, TAG]);

    rm(&env, &options(Harness::Claude), &backend).unwrap();

    assert!(backend.template_ls().unwrap().is_empty());
    assert!(!record_path(&env, "default-claude").exists());
}

#[test]
fn the_harness_flag_picks_that_harness_s_record() {
    let env = Env::new();
    let codex = "sbxm-default-codex:0123456789ab-20231114t2213";
    write_record(&env, Harness::Claude, TAG, &[]);
    write_record(&env, Harness::Codex, codex, &[]);
    let backend = backend_with(&[TAG, codex]);

    rm(&env, &options(Harness::Codex), &backend).unwrap();

    assert_eq!(backend.log(), vec![format!("template-rm {codex}")]);
    assert!(record_path(&env, "default-claude").exists());
    assert!(!record_path(&env, "default-codex").exists());
}

#[test]
fn refused_while_a_sandbox_uses_it() {
    let env = Env::new();
    write_record(&env, Harness::Claude, TAG, &[]);
    sandbox_uses(&env, TAG);
    let backend = backend_with(&[TAG]);

    let message = refused(&env, &options(Harness::Claude), &backend);

    assert!(
        message.contains(&format!(
            "template {TAG} is in use by sandbox sbxm-demo-claude; remove those first"
        )),
        "{message}"
    );
    assert!(record_path(&env, "default-claude").exists());
}

#[test]
fn an_in_use_refusal_names_sbxm_rm_with_the_harness_of_a_claude_sandbox() {
    let env = Env::new();
    write_record(&env, Harness::Claude, TAG, &[]);
    sandbox_uses(&env, TAG);
    let backend = backend_with(&[TAG]);

    let message = refused(&env, &options(Harness::Claude), &backend);

    // `--harness` is required on `sbxm rm` (decision 135), so even the default harness is named.
    assert!(
        message.ends_with("remove those first: `sbxm rm demo --harness claude`"),
        "{message}"
    );
}

#[test]
fn an_in_use_refusal_names_sbxm_rm_with_a_codex_or_pi_sandbox_s_harness() {
    for harness in [Harness::Codex, Harness::Pi] {
        let env = Env::new();
        let tag = format!(
            "sbxm-default-{}:0123456789ab-20231114t2213",
            harness.as_str()
        );
        write_record(&env, harness, &tag, &[]);
        harness_sandbox_uses(&env, harness, &tag);
        let backend = backend_with(&[&tag]);

        let message = refused(&env, &options(harness), &backend);

        assert!(
            message.ends_with(&format!(
                "remove those first: `sbxm rm demo --harness {}`",
                harness.as_str()
            )),
            "{message}"
        );
    }
}

#[test]
fn refused_while_a_previous_tag_is_in_use() {
    let env = Env::new();
    write_record(&env, Harness::Claude, TAG, &[OLD]);
    sandbox_uses(&env, OLD);
    let backend = backend_with(&[OLD, TAG]);

    let message = refused(&env, &options(Harness::Claude), &backend);

    assert!(
        message.contains(&format!(
            "template {OLD} is in use by sandbox sbxm-demo-claude"
        )),
        "{message}"
    );
}

#[test]
fn refused_while_a_build_of_the_key_holds_the_lock() {
    let env = Env::new();
    write_record(&env, Harness::Claude, TAG, &[]);
    let lock = record_path(&env, "default-claude").with_extension("build.json");
    std::fs::write(&lock, "{}").unwrap();
    let backend = backend_with(&[TAG]);

    let message = refused(&env, &options(Harness::Claude), &backend);

    assert!(
        message.contains(&format!(
            "a template build of default-claude is running or was interrupted ({}); \
             wait for it, or delete that file if no build is running",
            lock.display()
        )),
        "{message}"
    );
    assert!(record_path(&env, "default-claude").exists());
}

#[test]
fn refused_without_a_record_before_any_sbx_call() {
    let env = Env::new();
    let backend = backend_with(&[TAG]);

    let message = refused(&env, &options(Harness::Claude), &backend);

    assert!(backend.log().is_empty(), "{:?}", backend.log());
    assert!(
        message.contains(
            "profile 'default' has no template for claude; `sbxm template ls` lists the templates"
        ),
        "{message}"
    );
}

#[test]
fn an_invalid_profile_name_is_refused() {
    let env = Env::new();
    let backend = backend_with(&[]);

    let message = refused(
        &env,
        &template_rm::Options {
            profile: "../x".into(),
            harness: Harness::Claude,
        },
        &backend,
    );

    assert!(message.contains("invalid profile name '../x'"), "{message}");
    assert!(backend.log().is_empty());
}

#[test]
fn an_image_already_gone_only_loses_its_record() {
    let env = Env::new();
    write_record(&env, Harness::Claude, TAG, &[]);
    let backend = backend_with(&[]);

    rm(&env, &options(Harness::Claude), &backend).unwrap();

    assert!(backend.log().is_empty(), "{:?}", backend.log());
    assert!(!record_path(&env, "default-claude").exists());
}

#[test]
fn a_failed_removal_keeps_the_record() {
    let env = Env::new();
    write_record(&env, Harness::Claude, TAG, &[]);
    let backend = backend_with(&[TAG]).failing_template_rm();

    let err = rm(&env, &options(Harness::Claude), &backend).unwrap_err();

    let message = format!("{err:#}");
    assert!(
        message.contains(&format!(
            "could not remove template {TAG}; run `sbxm template rm default` again"
        )),
        "{message}"
    );
    assert!(record_path(&env, "default-claude").exists());
}

#[test]
fn a_failed_codex_removal_names_the_retry_with_its_harness() {
    let env = Env::new();
    let codex = "sbxm-default-codex:0123456789ab-20231114t2213";
    write_record(&env, Harness::Codex, codex, &[]);
    let backend = backend_with(&[codex]).failing_template_rm();

    let err = rm(&env, &options(Harness::Codex), &backend).unwrap_err();

    let message = format!("{err:#}");
    assert!(
        message.contains(&format!(
            "could not remove template {codex}; run `sbxm template rm default --harness codex` again"
        )),
        "{message}"
    );
    assert!(record_path(&env, "default-codex").exists());
}

#[test]
fn refused_when_a_project_s_state_json_is_invalid_before_listing_templates() {
    let env = Env::new();
    write_record(&env, Harness::Claude, TAG, &[]);
    let project = env.base_dir().join(".sbxm").join("demo");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("state.json"), "not json").unwrap();
    // A `template_ls` call would fail with its own message instead of the state's.
    let backend = backend_with(&[TAG]).failing_template_ls();

    let message = format!(
        "{:#}",
        rm(&env, &options(Harness::Claude), &backend).unwrap_err()
    );

    assert!(message.contains("state.json"), "{message}");
    assert!(!message.contains("template_ls"), "{message}");
    assert!(backend.log().is_empty(), "{:?}", backend.log());
    assert!(record_path(&env, "default-claude").exists());
}

#[test]
fn a_failed_removal_of_the_first_tag_removes_nothing_and_keeps_the_record() {
    let env = Env::new();
    write_record(&env, Harness::Claude, TAG, &[OLD]);
    let backend = backend_with(&[OLD, TAG]).failing_template_rm_for(OLD);

    let err = rm(&env, &options(Harness::Claude), &backend).unwrap_err();

    assert!(
        format!("{err:#}").contains(&format!("could not remove template {OLD}")),
        "{err:#}"
    );
    assert_eq!(backend.log(), vec![format!("template-rm {OLD}")]);
    assert_eq!(backend.template_ls().unwrap(), vec![image(OLD), image(TAG)]);
    assert!(record_path(&env, "default-claude").exists());
}

#[test]
fn a_failed_removal_after_a_previous_tag_went_keeps_the_record_and_a_rerun_finishes() {
    let env = Env::new();
    write_record(&env, Harness::Claude, TAG, &[OLD]);
    let backend = backend_with(&[OLD, TAG]).failing_template_rm_for(TAG);

    let err = rm(&env, &options(Harness::Claude), &backend).unwrap_err();

    assert!(
        format!("{err:#}").contains(&format!(
            "could not remove template {TAG}; run `sbxm template rm default` again"
        )),
        "{err:#}"
    );
    assert_eq!(
        backend.log(),
        vec![format!("template-rm {OLD}"), format!("template-rm {TAG}")]
    );
    assert_eq!(backend.template_ls().unwrap(), vec![image(TAG)]);
    assert!(record_path(&env, "default-claude").exists());

    // The rerun, once `sbx` can remove the current tag: the gone tag is skipped.
    let rerun = backend_with(&[TAG]);
    let out = rm(&env, &options(Harness::Claude), &rerun).unwrap();

    assert_eq!(rerun.log(), vec![format!("template-rm {TAG}")]);
    assert!(rerun.template_ls().unwrap().is_empty());
    assert!(!record_path(&env, "default-claude").exists());
    assert_eq!(out, format!("removed template {TAG}\n"));
}

#[test]
fn the_cli_runs_template_rm_and_reports_a_refusal() {
    let env = Env::new();

    let output = Command::cargo_bin("sbxm")
        .unwrap()
        .env("SBXM_CONFIG_DIR", env.config_dir())
        .args(["template", "rm", "default", "--harness", "codex"])
        .output()
        .unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("is not on sbx 0.55 yet; follow-up #752"),
        "{stderr}"
    );
}

// `template ls`.

#[test]
fn the_cli_runs_template_ls() {
    let env = Env::new();

    let output = Command::cargo_bin("sbxm")
        .unwrap()
        .env("SBXM_CONFIG_DIR", env.config_dir())
        .args(["template", "ls"])
        .output()
        .unwrap();

    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("is not on sbx 0.55 yet; follow-up #752"),
        "{stderr}"
    );
}
