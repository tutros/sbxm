//! Issue 202, decision 195: archiving a merged task's text records before removal, and `remove`
//! (confirm once, archive, delete, report the disk freed).

use crate::common;

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};

use common::dir_link;
use common::task_fixture::{
    CLAUDE_DONE, Fixture, Play, Probe, backend, fixture, ok, play, ready_spec_task,
};
use lathe::commands::task_finish;
use lathe::github::fake::FakeGitHub;
use lathe::github::{PrInfo, PrState};
use lathe::task::finish::finish;
use lathe::task::merged::{archive_dir, archive_task, plan, remove};
use lathe::task::record::{self, Process, Stage, Status};
use sbxm::backend::FakeBackend;
use sbxm::confirm::Confirm;

/// As `review::with_header` saves it: the reviewer's line, a blank line, then the review.
const REVIEW: &str = "Reviewer: codex (default)\n\nMust-fix findings: 0\n\nNothing found.\n";

/// The `n`th numbered archive folder next to `archive` (issue 595).
fn numbered(archive: &Path, n: u32) -> PathBuf {
    let name = archive.file_name().unwrap().to_string_lossy();
    archive.with_file_name(format!("{name}-{n}"))
}

fn meta(f: &Fixture) -> std::path::PathBuf {
    record::task_dir(&f.env.base_dir(), "issue-41")
}

/// Issue 41 worked, its gates and review done by hand, then finished (pushed, PR opened).
fn finished_task(f: &Fixture) -> String {
    let b = backend()
        .with_exec_output_matching("claude", ok(CLAUDE_DONE))
        .with_exec_hook(play(
            &f.env.base_dir().join("tasks").join("issue-41"),
            "main",
            "issue-41",
            Play {
                commits: vec!["a.txt".into()],
                result_md: Some(b"done\n".to_vec()),
                bundle_bytes: None,
            },
        ));
    let mut prepared = common::task_fixture::worked_task(f, &b);
    let p = || Process::new(1, 0);
    let r = &mut prepared.record;
    r.begin_gating(1, p()).unwrap();
    r.finish(Status::Passed).unwrap();
    r.begin_review(2, p()).unwrap();
    r.finish(Status::Completed).unwrap();
    r.advance(Stage::Ready, 3, p()).unwrap();
    record::write(&prepared.meta, &prepared.record).unwrap();
    fs::write(prepared.meta.join("review.md"), REVIEW).unwrap();
    let github = FakeGitHub::default();
    finish(&f.env.base_dir(), "issue-41", &github, &Probe)
        .unwrap()
        .url
}

fn repo_root(f: &Fixture) -> std::path::PathBuf {
    f.env.tmp.path().join("target-repo")
}

struct Yes(RefCell<Vec<String>>);

impl Yes {
    fn new() -> Self {
        Self(RefCell::new(Vec::new()))
    }

    fn prompts(&self) -> Vec<String> {
        self.0.borrow().clone()
    }
}

impl Confirm for Yes {
    fn is_interactive(&self) -> bool {
        true
    }

    fn confirm(&self, prompt: &str) -> anyhow::Result<bool> {
        self.0.borrow_mut().push(prompt.to_owned());
        Ok(true)
    }
}

struct NonInteractive;

impl Confirm for NonInteractive {
    fn is_interactive(&self) -> bool {
        false
    }

    fn confirm(&self, _prompt: &str) -> anyhow::Result<bool> {
        unreachable!("never asked without a terminal")
    }
}

