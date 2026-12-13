//! What `sbx` 0.55 can't do yet is refused before anything is created (issue 755, decisions 357,
//! 358, 362 (7)): templates and strict profiles (#752), Pi and Antigravity (#753), Jev (#754).

use sbxm::backend::{FakeBackend, Location, SBX_MIN};
use sbxm::commands::{config_show, doctor, new, template_build, template_ls, template_rm};
use sbxm::github::fake::FakeGitHub;
use sbxm::harness::Harness;
use sbxm::task::TemplateTasks;
use sbxm::task::pipeline;

use crate::common::task_fixture::{self, Fixture};
use crate::common::{self, Env, cloud_task};

const TEMPLATES: &str = "is not on sbx 0.55 yet; follow-up #752";

fn nothing_changed(backend: &FakeBackend) {
    assert!(backend.log().is_empty(), "{:?}", backend.log());
    assert!(backend.creates().is_empty());
}

#[test]
fn template_build_is_refused_naming_752() {
    let env = Env::new();
    env.write_profile("default", "[template]\nallow = []\n");
    let backend = FakeBackend::default();
    let err = template_build::run(
        &env.config_dir(),
        &template_build::Options {
            profile: "default".to_owned(),
            harness: Harness::Claude,
            ..Default::default()
        },
        &backend,
        &sbxm::task::record::SystemProbe,
        &TemplateTasks,
        &mut Vec::new(),
        &mut Vec::new(),
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        format!("`sbxm template build` {TEMPLATES}")
    );
    nothing_changed(&backend);
}

#[test]
fn template_ls_is_refused_naming_752() {
    let env = Env::new();
    let backend = FakeBackend::default();
    let err = template_ls::run(
        &env.config_dir(),
        &template_ls::Options::default(),
        &backend,
        &mut Vec::new(),
    )
    .unwrap_err();
    assert_eq!(err.to_string(), format!("`sbxm template ls` {TEMPLATES}"));
    nothing_changed(&backend);
}

#[test]
fn template_rm_is_refused_naming_752() {
    let env = Env::new();
    let backend = FakeBackend::default();
    let err = template_rm::run(
        &env.config_dir(),
        &template_rm::Options {
            profile: "default".to_owned(),
            harness: Harness::Claude,
        },
        &backend,
        &mut Vec::new(),
    )
    .unwrap_err();
    assert_eq!(err.to_string(), format!("`sbxm template rm` {TEMPLATES}"));
    nothing_changed(&backend);
}

const STRICT: &str = "[template]\nstrict = true\nallow = []\n";

fn refused_strict(err: &anyhow::Error) {
    assert!(
        format!("{err:#}").contains(&format!("strict profile 'default' {TEMPLATES}")),
        "{err:#}"
    );
}

#[test]
fn new_refuses_a_strict_profile_naming_752() {
    let env = Env::new();
    env.write_profile("default", STRICT);
    let backend = FakeBackend::default();

    let err = env.run("demo", &backend).unwrap_err();

    refused_strict(&err);
    nothing_changed(&backend);
    assert!(!env.base_dir().join("demo").exists());
}

/// Prepares issue 41 at `location` against `backend`, expecting a refusal that leaves no task.
fn prepare_refused(f: &Fixture, backend: &FakeBackend, location: Location) -> anyhow::Error {
    let github = FakeGitHub::default();
    let source = task_fixture::source(f);
    let ctx = task_fixture::ctx(f, &source, backend, &github);
    let err = pipeline::prepare_at(&ctx, &task_fixture::issue_text(41), location)
        .map(|_| ())
        .unwrap_err();
    assert!(backend.creates().is_empty(), "{:?}", backend.log());
    let base = f.env.base_dir();
    assert!(!base.join("tasks").join("issue-41").exists());
    assert!(!base.join(".sbxm").join("tasks").join("issue-41").exists());
    err
}

#[test]
fn a_local_task_refuses_a_strict_profile_naming_752() {
    let f = task_fixture::fixture();
    f.env.write_profile("default", STRICT);

    let err = prepare_refused(&f, &task_fixture::backend(), Location::Local);

    refused_strict(&err);
}

#[test]
fn a_cloud_task_refuses_a_strict_profile_naming_752() {
    let f = task_fixture::fixture();
    f.env.write_profile("default", STRICT);
    let root = f.env.tmp.path().join("cloud");
    let backend = cloud_task::cloud_backend(&root, "issue-41", &[]);

    let err = prepare_refused(&f, &backend, Location::Cloud);

    refused_strict(&err);
}

#[test]
fn new_warns_once_about_a_non_strict_template_and_creates_from_the_kits() {
    let env = Env::new();
    env.write_profile("default", "[template]\nallow = []\n");
    let backend = FakeBackend::default().with_version(SBX_MIN);
    let mut warn = Vec::new();

    new::run(
        &env.config_dir(),
        "demo",
        &new::Options::default(),
        &backend,
        &mut warn,
    )
    .unwrap();

    let warn = String::from_utf8(warn).unwrap();
    assert_eq!(warn.matches("#752").count(), 1, "{warn}");
    assert!(
        warn.contains(
            "warning: templates are not on sbx 0.55 yet; follow-up #752; creating \
             sbxm-demo-claude with the profile's install steps instead\n"
        ),
        "{warn}"
    );
    assert_eq!(backend.creates().len(), 1);
    assert_eq!(backend.creates()[0].template, None);
    assert!(
        !backend.log().iter().any(|l| l.starts_with("template")),
        "{:?}",
        backend.log()
    );
}

fn host() -> doctor::Host {
    doctor::Host {
        free_space: |_| Ok(20 << 30),
        writable: |_| Ok(()),
        temp_dirs: Vec::new(),
        sandbox_state_dir: None,
        now: || 1_800_000_000,
        current_dir: None,
        docker: common::docker_ready,
    }
}

#[test]
fn config_show_reads_a_strict_profile_and_doctor_fails_it_naming_752() {
    let env = Env::new();
    env.write_profile("default", STRICT);
    let shown =
        config_show::render(&env.config_dir(), None, &config_show::Options::default()).unwrap();
    assert!(shown.contains("strict = true"), "{shown}");

    let report = doctor::run(&env.config_dir(), &FakeBackend::default(), &host());

    let text = report.render();
    assert!(report.failed(), "{text}");
    assert!(
        text.contains(&format!(
            "FAIL profile 'default': strict profile 'default' {TEMPLATES}"
        )),
        "{text}"
    );
}
