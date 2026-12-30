//! Issue #821 review (S-1): the help of a recipe must still fit the repo after `lathe/` was deleted.

use std::fs;
use std::path::PathBuf;

#[test]
fn the_cloud_recipes_help_says_what_its_one_test_needs() {
    let justfile =
        fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("justfile")).unwrap();
    let lines: Vec<&str> = justfile.lines().collect();
    let recipe = lines
        .iter()
        .position(|line| line.starts_with("real-test-cloud "))
        .expect("the justfile has a real-test-cloud recipe");
    // `just --list` shows the comment line right above the recipe.
    let help = lines[recipe - 1];

    assert!(help.contains("`sbx logout`"), "{help}");
    assert!(help.contains("SBXM_REAL_CLOUD_LOGGED_OUT=1"), "{help}");
    assert!(help.contains("skipped"), "{help}");
    assert!(!help.contains("logged in"), "{help}");
}
