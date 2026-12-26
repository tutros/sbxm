//! Issue 805: `sbxm template` reads no task record. It looks only at whether `<base>/.sbxm/tasks`
//! holds an entry, and refuses a removal, or keeps a previous template, when it does.

use std::path::PathBuf;

use crate::common::{self, Env};

use assert_cmd::Command;
use sbxm::backend::{FakeBackend, SandboxBackend, TemplateImage};
use sbxm::commands::{template_build, template_ls, template_rm};
use sbxm::harness::Harness;
use sbxm::task::record::SystemProbe;
use sbxm::template::{Record, UnreadTasks};

const NOW: u64 = 1_700_000_000;
const TAG: &str = "sbxm-default-claude:0123456789ab-20231114t2213";
const OTHER: &str = "sbxm-other-claude:0123456789ab-20231114t2213";

fn image(reference: &str) -> TemplateImage {
    let (repository, tag) = reference.split_once(':').unwrap();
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
        .with_templates(vec![image(TAG)])
}

fn write_record(env: &Env, harness: Harness, tag: &str) {
    Record {
        tag: tag.into(),
        template_hash: "0123456789ab".repeat(5) + "0123",
        warm: false,
        lock_files: Vec::new(),
        lock_hash: None,
        sbx_version: "0.55.2".into(),
        size_bytes: 1_500_000_000,
        created_at: "2023-11-14T22:13:20Z".into(),
        previous: Vec::new(),
    }
    .save(&env.base_dir(), &format!("default-{}", harness.as_str()))
    .unwrap();
}

fn record_path(env: &Env, key: &str) -> PathBuf {
    env.base_dir()
        .join(".sbxm")
        .join("templates")
        .join(format!("{key}.json"))
}

fn tasks_dir(env: &Env) -> PathBuf {
    env.base_dir().join(".sbxm").join("tasks")
}

/// What `<base>/.sbxm/tasks` holds in each case where `sbxm` can't tell whether a task uses a
/// template.
const UNKNOWN: [&str; 4] = [
    "a task with another template",
    "a folder with no record",
    "a plain file",
    "a file, not a folder",
];

fn make_tasks(env: &Env, case: &str) {
    let dir = tasks_dir(env);
    match case {
        "no folder" => {}
        "an empty folder" => std::fs::create_dir_all(dir).unwrap(),
        "a task with another template" => {
            common::template_task(env, OTHER);
        }
        "a folder with no record" => std::fs::create_dir_all(dir.join("issue-7")).unwrap(),
        "a plain file" => {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("notes"), "x").unwrap();
        }
        "a file, not a folder" => {
            std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
            std::fs::write(dir, "x").unwrap();
        }
        _ => unreachable!("{case}"),
    }
}

/// Why `sbxm` can't tell, as its messages say it.
fn reason(env: &Env, case: &str) -> String {
    let dir = tasks_dir(env).display().to_string();
    if case == "a file, not a folder" {
        format!("cannot read {dir}")
    } else {
        format!("{dir} has entries, which sbxm doesn't read")
    }
}

fn rm(env: &Env, harness: Harness, backend: &FakeBackend) -> anyhow::Result<()> {
    template_rm::run(
        &env.config_dir(),
        &template_rm::Options {
            profile: "default".into(),
            harness,
        },
        backend,
        &UnreadTasks,
        &mut Vec::new(),
    )
}

#[test]
fn rm_works_with_no_tasks_folder_or_an_empty_one() {
    for case in ["no folder", "an empty folder"] {
        let env = Env::new();
        write_record(&env, Harness::Claude, TAG);
        make_tasks(&env, case);
        let backend = backend();

        rm(&env, Harness::Claude, &backend).unwrap();

        assert!(backend.template_ls().unwrap().is_empty(), "{case}");
        assert!(!record_path(&env, "default-claude").exists(), "{case}");
    }
}

#[test]
fn rm_is_refused_when_it_cannot_tell_whether_a_task_uses_the_template() {
    for case in UNKNOWN {
        let env = Env::new();
        write_record(&env, Harness::Claude, TAG);
        make_tasks(&env, case);
        let backend = backend();

        let message = format!("{:#}", rm(&env, Harness::Claude, &backend).unwrap_err());

        assert!(
            message.starts_with(&format!(
                "sbxm can't tell whether a task uses template {TAG}: {}",
                reason(&env, case)
            )),
            "{case}: {message}"
        );
        assert!(
            message.ends_with("; run `lathe template rm default`"),
            "{case}: {message}"
        );
        assert!(backend.log().is_empty(), "{case}: {:?}", backend.log());
        assert!(record_path(&env, "default-claude").exists(), "{case}");
    }
}