// Two different free-space readings, so `remove`'s "freed" report is deterministic regardless of
// the real disk: the first call (before removal) reads less free space than the second (after).
thread_local! {
    static CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn rising_free_space(_: &Path) -> std::io::Result<u64> {
    let n = CALLS.with(|c| {
        let n = c.get();
        c.set(n + 1);
        n
    });
    Ok(if n == 0 { 1_000_000_000 } else { 1_600_000_000 })
}

fn unreadable_free_space(_: &Path) -> std::io::Result<u64> {
    Err(std::io::Error::other("no such drive"))
}

// Issue 258 (decision 220): `remove`'s reports of the base dir and `sbx`'s sandbox state dir are
// told apart by path, not by call order, so each can be scripted independently. `None` reads as
// an unreadable drive. Set with `script`, read in order, one entry per call; a path `remove`
// doesn't read stays unscripted (and panics if it is).
thread_local! {
    static SCRIPTED: RefCell<std::collections::HashMap<std::path::PathBuf, Vec<Option<u64>>>> =
        RefCell::new(std::collections::HashMap::new());
}

fn script(dir: &Path, readings: Vec<Option<u64>>) {
    SCRIPTED.with(|m| m.borrow_mut().insert(dir.to_owned(), readings));
}

fn scripted_free_space(dir: &Path) -> std::io::Result<u64> {
    SCRIPTED.with(|m| {
        let mut scripts = m.borrow_mut();
        let readings = scripts
            .get_mut(dir)
            .unwrap_or_else(|| panic!("{} was not scripted", dir.display()));
        readings
            .remove(0)
            .ok_or_else(|| std::io::Error::other("no such drive"))
    })
}

// A state dir that `disk::same_drive` never puts on the base dir's drive: a folder that doesn't
// exist under the test's temp dir, which on Windows also needs another drive letter, since every
// temp folder there shares the base dir's. The free-space reader is scripted, so it is never read.
fn state_dir_on_another_drive(f: &Fixture) -> PathBuf {
    if cfg!(windows) {
        let letter = if f.env.base_dir().starts_with("Q:") {
            "R:"
        } else {
            "Q:"
        };
        return PathBuf::from(format!("{letter}{}", std::path::MAIN_SEPARATOR))
            .join("sandbox-state");
    }
    f.env.tmp.path().join("sandbox-state")
}

#[test]
fn archiving_copies_only_the_text_records_that_exist() {
    let f = fixture();
    finished_task(&f);
    let dir = meta(&f);
    fs::write(dir.join("review-1.md"), "round 1\n").unwrap();
    fs::write(dir.join("review-2.md"), "round 2\n").unwrap();
    fs::write(dir.join("gates.log"), "gate output\n").unwrap();
    fs::write(dir.join("run.log"), "run output\n").unwrap();
    // Never archived: a transcript and the clones.
    fs::write(dir.join("worker.transcript.jsonl"), "{}\n").unwrap();
    fs::create_dir_all(dir.join("repo.git")).unwrap();
    // Nor the worker's kept session (issue 418, decided point 2).
    fs::write(dir.join("worker-session.jsonl"), "{}\n").unwrap();

    let archive = archive_task(&f.env.base_dir(), "issue-41").unwrap();

    assert_eq!(archive, archive_dir(&f.env.base_dir(), "issue-41"));
    for name in [
        "review.md",
        "review-1.md",
        "review-2.md",
        "result.md",
        "run.log",
        "gates.log",
        "task.json",
    ] {
        assert!(archive.join(name).is_file(), "{name} missing from archive");
    }
    assert!(!archive.join("worker.transcript.jsonl").exists());
    assert!(!archive.join("worker-session.jsonl").exists());
    assert!(!archive.join("repo.git").exists());
    assert_eq!(
        fs::read_to_string(archive.join("review-2.md")).unwrap(),
        "round 2\n"
    );
}

#[test]
fn archiving_a_task_with_no_optional_files_copies_what_it_has() {
    let f = fixture();
    finished_task(&f);
    // No review-<n>.md, no run.log, no gates.log in this fixture.

    let archive = archive_task(&f.env.base_dir(), "issue-41").unwrap();

    assert!(archive.join("review.md").is_file());
    assert!(archive.join("result.md").is_file());
    assert!(archive.join("task.json").is_file());
    assert!(!archive.join("run.log").exists());
    assert!(!archive.join("gates.log").exists());
}

/// Issue 202's M-2: a second archive of the same task id (a spec task re-run from the same file
/// gets the same deterministic id) must not touch or mix into the first archive; since issue 595
/// it goes under the next numbered name instead of being refused.
#[test]
fn archiving_never_touches_an_archive_directory_that_already_exists() {
    let f = fixture();
    finished_task(&f);
    let archive = archive_task(&f.env.base_dir(), "issue-41").unwrap();
    let first_result = fs::read_to_string(archive.join("result.md")).unwrap();
    // The live task folder changes before the (would-be) second run: a different result.md, and
    // a gates.log that didn't exist the first time.
    fs::write(meta(&f).join("result.md"), "a different result\n").unwrap();
    fs::write(meta(&f).join("gates.log"), "gate output\n").unwrap();

    let second = archive_task(&f.env.base_dir(), "issue-41").unwrap();

    assert_eq!(second, numbered(&archive, 2));
    assert!(second.join("gates.log").is_file());
    assert_eq!(
        fs::read_to_string(archive.join("result.md")).unwrap(),
        first_result,
        "the first archive's result.md was overwritten"
    );
    assert!(
        !archive.join("gates.log").exists(),
        "a file absent from the first run leaked into the archive"
    );
}

/// Issue 202's M-2: an archive destination that is a symlink or junction is passed over without
/// following it (issue 595: for the next numbered name), so nothing is ever written through it.
#[test]
fn archiving_passes_over_a_symlinked_archive_destination() {
    let f = fixture();
    finished_task(&f);
    let archive = archive_dir(&f.env.base_dir(), "issue-41");
    fs::create_dir_all(archive.parent().unwrap()).unwrap();
    let elsewhere = f.env.tmp.path().join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    dir_link(&archive, &elsewhere);

    let written = archive_task(&f.env.base_dir(), "issue-41").unwrap();

    assert_eq!(written, numbered(&archive, 2));
    assert!(
        fs::read_dir(&elsewhere).unwrap().next().is_none(),
        "something was written through the symlink"
    );
    assert!(
        archive.symlink_metadata().unwrap().file_type().is_symlink(),
        "the symlink was replaced"
    );
}

fn found_merged(f: &Fixture, number: u32) -> lathe::task::merged::MergedPlan {
    let github = FakeGitHub::default().with_pr(PrInfo {
        number,
        head_ref: "issue-41".into(),
        head_oid: "0".repeat(40),
        is_cross_repository: false,
        head_repo: String::new(),
        state: PrState::Merged,
        title: "Fix 41".into(),
        body: String::new(),
        closing_issues: vec![41],
        base_moved: false,
    });
    plan(&f.env.base_dir(), &github, &Probe).unwrap()
}

#[test]
fn removing_archives_first_then_deletes_the_sandbox_and_folders_and_reports_freed_disk() {
    let f = fixture();
    let url = finished_task(&f);
    let number = lathe::task::finish::pr_number(&url).unwrap();
    let found = found_merged(&f, number);
    assert_eq!(found.candidates.len(), 1);
    let confirm = Yes::new();
    let mut out = Vec::new();

    remove(
        &f.env.base_dir(),
        &found,
        false,
        &FakeBackend::with_secrets(&["anthropic"]),
        &confirm,
        rising_free_space,
        None,
        &mut out,
    )
    .unwrap();

    assert_eq!(confirm.prompts().len(), 1);
    assert!(!meta(&f).exists(), "the task folder was not removed");
    let archive = archive_dir(&f.env.base_dir(), "issue-41");
    assert!(archive.join("task.json").is_file());
    assert!(archive.join("review.md").is_file());
    let printed = String::from_utf8(out).unwrap();
    assert!(printed.contains("archived task issue-41"), "{printed}");
    assert!(printed.contains("removed"), "{printed}");
    assert!(printed.contains("freed about"), "{printed}");
}

#[test]
fn removing_with_yes_asks_nothing() {
    let f = fixture();
    let url = finished_task(&f);
    let number = lathe::task::finish::pr_number(&url).unwrap();
    let found = found_merged(&f, number);
    let confirm = Yes::new();
    let mut out = Vec::new();

    remove(
        &f.env.base_dir(),
        &found,
        true,
        &FakeBackend::with_secrets(&["anthropic"]),
        &confirm,
        rising_free_space,
        None,
        &mut out,
    )
    .unwrap();

    assert!(confirm.prompts().is_empty());
    assert!(!meta(&f).exists());
}

#[test]
fn removing_without_yes_or_a_terminal_is_refused_and_nothing_is_touched() {
    let f = fixture();
    let url = finished_task(&f);
    let number = lathe::task::finish::pr_number(&url).unwrap();
    let found = found_merged(&f, number);
    let mut out = Vec::new();

    let err = remove(
        &f.env.base_dir(),
        &found,
        false,
        &FakeBackend::with_secrets(&["anthropic"]),
        &NonInteractive,
        rising_free_space,
        None,
        &mut out,
    )
    .unwrap_err();

    assert!(format!("{err:#}").contains("--yes"));
    assert!(meta(&f).exists(), "the task folder was removed anyway");
    assert!(!archive_dir(&f.env.base_dir(), "issue-41").exists());
}

#[test]
fn removing_nothing_merged_prints_a_message_and_asks_nothing() {
    let f = fixture();
    let found = lathe::task::merged::MergedPlan::default();
    let confirm = Yes::new();
    let mut out = Vec::new();

    remove(
        &f.env.base_dir(),
        &found,
        false,
        &FakeBackend::with_secrets(&["anthropic"]),
        &confirm,
        rising_free_space,
        None,
        &mut out,
    )
    .unwrap();

    assert!(confirm.prompts().is_empty());
    let printed = String::from_utf8(out).unwrap();
    assert!(printed.contains("no merged tasks"), "{printed}");
}

/// A spec task finished through the `local` sink (decision 174(e)), then fetched into a fresh
/// checkout and merged into `main` there, as a real GitHub merge would land it: a candidate for
/// `task rm --merged`. Mirrors `tests/task_merged.rs`'s identically named helpers.
fn merged_spec_task(f: &Fixture) -> (String, std::path::PathBuf) {
    let (spec, id) = ready_spec_task(f);
    task_finish::run(
        &f.env.config_dir(),
        &task_finish::Options {
            target: task_finish::Target::Spec(spec),
            repo_root: repo_root(f),
            push_unresolved: false,
        },
        &sbxm::backend::FakeBackend::default(),
        &FakeGitHub::default(),
        &Probe,
        &mut Vec::new(),
    )
    .unwrap();
    let repo_git = record::task_dir(&f.env.base_dir(), &id).join("repo.git");
    let checkout = f.env.tmp.path().join("checkout");
    common::git(
        f.env.tmp.path(),
        &[
            "clone",
            "-q",
            f.origin.to_str().unwrap(),
            checkout.to_str().unwrap(),
        ],
    );
    common::git(
        &checkout,
        &[
            "fetch",
            "-q",
            repo_git.to_str().unwrap(),
            &format!("{id}:{id}"),
        ],
    );
    let scratch = f.env.tmp.path().join("merge-scratch");
    common::git(
        f.env.tmp.path(),
        &[
            "clone",
            "-q",
            f.origin.to_str().unwrap(),
            scratch.to_str().unwrap(),
        ],
    );
    common::git(
        &scratch,
        &[
            "fetch",
            "-q",
            repo_git.to_str().unwrap(),
            &format!("{id}:{id}"),
        ],
    );
    common::git(&scratch, &["merge", "--ff-only", "-q", &id]);
    common::git(&scratch, &["push", "-q", "origin", "main"]);
    (id, checkout)
}

/// Issue 202's M-1: the post-removal summary, not only the dry-run listing, names the two git
/// commands that clean up a merged spec task's worktree and local branch in the user's own
/// checkout, which `task rm --merged` never touches.
#[test]
fn removing_a_merged_spec_task_names_its_worktree_and_branch_cleanup_commands() {
    let f = fixture();
    let (id, _) = merged_spec_task(&f);
    let github = FakeGitHub::default();
    let found = plan(&f.env.base_dir(), &github, &Probe).unwrap();
    assert_eq!(found.candidates.len(), 1, "{found:?}");
    let confirm = Yes::new();
    let mut out = Vec::new();

    remove(
        &f.env.base_dir(),
        &found,
        true,
        &FakeBackend::with_secrets(&["anthropic", "openai"]),
        &confirm,
        rising_free_space,
        None,
        &mut out,
    )
    .unwrap();

    let printed = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = printed.lines().map(str::trim).collect();
    assert!(lines.contains(&"git worktree remove <path>"), "{printed}");
    assert!(
        lines.contains(&format!("git branch -d {id}").as_str()),
        "{printed}"
    );
    assert!(!printed.contains("branch -D"), "{printed}");
}

#[test]
fn removing_never_fails_when_the_disk_cannot_be_read() {
    let f = fixture();
    let url = finished_task(&f);
    let number = lathe::task::finish::pr_number(&url).unwrap();
    let found = found_merged(&f, number);
    let confirm = Yes::new();
    let mut out = Vec::new();

    remove(
        &f.env.base_dir(),
        &found,
        true,
        &FakeBackend::with_secrets(&["anthropic"]),
        &confirm,
        unreadable_free_space,
        None,
        &mut out,
    )
    .unwrap();

    let printed = String::from_utf8(out).unwrap();
    assert!(!printed.contains("freed"), "{printed}");
}

const GIB: u64 = 1024 * 1024 * 1024;

/// Issue 258 (decision 220): a task's sandboxes take their space on `sbx`'s sandbox state drive,
/// not the base dir's, so a removal that frees space there reports it on its own line, separate
/// from the base dir's.
#[test]
fn removing_reports_the_state_dirs_drive_separately_from_the_base_dirs() {
    let f = fixture();
    let url = finished_task(&f);
    let number = lathe::task::finish::pr_number(&url).unwrap();
    let found = found_merged(&f, number);
    let state = state_dir_on_another_drive(&f);
    script(&f.env.base_dir(), vec![Some(GIB), Some(2 * GIB)]);
    script(&state, vec![Some(3 * GIB), Some(5 * GIB)]);
    let mut out = Vec::new();

    remove(
        &f.env.base_dir(),
        &found,
        true,
        &FakeBackend::with_secrets(&["anthropic"]),
        &Yes::new(),
        scripted_free_space,
        Some(&state),
        &mut out,
    )
    .unwrap();

    let printed = String::from_utf8(out).unwrap();
    assert!(
        printed.contains(&format!(
            "freed about 1.0 GiB on {}",
            sbxm::disk::describe(&f.env.base_dir())
        )),
        "{printed}"
    );
    assert!(
        printed.contains(&format!(
            "freed about 2.0 GiB on {}",
            sbxm::disk::describe(&state)
        )),
        "{printed}"
    );
}

/// Issue 258, decision 220 point 1: when the base dir and the state dir are on the same drive,
/// only the base dir's line is printed, so the same free space isn't counted twice.
#[test]
fn removing_prints_one_line_when_the_state_dir_shares_the_base_dirs_drive() {
    let f = fixture();
    let url = finished_task(&f);
    let number = lathe::task::finish::pr_number(&url).unwrap();
    let found = found_merged(&f, number);
    script(&f.env.base_dir(), vec![Some(GIB), Some(2 * GIB)]);
    let mut out = Vec::new();
    let state = f.env.base_dir();

    remove(
        &f.env.base_dir(),
        &found,
        true,
        &FakeBackend::with_secrets(&["anthropic"]),
        &Yes::new(),
        scripted_free_space,
        Some(&state),
        &mut out,
    )
    .unwrap();

    let printed = String::from_utf8(out).unwrap();
    assert_eq!(printed.matches("freed about").count(), 1, "{printed}");
}

/// PR 264 review M-1: a state dir on the base dir's drive, spelled with the other letter case
/// (`c:` against `C:`), is still that one drive, so only one line is printed.
#[cfg(windows)]
#[test]
fn removing_prints_one_line_when_the_state_dirs_drive_letter_differs_only_in_case() {
    let f = fixture();
    let url = finished_task(&f);
    let number = lathe::task::finish::pr_number(&url).unwrap();
    let found = found_merged(&f, number);
    let base = f.env.base_dir();
    let letter = base.to_string_lossy().chars().next().unwrap();
    let flipped = if letter.is_ascii_uppercase() {
        letter.to_ascii_lowercase()
    } else {
        letter.to_ascii_uppercase()
    };
    let state = PathBuf::from(format!(r"{flipped}:\other-state"));
    script(&base, vec![Some(GIB), Some(2 * GIB)]);
    script(&state, vec![Some(3 * GIB), Some(5 * GIB)]);
    let mut out = Vec::new();

    remove(
        &base,
        &found,
        true,
        &FakeBackend::with_secrets(&["anthropic"]),
        &Yes::new(),
        scripted_free_space,
        Some(&state),
        &mut out,
    )
    .unwrap();

    let printed = String::from_utf8(out).unwrap();
    assert_eq!(printed.matches("freed about").count(), 1, "{printed}");
}

/// Issue 258 (decision 220): an unreadable state dir leaves its line out, as an unreadable base
/// dir already does, without affecting the base dir's own line.
#[test]
fn removing_leaves_out_the_state_dirs_line_when_it_cannot_be_read() {
    let f = fixture();
    let url = finished_task(&f);
    let number = lathe::task::finish::pr_number(&url).unwrap();
    let found = found_merged(&f, number);
    let state = state_dir_on_another_drive(&f);
    script(&f.env.base_dir(), vec![Some(GIB), Some(2 * GIB)]);
    script(&state, vec![None, Some(5 * GIB)]);
    let mut out = Vec::new();

    remove(
        &f.env.base_dir(),
        &found,
        true,
        &FakeBackend::with_secrets(&["anthropic"]),
        &Yes::new(),
        scripted_free_space,
        Some(&state),
        &mut out,
    )
    .unwrap();

    let printed = String::from_utf8(out).unwrap();
    assert!(
        printed.contains(&format!(
            "freed about 1.0 GiB on {}",
            sbxm::disk::describe(&f.env.base_dir())
        )),
        "{printed}"
    );
    assert!(
        !printed.contains(&sbxm::disk::describe(&state)),
        "{printed}"
    );
}

/// Issue 258, decision 220: with no known state dir (`None`, as when there is no default on the
/// platform), only the base dir's line is printed.
#[test]
fn removing_prints_only_the_base_dirs_line_without_a_known_state_dir() {
    let f = fixture();
    let url = finished_task(&f);
    let number = lathe::task::finish::pr_number(&url).unwrap();
    let found = found_merged(&f, number);
    let mut out = Vec::new();

    remove(
        &f.env.base_dir(),
        &found,
        true,
        &FakeBackend::with_secrets(&["anthropic"]),
        &Yes::new(),
        rising_free_space,
        None,
        &mut out,
    )
    .unwrap();

    let printed = String::from_utf8(out).unwrap();
    assert_eq!(printed.matches("freed about").count(), 1, "{printed}");
}

/// Moves the task folder `meta` elsewhere and leaves a link in its place; returns where it went.
fn link_task_folder(f: &Fixture, meta: &Path) -> std::path::PathBuf {
    let elsewhere = f.env.tmp.path().join("elsewhere-task");
    fs::rename(meta, &elsewhere).unwrap();
    dir_link(meta, &elsewhere);
    elsewhere
}

/// Issue 202's round-3 M-2: a task folder that is a link is refused before anything is read
/// through it or any archive is made.
#[test]
fn archiving_refuses_a_linked_task_folder_and_writes_nothing() {
    let f = fixture();
    finished_task(&f);
    let elsewhere = link_task_folder(&f, &meta(&f));
    let before: Vec<_> = fs::read_dir(&elsewhere)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();

    let err = archive_task(&f.env.base_dir(), "issue-41").unwrap_err();

    assert!(
        format!("{err:#}").contains(&meta(&f).display().to_string()),
        "{err:#}"
    );
    assert!(!archive_dir(&f.env.base_dir(), "issue-41").exists());
    let after: Vec<_> = fs::read_dir(&elsewhere)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(before, after);
    assert!(
        meta(&f)
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

/// Issue 202's round-3 M-2: a linked `.sbxm/task-archive` is refused before any folder or file is
/// created through it.
#[test]
fn archiving_refuses_a_linked_archive_root() {
    let f = fixture();
    finished_task(&f);
    let root = archive_dir(&f.env.base_dir(), "issue-41")
        .parent()
        .unwrap()
        .to_path_buf();
    let elsewhere = f.env.tmp.path().join("elsewhere-archive");
    fs::create_dir_all(&elsewhere).unwrap();
    dir_link(&root, &elsewhere);

    let err = archive_task(&f.env.base_dir(), "issue-41").unwrap_err();

    assert!(
        format!("{err:#}").contains(&root.display().to_string()),
        "{err:#}"
    );
    assert!(
        fs::read_dir(&elsewhere).unwrap().next().is_none(),
        "something was created through the link"
    );
}

/// Issue 202's round-3 M-2: a record inside the task folder that is a link isn't followed: what it
/// points at is never copied into the archive.
#[cfg(unix)]
#[test]
fn archiving_skips_a_record_that_is_a_link() {
    let f = fixture();
    finished_task(&f);
    let outside = f.env.tmp.path().join("outside.md");
    fs::write(&outside, "not the task's\n").unwrap();
    fs::remove_file(meta(&f).join("result.md")).unwrap();
    std::os::unix::fs::symlink(&outside, meta(&f).join("result.md")).unwrap();

    let archive = archive_task(&f.env.base_dir(), "issue-41").unwrap();

    assert!(archive.join("task.json").is_file());
    assert!(archive.join("result.md").symlink_metadata().is_err());
}

/// Issue 202's round-3 M-2: removing refuses a linked task folder before archiving, so the task
/// stays, nothing is archived, and nothing behind the link changes.
#[test]
fn removing_a_task_whose_folder_is_a_link_archives_and_deletes_nothing() {
    let f = fixture();
    let url = finished_task(&f);
    let number = lathe::task::finish::pr_number(&url).unwrap();
    let found = found_merged(&f, number);
    let elsewhere = link_task_folder(&f, &meta(&f));
    let mut out = Vec::new();

    let err = remove(
        &f.env.base_dir(),
        &found,
        true,
        &FakeBackend::with_secrets(&["anthropic"]),
        &Yes::new(),
        rising_free_space,
        None,
        &mut out,
    )
    .unwrap_err();

    assert!(format!("{err:#}").contains("stayed"), "{err:#}");
    assert!(!archive_dir(&f.env.base_dir(), "issue-41").exists());
    assert!(elsewhere.join("task.json").is_file());
    assert!(meta(&f).symlink_metadata().is_ok());
}

/// A writer that fails on the archive-status line only (PR 241 review S-1).
struct FailsOnArchivedLine(Vec<u8>);

impl std::io::Write for FailsOnArchivedLine {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if String::from_utf8_lossy(buf).contains("archived task") {
            return Err(std::io::Error::other("the screen went away"));
        }
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// PR 241 review S-1: a screen write that fails between a task's archive and its removal doesn't
/// stop the removal (which would leave the live task behind its new archive, refused by the next
/// run); the output error is reported once the cleanup is done.
#[test]
fn a_failed_output_line_does_not_leave_a_new_archive_blocking_retry() {
    let f = fixture();
    let url = finished_task(&f);
    let number = lathe::task::finish::pr_number(&url).unwrap();
    let found = found_merged(&f, number);
    let mut out = FailsOnArchivedLine(Vec::new());

    let err = remove(
        &f.env.base_dir(),
        &found,
        true,
        &FakeBackend::with_secrets(&["anthropic"]),
        &Yes::new(),
        rising_free_space,
        None,
        &mut out,
    )
    .unwrap_err();

    assert!(
        format!("{err:#}").contains("the screen went away"),
        "{err:#}"
    );
    assert!(!meta(&f).exists(), "the task folder was not removed");
    assert!(
        archive_dir(&f.env.base_dir(), "issue-41")
            .join("task.json")
            .is_file()
    );
}

fn same_free_space(_: &Path) -> std::io::Result<u64> {
    Ok(1_000_000_000)
}

/// PR 241 review round 2, M-1: a drive whose free space reads the same before and after still
/// gets its report (decision 195: the disk given back is reported whenever it can be read).
#[test]
fn removing_reports_the_disk_even_when_free_space_did_not_grow() {
    let f = fixture();
    let url = finished_task(&f);
    let number = lathe::task::finish::pr_number(&url).unwrap();
    let found = found_merged(&f, number);
    let mut out = Vec::new();

    remove(
        &f.env.base_dir(),
        &found,
        true,
        &FakeBackend::with_secrets(&["anthropic"]),
        &Yes::new(),
        same_free_space,
        None,
        &mut out,
    )
    .unwrap();

    let printed = String::from_utf8(out).unwrap();
    assert!(printed.contains("freed about 0.0 GiB"), "{printed}");
}

/// PR 241 review round 2, S-1: when something stayed and a screen write failed too, the error
/// names both.
#[test]
fn a_failed_removal_and_a_failed_output_line_are_both_reported() {
    let f = fixture();
    let url = finished_task(&f);
    let number = lathe::task::finish::pr_number(&url).unwrap();
    let found = found_merged(&f, number);
    let mut out = FailsOnArchivedLine(Vec::new());

    let err = remove(
        &f.env.base_dir(),
        &found,
        true,
        &FakeBackend::failing_remove().and_sandboxes(vec![sbxm::backend::SandboxInfo {
            name: "sbxm-task-issue-41-claude".into(),
            agent: "claude".into(),
            status: "running".into(),
        }]),
        &Yes::new(),
        rising_free_space,
        None,
        &mut out,
    )
    .unwrap_err();

    let message = format!("{err:#}");
    assert!(message.contains("stayed"), "{message}");
    assert!(message.contains("the screen went away"), "{message}");
}

/// PR 241 review round 3, M-1: a task archived and then not fully removed (a sandbox stayed) can
/// be removed by the rerun the error asks for: the rerun finds the archive it made the first time,
/// identical to the task's records, and goes on instead of refusing it.
#[test]
fn a_rerun_after_a_failed_removal_reuses_its_own_identical_archive() {
    let f = fixture();
    let url = finished_task(&f);
    let number = lathe::task::finish::pr_number(&url).unwrap();
    let stuck = FakeBackend::failing_remove().and_sandboxes(vec![sbxm::backend::SandboxInfo {
        name: "sbxm-task-issue-41-claude".into(),
        agent: "claude".into(),
        status: "running".into(),
    }]);
    let first = remove(
        &f.env.base_dir(),
        &found_merged(&f, number),
        true,
        &stuck,
        &Yes::new(),
        rising_free_space,
        None,
        &mut Vec::new(),
    );
    assert!(first.is_err(), "the first removal was meant to fail");
    assert!(
        meta(&f).exists(),
        "the task folder went although a sandbox stayed"
    );
    let mut out = Vec::new();

    remove(
        &f.env.base_dir(),
        &found_merged(&f, number),
        true,
        &FakeBackend::with_secrets(&["anthropic"]),
        &Yes::new(),
        rising_free_space,
        None,
        &mut out,
    )
    .unwrap();

    assert!(
        !meta(&f).exists(),
        "the rerun did not remove the task folder"
    );
    assert!(
        archive_dir(&f.env.base_dir(), "issue-41")
            .join("task.json")
            .is_file()
    );
}

/// The other side of the same rule: an archive that differs from the task's records (a later run
/// of a task with the same id) is still never overwritten; the records go under the next
/// numbered name (issue 595).
#[test]
fn archiving_never_overwrites_an_archive_that_differs_from_the_task() {
    let f = fixture();
    finished_task(&f);
    let archive = archive_task(&f.env.base_dir(), "issue-41").unwrap();
    fs::write(meta(&f).join("result.md"), "a different result\n").unwrap();

    let second = archive_task(&f.env.base_dir(), "issue-41").unwrap();

    assert_eq!(second, numbered(&archive, 2));
    assert_eq!(
        fs::read_to_string(second.join("result.md")).unwrap(),
        "a different result\n"
    );
    assert_ne!(
        fs::read_to_string(archive.join("result.md")).unwrap(),
        "a different result\n"
    );
}

// Issue 503: a retry after a removal that deleted part of the task folder reuses the archive when
// every record still in the folder equals the archive's copy, byte for byte.

#[test]
fn a_rerun_reuses_an_archive_that_matches_the_folder_exactly() {
    let f = fixture();
    finished_task(&f);
    fs::write(meta(&f).join("gates.log"), "gate output\n").unwrap();
    let archive = archive_task(&f.env.base_dir(), "issue-41").unwrap();

    assert_eq!(
        archive_task(&f.env.base_dir(), "issue-41").unwrap(),
        archive
    );
}

#[test]
fn a_rerun_reuses_the_archive_when_the_folder_lost_one_record_and_the_removal_finishes() {
    let f = fixture();
    let url = finished_task(&f);
    let number = lathe::task::finish::pr_number(&url).unwrap();
    fs::write(meta(&f).join("gates.log"), "gate output\n").unwrap();
    let archive = archive_task(&f.env.base_dir(), "issue-41").unwrap();
    // The first removal deleted gates.log before it failed on a file in use.
    fs::remove_file(meta(&f).join("gates.log")).unwrap();

    remove(
        &f.env.base_dir(),
        &found_merged(&f, number),
        true,
        &FakeBackend::with_secrets(&["anthropic"]),
        &Yes::new(),
        rising_free_space,
        None,
        &mut Vec::new(),
    )
    .unwrap();

    assert!(
        !meta(&f).exists(),
        "the rerun did not remove the task folder"
    );
    assert_eq!(
        fs::read_to_string(archive.join("gates.log")).unwrap(),
        "gate output\n",
        "the archive's copy was touched"
    );
}

#[test]
fn a_rerun_reuses_the_archive_when_the_folder_lost_every_record() {
    let f = fixture();
    finished_task(&f);
    fs::create_dir_all(meta(&f).join("repo.git")).unwrap();
    let archive = archive_task(&f.env.base_dir(), "issue-41").unwrap();
    for entry in fs::read_dir(meta(&f)).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            fs::remove_file(path).unwrap();
        }
    }

    assert_eq!(
        archive_task(&f.env.base_dir(), "issue-41").unwrap(),
        archive
    );
    assert!(archive.join("task.json").is_file());
}

#[test]
fn a_rerun_passes_over_an_archive_whose_record_differs_by_one_byte() {
    let f = fixture();
    finished_task(&f);
    fs::write(meta(&f).join("gates.log"), "gate output\n").unwrap();
    let archive = archive_task(&f.env.base_dir(), "issue-41").unwrap();
    fs::remove_file(meta(&f).join("result.md")).unwrap();
    fs::write(meta(&f).join("gates.log"), "gate outpuT\n").unwrap();

    let second = archive_task(&f.env.base_dir(), "issue-41").unwrap();

    assert_eq!(second, numbered(&archive, 2));
    assert_eq!(
        fs::read_to_string(archive.join("gates.log")).unwrap(),
        "gate output\n"
    );
}

#[test]
fn a_rerun_passes_over_an_archive_that_lacks_a_record_the_folder_has() {
    let f = fixture();
    finished_task(&f);
    let archive = archive_task(&f.env.base_dir(), "issue-41").unwrap();
    fs::remove_file(meta(&f).join("result.md")).unwrap();
    fs::write(meta(&f).join("gates.log"), "gate output\n").unwrap();

    let second = archive_task(&f.env.base_dir(), "issue-41").unwrap();

    assert_eq!(second, numbered(&archive, 2));
    assert!(second.join("gates.log").is_file());
    assert!(!archive.join("gates.log").exists());
}

/// Keeps `path` unreadable until dropped: an exclusive share lock on Windows, no permissions on
/// Unix (`None` when that can't stop a read here, e.g. running as root).
struct Unreadable {
    #[cfg(windows)]
    _file: fs::File,
    #[cfg(unix)]
    path: std::path::PathBuf,
}

impl Unreadable {
    #[cfg(windows)]
    fn new(path: &Path) -> Option<Self> {
        use std::os::windows::fs::OpenOptionsExt;
        let file = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(path)
            .unwrap();
        Some(Self { _file: file })
    }

    #[cfg(unix)]
    fn new(path: &Path) -> Option<Self> {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
        let guard = Self {
            path: path.to_owned(),
        };
        fs::read(path).is_err().then_some(guard)
    }
}

#[cfg(unix)]
impl Drop for Unreadable {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o644));
    }
}

/// PR 241 review round 4, M-1: a record that can't be copied leaves a half-written archive the
/// rerun would refuse, so the error names that folder and says to move or delete it first.
#[test]
fn a_failed_copy_names_the_incomplete_archive_to_move_aside() {
    let f = fixture();
    finished_task(&f);
    let Some(_lock) = Unreadable::new(&meta(&f).join("task.json")) else {
        return;
    };

    let err = archive_task(&f.env.base_dir(), "issue-41").unwrap_err();

    let message = format!("{err:#}");
    let archive = archive_dir(&f.env.base_dir(), "issue-41");
    assert!(
        message.contains(&archive.display().to_string()),
        "{message}"
    );
    assert!(message.contains("incomplete"), "{message}");
    assert!(message.contains("move or delete"), "{message}");
}
