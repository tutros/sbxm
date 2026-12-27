//! M2a slice 7: workspace seeding (a fresh git repo with exactly one baseline
//! commit, decisions 14, 102) and diff capture for seeded and unseeded
//! contestants (decisions 14, 113). Uses the real `git` on the host.

use crate::common;

use sbxm::seed;
use std::path::{Path, PathBuf};
use std::process::Command;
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

#[test]
fn inherited_git_config_never_runs_during_baseline_commit() {
    if !in_hostile_git_child(
        "run_workspace::inherited_git_config_never_runs_during_baseline_commit",
    ) {
        return;
    }

    let f = Fixture::new();
    let seed = f.seed();
    write(&seed.join(".gitattributes"), "* filter=probe\n");

    let id = seed::seed_contestant(&seed, &f.workspace(), &f.git_dir()).unwrap();

    assert_eq!(id.len(), 40);
}

#[test]
fn a_seed_with_history_and_a_remote_becomes_one_commit_and_no_remote() {
    let f = Fixture::new();
    let seed = f.seed();
    git(&seed, &["init", "-q"]);
    git(&seed, &["add", "-A"]);
    git(&seed, &["commit", "-q", "-m", "first"]);
    write(&seed.join("c.txt"), "charlie\n");
    git(&seed, &["add", "-A"]);
    git(&seed, &["commit", "-q", "-m", "second"]);
    git(
        &seed,
        &[
            "remote",
            "add",
            "origin",
            "https://example.com/private/repo.git",
        ],
    );
    let old_head = git(&seed, &["rev-parse", "HEAD"]);

    f.seeded();

    let ws = f.workspace();
    assert_eq!(git(&ws, &["rev-list", "--count", "HEAD"]), "1");
    assert_eq!(git(&ws, &["remote"]), "");
    assert!(
        !std::fs::read_to_string(ws.join(".git/config"))
            .unwrap()
            .contains("example.com")
    );
    // The old history is gone, not just hidden.
    let probe = Command::new("git")
        .current_dir(&ws)
        .args(["cat-file", "-e", &old_head])
        .output()
        .unwrap();
    assert!(!probe.status.success());
    // The seed itself is untouched.
    assert_eq!(git(&seed, &["remote"]), "origin");
    assert!(ws.join("c.txt").is_file());
}

#[test]
fn ignored_files_are_copied_but_not_in_the_baseline() {
    let f = Fixture::new();
    let seed = f.seed();
    write(&seed.join(".gitignore"), "*.log\n");
    write(&seed.join("build.log"), "noise\n");

    f.seeded();

    let ws = f.workspace();
    assert!(ws.join("build.log").is_file());
    let tracked = git(&ws, &["ls-files"]);
    assert!(!tracked.contains("build.log"), "{tracked}");
    assert!(tracked.contains(".gitignore"), "{tracked}");
}

#[test]
fn an_empty_seed_still_gets_a_baseline_commit() {
    let f = Fixture::new();
    let seed = f.tmp.path().join("empty-seed");
    std::fs::create_dir_all(&seed).unwrap();

    let id = seed::seed_contestant(&seed, &f.workspace(), &f.git_dir()).unwrap();

    assert_eq!(git(&f.workspace(), &["rev-parse", "HEAD"]), id);
}

#[test]
fn a_seed_with_a_link_is_refused_and_nothing_is_created() {
    let f = Fixture::new();
    let seed = f.seed();
    let target = f.tmp.path().join("elsewhere");
    std::fs::create_dir_all(&target).unwrap();
    common::dir_link(&seed.join("link"), &target);

    let err = seed::seed_contestant(&seed, &f.workspace(), &f.git_dir())
        .unwrap_err()
        .to_string();

    assert!(err.contains("symlink or junction"), "{err}");
    assert!(!f.workspace().exists() && !f.git_dir().exists());
}

#[test]
fn an_existing_workspace_is_never_overwritten() {
    let f = Fixture::new();
    write(&f.workspace().join("mine.txt"), "keep\n");

    assert!(seed::seed_contestant(&f.seed(), &f.workspace(), &f.git_dir()).is_err());

    assert_eq!(
        std::fs::read_to_string(f.workspace().join("mine.txt")).unwrap(),
        "keep\n"
    );
}

#[test]
fn a_seed_that_is_not_a_directory_is_refused() {
    let f = Fixture::new();

    let err = seed::seed_contestant(&f.tmp.path().join("nope"), &f.workspace(), &f.git_dir())
        .unwrap_err()
        .to_string();

    assert!(err.contains("nope"), "{err}");
    assert!(!f.workspace().exists());
}

// ---- seeding -------------------------------------------------------------

#[test]
fn seeding_copies_the_files_into_a_repo_with_one_baseline_commit() {
    let f = Fixture::new();

    let id = f.seeded();

    let ws = f.workspace();
    assert_eq!(
        std::fs::read_to_string(ws.join("a.txt")).unwrap(),
        "alpha\n"
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("sub/b.txt")).unwrap(),
        "bravo\n"
    );
    assert_eq!(git(&ws, &["rev-list", "--count", "HEAD"]), "1");
    assert_eq!(git(&ws, &["ls-files"]).lines().count(), 2);
    assert_eq!(id.len(), 40);
    assert!(id.chars().all(|c| c.is_ascii_hexdigit()), "{id}");
    // The agent's repo and the host's baseline agree on the commit.
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), id);
    // The working tree starts clean.
    assert_eq!(git(&ws, &["status", "--porcelain"]), "");
}
