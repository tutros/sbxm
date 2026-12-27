//! Issue 785 (PR 783 S-2): Ctrl-C during a wait for a slot. The real handler exits the process,
//! so each case runs this test binary again as a child (`child`, told what to do by an
//! environment variable), which sends itself SIGINT at its first poll of the wait.

use crate::common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use common::task_fixture::{
    CLAUDE_DONE, CODEX_DONE, Fixture, Play, Probe, fixture_with, issue_text, ok, open_issue,
    play_reviews, play_tasks, source,
};
use lathe::commands::task_run::{Options, run};
use lathe::github::fake::FakeGitHub;
use lathe::task::gates::FakeHostRunner;
use lathe::task::record::{self, Process, ProcessProbe, Stage, Status};
use lathe::task::repo::Identity;
use sbxm::backend::FakeBackend;
use sbxm::config::GlobalConfig;
use sbxm::disk::Guard;
use sbxm::slot::{self, Gate, Holder};

const A: u32 = 4_500_785;
const CLEAN: &str = "Must-fix findings: 0\n\nNothing found.\n";
const SCENARIO: &str = "SBXM_TEST_CTRL_C_SCENARIO";

/// This process started at 1000, the holder `A` at 2000; every other pid is gone.
struct Alive;

impl ProcessProbe for Alive {
    fn start_time(&self, pid: u32) -> Option<u64> {
        if pid == std::process::id() {
            Some(1000)
        } else if pid == A {
            Some(2000)
        } else {
            None
        }
    }
}

fn slots_dir(f: &Fixture) -> PathBuf {
    f.env
        .tmp
        .path()
        .join("local-data")
        .join("sbxm")
        .join("slots")
}

fn review_pool(f: &Fixture) -> PathBuf {
    slots_dir(f).with_file_name("review-slots-openai")
}

fn hold(dir: &Path) {
    let holder = Holder {
        process: Process::new(A, 2000),
        token: "other".to_owned(),
        command: "sbxm task run --issue 7".to_owned(),
        task: Some("issue-7".to_owned()),
        since: "2026-12-16T10:00:00Z".to_owned(),
    };
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("slot-1.json"),
        serde_json::to_string(&holder).unwrap(),
    )
    .unwrap();
}

