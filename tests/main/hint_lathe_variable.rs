//! Issue 812: the context block sets a binary's own config folder variable, `lathe`'s
//! `LATHE_CONFIG_DIR`, in both shells; `sbxm` names none, so its block never has it.

use assert_cmd::Command;
use sbxm::hint::{self, Context, Shell};

use crate::common::Env;

#[test]
fn a_binarys_own_folder_is_set_after_sbxms_in_both_shells() {
    let context = Context {
        dir: None,
        cwd: None,
        exe: None,
        config_dir: Some("s".into()),
        own_config_dir: Some(("LATHE_CONFIG_DIR", "l".into())),
    };

    for (shell, lines) in [
        (
            Shell::PowerShell,
            "  $env:SBXM_CONFIG_DIR='s'\n  $env:LATHE_CONFIG_DIR='l'\n",
        ),
        (
            Shell::Sh,
            "  export SBXM_CONFIG_DIR='s'\n  export LATHE_CONFIG_DIR='l'\n",
        ),
    ] {
        assert_eq!(
            hint::block(&context, shell),
            format!("to run the commands above as this one ran, first:\n{lines}")
        );
    }
}

/// The command fails for want of a `config.toml`, so its error names `sbxm config init` and the
/// block that sets the folder is owed.
#[test]
fn sbxms_block_never_sets_lathes_variable() {
    let env = Env::new();
    let none = env.tmp.path().join("none");

    let output = Command::new(assert_cmd::cargo::cargo_bin("sbxm"))
        .env("SBXM_CONFIG_DIR", &none)
        .env("LATHE_CONFIG_DIR", env.tmp.path())
        .current_dir(env.tmp.path())
        .args(["config", "profiles-dir"])
        .assert()
        .failure()
        .get_output()
        .clone();

    let err = String::from_utf8(output.stderr).unwrap();
    assert!(
        err.lines()
            .any(|l| l == "to run the commands above as this one ran, first:"),
        "{err}"
    );
    let sets = if cfg!(windows) {
        "$env:SBXM_CONFIG_DIR="
    } else {
        "export SBXM_CONFIG_DIR="
    };
    assert!(err.contains(sets), "{err}");
    assert!(!err.contains("LATHE_CONFIG_DIR"), "{err}");
}
