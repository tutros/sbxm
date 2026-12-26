//! Issue 805: the `lathe` binary's `template` commands. On `sbx` 0.55 they are refused before
//! they do anything; `tests/main/lathe_template.rs` covers what they do past that.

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

#[test]
fn the_cli_takes_warm() {
    let env = Env::new();
    let repo = env.work_dir().join("nowhere");

    let output = lathe(&env.config_dir())
        .args(["template", "build", "default", "--warm"])
        .arg(&repo)
        .assert()
        .code(1)
        .get_output()
        .clone();

    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("is not on sbx 0.55 yet; follow-up #752"),
        "{stderr}"
    );
}