/// Sends this process SIGINT and waits for the handler to end it.
fn sigint_self() {
    let status = Command::new("kill")
        .args(["-INT", &std::process::id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());
    std::thread::sleep(std::time::Duration::from_secs(10));
    panic!("the handler did not end the process within ten seconds of SIGINT");
}

/// A gate with the real Ctrl-C handler; `on_poll` runs at each wait, given how many came before.
fn gate(f: &Fixture, on_poll: impl Fn(usize) + Send + Sync + 'static) -> Gate {
    let polls = std::sync::atomic::AtomicUsize::new(0);
    Gate {
        dir: Some(slots_dir(f)),
        no_wait: false,
        review_slots: true,
        probe: Arc::new(Alive),
        sleep: Arc::new(move |_| {
            on_poll(polls.fetch_add(1, std::sync::atomic::Ordering::SeqCst));
        }),
        command: "sbxm under test".to_owned(),
        catch_ctrl_c: true,
        registry: Gate::default().registry,
        stop: None,
        review_stop: None,
    }
}

fn config(f: &Fixture) -> GlobalConfig {
    let path = f.env.config_dir().join("config.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("{text}sandbox_slots = 1\n")).unwrap();
    GlobalConfig::load(&f.env.config_dir()).unwrap()
}

fn fixture() -> Fixture {
    fixture_with(
        "[sandbox]\nprofile = \"default\"\n\n[gates]\nsandbox = [\"cargo test\"]\n\n\
         [reviewer]\nharness = \"codex\"\n",
    )
}

/// The issue 41 task, its worker done, then waiting for OpenAI's review slot, which is held.
fn review_wait(f: &Fixture, on_poll: impl Fn(usize) + Send + Sync + 'static) {
    hold(&review_pool(f));
    let worker = play_tasks(
        &f.env.base_dir(),
        "main",
        Play {
            commits: vec!["a.txt".into()],
            result_md: Some(b"done\n".to_vec()),
            bundle_bytes: None,
        },
    );
    let reviewer = play_reviews(&f.env.base_dir(), "issue-41", vec![CLEAN.to_owned()]);
    let backend = FakeBackend::with_secrets(&["anthropic", "openai"])
        .with_exec_output_matching("claude", ok(CLAUDE_DONE))
        .with_exec_output_matching("codex", ok(CODEX_DONE))
        .with_exec_hook(move |sandbox, spec| {
            worker(sandbox, spec);
            reviewer(sandbox, spec);
        });
    let github = FakeGitHub::default()
        .with_default_branch("main")
        .with_issue_text(issue_text(41))
        .with_open_issues(vec![open_issue(41, &["should-fix"], "")]);
    let _ = run(
        &f.env.config_dir(),
        &Options {
            repo_root: f.env.tmp.path().join("target-repo"),
            issue: 41,
            worker_harness: None,
            worker_model: None,
            reviewer_harness: None,
            reviewer_model: None,
            time_limit: None,
            reviewer_time_limit: None,
            profile: None,
            base: None,
            repo: Some("o/r".into()),
            clone_source: Some(source(f)),
            identity: Some(Identity {
                name: "Dev".into(),
                email: "dev@example.com".into(),
            }),
            disk: Guard {
                slot: gate(f, on_poll),
                ..Default::default()
            },
            location: None,
        },
        None,
        &backend,
        &github,
        &Probe,
        &FakeHostRunner::default(),
        &mut Vec::new(),
        &mut Vec::new(),
    );
}

/// The child: runs the scenario named by the environment variable; a plain test run does nothing.
#[test]
fn child() {
    let Ok(scenario) = std::env::var(SCENARIO) else {
        return;
    };
    let f = fixture();
    // The child ends by `exit`, so this folder stays for the parent to read, and to remove.
    println!("TMP={}", f.env.tmp.path().display());
    let mut warn = Vec::new();
    match scenario.as_str() {
        "review" => review_wait(&f, |n| {
            if n == 0 {
                sigint_self();
            }
        }),
        "sandbox" => {
            let config = config(&f);
            hold(&slots_dir(&f));
            let _ = slot::take(
                &config,
                &gate(&f, |n| {
                    if n == 0 {
                        sigint_self();
                    }
                }),
                Some("issue-9"),
                &mut warn,
            );
        }
        // The wait ends (the holder goes at the first poll), and Ctrl-C comes after.
        "sandbox_over" => {
            let config = config(&f);
            hold(&slots_dir(&f));
            let free = slots_dir(&f).join("slot-1.json");
            let gate = gate(&f, move |_| std::fs::remove_file(&free).unwrap());
            let _slot = slot::take(&config, &gate, Some("issue-9"), &mut warn).unwrap();
            sigint_self();
        }
        "review_over" => {
            let config = config(&f);
            hold(&review_pool(&f));
            let free = review_pool(&f).join("slot-1.json");
            let gate = gate(&f, move |_| std::fs::remove_file(&free).unwrap());
            let _slot = slot::take_review(
                config.review_slots(slot::Provider::OpenAi),
                &gate,
                sbxm::harness::Harness::Codex,
                Some("issue-41"),
                "sbxm task resume --issue 41",
                &mut warn,
            )
            .unwrap();
            sigint_self();
        }
        other => panic!("unknown scenario {other}"),
    }
}

struct Outcome {
    tmp: PathBuf,
    code: Option<i32>,
    stderr: String,
}

fn run_child(scenario: &str) -> Outcome {
    let out = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "review_slot_ctrl_c::child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(SCENARIO, scenario)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let tmp = stdout
        .lines()
        .find_map(|l| l.split_once("TMP=").map(|(_, rest)| rest))
        .unwrap_or_else(|| panic!("no TMP in {stdout}"))
        .into();
    Outcome {
        tmp,
        code: out.status.code(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

fn queue_len(dir: &Path) -> usize {
    std::fs::read_dir(dir.join("queue")).map_or(0, |e| e.count())
}

fn local(o: &Outcome, name: &str) -> PathBuf {
    o.tmp.join("local-data").join("sbxm").join(name)
}

#[test]
fn ctrl_c_in_a_review_wait_names_the_resume_and_keeps_the_task() {
    let o = run_child("review");
    assert_eq!(o.code, Some(130), "{}", o.stderr);
    assert!(
        o.stderr.contains("sbxm task resume --issue 41"),
        "{}",
        o.stderr
    );
    assert!(!o.stderr.contains("nothing was created"), "{}", o.stderr);
    let pool = local(&o, "review-slots-openai");
    assert_eq!(queue_len(&pool), 0, "ticket removed");
    assert!(
        pool.join("slot-1.json").exists(),
        "the other holder is intact"
    );
    let rec =
        record::read(&record::task_dir(&o.tmp.join("base"), "issue-41").join("task.json")).unwrap();
    assert_eq!((rec.stage, rec.status), (Stage::Reviewing, Status::Running));
    std::fs::remove_dir_all(&o.tmp).unwrap();
}

#[test]
fn ctrl_c_in_a_sandbox_slot_wait_still_says_nothing_was_created() {
    let o = run_child("sandbox");
    assert_eq!(o.code, Some(130), "{}", o.stderr);
    assert!(
        o.stderr
            .contains("stopped while waiting for a slot; nothing was created"),
        "{}",
        o.stderr
    );
    let pool = local(&o, "slots");
    assert_eq!(queue_len(&pool), 0);
    assert!(pool.join("slot-1.json").exists());
    std::fs::remove_dir_all(&o.tmp).unwrap();
}

#[test]
fn ctrl_c_after_a_review_wait_ended_says_nothing_about_a_wait() {
    let o = run_child("review_over");
    assert_eq!(o.code, Some(130), "{}", o.stderr);
    assert!(!o.stderr.contains("stopped"), "{}", o.stderr);
    assert!(!o.stderr.contains("resume"), "{}", o.stderr);
    std::fs::remove_dir_all(&o.tmp).unwrap();
}

#[test]
fn ctrl_c_after_a_sandbox_wait_ended_says_nothing_about_a_wait() {
    let o = run_child("sandbox_over");
    assert_eq!(o.code, Some(130), "{}", o.stderr);
    assert!(!o.stderr.contains("stopped"), "{}", o.stderr);
    std::fs::remove_dir_all(&o.tmp).unwrap();
}
