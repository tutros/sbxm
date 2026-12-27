//! Issue 802: the `lathe` binary runs `task`, `run` and `status` as `sbxm` does. These tests run
//! `lathe` alone (the `sbxm` binary may not be built), so they compare with the library's output.

use crate::common;
use crate::common::{Env, lathe, program, text};
use tempfile::TempDir;

#[test]
fn task_states_prints_what_sbxm_prints() {
    let tmp = TempDir::new().unwrap();

    let output = lathe(tmp.path())
        .args(["task", "states"])
        .assert()
        .success()
        .get_output()
        .clone();

    assert_eq!(text(&output.stdout), lathe::commands::task_states::render());
    assert_eq!(text(&output.stderr), "");
}

#[test]
fn commands_lathe_lacks_are_unknown() {
    let tmp = TempDir::new().unwrap();
    // `config` is lathe's own since issue 812, with `init` alone: there is no `config show`.
    for (args, unknown) in [
        (&["config", "show"][..], "show"),
        (&["new", "x"], "new"),
        (&["list"], "list"),
    ] {
        let output = lathe(tmp.path())
            .args(args)
            .assert()
            .code(2)
            .get_output()
            .clone();

        let stderr = text(&output.stderr);
        assert!(
            stderr.contains(&format!("unrecognized subcommand '{unknown}'")),
            "{args:?}: {stderr}"
        );
    }
}

#[test]
fn no_command_prints_the_help_and_exits_2() {
    let tmp = TempDir::new().unwrap();

    let output = lathe(tmp.path()).assert().code(2).get_output().clone();

    assert_eq!(text(&output.stdout), "");
    let stderr = text(&output.stderr);
    assert!(stderr.contains("Usage: lathe"), "{stderr}");
    for command in lathe::factory::COMMANDS {
        assert!(stderr.contains(&format!("\n  {command}")), "{stderr}");
    }
}

#[test]
fn version_names_lathe() {
    let tmp = TempDir::new().unwrap();

    lathe(tmp.path())
        .arg("--version")
        .assert()
        .success()
        .stdout(format!("lathe {}\n", env!("CARGO_PKG_VERSION")));
}

/// The same exit code and `Error:` line as `sbxm`: the library's own error. Its command,
/// `sbxm config init`, is one `lathe` lacks, so it stays as written and owes no block.
#[test]
fn a_failing_command_exits_1_with_the_librarys_error() {
    let tmp = TempDir::new().unwrap();
    let error = sbxm::config::GlobalConfig::load(tmp.path()).unwrap_err();
    let error = format!("Error: {error:?}\n");
    assert!(error.contains("`sbxm config init`"), "{error}");

    let output = lathe(tmp.path())
        .args(["task", "status"])
        .assert()
        .code(1)
        .get_output()
        .clone();

    assert_eq!(text(&output.stdout), "");
    assert_eq!(text(&output.stderr), error);
}

#[test]
fn an_error_names_a_command_lathe_has_by_lathe() {
    let env = Env::new();

    let output = lathe(&env.config_dir())
        .current_dir(env.work_dir())
        .args(["task", "status", "--issue", "5"])
        .assert()
        .code(1)
        .get_output()
        .clone();

    assert_eq!(
        text(&output.stderr),
        format!(
            "Error: no task issue-5; run `{} task status` to list the tasks\n{}",
            program(),
            env.block()
        )
    );
}

#[test]
fn a_hint_on_the_screen_names_lathe() {
    let env = Env::new();

    let output = lathe(&env.config_dir())
        .current_dir(env.work_dir())
        .args(["task", "status"])
        .assert()
        .success()
        .get_output()
        .clone();

    assert_eq!(
        text(&output.stdout),
        format!(
            "No tasks yet; start one with `{} task start --issue <n>`.\n",
            program()
        )
    );
    assert_eq!(text(&output.stderr), env.block());
}

/// Issue 202, decision 195 point 3: `--force` is refused together with `--merged`.
#[test]
fn task_rm_force_and_merged_conflict() {
    let output = common::lathe_command()
        .args(["task", "rm", "--merged", "--force"])
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("--force"), "{stderr}");
    assert!(stderr.contains("--merged"), "{stderr}");
}

/// `--dry-run` only makes sense with `--merged`.
#[test]
fn task_rm_dry_run_requires_merged() {
    // Both configs load first (issue 812), so the test has its own.
    let env = common::Env::new();
    let output = common::lathe(&env.config_dir())
        .args(["task", "rm", "--issue", "1", "--dry-run"])
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("--dry-run"), "{stderr}");
}

