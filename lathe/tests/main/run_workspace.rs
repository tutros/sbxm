//! M2a slice 7: workspace seeding (a fresh git repo with exactly one baseline
//! commit, decisions 14, 102) and diff capture for seeded and unseeded
//! contestants (decisions 14, 113). Uses the real `git` on the host.

use crate::common;

use std::path::{Path, PathBuf};
use std::process::Command;

use lathe::run::diff;
use sbxm::seed;
use tempfile::TempDir;

const HOSTILE_GIT_CHILD: &str = "SBXM_HOSTILE_GIT_CHILD";

/// Runs this test again in an isolated process with environment-based Git
/// config that installs a clean filter. Returns true in that child process;
/// the parent waits for it and proves the filter did not create its marker.
fn in_hostile_git_child(test_name: &str) -> bool {
    if std::env::var_os(HOSTILE_GIT_CHILD).as_deref() == Some(test_name.as_ref()) {
        return true;
    }

    let temp = TempDir::new().unwrap();
    let marker = temp.path().join("PWNED");
    let filter = format!(
        "echo pwned > \"{}\"",
        marker.to_string_lossy().replace(char::from(92), "/")
    );
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test_name, "--nocapture"])
        .env(HOSTILE_GIT_CHILD, test_name)
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "filter.probe.clean")
        .env("GIT_CONFIG_VALUE_0", filter)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    // `--exact` with a name no test has runs nothing, and passes.
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "child test failed or did not run:\n{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !marker.exists(),
        "inherited Git config ran a command on the host"
    );
    false
}

/// Plain `git` for setting up and inspecting fixtures (the code under test
/// uses its own hardened invocation).
fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

struct Fixture {
    tmp: TempDir,
}

impl Fixture {
    fn new() -> Self {
        Fixture {
            tmp: TempDir::new().unwrap(),
        }
    }
    fn seed(&self) -> PathBuf {
        let seed = self.tmp.path().join("seed");
        write(&seed.join("a.txt"), "alpha\n");
        write(&seed.join("sub").join("b.txt"), "bravo\n");
        seed
    }
    fn workspace(&self) -> PathBuf {
        self.tmp.path().join("ws")
    }
    fn git_dir(&self) -> PathBuf {
        self.tmp.path().join("meta").join("baseline.git")
    }
    /// Seeds `seed()` and returns the baseline commit id.
    fn seeded(&self) -> String {
        seed::seed_contestant(&self.seed(), &self.workspace(), &self.git_dir()).unwrap()
    }
}

// ---- diff, seeded ----------------------------------------------------------

#[test]
fn a_seeded_diff_shows_modified_new_and_deleted_files() {
    let f = Fixture::new();
    let id = f.seeded();
    let ws = f.workspace();
    write(&ws.join("a.txt"), "alpha changed\n");
    write(&ws.join("new.txt"), "brand new\n");
    std::fs::remove_file(ws.join("sub/b.txt")).unwrap();

    let patch = diff::seeded(&f.git_dir(), &ws, &id).unwrap().patch;

    assert!(patch.contains("diff --git a/a.txt b/a.txt"), "{patch}");
    assert!(patch.contains("+alpha changed"), "{patch}");
    assert!(
        patch.contains("diff --git a/new.txt b/new.txt") && patch.contains("new file mode"),
        "{patch}"
    );
    assert!(
        patch.contains("diff --git a/sub/b.txt b/sub/b.txt") && patch.contains("deleted file mode"),
        "{patch}"
    );
}

#[test]
fn inherited_git_config_never_runs_during_seeded_diff() {
    if !in_hostile_git_child("run_workspace::inherited_git_config_never_runs_during_seeded_diff") {
        return;
    }

    let f = Fixture::new();
    let id = f.seeded();
    let ws = f.workspace();
    write(&ws.join(".gitattributes"), "* filter=probe\n");
    write(&ws.join("new.txt"), "new\n");

    let patch = diff::seeded(&f.git_dir(), &ws, &id).unwrap().patch;

    assert!(patch.contains("diff --git a/new.txt b/new.txt"), "{patch}");
}

