//! Issue 800: `sbxm doctor`'s check for `sbxm task`, the `/tmp` gates of a cloud repo, lives on
//! the factory side (`task::doctor`) and runs after the sandbox checks, into the same report.

use lathe::task::doctor::check_cloud_use;
use sbxm::backend::FakeBackend;
use sbxm::commands::doctor;
use std::path::{Path, PathBuf};

use crate::common::{self, Env};

const CLOUD_TMP: &str =
    "[sandbox]\nprofile = \"default\"\nlocation = \"cloud\"\n\n[gates]\nsandbox = [\"cd /tmp\"]\n";

/// A repo folder holding `toml` as its `sbxm-task.toml`.
fn repo(env: &Env, toml: &str) -> PathBuf {
    let repo = env.tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("sbxm-task.toml"), toml).unwrap();
    repo
}

fn warning(repo: &Path) -> String {
    format!(
        "warn gate `cd /tmp` in {} uses /tmp, which is a small tmpfs in a cloud sandbox; build \
         under $HOME instead (e.g. $HOME/target)",
        repo.join("sbxm-task.toml").display()
    )
}

/// The report `main` builds in `repo`, on a machine with nothing wrong.
fn report_in(env: &Env, repo: &Path) -> doctor::Report {
    let host = doctor::Host {
        free_space: |_| Ok(20 * 1024 * 1024 * 1024),
        writable: |_| Ok(()),
        temp_dirs: Vec::new(),
        sandbox_state_dir: None,
        now: || 1_800_000_000,
        current_dir: Some(repo.to_owned()),
        docker: common::docker_ready,
    };
    let mut report = doctor::run(&env.config_dir(), &FakeBackend::default(), &host);
    check_cloud_use(&mut report, host.current_dir.as_deref());
    report
}

#[test]
fn doctor_task_tmp_warning_is_the_last_line_and_doctor_passes() {
    let env = Env::new();
    let repo = repo(&env, CLOUD_TMP);

    let report = report_in(&env, &repo);

    let text = report.render();
    assert!(!report.failed(), "{text}");
    assert_eq!(text.lines().last(), Some(warning(&repo).as_str()), "{text}");
}

#[test]
fn doctor_task_a_repo_whose_sbxm_task_toml_does_not_load_gets_no_tmp_line() {
    let env = Env::new();
    let repo = repo(&env, &format!("{CLOUD_TMP}not [ toml"));

    let text = report_in(&env, &repo).render();

    assert!(!text.contains("/tmp, which"), "{text}");
}

#[test]
fn doctor_task_a_config_that_does_not_load_gives_one_fail_line_and_nothing_else() {
    let env = Env::new();
    let repo = repo(&env, CLOUD_TMP);
    std::fs::write(env.config_dir().join("config.toml"), "base_dir = [").unwrap();

    let report = report_in(&env, &repo);

    let text = report.render();
    assert!(report.failed(), "{text}");
    assert!(text.starts_with("FAIL config: "), "{text}");
    let labelled = |line: &&str| {
        ["ok ", "skip ", "warn ", "FAIL "]
            .iter()
            .any(|label| line.starts_with(label))
    };
    assert_eq!(text.lines().filter(labelled).count(), 1, "{text}");
    assert!(!text.contains("tmpfs"), "{text}");
}

/// The order `src/main.rs` gives. With an empty `PATH` neither `sbx` nor `docker` is found, so
/// `doctor` fails, but it prints its whole report and changes nothing outside the test's folders.
#[test]
fn doctor_task_the_binary_prints_the_tmp_warning_last() {
    let env = Env::new();
    let repo = repo(&env, CLOUD_TMP);
    let empty = env.tmp.path().join("empty-path");
    std::fs::create_dir_all(&empty).unwrap();

    let output = common::lathe_command()
        .arg("doctor")
        .current_dir(&repo)
        .env("SBXM_CONFIG_DIR", env.config_dir())
        .env(
            "LATHE_CONFIG_DIR",
            crate::common::lathe_dir(&env.config_dir()),
        )
        .env("PATH", &empty)
        .output()
        .unwrap();

    let text = String::from_utf8(output.stdout).unwrap();
    // A hint block about `SBXM_CONFIG_DIR` follows the report.
    let last = text
        .lines()
        .rfind(|line| {
            ["ok ", "skip ", "warn ", "FAIL "]
                .iter()
                .any(|label| line.starts_with(label))
        })
        .unwrap_or_default();
    // The binary's current folder may be the same one under another name (a resolved link, a
    // short Windows name), so only the text around the path is compared.
    assert!(last.starts_with("warn gate `cd /tmp` in "), "{text}");
    assert!(last.contains("sbxm-task.toml uses /tmp"), "{text}");
}
