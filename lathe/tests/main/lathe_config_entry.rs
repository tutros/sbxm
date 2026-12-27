//! Issue 812: the check at the start of every `lathe` command that reads sbxm's config, the
//! commands that need neither file, and the entry points whose effect no older test shows.

use std::path::Path;

use assert_cmd::Command;
use sbxm::hint::Shell;
use tempfile::TempDir;

use crate::common::{Env, lathe, lathe_command, lathe_dir, text};
use crate::review_slot_commands::{backend, config, gate, guard, hold, task_run};

/// One command of each family that reads sbxm's config: `task`, `run`, `status`, `template`.
const NEED_CONFIG: &[&[&str]] = &[
    &["task", "start", "--issue", "41"],
    &["task", "gates", "--issue", "41"],
    &["task", "loop"],
    &["task", "queue", "rm-merged"],
    &["run", "show", "2026-12-27-abcdef"],
    &["status"],
    &["template", "ls"],
    &["template", "build", "default"],
];

/// `command`, with fake `sbx` and `gh` first on the `PATH` that leave `called` behind (Unix: a
/// script can't stand in for a program on Windows).
pub(crate) fn watched(mut command: Command, tmp: &Path) -> Command {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let bin = tmp.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        for name in ["sbx", "gh"] {
            let path = bin.join(name);
            let called = tmp.join("called");
            std::fs::write(&path, format!("#!/bin/sh\n: > '{}'\n", called.display())).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        command.env("PATH", bin);
    }
    #[cfg(not(unix))]
    let _ = &mut command;
    command.current_dir(tmp);
    command
}

#[test]
fn a_command_that_needs_the_config_stops_at_once_without_lathes_file() {
    for args in NEED_CONFIG {
        let env = Env::new();
        std::fs::remove_file(env.dirs().lathe.join("config.toml")).unwrap();

        let output = watched(lathe(&env.config_dir()), env.tmp.path())
            .args(*args)
            .assert()
            .code(1)
            .get_output()
            .clone();

        assert_eq!(
            text(&output.stderr),
            format!(
                "Error: no config at {}; run `lathe config init` first\n",
                env.dirs().lathe.join("config.toml").display()
            ),
            "{args:?}"
        );
        assert_eq!(text(&output.stdout), "", "{args:?}");
        assert_eq!(
            std::fs::read_dir(env.base_dir()).unwrap().count(),
            0,
            "{args:?}"
        );
        assert!(!env.tmp.path().join("called").exists(), "{args:?}");
    }
}

#[test]
fn a_command_that_needs_the_config_names_the_missing_variable() {
    let env = Env::new();

    let output = lathe(&env.config_dir())
        .env_remove("LATHE_CONFIG_DIR")
        .arg("status")
        .assert()
        .code(1)
        .get_output()
        .clone();

    let err = text(&output.stderr);
    assert!(err.contains("set LATHE_CONFIG_DIR"), "{err}");
}

#[test]
fn sbxms_file_is_checked_first() {
    let tmp = TempDir::new().unwrap();

    let output = lathe(tmp.path())
        .arg("status")
        .assert()
        .code(1)
        .get_output()
        .clone();

    let err = text(&output.stderr);
    assert!(err.contains("sbxm config init"), "{err}");
    assert!(!err.contains("lathe config init"), "{err}");
}

#[test]
fn commands_that_read_no_config_work_without_either_file() {
    for args in [
        &["--help"][..],
        &["task", "states"],
        &["task", "init", "."],
        &["run", "init", "run.toml"],
    ] {
        let tmp = TempDir::new().unwrap();

        lathe_command()
            .current_dir(tmp.path())
            .env("SBXM_CONFIG_DIR", tmp.path().join("none"))
            .env("LATHE_CONFIG_DIR", tmp.path().join("none"))
            .args(args)
            .assert()
            .success();
    }
}

/// These fail here for want of `gh` or a file, never for want of a config.
#[test]
fn commands_that_read_no_config_never_ask_for_one() {
    for args in [
        &["task", "real-check", "--pr", "1", "--pass", "ran"][..],
        &["task", "ready-check", "--issue", "1"],
        &["task", "file-findings", "--file", "missing.md"],
    ] {
        let tmp = TempDir::new().unwrap();
        let mut command = lathe_command();
        command
            .env_remove("LATHE_CONFIG_DIR")
            .env("SBXM_CONFIG_DIR", tmp.path().join("none"));

        let output = watched(command, tmp.path()).args(args).output().unwrap();

        let err = text(&output.stderr);
        assert!(!err.contains("config init"), "{args:?}: {err}");
        assert!(!err.contains("LATHE_CONFIG_DIR"), "{args:?}: {err}");
    }
}

/// With lathe's folder set and the hint block owed, it sets lathe's variable too, in this
/// platform's shell; `hint_config_dir` and `hint_cli` check the whole block.
#[test]
fn lathes_block_sets_its_variable() {
    let env = Env::new();

    let output = lathe(&env.config_dir())
        .current_dir(env.tmp.path())
        .args(["task", "status", "--issue", "5"])
        .assert()
        .failure()
        .get_output()
        .clone();

    let line = Shell::HOST.set_variable(
        "LATHE_CONFIG_DIR",
        &lathe_dir(&env.config_dir()).to_string_lossy(),
    );
    let err = text(&output.stderr);
    assert!(err.contains(&line), "{err}");
}

/// `task run`'s review takes its provider's `[review_slots]` count from lathe's file: with two
/// for codex's provider, the one already held leaves a slot, so `--no-wait` isn't refused.
#[test]
fn a_review_takes_its_count_from_lathes_file() {
    let f = config();
    f.env.set_lathe_config("[review_slots]\nopenai = 2");
    hold(&f);
    let backend = backend(&f, |_, _| {});
    let mut no_wait = gate(&f, |_| panic!("--no-wait never waits"));
    no_wait.no_wait = true;

    task_run(&f, &backend, guard(no_wait)).unwrap();
}

/// `lathe status` shows the review slots with the counts of lathe's file.
#[test]
fn status_takes_the_review_counts_from_lathes_file() {
    let f = config();
    f.env.set_lathe_config("[review_slots]\nopenai = 4");
    let global = sbxm::config::GlobalConfig::load(&f.env.config_dir()).unwrap();

    let real = lathe::commands::status::Env::real(&global, &f.env.dirs().settings().unwrap());

    let (counts, _) = real.review_slots.unwrap();
    assert_eq!(counts.get(sbxm::slot::Provider::OpenAi), 4);
}
