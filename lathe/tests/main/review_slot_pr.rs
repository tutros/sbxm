//! `task review --pr N` refused or stopped at a busy review slot names the command that goes on
//! with it, with the `--force` this run had (issue 757, decisions 187(c) and 371).

use crate::common;
use crate::task_review_cmd::{
    CLEAN, REVIEWED, config, finished_issue_task, posted, pr_backend, pr_github_at, pr_options,
};

use std::path::PathBuf;
use std::sync::Arc;

use common::task_fixture::{Fixture, Probe, add_pr_head};
use lathe::commands::task_review::{Options, run};
use lathe::github::fake::FakeGitHub;
use lathe::task::gates::FakeHostRunner;
use lathe::task::record::{Process, ProcessProbe};
use sbxm::disk::Guard;
use sbxm::slot::{Gate, Holder, Registry};

const A: u32 = 4_600_001;
const NEW_HEAD: &str = "3333333333333333333333333333333333333333";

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

fn pool(f: &Fixture) -> PathBuf {
    f.env
        .tmp
        .path()
        .join("local-data")
        .join("sbxm")
        .join("review-slots-openai")
}

fn hold(f: &Fixture) {
    let holder = Holder {
        process: Process::new(A, 2000),
        token: "other".to_owned(),
        command: "sbxm task run --issue 7".to_owned(),
        task: Some("issue-7".to_owned()),
        since: "2026-12-16T10:00:00Z".to_owned(),
    };
    std::fs::create_dir_all(pool(f)).unwrap();
    std::fs::write(
        pool(f).join("slot-1.json"),
        serde_json::to_string(&holder).unwrap(),
    )
    .unwrap();
}

fn guard(f: &Fixture, no_wait: bool) -> Guard {
    Guard {
        slot: Gate {
            dir: Some(
                f.env
                    .tmp
                    .path()
                    .join("local-data")
                    .join("sbxm")
                    .join("slots"),
            ),
            no_wait,
            review_slots: true,
            probe: Arc::new(Alive),
            sleep: Arc::new(|_| panic!("waited")),
            command: "sbxm under test".to_owned(),
            catch_ctrl_c: false,
            registry: Arc::new(Registry::default()),
            stop: None,
            review_stop: None,
        },
        ..Default::default()
    }
}

fn review(f: &Fixture, opts: &Options, github: &FakeGitHub) -> anyhow::Result<()> {
    run(
        &f.env.config_dir(),
        opts,
        &pr_backend(f, &[CLEAN]),
        github,
        &Probe,
        &FakeHostRunner::default(),
        &mut Vec::new(),
        &mut Vec::new(),
    )
}

#[test]
fn a_forced_review_refused_at_a_busy_slot_names_the_forced_retry_and_it_posts_after_release() {
    let f = config("codex");
    add_pr_head(&f, 7);
    finished_issue_task(&f, "https://github.com/o/r/pull/7", REVIEWED, false);
    let github = pr_github_at(REVIEWED);
    hold(&f);
    let mut opts = pr_options(&f);
    opts.force = true;
    opts.disk = guard(&f, true);

    let err = format!("{:#}", review(&f, &opts, &github).unwrap_err());

    let retry = "sbxm task review --pr 7 --repo o/r --base main --force";
    assert!(err.contains("held by sbxm task run --issue 7"), "{err}");
    assert!(err.contains(&format!("`{retry}`")), "{err}");
    assert!(!posted(&github));

    // The holder ends; the printed command's own flags (here `--force`) post the review.
    std::fs::remove_file(pool(&f).join("slot-1.json")).unwrap();
    let mut again = pr_options(&f);
    again.force = true;
    again.base = Some("main".into());
    again.disk = guard(&f, false);
    review(&f, &again, &github).unwrap();
    assert!(posted(&github));
}

#[test]
fn an_unforced_review_names_the_command_without_force() {
    let f = config("codex");
    add_pr_head(&f, 7);
    let github = pr_github_at(NEW_HEAD);
    hold(&f);
    let mut opts = pr_options(&f);
    opts.disk = guard(&f, true);

    let err = format!("{:#}", review(&f, &opts, &github).unwrap_err());

    assert!(
        err.contains("`sbxm task review --pr 7 --repo o/r --base main`"),
        "{err}"
    );
    assert!(!err.contains("--force"), "{err}");
}
