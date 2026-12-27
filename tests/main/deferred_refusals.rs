//! What `sbx` 0.55 can't do yet is refused before anything is created (issue 755, decisions 357,
//! 358, 362 (7)): templates and strict profiles (#752), Pi and Antigravity (#753), Jev (#754).

use crate::common;
use crate::common::Env;
use sbxm::backend::{FakeBackend, SBX_MIN, SandboxInfo, TemplateImage};
use sbxm::commands::{config_show, doctor, list, new, open};
use sbxm::harness::Harness;

const TEMPLATES: &str = "is not on sbx 0.55 yet; follow-up #752";

fn nothing_changed(backend: &FakeBackend) {
    assert!(backend.log().is_empty(), "{:?}", backend.log());
    assert!(backend.creates().is_empty());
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

const HARNESSES: &str = "is not on sbx 0.55 yet; follow-up #753";

fn new_with(env: &Env, harness: Harness, backend: &FakeBackend) -> anyhow::Result<()> {
    let options = new::Options {
        harness,
        ..new::Options::default()
    };
    env.run_with("demo", &options, backend)
}

#[test]
fn new_refuses_pi_and_antigravity_naming_753() {
    for harness in [Harness::Pi, Harness::Antigravity] {
        let env = Env::new();
        let backend = FakeBackend::default();

        let err = new_with(&env, harness, &backend).unwrap_err();

        assert_eq!(
            err.to_string(),
            format!("the {} harness {HARNESSES}", harness.as_str())
        );
        nothing_changed(&backend);
        assert!(!env.base_dir().join("demo").exists());
    }
}

#[test]
fn open_refuses_to_create_a_pi_or_antigravity_sandbox_naming_753() {
    for harness in [Harness::Pi, Harness::Antigravity] {
        let env = Env::new();
        let backend = FakeBackend::default();
        let options = open::Options {
            harness,
            ..open::Options::default()
        };

        let err = open::run(
            &env.config_dir(),
            "demo",
            &options,
            &backend,
            &mut Vec::new(),
        )
        .unwrap_err();

        assert!(err.to_string().ends_with(HARNESSES), "{err}");
        assert!(backend.creates().is_empty(), "{:?}", backend.log());
        assert!(!env.base_dir().join("demo").exists());
    }
}

#[test]
fn a_state_file_naming_pi_still_loads_in_list_and_doctor() {
    let env = Env::new();
    let meta = env.base_dir().join(".sbxm").join("demo");
    std::fs::create_dir_all(&meta).unwrap();
    std::fs::write(
        meta.join("state.json"),
        serde_json::json!({"sandboxes": {"pi": {
            "sandbox": "sbxm-demo-pi",
            "workspace": env.base_dir().join("demo"),
            "created_at": 1,
        }}})
        .to_string(),
    )
    .unwrap();
    let backend = FakeBackend::default();

    let entries = list::entries(&env.config_dir(), &backend).unwrap();
    assert_eq!((entries.len(), entries[0].harness.as_str()), (1, "pi"));
    let report = doctor::run(&env.config_dir(), &backend, &host()).render();
    assert!(report.contains("project demo (pi"), "{report}");
}

#[test]
fn open_rebuild_with_a_strict_profile_is_refused_without_announcing_a_rebuild() {
    let env = Env::new();
    let backend = FakeBackend::default();
    env.run("demo", &backend).unwrap();
    env.write_profile("default", STRICT);
    let name = backend.creates()[0].name.clone();
    let existing = FakeBackend::with_sandboxes(vec![sbxm::backend::SandboxInfo {
        name,
        agent: "claude".into(),
        status: "stopped".into(),
    }]);
    let options = open::Options {
        rebuild: true,
        ..open::Options::default()
    };
    let mut warn = Vec::new();

    let err = open::run(&env.config_dir(), "demo", &options, &existing, &mut warn).unwrap_err();

    refused_strict(&err);
    assert_eq!(String::from_utf8(warn).unwrap(), "");
    nothing_changed(&existing);
}

#[test]
fn doctor_names_752_for_template_records_instead_of_advising_refused_commands() {
    let env = Env::new();
    let templates = env.base_dir().join(".sbxm").join("templates");
    std::fs::create_dir_all(&templates).unwrap();
    std::fs::write(
        templates.join("default-claude.json"),
        serde_json::json!({
            "tag": "sbxm-default-claude:0123456789ab-20231114t2213",
            "template_hash": "0123456789ab",
            "warm": false,
            "lock_files": [],
            "lock_hash": null,
            "sbx_version": "0.46.0",
            "size_bytes": 1,
            "created_at": "2023-11-14T22:13:20Z",
            "previous": [],
        })
        .to_string(),
    )
    .unwrap();
    let backend = FakeBackend::default();

    let text = doctor::run(&env.config_dir(), &backend, &host()).render();

    assert!(
        text.contains("warn templates are not on sbx 0.55 yet; follow-up #752"),
        "{text}"
    );
    assert!(
        text.contains("sbxm-default-claude:0123456789ab-20231114t2213"),
        "tag missing: {text}"
    );
    assert!(
        text.contains("1 template (0 images), 0.0 GiB in total"),
        "totals missing: {text}"
    );
    assert!(!text.contains("sbxm template"), "{text}");
}

fn template_image(tag: &str, size: u64) -> TemplateImage {
    let (name, version) = tag.split_once(':').unwrap();
    TemplateImage {
        id: "fake".into(),
        repository: format!("docker.io/library/{name}"),
        tag: version.into(),
        created_at: "2023-11-14T22:13:20Z".into(),
        size,
    }
}

const GIB: u64 = 1 << 30;
const CURRENT_TAG: &str = "sbxm-default-claude:0123456789ab-20231114t2213";
const PREVIOUS_TAG: &str = "sbxm-default-claude:aaaaaaaaaa00-20231101t1000";

fn doctor_template_record_with_previous() -> serde_json::Value {
    serde_json::json!({
        "tag": CURRENT_TAG,
        "template_hash": "0123456789ab",
        "warm": false,
        "lock_files": [],
        "lock_hash": null,
        "sbx_version": "0.46.0",
        "size_bytes": 2 * GIB,
        "created_at": "2023-11-14T22:13:20Z",
        "previous": [PREVIOUS_TAG],
    })
}

#[test]
fn doctor_counts_retained_template_images_in_the_total() {
    let env = Env::new();
    let templates = env.base_dir().join(".sbxm").join("templates");
    std::fs::create_dir_all(&templates).unwrap();
    std::fs::write(
        templates.join("default-claude.json"),
        doctor_template_record_with_previous().to_string(),
    )
    .unwrap();
    let backend = FakeBackend::default().with_templates(vec![
        template_image(CURRENT_TAG, 2 * GIB),
        template_image(PREVIOUS_TAG, 2 * GIB),
    ]);

    let text = doctor::run(&env.config_dir(), &backend, &host()).render();

    assert!(
        text.contains("1 template (2 images), 4.0 GiB in total"),
        "{text}"
    );
    assert!(!text.contains("sbxm template"), "{text}");
}

#[test]
fn doctor_counts_only_present_images_when_the_current_one_is_gone() {
    let env = Env::new();
    let templates = env.base_dir().join(".sbxm").join("templates");
    std::fs::create_dir_all(&templates).unwrap();
    std::fs::write(
        templates.join("default-claude.json"),
        doctor_template_record_with_previous().to_string(),
    )
    .unwrap();
    let backend = FakeBackend::default().with_templates(vec![template_image(PREVIOUS_TAG, GIB)]);

    let text = doctor::run(&env.config_dir(), &backend, &host()).render();

    assert!(
        text.contains("1 template (1 image), 1.0 GiB in total"),
        "{text}"
    );
    assert!(!text.contains("sbxm template"), "{text}");
}

#[test]
fn list_advises_no_removal_or_rebuild_of_a_sandbox_that_cannot_be_made_again() {
    let env = Env::new();
    let made = FakeBackend::default().with_deferred_features();
    new_with(&env, Harness::Pi, &made).unwrap();
    env.write_profile("default", "[network]\nallow = [\"example.com:443\"]\n");
    let pi = |name: &str| SandboxInfo {
        name: name.into(),
        agent: "pi".into(),
        status: "running".into(),
    };

    // Changed config, and a sandbox sbxm has no state for.
    let backend = FakeBackend::with_sandboxes(vec![pi("sbxm-demo-pi"), pi("sbxm-other-pi")]);
    let table = list::render_table(&list::entries(&env.config_dir(), &backend).unwrap());

    assert_eq!(table.matches("#753").count(), 2, "{table}");
    assert!(!table.contains("--rebuild"), "{table}");
    assert!(!table.contains("sbx rm"), "{table}");

    // A sandbox that is gone: `open` would only be refused.
    let gone = FakeBackend::default();
    let table = list::render_table(&list::entries(&env.config_dir(), &gone).unwrap());

    assert!(table.contains("#753"), "{table}");
    assert!(!table.contains("recreates it"), "{table}");
}

#[test]
fn list_advises_nothing_for_strict_profiles_that_cannot_be_made_again() {
    let env = Env::new();
    env.write_profile("tight", "");
    let options = new::Options {
        profile: Some("tight".into()),
        ..new::Options::default()
    };
    env.run_with("demo", &options, &FakeBackend::default())
        .unwrap();
    env.write_profile("tight", STRICT);
    let claude = |name: &str| SandboxInfo {
        name: name.into(),
        agent: "claude".into(),
        status: "running".into(),
    };
    let table = |sandboxes| {
        let backend = FakeBackend::with_sandboxes(sandboxes);
        list::render_table(&list::entries(&env.config_dir(), &backend).unwrap())
    };

    // The recorded profile is strict, the default one isn't.
    let changed = table(vec![claude("sbxm-demo-claude")]);
    assert!(
        changed.contains("strict profile 'tight' is not on sbx 0.55 yet; follow-up #752"),
        "{changed}"
    );
    assert!(!changed.contains("--rebuild"), "{changed}");

    // No state: the default profile is the one a new sandbox would take.
    env.write_profile("default", STRICT);
    let unrecorded = table(vec![
        claude("sbxm-demo-claude"),
        claude("sbxm-other-claude"),
    ]);
    assert!(
        unrecorded.contains("strict profile 'default' is not on sbx 0.55 yet; follow-up #752"),
        "{unrecorded}"
    );
    assert!(!unrecorded.contains("sbx rm"), "{unrecorded}");
}
