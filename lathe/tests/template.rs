//! Issue 805: the `lathe` binary's `template` commands. On `sbx` 0.55 they are refused before
//! they do anything; `tests/main/lathe_template.rs` covers what they do past that.

mod common;

use common::{Env, lathe, program, text};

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
