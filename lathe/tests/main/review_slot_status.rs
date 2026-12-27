//! `sbxm status` shows each provider's review slots in use, and the reviews waiting for one
//! (issue 757).

use crate::common;

use common::Env as TestEnv;
use common::slot::HOLDER_PID;
use lathe::commands::status::{self, Env};
use lathe::settings::ReviewSlots;
use lathe::status::footer::Disk;
use lathe::task::record::{Process, ProcessProbe};
use sbxm::backend::FakeBackend;
use sbxm::config::GlobalConfig;
use sbxm::slot::Holder;

struct Gone;

impl ProcessProbe for Gone {
    fn start_time(&self, _pid: u32) -> Option<u64> {
        None
    }
}

fn env(review_slots: Option<(ReviewSlots, sbxm::slot::Gate)>) -> Env {
    Env {
        placement: Default::default(),
        now: Box::new(|| 1_790_000_000),
        sleep: Box::new(|_| {}),
        terminal: false,
        width: 80,
        iterations: None,
        monotonic: Box::new(|| std::time::Duration::ZERO),
        disk: Disk {
            free_space: |_| Ok(u64::MAX),
            same_drive: |_, _| true,
            state_dir: None,
            min_free_disk: 0,
        },
        slots: None,
        cloud_slots: None,
        review_slots,
    }
}

fn frame(test: &TestEnv, env: &Env) -> String {
    let mut out = Vec::new();
    status::run(
        &test.base_dir(),
        &FakeBackend::default(),
        &Gone,
        env,
        None,
        &mut out,
    )
    .unwrap();
    String::from_utf8(out).unwrap()
}

fn review_dir(test: &TestEnv, provider: &str) -> std::path::PathBuf {
    test.tmp
        .path()
        .join("local-data")
        .join("sbxm")
        .join(format!("review-slots-{provider}"))
}

fn write_holder(path: &std::path::Path, task: &str) {
    let holder = Holder {
        process: Process::new(HOLDER_PID, 2000),
        token: "t".to_owned(),
        command: "sbxm task run".to_owned(),
        task: Some(task.to_owned()),
        since: "2026-12-16T10:00:00Z".to_owned(),
    };
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, serde_json::to_string(&holder).unwrap()).unwrap();
}

#[test]
fn the_real_env_always_has_the_review_line_with_the_settings_counts() {
    let test = TestEnv::new();
    let config = GlobalConfig::load(&test.config_dir()).unwrap();
    let real = Env::real(&config, &test.dirs().settings().unwrap());
    let (counts, _) = real.review_slots.unwrap();
    assert_eq!((counts.openai, counts.google, counts.anthropic), (1, 1, 3));
}

#[test]
fn a_frame_shows_each_providers_slots_in_use() {
    let test = TestEnv::new();
    write_holder(&review_dir(&test, "openai").join("slot-1.json"), "issue-7");
    let gate = common::slot::gate(&test, false);
    let text = frame(&test, &env(Some((ReviewSlots::default(), gate))));
    assert!(
        text.contains("review slots: openai 1 of 1, google 0 of 1, anthropic 0 of 3\n"),
        "{text}"
    );
}

#[test]
fn a_frame_names_a_task_whose_review_waits_for_a_slot() {
    let test = TestEnv::new();
    write_holder(&review_dir(&test, "openai").join("slot-1.json"), "issue-7");
    write_holder(
        &review_dir(&test, "openai")
            .join("queue")
            .join(format!("{:032}-{HOLDER_PID:010}-000000.json", 1u64)),
        "issue-8",
    );
    let gate = common::slot::gate(&test, false);
    let text = frame(&test, &env(Some((ReviewSlots::default(), gate))));
    assert!(
        text.contains(
            "review slots: openai 1 of 1, google 0 of 1, anthropic 0 of 3; waiting: issue-8 (openai)\n"
        ),
        "{text}"
    );
}

#[test]
fn without_the_setting_in_the_env_there_is_no_review_line() {
    let test = TestEnv::new();
    assert!(!frame(&test, &env(None)).contains("review slots"));
}
