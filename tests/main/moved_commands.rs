//! Issue 808, decision 371: `sbxm task`, `sbxm run` and `sbxm status` moved to `lathe`. With any
//! arguments they say so on stderr and exit 1, before anything is read or written.

use assert_cmd::Command;
use tempfile::TempDir;

/// Runs `sbxm <command>` with no arguments, with `real` ones, with `--help` and with an unknown
/// flag, in an empty config dir and working directory: a command that read the config would fail
/// with another message, and one that wrote would leave a file.
fn says_it_moved(command: &str, real: &[&str]) {
    for args in [&[][..], real, &["--help"], &["-h"], &["--no-such-flag"]] {
        let config = TempDir::new().unwrap();
        let work = TempDir::new().unwrap();

        let output = Command::cargo_bin("sbxm")
            .unwrap()
            .env("SBXM_CONFIG_DIR", config.path())
            .current_dir(work.path())
            .arg(command)
            .args(args)
            .assert()
            .code(1)
            .get_output()
            .clone();

        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            format!(
                "`sbxm {command}` moved to lathe: run `lathe {command}` with the same arguments\n"
            ),
            "{args:?}"
        );
        assert!(output.stdout.is_empty(), "{args:?}");
        for dir in [&config, &work] {
            assert_eq!(
                std::fs::read_dir(dir.path()).unwrap().count(),
                0,
                "{args:?}"
            );
        }
    }
}

#[test]
fn task_moved_to_lathe() {
    says_it_moved("task", &["start", "--issue", "4"]);
}

#[test]
fn run_moved_to_lathe() {
    says_it_moved("run", &["spec.toml", "--repeat", "2"]);
}

#[test]
fn status_moved_to_lathe() {
    says_it_moved("status", &["--watch"]);
}

#[test]
fn help_hides_the_moved_commands() {
    let output = Command::cargo_bin("sbxm")
        .unwrap()
        .arg("--help")
        .assert()
        .success()
        .get_output()
        .clone();

    let help = String::from_utf8(output.stdout).unwrap();
    for command in ["task", "run", "status"] {
        assert!(!help.contains(&format!("\n  {command}")), "{help}");
    }
}

/// Review M-2: a `task loop` child's log (`SBXM_LOOP_CHILD_LOG`) is not opened for a moved
/// command. The message is on stderr, and the path stays as it was: absent, or an existing file.
#[test]
fn a_moved_command_leaves_a_loop_childs_log_alone() {
    for command in ["task", "run", "status"] {
        for existing in [None, Some("from before\n")] {
            let dir = TempDir::new().unwrap();
            let log = dir.path().join("child.log");
            if let Some(text) = existing {
                std::fs::write(&log, text).unwrap();
            }

            let output = Command::cargo_bin("sbxm")
                .unwrap()
                .env("SBXM_CONFIG_DIR", dir.path())
                .env(sbxm::screen::LOG_ENV, &log)
                .args([command, "--help"])
                .assert()
                .code(1)
                .get_output()
                .clone();

            let stderr = String::from_utf8(output.stderr).unwrap();
            assert!(
                stderr.starts_with(&format!("`sbxm {command}` moved to lathe")),
                "{command} {existing:?}: {stderr:?}"
            );
            assert!(output.stdout.is_empty(), "{command} {existing:?}");
            assert_eq!(
                std::fs::read_to_string(&log).ok().as_deref(),
                existing,
                "{command}"
            );
        }
    }
}
