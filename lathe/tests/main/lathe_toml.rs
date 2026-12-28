//! Issue 817: the repo carries its task settings twice until the switch-over (milestone 7 slice
//! 8), in `sbxm-task.toml` for the pinned `sbxm` binary and in `lathe.toml` for lathe. The two
//! must say the same.

use crate::common;

fn settings(file: &str) -> toml::Table {
    let path = common::repo_root().join(file);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("can't read {}: {e}", path.display()));
    toml::from_str(&text).unwrap_or_else(|e| panic!("can't parse {}: {e}", path.display()))
}

#[test]
fn lathe_toml_and_sbxm_task_toml_hold_the_same_settings() {
    assert_eq!(settings("lathe.toml"), settings("sbxm-task.toml"));
}
