//! Issue 575: the built-in warm-up and this repo's gates build under `$HOME/target`, never
//! `/tmp`, which is a small tmpfs in a cloud sandbox (decision 257).

use crate::common;

use common::Env;
use lathe::task::config::TaskConfig;
use lathe::task::doctor::check_cloud_use;
use sbxm::backend::{FakeBackend, Location};
use sbxm::commands::doctor;

fn host(dir: std::path::PathBuf) -> doctor::Host {
    doctor::Host {
        free_space: |_| Ok(20 * 1024 * 1024 * 1024),
        writable: |_| Ok(()),
        temp_dirs: Vec::new(),
        sandbox_state_dir: None,
        now: || 1_800_000_000,
        current_dir: Some(dir),
        docker: crate::common::docker_ready,
    }
}

/// The doctor's `/tmp` warnings for a repo holding `toml` as its `sbxm-task.toml`, which must
/// run in the cloud, or the warnings it checks are never looked for.
fn tmp_warnings(env: &Env, toml: &str) -> Vec<String> {
    let repo = env.tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("sbxm-task.toml"), toml).unwrap();
    let config = TaskConfig::load(&repo).unwrap();
    assert_eq!(config.sandbox.location, Location::Cloud, "{toml}");
    let backend = FakeBackend::default().with_version(sbxm::backend::SBX_MIN);
    let host = host(repo);
    let mut report = doctor::run(&env.config_dir(), &backend, &host);
    check_cloud_use(&mut report, host.current_dir.as_deref());
    report
        .render()
        .lines()
        .filter(|l| l.contains("tmpfs"))
        .map(str::to_owned)
        .collect()
}

/// This repo's own `sbxm-task.toml` as a checkout with `newline` line endings holds it (a
/// Windows checkout can have CRLF).
fn own_toml(newline: &str) -> String {
    let own = std::fs::read_to_string(common::repo_root().join("sbxm-task.toml")).unwrap();
    own.replace("\r\n", "\n").replace('\n', newline)
}

/// `toml` moved to the cloud. Matches no line ending, so LF and CRLF files both work.
fn in_the_cloud(toml: &str) -> String {
    assert!(!toml.contains("location ="), "{toml}");
    toml.replacen("[sandbox]", "[sandbox]\nlocation = \"cloud\"", 1)
}

const NEWLINES: [&str; 2] = ["\n", "\r\n"];

#[test]
fn doctor_gives_no_tmp_warning_for_this_repos_own_gates_in_the_cloud() {
    for newline in NEWLINES {
        let env = Env::new();

        let warnings = tmp_warnings(&env, &in_the_cloud(&own_toml(newline)));

        assert!(warnings.is_empty(), "{newline:?}: {warnings:?}");
    }
}

#[test]
fn a_gate_naming_tmp_target_still_warns_in_the_cloud() {
    for newline in NEWLINES {
        let env = Env::new();
        let toml = in_the_cloud(&own_toml(newline)).replacen(
            "sandbox = [",
            "sandbox = [\"CARGO_TARGET_DIR=/tmp/target cargo test\", ",
            1,
        );

        let warnings = tmp_warnings(&env, &toml);

        assert_eq!(warnings.len(), 1, "{newline:?}: {warnings:?}");
        assert!(
            warnings[0].contains("gate `CARGO_TARGET_DIR=/tmp/target cargo test`"),
            "{newline:?}: {warnings:?}"
        );
    }
}