#[test]
fn a_seeded_diff_still_shows_everything_after_the_agent_commits() {
    let f = Fixture::new();
    let id = f.seeded();
    let ws = f.workspace();
    write(&ws.join("new.txt"), "brand new\n");
    write(&ws.join("a.txt"), "alpha changed\n");
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-q", "-m", "agent work"]);
    write(&ws.join("later.txt"), "uncommitted\n");

    let patch = diff::seeded(&f.git_dir(), &ws, &id).unwrap().patch;

    for expected in ["new.txt", "a.txt", "later.txt"] {
        assert!(
            patch.contains(&format!("diff --git a/{expected} b/{expected}")),
            "{expected}: {patch}"
        );
    }
}

#[test]
fn a_seeded_diff_survives_the_agent_deleting_or_rewriting_git() {
    let f = Fixture::new();
    let id = f.seeded();
    let ws = f.workspace();
    write(&ws.join("new.txt"), "x\n");
    std::fs::remove_dir_all(ws.join(".git")).unwrap();

    let patch = diff::seeded(&f.git_dir(), &ws, &id).unwrap().patch;

    assert!(patch.contains("diff --git a/new.txt b/new.txt"), "{patch}");
    assert!(!patch.contains(".git/"), "{patch}");
}

#[test]
fn an_agent_planted_git_config_never_runs_on_the_host() {
    let f = Fixture::new();
    let id = f.seeded();
    let ws = f.workspace();
    write(&ws.join("new.txt"), "x\n");
    let marker = f.tmp.path().join("PWNED");
    let hook = format!(
        "echo pwned > \"{}\"",
        marker.to_string_lossy().replace(char::from(92), "/")
    );
    // Every code-running hook a hostile `.git/config` can carry.
    let config = format!(
        "[core]\n\tfsmonitor = {hook}\n\thooksPath = .git/evil\n\teditor = {hook}\n\tpager = {hook}\n\
         [diff]\n\texternal = {hook}\n[diff \"x\"]\n\ttextconv = {hook}\n\
         [filter \"x\"]\n\tclean = {hook}\n\tsmudge = {hook}\n"
    );
    std::fs::write(ws.join(".git/config"), config).unwrap();
    write(&ws.join(".gitattributes"), "* filter=x diff=x\n");
    write(&ws.join(".git/evil/pre-commit"), "#!/bin/sh\ntouch PWNED\n");

    let patch = diff::seeded(&f.git_dir(), &ws, &id).unwrap().patch;

    assert!(
        !marker.exists(),
        "a planted config ran a command on the host"
    );
    assert!(patch.contains("new.txt"), "{patch}");
}

#[test]
fn ignored_files_are_left_out_of_a_seeded_diff_and_other_new_files_are_in() {
    let f = Fixture::new();
    let seed = f.seed();
    write(&seed.join(".gitignore"), "*.log\n");
    let id = f.seeded();
    let ws = f.workspace();
    write(&ws.join("debug.log"), "noise\n");
    write(&ws.join("real.txt"), "signal\n");

    let patch = diff::seeded(&f.git_dir(), &ws, &id).unwrap().patch;

    assert!(
        patch.contains("real.txt") && !patch.contains("debug.log"),
        "{patch}"
    );
}

#[test]
fn an_unchanged_seeded_workspace_has_an_empty_diff() {
    let f = Fixture::new();
    let id = f.seeded();

    assert_eq!(
        diff::seeded(&f.git_dir(), &f.workspace(), &id)
            .unwrap()
            .patch,
        ""
    );
}

#[test]
fn a_binary_file_is_reported_not_dumped() {
    let f = Fixture::new();
    let id = f.seeded();
    std::fs::write(
        f.workspace().join("blob.bin"),
        [0u8, 159, 146, 150, 0, 1, 2],
    )
    .unwrap();

    let patch = diff::seeded(&f.git_dir(), &f.workspace(), &id)
        .unwrap()
        .patch;

    assert!(patch.contains("Binary files"), "{patch}");
}

