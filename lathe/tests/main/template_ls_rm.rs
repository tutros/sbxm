//! Milestone 3 slice 7: `sbxm template ls` and `sbxm template rm` (decisions 205, 206).

use crate::common;
use common::Env;
use lathe::task::TemplateTasks;
use sbxm::backend::{FakeBackend, SandboxBackend, TemplateImage};
use sbxm::commands::{template_ls, template_rm};
use sbxm::harness::Harness;
use sbxm::template::Record;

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
    template_rm::run(
        &env.config_dir(),
        options,
        backend,
        &TemplateTasks,
        &mut out,
    )?;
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

/// Writes a task whose reviewer records `tag`; returns the task's id.
pub(crate) fn task_uses(env: &Env, tag: &str) -> String {
    kind_task_uses(env, lathe::task::record::Kind::Issue, 7, None, tag)
}

/// Writes a `kind` task whose reviewer records `tag`; returns the task's id.
fn kind_task_uses(
    env: &Env,
    kind: lathe::task::record::Kind,
    number: u32,
    id: Option<&str>,
    tag: &str,
) -> String {
    use lathe::task::record::{self, Agent, NewTask, Process};
    let mut task = record::Record::new(
        &NewTask {
            kind,
            number,
            repo: "o/r",
            title: "t",
            base: "main",
            branch: "b",
            config_hash: "h",
            id,
        },
        NOW,
        Process::new(1, NOW),
    );
    task.reviewer = Some(Agent {
        harness: "claude".into(),
        model: None,
        sandbox: "sbxm-task-7-review-claude".into(),
        workspace: "w".into(),
        profile: Some("default".into()),
        cpus: None,
        memory: None,
        template: Some(tag.into()),
        run: None,
        session: None,
    });
    record::write(&record::task_dir(&env.base_dir(), &task.id), &task).unwrap();
    task.id
}

/// Writes a task whose worker, not its reviewer, records `tag`; returns the task's id.
fn worker_task_uses(env: &Env, tag: &str) -> String {
    use lathe::task::record;
    let id = task_uses(env, tag);
    let dir = record::task_dir(&env.base_dir(), &id);
    let mut task = record::read(&dir.join("task.json")).unwrap();
    task.worker = task.reviewer.take();
    record::write(&dir, &task).unwrap();
    id
}

#[test]
fn refused_while_a_task_uses_it() {
    let env = Env::new();
    write_record(&env, Harness::Claude, TAG, &[]);
    let id = task_uses(&env, TAG);
    let backend = backend_with(&[TAG]);

    let message = refused(&env, &options(Harness::Claude), &backend);

    assert!(
        message.contains(&format!("in use by task {id}")),
        "{message}"
    );
}

#[test]
fn an_in_use_refusal_names_task_rm_for_each_kind_of_task() {
    use lathe::task::record::Kind;
    let env = Env::new();
    write_record(&env, Harness::Claude, TAG, &[]);
    let issue = kind_task_uses(&env, Kind::Issue, 7, None, TAG);
    let pr = kind_task_uses(&env, Kind::Pr, 12, None, TAG);
    let spec = kind_task_uses(&env, Kind::Spec, 0, Some("spec-demo-0123456789ab"), TAG);
    let backend = backend_with(&[TAG]);

    let message = refused(&env, &options(Harness::Claude), &backend);

    for (id, command) in [
        (issue, "`sbxm task rm --issue 7`"),
        (pr, "`sbxm task rm --pr 12`"),
        (spec, "`sbxm task rm --spec <its spec file>`"),
    ] {
        assert!(message.contains(&format!("task {id}")), "{message}");
        assert!(message.contains(command), "{message}");
    }
}

#[test]
fn refused_when_a_task_record_cannot_be_read() {
    let env = Env::new();
    write_record(&env, Harness::Claude, TAG, &[]);
    let id = task_uses(&env, "something-else");
    let path = lathe::task::record::task_dir(&env.base_dir(), &id).join("task.json");
    std::fs::write(&path, "not json").unwrap();
    let backend = backend_with(&[TAG]);

    refused(&env, &options(Harness::Claude), &backend);

    assert!(record_path(&env, "default-claude").exists());
}

