//! M2b slice 10, step 3: `sbxm task rm` as a command: exact paths shown, confirmation,
//! `--yes`, refusals (spec §4, §12, decision 153).

use crate::common;

use std::cell::RefCell;
use std::fs;

use common::task_fixture::{
    CLAUDE_DONE, Fixture, Play, Probe, backend, fixture, ok, play, worked_task,
};
use lathe::commands::task_rm::{Options, Target, run};
use lathe::task::record::{self, Status};
use sbxm::backend::FakeBackend;
use sbxm::confirm::Confirm;

/// Answers from a script and records the prompts.
struct FakeConfirm {
    interactive: bool,
    answer: bool,
    prompts: RefCell<Vec<String>>,
}

impl FakeConfirm {
    fn new(interactive: bool, answer: bool) -> Self {
        Self {
            interactive,
            answer,
            prompts: RefCell::new(Vec::new()),
        }
    }
}

impl Confirm for FakeConfirm {
    fn is_interactive(&self) -> bool {
        self.interactive
    }

    fn confirm(&self, prompt: &str) -> anyhow::Result<bool> {
        self.prompts.borrow_mut().push(prompt.to_owned());
        Ok(self.answer)
    }
}

fn worked(f: &Fixture) -> FakeBackend {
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
    worked_task(f, &b);
    b
}

fn rm(
    f: &Fixture,
    number: u32,
    yes: bool,
    backend: &FakeBackend,
    confirm: &FakeConfirm,
) -> (anyhow::Result<()>, String) {
    let mut out = Vec::new();
    let result = run(
        &f.env.config_dir(),
        &Options {
            target: Target::Issue(number),
            yes,
            force: false,
            repo_root: f.env.tmp.path().join("target-repo"),
            dry_run: false,
            forget_ambiguous: false,
        },
        backend,
        &lathe::github::fake::FakeGitHub::default(),
        &Probe,
        confirm,
        &mut out,
    );
    (result, String::from_utf8(out).unwrap())
}

fn meta(f: &Fixture) -> std::path::PathBuf {
    record::task_dir(&f.env.base_dir(), "issue-41")
}

#[test]
fn it_shows_the_exact_paths_and_sandbox_asks_and_then_deletes() {
    let f = fixture();
    let b = worked(&f);
    let confirm = FakeConfirm::new(true, true);

    let (result, out) = rm(&f, 41, false, &b, &confirm);

    result.unwrap();
    let prompts = confirm.prompts.borrow();
    assert_eq!(prompts.len(), 1);
    assert!(
        prompts[0].contains(&meta(&f).display().to_string()),
        "{}",
        prompts[0]
    );
    assert!(
        prompts[0].contains("sandbox sbxm-task-issue-41-claude"),
        "{}",
        prompts[0]
    );
    assert!(!meta(&f).exists());
    assert!(
        out.contains("removed sandbox sbxm-task-issue-41-claude"),
        "{out}"
    );
}

#[test]
fn declining_deletes_nothing() {
    let f = fixture();
    let b = worked(&f);
    let removes_before = b.removes().len();

    let (result, _) = rm(&f, 41, false, &b, &FakeConfirm::new(true, false));

    assert!(format!("{:#}", result.unwrap_err()).contains("cancelled"));
    assert!(meta(&f).join("task.json").exists());
    assert!(f.env.base_dir().join("tasks").join("issue-41").exists());
    assert_eq!(b.removes().len(), removes_before);
}

#[test]
fn without_a_terminal_it_needs_yes_and_lists_what_it_would_delete() {
    let f = fixture();
    let b = worked(&f);
    let confirm = FakeConfirm::new(false, true);

    let (result, _) = rm(&f, 41, false, &b, &confirm);

    let message = format!("{:#}", result.unwrap_err());
    assert!(
        message.contains("pass --yes") && message.contains("sbxm-task-issue-41-claude"),
        "{message}"
    );
    assert!(confirm.prompts.borrow().is_empty());
    assert!(meta(&f).join("task.json").exists());
}

#[test]
fn yes_skips_the_question_even_without_a_terminal() {
    let f = fixture();
    let b = worked(&f);
    let confirm = FakeConfirm::new(false, false);

    let (result, _) = rm(&f, 41, true, &b, &confirm);

    result.unwrap();
    assert!(confirm.prompts.borrow().is_empty());
    assert!(!meta(&f).exists());
}

#[test]
fn a_running_task_is_refused_and_nothing_is_asked_or_deleted() {
    let f = fixture();
    let b = backend();
    let mut prepared = worked_task(&f, &b);
    prepared.record.status = Status::Running;
    record::write(&prepared.meta, &prepared.record).unwrap();
    let confirm = FakeConfirm::new(true, true);

    let (result, _) = rm(&f, 41, true, &b, &confirm);

    assert!(format!("{:#}", result.unwrap_err()).contains("is running"));
    assert!(confirm.prompts.borrow().is_empty());
    assert!(prepared.meta.join("task.json").exists());
    assert!(b.removes().is_empty());
}

