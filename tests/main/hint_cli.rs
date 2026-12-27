//! Issue 574 through the binary: an error or hint that names a command names it by the running
//! executable, and is followed once by the block saying where to run it; a command that names
//! none prints no block.

use crate::common;

use assert_cmd::Command;
use common::Env;

fn sbxm() -> Command {
    Command::cargo_bin("sbxm").unwrap()
}

#[test]
fn a_command_that_names_no_command_prints_no_block() {
    let env = Env::new();
    let output = sbxm()
        .env("SBXM_CONFIG_DIR", env.config_dir())
        .args(["config", "profiles-dir"])
        .assert()
        .success()
        .get_output()
        .clone();
    assert!(output.stderr.is_empty(), "{output:?}");
}