// ---- diff, unseeded ----------------------------------------------------------

fn unseeded_workspace(f: &Fixture) -> PathBuf {
    let ws = f.workspace();
    std::fs::create_dir_all(&ws).unwrap();
    ws
}

#[test]
fn an_unseeded_diff_lists_every_new_file_with_clean_paths() {
    let f = Fixture::new();
    let ws = unseeded_workspace(&f);
    write(&ws.join("a.txt"), "alpha\n");
    write(&ws.join("sub/b.txt"), "bravo\n");

    let patch = diff::unseeded(&ws).unwrap().patch;

    assert!(patch.contains("diff --git a/a.txt b/a.txt"), "{patch}");
    assert!(
        patch.contains("diff --git a/sub/b.txt b/sub/b.txt"),
        "{patch}"
    );
    assert!(
        patch.contains("+alpha") && patch.contains("+bravo"),
        "{patch}"
    );
    // No temp-dir or snapshot names leak into the paths.
    assert!(
        !patch.contains("workspace/") && !patch.contains("snap"),
        "{patch}"
    );
}

#[test]
fn inherited_git_config_never_runs_during_unseeded_diff() {
    if !in_hostile_git_child("run_workspace::inherited_git_config_never_runs_during_unseeded_diff")
    {
        return;
    }

    let f = Fixture::new();
    let ws = unseeded_workspace(&f);
    write(&ws.join(".gitattributes"), "* filter=probe\n");
    write(&ws.join("new.txt"), "new\n");

    let patch = diff::unseeded(&ws).unwrap().patch;

    assert!(patch.contains("diff --git a/new.txt b/new.txt"), "{patch}");
}

#[test]
fn an_empty_unseeded_workspace_has_an_empty_diff_and_no_error() {
    let f = Fixture::new();
    let ws = unseeded_workspace(&f);

    assert_eq!(diff::unseeded(&ws).unwrap().patch, "");
}

#[test]
fn a_git_repo_the_agent_made_is_left_out_of_an_unseeded_diff() {
    let f = Fixture::new();
    let ws = unseeded_workspace(&f);
    write(&ws.join("app.txt"), "the work\n");
    git(&ws, &["init", "-q"]);
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-q", "-m", "agent commit"]);
    write(&ws.join("vendor/inner/x.txt"), "nested\n");
    git(&ws.join("vendor/inner"), &["init", "-q"]);

    let patch = diff::unseeded(&ws).unwrap().patch;

    assert!(patch.contains("diff --git a/app.txt b/app.txt"), "{patch}");
    assert!(patch.contains("vendor/inner/x.txt"), "{patch}");
    assert!(
        !patch.contains(".git/") && !patch.contains("/.git"),
        "{patch}"
    );
}

#[test]
fn links_in_an_unseeded_workspace_are_skipped_and_never_followed() {
    let f = Fixture::new();
    let ws = unseeded_workspace(&f);
    write(&ws.join("real.txt"), "real\n");
    let outside = f.tmp.path().join("outside");
    write(&outside.join("secret.txt"), "TOP-SECRET-HOST-DATA\n");
    common::dir_link(&ws.join("linked"), &outside);

    let result = diff::unseeded(&ws).unwrap();

    assert!(result.patch.contains("real.txt"));
    assert!(
        !result.patch.contains("TOP-SECRET-HOST-DATA"),
        "{}",
        result.patch
    );
    assert_eq!(result.skipped, [PathBuf::from("linked")]);
}

#[test]
fn a_missing_workspace_is_an_error() {
    let f = Fixture::new();

    let err = diff::unseeded(&f.tmp.path().join("gone"))
        .unwrap_err()
        .to_string();

    assert!(err.contains("gone"), "{err}");
}