#[test]
fn an_unknown_task_says_so_and_a_failed_removal_fails_the_command() {
    let f = fixture();
    let (result, _) = rm(&f, 41, true, &backend(), &FakeConfirm::new(true, true));
    assert!(format!("{:#}", result.unwrap_err()).contains("no task issue-41"));

    let b = worked(&f);
    let stuck = FakeBackend::failing_remove().and_sandboxes(vec![sbxm::backend::SandboxInfo {
        name: "sbxm-task-issue-41-claude".into(),
        agent: "claude".into(),
        status: "running".into(),
    }]);
    drop(b);
    let (result, out) = rm(&f, 41, true, &stuck, &FakeConfirm::new(true, true));
    assert!(result.is_err());
    assert!(
        out.contains("could not remove sandbox sbxm-task-issue-41-claude"),
        "{out}"
    );
    assert!(fs::metadata(meta(&f).join("task.json")).is_ok());
}

#[test]
fn the_run_log_goes_with_the_task() {
    let f = fixture();
    let b = worked(&f);
    let log = meta(&f).join("run.log");
    std::fs::write(&log, "# header\n").unwrap();
    assert!(log.exists());

    let (result, _) = rm(&f, 41, true, &b, &FakeConfirm::new(true, true));

    result.unwrap();
    assert!(!log.exists());
    assert!(!meta(&f).exists());
}

// ---- The task's lock (issue 58) ----

#[test]
fn rm_is_refused_while_another_live_command_holds_the_task() {
    let f = fixture();
    let backend = worked(&f);
    let meta = lathe::task::record::task_dir(&f.env.base_dir(), "issue-41");
    let _held = lathe::task::lock::ProcessLock::acquire(&meta, "task issue-41", &Probe).unwrap();
    let removes = backend.removes().len();

    let (result, _) = rm(&f, 41, true, &backend, &FakeConfirm::new(true, true));

    let message = format!("{:#}", result.unwrap_err());
    assert!(
        message.contains("task issue-41 is in use by another sbxm command (process "),
        "{message}"
    );
    assert!(meta.join("task.json").is_file());
    assert_eq!(backend.removes().len(), removes, "no sandbox was removed");
}

/// A lock whose holder is gone: the fixture's probe gives every pid another start time.
const STALE_LOCK: &str = r#"{"pid":4000000,"started_at":"2026-01-01T00:00:00Z","token":"t"}"#;

/// `link` is moved to `outside` and replaced by a link to it, with a stale lock in the task's
/// folder at its destination; every command that takes the task's lock refuses before the lock
/// file is touched (issue 58 review M-1).
fn refused_through_a_link(
    link: &std::path::Path,
    lock_at: impl Fn(&std::path::Path) -> std::path::PathBuf,
) {
    let f = fixture();
    let backend = worked(&f);
    let link = f.env.base_dir().join(link);
    let outside = f.env.tmp.path().join("outside");
    fs::rename(&link, &outside).unwrap();
    common::dir_link(&link, &outside);
    let lock = lock_at(&outside);
    fs::write(&lock, STALE_LOCK).unwrap();

    let (result, _) = rm(&f, 41, true, &backend, &FakeConfirm::new(true, true));
    let message = format!("{:#}", result.unwrap_err());
    assert!(
        message.contains("symlink or junction") || message.contains("resolves to"),
        "{message}"
    );
    let opened =
        lathe::task::pipeline::Prepared::open_locked(&f.env.base_dir(), "issue-41", &Probe);
    let message = format!("{:#}", opened.unwrap_err());
    assert!(
        message.contains("symlink or junction") || message.contains("resolves to"),
        "{message}"
    );
    assert_eq!(
        fs::read_to_string(&lock).unwrap(),
        STALE_LOCK,
        "the lock is untouched"
    );
    assert!(!lock.with_extension("json.takeover").exists());
}

#[test]
fn a_linked_task_folder_is_refused_before_its_lock_is_touched() {
    // Joined, not ".sbxm/tasks/...": `cmd`'s `mklink` reads a `/` inside its argument as a switch.
    let link = std::path::Path::new(".sbxm").join("tasks").join("issue-41");
    refused_through_a_link(&link, |outside| outside.join("lock.json"));
}

#[test]
fn a_linked_tasks_folder_is_refused_before_a_tasks_lock_is_touched() {
    let link = std::path::Path::new(".sbxm").join("tasks");
    refused_through_a_link(&link, |outside| outside.join("issue-41").join("lock.json"));
}