#[test]
fn refused_when_the_tasks_folder_cannot_be_read() {
    let env = Env::new();
    write_record(&env, Harness::Claude, TAG, &[]);
    let tasks = lathe::task::record::tasks_root(&env.base_dir());
    std::fs::create_dir_all(tasks.parent().unwrap()).unwrap();
    std::fs::write(&tasks, "not a folder").unwrap();
    let backend = backend_with(&[TAG]);

    let message = refused(&env, &options(Harness::Claude), &backend);

    assert!(
        message.contains(&format!("cannot read {}", tasks.display())),
        "{message}"
    );
    assert!(record_path(&env, "default-claude").exists());
}

#[test]
fn refused_while_a_task_s_worker_uses_it() {
    let env = Env::new();
    write_record(&env, Harness::Claude, TAG, &[]);
    let id = worker_task_uses(&env, TAG);
    let backend = backend_with(&[TAG]);

    let message = refused(&env, &options(Harness::Claude), &backend);

    assert!(
        message.contains(&format!("template {TAG} is in use by task {id}")),
        "{message}"
    );
    assert!(record_path(&env, "default-claude").exists());
}

// `template ls`.

fn ls(env: &Env, backend: &FakeBackend) -> String {
    let mut out = Vec::new();
    template_ls::run(
        &env.config_dir(),
        &template_ls::Options {
            now: Some(NOW + 90_000),
        },
        backend,
        Some(&TemplateTasks),
        &mut out,
    )
    .unwrap();
    String::from_utf8(out).unwrap()
}

#[test]
fn ls_without_records_says_how_to_build_one_and_asks_no_sbx() {
    let env = Env::new();
    let backend = backend_with(&[]);

    let out = ls(&env, &backend);

    assert_eq!(
        out,
        "no templates; build one with `sbxm template build <profile>`\n"
    );
    assert!(backend.log().is_empty(), "{:?}", backend.log());
}

#[test]
fn ls_prints_one_line_per_record() {
    let env = Env::new();
    write_record(&env, Harness::Claude, TAG, &[]);

    let out = ls(&env, &backend_with(&[TAG]));

    assert_eq!(
        out,
        format!("default  claude  {TAG}  cold  1.4 GiB  1d01h old  used by 0\n")
    );
}

#[test]
fn ls_flags_a_record_whose_image_is_gone() {
    let env = Env::new();
    write_record(&env, Harness::Claude, TAG, &[]);

    let out = ls(&env, &backend_with(&[]));

    assert!(
        out.trim_end().ends_with(
            "used by 0  image missing; rebuild it with `sbxm template build default` or \
             remove the record with `sbxm template rm default`"
        ),
        "{out}"
    );
}

#[test]
fn ls_counts_the_sandboxes_and_tasks_using_any_of_a_record_s_tags() {
    let env = Env::new();
    write_record(&env, Harness::Claude, TAG, &[OLD]);
    sandbox_uses(&env, OLD);
    task_uses(&env, TAG);

    let out = ls(&env, &backend_with(&[OLD, TAG]));

    assert!(out.contains("used by 2  (+1 previous)"), "{out}");
}

#[test]
fn ls_skips_build_locks_and_temporary_files_and_sorts_the_records() {
    let env = Env::new();
    let codex = "sbxm-default-codex:0123456789ab-20231114t2213";
    write_record(&env, Harness::Codex, codex, &[]);
    write_record(&env, Harness::Claude, TAG, &[]);
    let dir = env.base_dir().join(".sbxm").join("templates");
    std::fs::write(dir.join("default-claude.build.json"), "{}").unwrap();
    std::fs::write(dir.join("default-claude.json.tmp"), "{}").unwrap();
    std::fs::create_dir_all(dir.join("build").join("default-claude")).unwrap();

    let out = ls(&env, &backend_with(&[TAG, codex]));

    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 2, "{out}");
    assert!(lines[0].starts_with("default  claude  "), "{out}");
    assert!(lines[1].starts_with("default  codex  "), "{out}");
}

#[test]
fn ls_still_lists_when_a_task_record_cannot_be_read() {
    let env = Env::new();
    write_record(&env, Harness::Claude, TAG, &[]);
    let id = task_uses(&env, TAG);
    let path = lathe::task::record::task_dir(&env.base_dir(), &id).join("task.json");
    std::fs::write(&path, "not json").unwrap();

    let out = ls(&env, &backend_with(&[TAG]));

    assert!(out.contains("old  used by ? ("), "{out}");
    assert!(out.contains("task.json isn't valid JSON"), "{out}");
}
