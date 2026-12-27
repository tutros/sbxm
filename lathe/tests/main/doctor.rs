//! Slice 17: `sbxm doctor` reports every check and fails if any fails
//! (decision 66).

use crate::common;

use common::Env;
use lathe::task::doctor::check_cloud_use;
use sbxm::backend::FakeBackend;
use sbxm::commands::doctor;

const GIB: u64 = 1024 * 1024 * 1024;
/// The clock of [`host`], in 2027.
const NOW: u64 = 1_800_000_000;

/// A host with 20 GiB free, a writable base dir and no temp dirs (the test
/// dirs themselves are under `%TEMP%`), Docker up and sbxm's builder made.
fn host() -> doctor::Host {
    doctor::Host {
        free_space: |_| Ok(20 * GIB),
        writable: |_| Ok(()),
        temp_dirs: Vec::new(),
        sandbox_state_dir: None,
        now: || NOW,
        current_dir: None,
        docker: common::docker_ready,
    }
}

fn report_with(env: &Env, host: &doctor::Host) -> doctor::Report {
    doctor::run(&env.config_dir(), &FakeBackend::default(), host)
}

// P13 (a) with (i), decision 262: a cloud repo's gates naming `/tmp`.

/// A repo folder holding `toml` as its `sbxm-task.toml`, and a host whose current directory it is.
fn repo_with(env: &Env, toml: &str) -> (std::path::PathBuf, doctor::Host) {
    let repo = env.tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("sbxm-task.toml"), toml).unwrap();
    let host = doctor::Host {
        current_dir: Some(repo.clone()),
        ..host()
    };
    (repo, host)
}

fn gates_toml(location: &str, gates: &[&str]) -> String {
    let quoted: Vec<String> = gates.iter().map(|g| format!("{g:?}")).collect();
    format!(
        "[sandbox]\nprofile = \"default\"\nlocation = \"{location}\"\n\n[gates]\nsandbox = [{}]\n",
        quoted.join(", ")
    )
}

const BOUNDARY_GATES: [&str; 6] = [
    "CARGO_TARGET_DIR=/tmp/target cargo test",
    "cd /tmp",
    "ls /tmpfoo",
    "ls /var/tmp2",
    "CARGO_TARGET_DIR=$HOME/target cargo build",
    "cd /tmp && cargo build",
];

/// `doctor` as `main` runs it: the sandbox checks, then the task one.
fn report_with_task_checks(env: &Env, host: &doctor::Host) -> doctor::Report {
    let mut report = report_with(env, host);
    check_cloud_use(&mut report, host.current_dir.as_deref());
    report
}

fn tmp_lines(text: &str) -> Vec<&str> {
    text.lines().filter(|l| l.contains("tmpfs")).collect()
}

#[test]
fn a_cloud_repos_gates_naming_tmp_warn_each_and_doctor_still_passes() {
    let env = Env::new();
    let (repo, host) = repo_with(&env, &gates_toml("cloud", &BOUNDARY_GATES));

    let report = report_with_task_checks(&env, &host);

    assert!(!report.failed(), "{}", report.render());
    let text = report.render();
    let file = repo.join("sbxm-task.toml").display().to_string();
    let warn = |gate: &str| {
        format!(
            "warn gate `{gate}` in {file} uses /tmp, which is a small tmpfs in a cloud sandbox; \
             build under $HOME instead (e.g. $HOME/target)"
        )
    };
    assert_eq!(
        tmp_lines(&text),
        [
            warn("CARGO_TARGET_DIR=/tmp/target cargo test"),
            warn("cd /tmp"),
            warn("cd /tmp && cargo build"),
        ],
        "{text}"
    );
}

#[test]
fn a_local_repo_or_no_sbxm_task_toml_gets_no_tmp_warning() {
    let env = Env::new();
    let (_repo, local) = repo_with(&env, &gates_toml("local", &BOUNDARY_GATES));
    let no_location = doctor::Host {
        current_dir: local.current_dir.clone(),
        ..host()
    };
    let without_file = env.tmp.path().join("plain");
    std::fs::create_dir_all(&without_file).unwrap();
    let no_file = doctor::Host {
        current_dir: Some(without_file),
        ..host()
    };

    for host in [&local, &no_file, &host()] {
        let text = report_with_task_checks(&env, host).render();
        assert!(tmp_lines(&text).is_empty(), "{text}");
    }
    std::fs::write(
        no_location
            .current_dir
            .as_ref()
            .unwrap()
            .join("sbxm-task.toml"),
        "[sandbox]\nprofile = \"default\"\n\n[gates]\nsandbox = [\"cd /tmp\"]\n",
    )
    .unwrap();
    let text = report_with_task_checks(&env, &no_location).render();
    assert!(tmp_lines(&text).is_empty(), "{text}");
}
