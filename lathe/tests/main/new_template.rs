//! Milestone 3 slice 6: `new` and `open --rebuild` create from a template (decisions 200, 203, 208,
//! 213, 214).

use crate::common;

use common::Env;
use sbxm::backend::FakeBackend;
use sbxm::commands::{new, template_build};
use sbxm::harness::Harness;

const PROFILE: &str = "[network]\n\
     allow = [\"archive.ubuntu.com\"]\n\
     \n\
     [[setup.install]]\n\
     command = \"apt-get install -y ripgrep\"\n\
     \n\
     [template]\n\
     allow = [\"crates.io\"]\n";

fn sbx_min() -> FakeBackend {
    FakeBackend::default()
        .with_deferred_features()
        .with_version(sbxm::backend::SBX_MIN)
}

fn new_demo(env: &Env, backend: &FakeBackend) -> (anyhow::Result<()>, String) {
    let mut warn = Vec::new();
    let result = new::run(
        &env.config_dir(),
        "demo",
        &new::Options::default(),
        backend,
        &mut warn,
    );
    (result, String::from_utf8(warn).unwrap())
}

/// Builds a warm template of `default` from a Rust repo whose `Cargo.lock` holds `lock`.
fn build_warm_template(env: &Env, lock: &str) -> FakeBackend {
    let repo = env.tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("Cargo.toml"), "[package]\nname = \"app\"\n").unwrap();
    std::fs::write(repo.join("Cargo.lock"), lock).unwrap();
    let backend = sbx_min().with_exec_output_matching(
        "cargo metadata",
        sbxm::backend::ExecOutput {
            stdout: r#"{"packages":[{"name":"app"}],"version":1}"#.into(),
            stderr: String::new(),
            exit_code: Some(0),
        },
    );
    template_build::run(
        &env.config_dir(),
        &template_build::Options {
            profile: "default".into(),
            harness: Harness::Claude,
            warm: Some(repo),
            ..Default::default()
        },
        &backend,
        &lathe::task::record::SystemProbe,
        &lathe::task::TemplateTasks,
        &mut Vec::new(),
        &mut Vec::new(),
    )
    .unwrap();
    backend
}

#[test]
fn a_warm_template_is_used_while_the_workspace_lock_files_match() {
    let env = Env::new();
    env.write_profile("default", PROFILE);
    let backend = build_warm_template(&env, "version = 4\n");
    let workspace = env.base_dir().join("demo");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("Cargo.lock"), "version = 4\n").unwrap();

    let (result, warn) = new_demo(&env, &backend);

    result.unwrap();
    assert_eq!(warn, "");
    assert!(backend.creates().pop().unwrap().template.is_some());
}

#[test]
fn a_warm_template_is_stale_when_the_workspace_lock_files_differ() {
    let env = Env::new();
    env.write_profile("default", PROFILE);
    let backend = build_warm_template(&env, "version = 4\n");
    let workspace = env.base_dir().join("demo");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("Cargo.lock"), "version = 3\n").unwrap();

    let (result, warn) = new_demo(&env, &backend);

    result.unwrap();
    assert_eq!(
        warn,
        format!(
            "warning: the template of profile 'default' for claude is stale: the lock files of {} \
             (Cargo.lock) differ from the ones it was warmed with; creating sbxm-demo-claude with \
             the profile's install steps instead (rebuild it with `lathe template build default \
             --warm <repo>`)\n",
            workspace.display()
        )
    );
    assert_eq!(backend.creates().pop().unwrap().template, None);
}
