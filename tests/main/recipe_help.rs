//! Issue #821 review (S-1, S-2): the help and examples of the recipes and scripts must still fit
//! the repo after the factory crate was removed.

use std::fs;
use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The test names that `text`'s comments and usage line give `count-git-starts` as examples.
fn examples(text: &str) -> Vec<String> {
    text.lines()
        .filter(|line| line.starts_with('#') || line.contains("usage:"))
        .filter(|line| line.contains("count-git-starts"))
        .flat_map(|line| {
            ["count-git-starts ", "count-git-starts.sh ", "e.g. "]
                .into_iter()
                .flat_map(|before| line.split(before).skip(1))
        })
        .map(|rest| {
            rest.chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect::<String>()
        })
        // `e.g. ` before a whole command leaves `just`; `<test ...>` leaves nothing.
        .filter(|name| !name.is_empty() && name != "just")
        .collect()
}

#[test]
fn every_count_git_starts_example_names_a_test_file_that_exists() {
    let tests = root().join("tests");
    for file in [
        root().join("justfile"),
        root().join("scripts").join("count-git-starts.sh"),
    ] {
        let names = examples(&fs::read_to_string(&file).unwrap());

        assert!(!names.is_empty(), "no example found in {}", file.display());
        for name in names {
            let source = format!("{name}.rs");
            assert!(
                tests.join(&source).is_file() || tests.join("main").join(&source).is_file(),
                "{} gives `{name}` as an example, but there is no {source}",
                file.display()
            );
        }
    }
}

#[test]
fn the_cloud_recipes_help_says_what_its_one_test_needs() {
    let justfile = fs::read_to_string(root().join("justfile")).unwrap();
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
