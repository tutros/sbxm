//! Issue 116 (migration step 3 of spec `sdlc/specs/task-state-machine.md` section 5.5): `sbxm task
//! states` prints the transition table from `src/task/machine.rs::TABLE`, and that same rendering
//! is checked against the spec's section 5.2 by `the_generated_table_matches_the_spec` below, so
//! the two cannot silently drift apart.

use crate::common;
use lathe::commands::task_states;
use std::fs;
use std::path::Path;

#[test]
fn starts_with_the_header_row() {
    let text = task_states::render();
    assert!(
        text.starts_with("| From | Event | To | Action |\n|---|---|---|---|\n"),
        "{text}"
    );
}

#[test]
fn has_one_row_per_table_entry() {
    let text = task_states::render();
    // The header is two lines (the titles, the `---` separator); every other line is one row.
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), lathe::task::machine::TABLE.len() + 2, "{text}");
}

#[test]
fn names_both_kinds_where_a_row_is_not_for_both() {
    let text = task_states::render();
    assert!(text.contains("(issue)"), "{text}");
    assert!(text.contains("(pr)"), "{text}");
    assert!(text.contains("(issue/spec/fix)"), "{text}");
    assert!(text.contains("(fix)"), "{text}");
}

#[test]
fn flags_an_interrupted_row() {
    let text = task_states::render();
    assert!(text.contains("interrupted"), "{text}");
}

#[test]
fn the_cli_command_prints_the_same_table() {
    let tmp = tempfile::tempdir().unwrap();
    let output = common::lathe_command()
        .current_dir(tmp.path())
        .env("SBXM_CONFIG_DIR", tmp.path().join("no-such-config"))
        .args(["task", "states"])
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(stdout, task_states::render());
}

/// Pulls the "Today (generated)" table out of the spec's text. Line endings are normalised first
/// so a CRLF checkout (the project's primary platform is Windows) still finds the blank line that
/// ends the table; without it the table text runs to the end of the file and the `find("\n\n")`
/// below panics even when the table itself is correct.
fn generated_table_block(spec_source: &str) -> String {
    let spec = spec_source.replace("\r\n", "\n");
    let start = spec
        .find("#### Today (generated)")
        .expect("spec is missing the 'Today (generated)' block");
    let after_heading = &spec[start..];
    let table_start = after_heading
        .find("| From |")
        .expect("spec's generated block has no table");
    let table_text = &after_heading[table_start..];
    let table_end = table_text
        .find("\n\n")
        .expect("spec's generated table has no blank line after it");
    table_text[..table_end].to_string()
}

/// The spec names this test as where the table is checked (section 5.2). The generated table is
/// copied verbatim into the "Today (generated)" block; this test fails the moment the code's
/// `TABLE` and that block disagree, so the file cannot go stale.
#[test]
fn the_generated_table_matches_the_spec() {
    let spec =
        fs::read_to_string(common::repo_root().join("sdlc/specs/task-state-machine.md")).unwrap();
    let spec_table = generated_table_block(&spec);

    let generated = task_states::render();
    let generated_trimmed = generated.trim_end_matches('\n');

    assert_eq!(spec_table, generated_trimmed);
}

/// `git <args>` in `repo`, for [`crlf_checkout`]. The machine's git config and inherited `GIT_*`
/// variables are switched off (as `src/git.rs` does), so a global `core.autocrlf`, a filter or a
/// `GIT_DIR` from a hook can't change what the checkout writes (issue 212).
fn isolated_git(repo: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .current_dir(repo)
        .args(["-c", "core.autocrlf=true", "-c", "core.safecrlf=false"])
        .args(args)
        .env_clear()
        .envs(std::env::vars_os().filter(|(name, _)| {
            !name
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("GIT_")
        }))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("cannot run `git`; is Git installed and on PATH?");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// `text` as a CRLF checkout writes it: committed to the index of a fresh repository under `tmp`,
/// then checked out by `git checkout-index` with `core.autocrlf=true`. The repository is the
/// test's own, so this works in a copy of the project without `.git` (issue 212).
fn crlf_checkout(tmp: &Path, text: &str) -> String {
    let repo = tmp.join("repo");
    fs::create_dir(&repo).unwrap();
    isolated_git(&repo, &["init", "--quiet"]);
    fs::write(repo.join("spec.md"), text.replace("\r\n", "\n")).unwrap();
    isolated_git(&repo, &["add", "spec.md"]);
    let out = tmp.join("out");
    isolated_git(
        &repo,
        &[
            "checkout-index",
            &format!("--prefix={}/", out.display()),
            "--",
            "spec.md",
        ],
    );
    fs::read_to_string(out.join("spec.md")).unwrap()
}

/// Reproduces issue 138: on a Windows checkout the spec file has CRLF line endings. `git
/// checkout-index` with `core.autocrlf=true` performs that same conversion, so this test exercises
/// genuinely CRLF file content rather than a synthetic one.
#[test]
fn the_generated_table_matches_the_spec_on_a_crlf_checkout() {
    let spec =
        fs::read_to_string(common::repo_root().join("sdlc/specs/task-state-machine.md")).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let crlf_spec = crlf_checkout(tmp.path(), &spec);
    assert!(
        crlf_spec.contains("\r\n"),
        "checkout-index did not produce CRLF line endings"
    );

    let spec_table = generated_table_block(&crlf_spec);

    let generated = task_states::render();
    let generated_trimmed = generated.trim_end_matches('\n');

    assert_eq!(spec_table, generated_trimmed);
}

/// The CRLF fix must not blind the comparison: a spec whose table is missing a row still has to
/// fail it.
#[test]
#[should_panic]
fn the_generated_table_matches_the_spec_still_fails_when_a_row_is_missing() {
    let generated = task_states::render();
    let generated_trimmed = generated.trim_end_matches('\n');
    let lines: Vec<&str> = generated_trimmed.lines().collect();
    let table_missing_a_row = lines[..lines.len() - 1].join("\n");
    let spec_source = format!("#### Today (generated)\n\n{table_missing_a_row}\n\n");

    assert_eq!(generated_table_block(&spec_source), generated_trimmed);
}

/// Same as above, for a row whose content has drifted rather than being dropped entirely.
#[test]
#[should_panic]
fn the_generated_table_matches_the_spec_still_fails_when_a_row_is_different() {
    let generated = task_states::render();
    let generated_trimmed = generated.trim_end_matches('\n');
    let table_with_a_changed_row = generated_trimmed.replacen("interrupted", "changed", 1);
    let spec_source = format!("#### Today (generated)\n\n{table_with_a_changed_row}\n\n");

    assert_eq!(generated_table_block(&spec_source), generated_trimmed);
}