/// `--issue` and `--merged` name different, mutually exclusive ways to pick what `task rm`
/// removes.
#[test]
fn task_rm_issue_and_merged_conflict() {
    let output = common::lathe_command()
        .args(["task", "rm", "--issue", "1", "--merged"])
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("cannot be used with"), "{stderr}");
}

/// Issue 198: `task review --force` only overrides the already-reviewed check of a PR.
#[test]
fn task_review_force_needs_pr() {
    let tmp = tempfile::TempDir::new().unwrap();
    let output = common::lathe_command()
        .env("SBXM_CONFIG_DIR", tmp.path())
        .env("LATHE_CONFIG_DIR", crate::common::lathe_dir(tmp.path()))
        .args(["task", "review", "--issue", "4", "--force"])
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("cannot be used with '--force'"), "{stderr}");
}

/// Decision 268: `task rm` (with `--merged` too) and `task resume` take `--forget-ambiguous`.
#[test]
fn task_rm_and_resume_take_forget_ambiguous() {
    for args in [&["task", "rm", "--help"][..], &["task", "resume", "--help"]] {
        let output = common::lathe_command()
            .args(args)
            .assert()
            .success()
            .get_output()
            .clone();
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(stdout.contains("--forget-ambiguous"), "{args:?}:\n{stdout}");
    }
    let tmp = tempfile::TempDir::new().unwrap();
    let output = common::lathe_command()
        .env("SBXM_CONFIG_DIR", tmp.path())
        .env("LATHE_CONFIG_DIR", crate::common::lathe_dir(tmp.path()))
        .args(["task", "rm", "--merged", "--forget-ambiguous", "--dry-run"])
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(!stderr.contains("unexpected argument"), "{stderr}");
}

/// Milestone 4 slice 1 (P14, decision 262(k)): `task start` runs here or in the cloud, never both.
#[test]
fn task_start_cloud_and_local_conflict() {
    let tmp = tempfile::TempDir::new().unwrap();
    let output = common::lathe_command()
        .env("SBXM_CONFIG_DIR", tmp.path())
        .env("LATHE_CONFIG_DIR", crate::common::lathe_dir(tmp.path()))
        .args(["task", "start", "--spec", "idea.md", "--cloud", "--local"])
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("'--cloud' cannot be used with '--local'"),
        "{stderr}"
    );
}

/// Milestone 4 slice 5 (P14, decision 262(k)): `task run` and `task review --pr` take the flags
/// too, each refusing both at once.
#[test]
fn task_run_and_review_pr_cloud_and_local_conflict() {
    for args in [
        &["task", "run", "--spec", "idea.md", "--cloud", "--local"][..],
        &["task", "review", "--pr", "7", "--cloud", "--local"][..],
    ] {
        let tmp = tempfile::TempDir::new().unwrap();
        let output = common::lathe_command()
            .env("SBXM_CONFIG_DIR", tmp.path())
            .env("LATHE_CONFIG_DIR", crate::common::lathe_dir(tmp.path()))
            .args(args)
            .assert()
            .failure()
            .get_output()
            .clone();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            stderr.contains("'--cloud' cannot be used with '--local'"),
            "{args:?}: {stderr}"
        );
    }
}

/// P14 (decision 262(k)): `task review --issue/--spec` take no location flag, only `--pr` does;
/// the task's record says where it runs (decision 253).
#[test]
fn task_review_of_an_existing_task_takes_no_location_flag() {
    for args in [
        &["task", "review", "--issue", "4", "--cloud"][..],
        &["task", "review", "--spec", "idea.md", "--local"][..],
    ] {
        let tmp = tempfile::TempDir::new().unwrap();
        let output = common::lathe_command()
            .env("SBXM_CONFIG_DIR", tmp.path())
            .env("LATHE_CONFIG_DIR", crate::common::lathe_dir(tmp.path()))
            .args(args)
            .assert()
            .failure()
            .get_output()
            .clone();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains("cannot be used with"), "{args:?}: {stderr}");
    }
}

/// Issue 210: every command that creates a sandbox takes `--ignore-disk`.
#[test]
fn sandbox_creating_commands_take_ignore_disk() {
    for args in [
        &["run", "--help"][..],
        &["task", "start", "--help"],
        &["task", "review", "--help"],
        &["task", "run", "--help"],
        &["task", "resume", "--help"],
    ] {
        let output = common::lathe_command()
            .args(args)
            .assert()
            .success()
            .get_output()
            .clone();
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(stdout.contains("--ignore-disk"), "{args:?}:\n{stdout}");
    }
}
