//! Slice 15a: the profile's `[[setup.install]]` steps reach the sandbox
//! through the `common` mixin; a project's steps are appended. In kit format
//! v3 they are `lifecycle@1` install hooks, each seeing the proxy variables
//! and the profile's env (decision 364).

use crate::common;

use common::Env;
use sbxm::backend::FakeBackend;

/// Writes `.sbxm/demo/sandbox.toml`.
fn write_project_config(env: &Env, contents: &str) {
    let dir = env.base_dir().join(".sbxm").join("demo");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("sandbox.toml"), contents).unwrap();
}

/// The common kit's `lifecycle@1` config, as YAML.
fn lifecycle_yaml(env: &Env) -> String {
    let config = common::kit_capability(&env.kit_dir("demo"), "lifecycle@1");
    serde_norway::to_string(&config).unwrap()
}

#[test]
fn profile_install_steps_become_the_common_mixins_install_hooks() {
    let env = Env::new();
    env.write_profile(
        "default",
        "[[setup.install]]\n\
         command = \"apt-get install -y ripgrep\"\n\
         description = \"ripgrep\"\n\
         \n\
         [[setup.install]]\n\
         command = \"echo hello\"\n\
         user = \"agent\"\n",
    );

    env.run("demo", &FakeBackend::default()).unwrap();

    insta::assert_snapshot!(lifecycle_yaml(&env), @r"
    install:
    - command: apt-get install -y ripgrep
      env:
      - HTTP_PROXY
      - HTTPS_PROXY
      - NO_PROXY
      - http_proxy
      - https_proxy
      - no_proxy
      description: ripgrep
    - command: echo hello
      user: agent
      env:
      - HTTP_PROXY
      - HTTPS_PROXY
      - NO_PROXY
      - http_proxy
      - https_proxy
      - no_proxy
    ");
}

#[test]
fn install_steps_see_the_profiles_env_names_after_the_proxy_ones() {
    let env = Env::new();
    env.write_profile(
        "default",
        "[env]\nZED = \"1\"\nALPHA = \"2\"\n\n[[setup.install]]\ncommand = \"echo $ALPHA\"\n",
    );

    env.run("demo", &FakeBackend::default()).unwrap();

    insta::assert_snapshot!(lifecycle_yaml(&env), @r"
    install:
    - command: echo $ALPHA
      env:
      - HTTP_PROXY
      - HTTPS_PROXY
      - NO_PROXY
      - http_proxy
      - https_proxy
      - no_proxy
      - ALPHA
      - ZED
    ");
}

#[test]
fn project_install_steps_run_after_the_profiles() {
    let env = Env::new();
    env.write_profile("default", "[[setup.install]]\ncommand = \"echo profile\"\n");
    write_project_config(&env, "[[setup.install]]\ncommand = \"echo project\"\n");

    env.run("demo", &FakeBackend::default()).unwrap();

    let config = common::kit_capability(&env.kit_dir("demo"), "lifecycle@1");
    let commands: Vec<_> = config["install"]
        .as_sequence()
        .unwrap()
        .iter()
        .map(|step| step["command"].as_str().unwrap())
        .collect();
    assert_eq!(commands, ["echo profile", "echo project"]);
}

#[test]
fn no_install_steps_means_no_lifecycle_capability() {
    let env = Env::new();

    env.run("demo", &FakeBackend::default()).unwrap();

    assert_eq!(lifecycle_yaml(&env), "null\n");
}

#[test]
fn unknown_key_in_an_install_step_is_an_error() {
    let env = Env::new();
    env.write_profile(
        "default",
        "[[setup.install]]\ncommand = \"echo hi\"\nrun_as = \"agent\"\n",
    );
    let backend = FakeBackend::default();

    let err = env.run("demo", &backend).unwrap_err();

    assert!(format!("{err:#}").contains("run_as"), "{err:#}");
    assert!(backend.log().is_empty());
    assert!(!env.base_dir().join("demo").exists());
}
