//! Issue 802: the `lathe` binary runs `task`, `run` and `status` as `sbxm` does. These tests run
//! `lathe` alone (the `sbxm` binary may not be built), so they compare with the library's output.

use std::path::{Path, PathBuf};

use assert_cmd::Command;
use sbxm::hint::Shell;
use tempfile::TempDir;

/// `lathe` with its config in `config_dir`, never the real one.
fn lathe(config_dir: &Path) -> Command {
    let mut command = Command::cargo_bin("lathe").unwrap();
    command.env("SBXM_CONFIG_DIR", config_dir);
    command
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// `path` as the process sees itself: links resolved on Unix, the platform's separators on
/// Windows (where cargo names a binary with both).
fn real_path(path: PathBuf) -> PathBuf {
    if cfg!(windows) {
        path.components().collect()
    } else {
        std::fs::canonicalize(path).unwrap()
    }
}

/// The program a hint printed by `lathe` names.
fn program() -> String {
    let exe = real_path(assert_cmd::cargo::cargo_bin("lathe"));
    Shell::HOST.program(&exe.to_string_lossy())
}

/// A config dir with a config, its base dir and a working directory, all in one temp dir.
struct Env {
    tmp: TempDir,
}

impl Env {
    fn new() -> Self {
        let env = Env {
            tmp: TempDir::new().unwrap(),
        };
        for dir in [env.config_dir(), env.base_dir(), env.work_dir()] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let base = toml::Value::String(env.base_dir().to_str().unwrap().to_owned());
        std::fs::write(
            env.config_dir().join("config.toml"),
            format!("base_dir = {base}\n\n[resources]\ncpus = 4\nmemory = \"8g\"\n"),
        )
        .unwrap();
        env
    }

    fn config_dir(&self) -> PathBuf {
        self.tmp.path().join("config")
    }

    fn base_dir(&self) -> PathBuf {
        self.tmp.path().join("base")
    }

    fn work_dir(&self) -> PathBuf {
        real_path(self.tmp.path().to_owned()).join("work")
    }

    /// The block that follows a hint of a command run in [`Self::work_dir`].
    fn block(&self) -> String {
        format!(
            "to run the commands above as this one ran, first:\n  {}\n  {}\n",
            Shell::HOST.cd(&self.work_dir().to_string_lossy()),
            Shell::HOST.set_config_dir(&self.config_dir().to_string_lossy()),
        )
    }
}

#[test]
fn task_states_prints_what_sbxm_prints() {
    let tmp = TempDir::new().unwrap();

    let output = lathe(tmp.path())
        .args(["task", "states"])
        .assert()
        .success()
        .get_output()
        .clone();

    assert_eq!(text(&output.stdout), sbxm::commands::task_states::render());
    assert_eq!(text(&output.stderr), "");
}

#[test]
fn commands_lathe_lacks_are_unknown() {
    let tmp = TempDir::new().unwrap();
    for args in [&["config", "show"][..], &["new", "x"], &["list"]] {
        let output = lathe(tmp.path())
            .args(args)
            .assert()
            .code(2)
            .get_output()
            .clone();

        let stderr = text(&output.stderr);
        assert!(
            stderr.contains(&format!("unrecognized subcommand '{}'", args[0])),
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
    for command in sbxm::factory::COMMANDS {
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

// Issue 805: `lathe template`.

/// On `sbx` 0.55 the three are refused with the library's reason, their command named by `lathe`.
#[test]
fn template_commands_are_refused_as_sbxms_are_with_lathes_name() {
    let env = Env::new();
    for (args, command) in [
        (&["template", "build", "default"][..], "template build"),
        (&["template", "ls"], "template ls"),
        (&["template", "rm", "default"], "template rm"),
    ] {
        let output = lathe(&env.config_dir())
            .current_dir(env.work_dir())
            .args(args)
            .assert()
            .code(1)
            .get_output()
            .clone();

        assert_eq!(
            text(&output.stderr),
            format!(
                "Error: `{} {command}` is not on sbx 0.55 yet; follow-up #752\n{}",
                program(),
                env.block()
            ),
            "{args:?}"
        );
    }
}

/// A loop's child writes how its build ended where the loop named (issue 633).
#[test]
fn a_template_build_writes_its_outcome_where_the_loop_said() {
    let env = Env::new();
    let outcome = env.work_dir().join("outcome.json");

    lathe(&env.config_dir())
        .env(sbxm::task::outcome::LOOP_FILE_ENV, &outcome)
        .args(["template", "build", "default"])
        .assert()
        .code(1);

    let written = std::fs::read_to_string(&outcome).unwrap();
    assert!(written.contains("is not on sbx 0.55 yet"), "{written}");
}

#[test]
fn template_build_help_lists_warm() {
    let env = Env::new();

    let output = lathe(&env.config_dir())
        .args(["template", "build", "--help"])
        .assert()
        .success()
        .get_output()
        .clone();

    let help = text(&output.stdout);
    for flag in ["--harness", "--warm <REPO>", "--ignore-disk", "--no-wait"] {
        assert!(help.contains(flag), "{flag}: {help}");
    }
}
