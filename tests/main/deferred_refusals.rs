//! What `sbx` 0.55 can't do yet is refused before anything is created (issue 755, decisions 357,
//! 358, 362 (7)): templates and strict profiles (#752), Pi and Antigravity (#753), Jev (#754).

use sbxm::backend::FakeBackend;
use sbxm::commands::{template_build, template_ls, template_rm};
use sbxm::harness::Harness;
use sbxm::task::TemplateTasks;

use crate::common::Env;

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