#[test]
fn an_rm_refusal_names_the_harness_of_any_but_claude() {
    for harness in [Harness::Codex, Harness::Pi] {
        let env = Env::new();
        write_record(&env, harness, TAG);
        make_tasks(&env, "a plain file");

        let message = format!("{:#}", rm(&env, harness, &backend()).unwrap_err());

        assert!(
            message.ends_with(&format!(
                "; run `lathe template rm default --harness {}`",
                harness.as_str()
            )),
            "{message}"
        );
    }
}

fn sandbox_uses(env: &Env, tag: &str) {
    let mut state = sbxm::state::State::default();
    state.sandboxes.insert(
        "claude".into(),
        sbxm::state::SandboxState {
            sandbox: "sbxm-demo-claude".into(),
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

#[test]
fn rm_of_a_template_a_sandbox_uses_is_refused_as_before() {
    let env = Env::new();
    write_record(&env, Harness::Claude, TAG);
    sandbox_uses(&env, TAG);

    let message = format!("{:#}", rm(&env, Harness::Claude, &backend()).unwrap_err());

    assert_eq!(
        message,
        format!(
            "template {TAG} is in use by sandbox sbxm-demo-claude; remove those first: \
             `sbxm rm demo --harness claude`"
        )
    );
}

/// Builds `default` at `at`; returns what it printed.
fn build(env: &Env, at: u64, backend: &FakeBackend) -> String {
    let mut out = Vec::new();
    template_build::run(
        &env.config_dir(),
        &template_build::Options {
            profile: "default".into(),
            harness: Harness::Claude,
            now: Some(at),
            ..Default::default()
        },
        backend,
        &SystemProbe,
        &UnreadTasks,
        &mut out,
        &mut Vec::new(),
    )
    .unwrap();
    String::from_utf8(out).unwrap()
}

/// An env whose `default` has a built template, its backend and the template's tag.
fn built() -> (Env, FakeBackend, String) {
    let env = Env::new();
    env.write_profile("default", "[template]\nallow = []\n");
    let backend = FakeBackend::default()
        .with_deferred_features()
        .with_version(sbxm::backend::SBX_MIN);
    let tag = build(&env, NOW, &backend).trim().to_owned();
    (env, backend, tag)
}

#[test]
fn build_removes_the_previous_template_with_no_tasks_folder_or_an_empty_one() {
    for case in ["no folder", "an empty folder"] {
        let (env, backend, old) = built();
        make_tasks(&env, case);

        let out = build(&env, NOW + 60, &backend);

        assert!(
            out.ends_with(&format!("removed previous template {old}\n")),
            "{case}: {out}"
        );
    }
}

#[test]
fn build_keeps_the_previous_template_when_it_cannot_tell_whether_a_task_uses_it() {
    for case in UNKNOWN {
        let (env, backend, old) = built();
        make_tasks(&env, case);

        let out = build(&env, NOW + 60, &backend);

        assert!(
            out.contains(&format!(
                "kept previous template {old}: sbxm can't tell whether a task uses it: {}",
                reason(&env, case)
            )),
            "{case}: {out}"
        );
        assert!(
            out.ends_with("; `lathe template build default` removes it later\n"),
            "{case}: {out}"
        );
        assert!(
            !backend.log().iter().any(|l| l.starts_with("template-rm")),
            "{case}"
        );
        let record = Record::load(&env.base_dir(), "default-claude")
            .unwrap()
            .unwrap();
        assert_eq!(record.previous, [old], "{case}");
    }
}

fn ls(env: &Env) -> String {
    let mut out = Vec::new();
    template_ls::run(
        &env.config_dir(),
        &template_ls::Options {
            now: Some(NOW + 90_000),
        },
        &backend(),
        None,
        &mut out,
    )
    .unwrap();
    String::from_utf8(out).unwrap()
}

#[test]
fn ls_counts_the_sandboxes_only_and_says_so_after_the_list() {
    let env = Env::new();
    write_record(&env, Harness::Claude, TAG);
    write_record(&env, Harness::Codex, OTHER);
    sandbox_uses(&env, TAG);
    common::template_task(&env, TAG);

    let out = ls(&env);

    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 3, "{out}");
    assert!(lines[0].contains("used by 1"), "{out}");
    assert!(lines[1].contains("used by 0"), "{out}");
    assert_eq!(
        lines[2],
        "tasks aren't counted; `lathe template ls` counts them"
    );
}

#[test]
fn ls_with_no_record_says_nothing_about_tasks() {
    let env = Env::new();

    assert_eq!(
        ls(&env),
        "no templates; build one with `sbxm template build <profile>`\n"
    );
}

/// Refused before the config is read: there is none here, and nothing is written, not even a
/// loop's outcome file.
#[test]
fn build_warm_is_refused_with_a_pointer_to_lathe() {
    for (extra, command) in [
        (&[][..], "lathe template build default --warm <repo>"),
        (
            &["--harness", "codex"],
            "lathe template build default --harness codex --warm <repo>",
        ),
    ] {
        let tmp = tempfile::TempDir::new().unwrap();
        let config_dir = tmp.path().join("config");
        let outcome = tmp.path().join("outcome.json");

        let output = Command::cargo_bin("sbxm")
            .unwrap()
            .env("SBXM_CONFIG_DIR", &config_dir)
            .env(sbxm::task::outcome::LOOP_FILE_ENV, &outcome)
            .args(["template", "build", "default", "--warm", "repo"])
            .args(extra)
            .output()
            .unwrap();

        assert_eq!(output.status.code(), Some(1));
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(
            stderr,
            format!("Error: `--warm` moved to lathe: run `{command}`\n")
        );
        assert!(!config_dir.exists());
        assert!(!outcome.exists());
    }
}

#[test]
fn build_help_hides_warm() {
    let env = Env::new();

    let output = Command::cargo_bin("sbxm")
        .unwrap()
        .env("SBXM_CONFIG_DIR", env.config_dir())
        .args(["template", "build", "--help"])
        .output()
        .unwrap();

    let help = String::from_utf8(output.stdout).unwrap();
    assert!(help.contains("--no-wait"), "{help}");
    assert!(!help.contains("--warm"), "{help}");
}

/// The task check is `lathe`'s: the wiring hands no template command the records.
#[test]
fn main_hands_no_template_command_the_task_records() {
    let main = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("main.rs"),
    )
    .unwrap();

    assert!(!main.contains("TemplateTasks"));
}

/// `doctor`'s three messages that say to build again: warming is `lathe`'s, so a warm record's
/// name it, and a cold record's stay `sbxm`'s.
#[test]
fn doctor_names_lathe_to_rebuild_a_warm_template_and_sbxm_a_cold_one() {
    for (warm, command) in [
        (true, "lathe template build default --warm <repo>"),
        (false, "sbxm template build default"),
    ] {
        let env = Env::new();
        env.write_profile("default", "[template]\nallow = []\n");
        write_record(&env, Harness::Claude, OTHER);
        let mut record = Record::load(&env.base_dir(), "default-claude")
            .unwrap()
            .unwrap();
        record.warm = warm;
        record.save(&env.base_dir(), "default-claude").unwrap();
        let host = sbxm::commands::doctor::Host {
            free_space: |_| Ok(20 << 30),
            writable: |_| Ok(()),
            temp_dirs: Vec::new(),
            sandbox_state_dir: None,
            now: || NOW + 100 * 86_400,
            current_dir: None,
            docker: common::docker_ready,
        };

        // The record's image is missing, its hash is stale and it is old.
        let text = sbxm::commands::doctor::run(&env.config_dir(), &backend(), &host).render();

        let rebuild = format!("rebuild it with `{command}`");
        assert_eq!(text.matches(&rebuild).count(), 3, "{text}");
    }
}

/// A tasks folder that is a link to nothing is one that can't be read, not one that isn't there.
#[cfg(unix)]
#[test]
fn rm_is_refused_when_the_tasks_folder_is_a_link_to_nothing() {
    let env = Env::new();
    write_record(&env, Harness::Claude, TAG);
    std::os::unix::fs::symlink(env.tmp.path().join("gone"), tasks_dir(&env)).unwrap();
    let backend = backend();

    let message = format!("{:#}", rm(&env, Harness::Claude, &backend).unwrap_err());

    assert!(
        message.contains(&format!("cannot read {}", tasks_dir(&env).display())),
        "{message}"
    );
    assert!(record_path(&env, "default-claude").exists());
}
