//! The machine's review slots (issue 757): `[resources.review_slots]` limits how many reviews per
//! provider run at once, in a pool per provider next to the sandbox slots' folder.

use crate::common;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::Env;
use sbxm::config::GlobalConfig;
use sbxm::harness::Harness;
use sbxm::shared::process::{Process, ProcessProbe};
use sbxm::slot::{self, Gate, Holder, Registry, Stopped};

/// This process started at 1000; the pids in `others` are alive with their start times.
struct Probe {
    others: Vec<(u32, u64)>,
}

impl ProcessProbe for Probe {
    fn start_time(&self, pid: u32) -> Option<u64> {
        if pid == std::process::id() {
            return Some(1000);
        }
        self.others
            .iter()
            .find(|(other, _)| *other == pid)
            .map(|(_, started)| *started)
    }
}

const A: u32 = 4_300_001;
const B: u32 = 4_300_002;
const C: u32 = 4_300_003;
const DEAD: u32 = 4_300_009;

fn config(env: &Env, text: &str) -> GlobalConfig {
    let path = env.config_dir().join("config.toml");
    let before = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("{before}{text}\n")).unwrap();
    GlobalConfig::load(&env.config_dir()).unwrap()
}

fn local_data(env: &Env) -> PathBuf {
    env.tmp.path().join("local-data").join("sbxm")
}

fn dir(env: &Env, provider: &str) -> PathBuf {
    local_data(env).join(format!("review-slots-{provider}"))
}

type Sleeps = Arc<Mutex<Vec<Duration>>>;

/// A gate over `env`'s own slots folder that takes review slots; `on_sleep` runs at each wait,
/// given how many came before.
fn gate(
    env: &Env,
    others: Vec<(u32, u64)>,
    on_sleep: impl Fn(usize) + Send + Sync + 'static,
) -> (Gate, Sleeps) {
    let sleeps: Sleeps = Arc::default();
    let seen = Arc::clone(&sleeps);
    let gate = Gate {
        dir: Some(local_data(env).join("slots")),
        no_wait: false,
        review_slots: true,
        probe: Arc::new(Probe { others }),
        sleep: Arc::new(move |pause| {
            let n = {
                let mut seen = seen.lock().unwrap();
                seen.push(pause);
                seen.len() - 1
            };
            assert!(n < 20, "waited too long");
            on_sleep(n);
        }),
        command: "sbxm task run --issue 9".to_owned(),
        catch_ctrl_c: false,
        registry: Arc::new(Registry::default()),
        stop: None,
        review_stop: None,
    };
    (gate, sleeps)
}

fn holder(pid: u32, started: u64, task: &str) -> Holder {
    Holder {
        process: Process::new(pid, started),
        token: format!("t{pid}"),
        command: "sbxm task run --issue 7".to_owned(),
        task: Some(task.to_owned()),
        since: "2026-12-16T10:00:00Z".to_owned(),
    }
}

fn write(path: &Path, holder: &Holder) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, serde_json::to_string(holder).unwrap()).unwrap();
}

fn slot_file(dir: &Path, k: u32) -> PathBuf {
    dir.join(format!("slot-{k}.json"))
}

fn queue(dir: &Path) -> Vec<String> {
    match std::fs::read_dir(dir.join("queue")) {
        Ok(entries) => entries
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect(),
        Err(_) => Vec::new(),
    }
}

fn take(config: &GlobalConfig, gate: &Gate, harness: Harness) -> anyhow::Result<slot::Slot> {
    slot::take_review(
        config.review_slots(slot::Provider::of(harness)),
        gate,
        harness,
        Some("issue-9"),
        "sbxm task resume --issue 9",
        &mut Vec::new(),
    )
}

#[test]
fn the_provider_is_that_of_the_reviewer_harness() {
    use slot::Provider;
    assert_eq!(Provider::of(Harness::Claude), Provider::Anthropic);
    assert_eq!(Provider::of(Harness::Codex), Provider::OpenAi);
    assert_eq!(Provider::of(Harness::Antigravity), Provider::Google);
    assert_eq!(Provider::of(Harness::Pi), Provider::Anthropic);
}

#[test]
fn a_gate_that_takes_no_review_slots_writes_nothing() {
    let env = Env::new();
    let config = config(&env, "");
    let (mut gate, _) = gate(&env, vec![], |_| panic!("waited"));
    gate.review_slots = false;
    let held = take(&config, &gate, Harness::Codex).unwrap();
    assert_eq!(held.path(), None);
    assert!(!env.tmp.path().join("local-data").exists());
}

#[test]
fn a_free_slot_is_taken_with_the_defaults_in_the_providers_folder_and_given_back() {
    let env = Env::new();
    // The table is unset: the default of 1 still applies.
    let config = config(&env, "");
    let (gate, sleeps) = gate(&env, vec![], |_| panic!("a free slot doesn't wait"));
    let held = take(&config, &gate, Harness::Codex).unwrap();
    let path = slot_file(&dir(&env, "openai"), 1);
    assert_eq!(held.path(), Some(path.as_path()));
    assert!(sleeps.lock().unwrap().is_empty());
    drop(held);
    assert!(!path.exists());
}

#[test]
fn with_openai_at_one_a_second_codex_review_waits_but_a_claude_review_does_not() {
    let env = Env::new();
    let config = config(&env, "[resources.review_slots]\nopenai = 1");
    let openai = dir(&env, "openai");
    write(&slot_file(&openai, 1), &holder(A, 2000, "issue-7"));

    // A claude review at the same time doesn't wait: its sleep panics.
    let (claude_gate, _) = gate(&env, vec![(A, 2000)], |_| panic!("claude waited on openai"));
    let claude = take(&config, &claude_gate, Harness::Claude).unwrap();
    assert_eq!(
        claude.path(),
        Some(slot_file(&dir(&env, "anthropic"), 1).as_path())
    );

    // The codex review waits for the first to end, naming it, and then runs.
    let released = slot_file(&openai, 1);
    let (codex_gate, sleeps) = gate(&env, vec![(A, 2000)], move |n| {
        if n == 1 {
            std::fs::remove_file(&released).unwrap();
        }
    });
    let mut warn = Vec::new();
    let codex = slot::take_review(
        config.review_slots(slot::Provider::OpenAi),
        &codex_gate,
        Harness::Codex,
        None,
        "sbxm task resume --issue 9",
        &mut warn,
    )
    .unwrap();
    assert_eq!(
        String::from_utf8(warn).unwrap(),
        "waiting for a review slot: held by sbxm task run --issue 7 (task issue-7, process 4300001, since 2026-12-16T10:00:00Z)\n"
    );
    assert_eq!(*sleeps.lock().unwrap(), vec![slot::POLL; 2]);
    assert_eq!(codex.path(), Some(slot_file(&openai, 1).as_path()));
    assert!(queue(&openai).is_empty(), "its ticket is gone");
}

#[test]
fn with_anthropic_at_three_three_claude_reviews_run_at_once_and_a_fourth_waits() {
    let env = Env::new();
    let config = config(&env, "");
    let anthropic = dir(&env, "anthropic");
    write(&slot_file(&anthropic, 1), &holder(A, 2000, "issue-1"));
    write(&slot_file(&anthropic, 2), &holder(B, 3000, "issue-2"));
    let others = vec![(A, 2000), (B, 3000), (C, 4000)];

    // The third takes the last free slot at once.
    let (gate3, _) = gate(&env, others.clone(), |_| panic!("the third waited"));
    let third = take(&config, &gate3, Harness::Claude).unwrap();
    assert_eq!(third.path(), Some(slot_file(&anthropic, 3).as_path()));

    // The fourth, on another thread (another review), waits until one ends.
    let released = slot_file(&anthropic, 2);
    let (gate4, sleeps) = gate(&env, others, move |n| {
        if n == 0 {
            std::fs::remove_file(&released).unwrap();
        }
    });
    let fourth = std::thread::scope(|s| {
        s.spawn(|| {
            take(&config, &gate4, Harness::Claude)
                .unwrap()
                .path()
                .map(Path::to_owned)
        })
        .join()
        .unwrap()
    });
    assert_eq!(*sleeps.lock().unwrap(), vec![slot::POLL]);
    assert_eq!(fourth, Some(slot_file(&anthropic, 2)));
}

#[test]
fn a_holder_that_died_is_taken_over_with_one_line() {
    let env = Env::new();
    let config = config(&env, "");
    let openai = dir(&env, "openai");
    write(&slot_file(&openai, 1), &holder(DEAD, 2000, "issue-5"));
    let (gate, sleeps) = gate(&env, vec![], |_| panic!("a dead holder doesn't hold"));
    let mut warn = Vec::new();
    let held = slot::take_review(
        config.review_slots(slot::Provider::OpenAi),
        &gate,
        Harness::Codex,
        None,
        "sbxm task resume --issue 9",
        &mut warn,
    )
    .unwrap();
    assert!(held.path().is_some());
    let warn = String::from_utf8(warn).unwrap();
    assert!(
        warn.starts_with("took over review slot 1 of sbxm task run --issue 7 (task issue-5"),
        "{warn}"
    );
    assert!(warn.ends_with("which is no longer running\n"), "{warn}");
    assert!(sleeps.lock().unwrap().is_empty());
}

#[test]
fn the_loops_stop_request_while_a_review_waits_gives_up_the_ticket() {
    let env = Env::new();
    let config = config(&env, "");
    let openai = dir(&env, "openai");
    write(&slot_file(&openai, 1), &holder(A, 2000, "issue-7"));
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let (mut gate, sleeps) = gate(&env, vec![(A, 2000)], move |n| {
        if n == 1 {
            flag.store(true, Ordering::SeqCst);
        }
    });
    let asked = Arc::clone(&stop);
    gate.review_stop = Some(Arc::new(move || asked.load(Ordering::SeqCst)));

    let err = take(&config, &gate, Harness::Codex).unwrap_err();

    assert!(err.is::<Stopped>(), "{err:#}");
    assert!(queue(&openai).is_empty(), "the ticket is given up");
    assert_eq!(sleeps.lock().unwrap().len(), 2);
    assert!(
        slot_file(&openai, 1).exists(),
        "the holder's slot is untouched"
    );
}

#[test]
fn no_wait_with_no_free_review_slot_refuses_naming_the_setting_and_the_holder() {
    let env = Env::new();
    let config = config(&env, "");
    let openai = dir(&env, "openai");
    write(&slot_file(&openai, 1), &holder(A, 2000, "issue-7"));
    let (mut gate, _) = gate(&env, vec![(A, 2000)], |_| panic!("--no-wait waited"));
    gate.no_wait = true;
    let err = format!("{:#}", take(&config, &gate, Harness::Codex).unwrap_err());
    assert!(
        err.starts_with(
            "no free review slot ([review_slots] openai = 1 in lathe's config.toml): held by sbxm task run --issue 7"
        ),
        "{err}"
    );
    assert!(queue(&openai).is_empty());
}

#[test]
fn a_review_slot_does_not_keep_a_sandbox_or_cloud_slot_pool_busy() {
    let env = Env::new();
    let config = config(&env, "sandbox_slots = 1");
    let (gate, _) = gate(&env, vec![], |_| panic!("the pools mixed"));
    let local = slot::take(&config, &gate, None, &mut Vec::new()).unwrap();
    let review = take(&config, &gate, Harness::Codex).unwrap();
    assert_ne!(local.path(), review.path());
}

#[test]
fn the_review_status_line_counts_the_slots_in_use_and_names_a_waiting_review() {
    let env = Env::new();
    let config = config(&env, "");
    let openai = dir(&env, "openai");
    write(&slot_file(&openai, 1), &holder(A, 2000, "issue-7"));
    write(
        &openai
            .join("queue")
            .join(format!("{:032}-{B:010}-000000.json", 1u64)),
        &holder(B, 3000, "issue-8"),
    );
    let (gate, _) = gate(&env, vec![(A, 2000), (B, 3000)], |_| {
        panic!("a read waited")
    });
    assert_eq!(
        slot::review_status_line(|p| config.review_slots(p), &gate),
        "review slots: openai 1 of 1, google 0 of 1, anthropic 0 of 3; waiting: issue-8 (openai)"
    );
}

// ---- Review findings of issue 757 ----

#[test]
fn a_stop_request_does_not_keep_a_review_from_a_free_slot() {
    let env = Env::new();
    let config = config(&env, "");
    let (mut gate, sleeps) = gate(&env, vec![], |_| panic!("a free slot doesn't wait"));
    gate.review_stop = Some(Arc::new(|| true));
    let held = take(&config, &gate, Harness::Codex).unwrap();
    assert!(held.path().is_some());
    assert!(sleeps.lock().unwrap().is_empty());
}

#[test]
fn a_stop_request_that_comes_as_the_slot_frees_gives_it_up() {
    let env = Env::new();
    let config = config(&env, "");
    let openai = dir(&env, "openai");
    write(&slot_file(&openai, 1), &holder(A, 2000, "issue-7"));
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let released = slot_file(&openai, 1);
    let (mut gate, _) = gate(&env, vec![(A, 2000)], move |_| {
        // The holder ends and the stop comes in the same wait.
        std::fs::remove_file(&released).unwrap();
        flag.store(true, Ordering::SeqCst);
    });
    let asked = Arc::clone(&stop);
    gate.review_stop = Some(Arc::new(move || asked.load(Ordering::SeqCst)));

    let err = take(&config, &gate, Harness::Codex).unwrap_err();

    assert!(err.is::<Stopped>(), "{err:#}");
    assert!(!slot_file(&openai, 1).exists(), "the slot is given back");
    assert!(queue(&openai).is_empty());
}

#[test]
fn a_sandbox_stop_request_does_not_stop_a_review_wait() {
    let env = Env::new();
    let config = config(&env, "");
    let openai = dir(&env, "openai");
    write(&slot_file(&openai, 1), &holder(A, 2000, "issue-7"));
    let released = slot_file(&openai, 1);
    let (mut gate, _) = gate(&env, vec![(A, 2000)], move |_| {
        std::fs::remove_file(&released).unwrap();
    });
    // The loop's policy for sandbox and cloud slot waits is its own.
    gate.stop = Some(Arc::new(|| true));
    assert!(take(&config, &gate, Harness::Codex).is_ok());
}

#[test]
fn a_refused_review_names_the_command_that_goes_on_with_its_task() {
    let env = Env::new();
    let config = config(&env, "");
    write(
        &slot_file(&dir(&env, "openai"), 1),
        &holder(A, 2000, "issue-7"),
    );
    let (mut gate, _) = gate(&env, vec![(A, 2000)], |_| panic!("--no-wait waited"));
    gate.no_wait = true;
    let err = format!("{:#}", take(&config, &gate, Harness::Codex).unwrap_err());
    assert!(err.contains("held by sbxm task run --issue 7"), "{err}");
    assert!(err.contains("`sbxm task resume --issue 9`"), "{err}");
    assert!(!err.contains("run this command again"), "{err}");
}

#[test]
fn a_gate_stopped_by_a_file_asks_for_the_stop_once_the_file_exists() {
    let env = Env::new();
    let file = env.tmp.path().join("task-loop.stop");
    let (gate, _) = gate(&env, vec![], |_| {});
    let gate = gate.review_stopped_by_file(file.clone());
    let stop = gate.review_stop.clone().unwrap();
    assert!(!stop());
    std::fs::write(&file, "").unwrap();
    assert!(stop());
}

#[test]
fn an_empty_pool_at_the_counters_maximum_reports_none_used_and_admits_a_review() {
    let env = Env::new();
    let max = u32::MAX;
    let config = config(
        &env,
        &format!("[resources.review_slots]\nanthropic = {max}"),
    );
    let (gate, _) = gate(&env, vec![], |_| panic!("an empty pool doesn't wait"));
    assert_eq!(
        slot::review_status_line(|p| config.review_slots(p), &gate),
        format!("review slots: openai 0 of 1, google 0 of 1, anthropic 0 of {max}")
    );
    let held = take(&config, &gate, Harness::Claude).unwrap();
    assert_eq!(
        held.path(),
        Some(slot_file(&dir(&env, "anthropic"), 1).as_path())
    );
}

#[test]
fn a_pool_at_the_counters_maximum_with_slots_held_takes_the_first_free_index() {
    let env = Env::new();
    let max = u32::MAX;
    let config = config(
        &env,
        &format!("[resources.review_slots]\nanthropic = {max}"),
    );
    let anthropic = dir(&env, "anthropic");
    write(&slot_file(&anthropic, 1), &holder(A, 2000, "issue-1"));
    write(&slot_file(&anthropic, 2), &holder(B, 3000, "issue-2"));
    // A file outside the pool's range is no slot of it.
    write(&slot_file(&anthropic, 0), &holder(C, 4000, "issue-3"));
    let (gate, _) = gate(&env, vec![(A, 2000), (B, 3000), (C, 4000)], |_| {
        panic!("slots are free")
    });
    assert_eq!(
        slot::review_status_line(|p| config.review_slots(p), &gate),
        format!("review slots: openai 0 of 1, google 0 of 1, anthropic 2 of {max}")
    );
    let held = take(&config, &gate, Harness::Claude).unwrap();
    assert_eq!(held.path(), Some(slot_file(&anthropic, 3).as_path()));
}

// ---- Status with a slot file it can't read (issue 757, review round 3) ----

#[test]
fn status_keeps_a_live_holder_visible_when_another_slot_file_is_not_utf8() {
    let env = Env::new();
    let config = config(&env, "");
    let pools = [
        (dir(&env, "anthropic"), 3u32),
        (local_data(&env).join("slots"), 3),
        (local_data(&env).join("cloud-slots"), 3),
    ];
    let mut broken = Vec::new();
    for (pool, _) in &pools {
        write(&slot_file(pool, 1), &holder(A, 2000, "issue-1"));
        // Not UTF-8: reading it as text fails.
        std::fs::write(slot_file(pool, 2), [0x7b, 0x22, 0xc3]).unwrap();
        broken.push(std::fs::read(slot_file(pool, 2)).unwrap());
    }
    let (gate, _) = gate(&env, vec![(A, 2000)], |_| panic!("status waited"));

    let review = slot::review_status_line(|p| config.review_slots(p), &gate);
    let local = slot::status_line(3, &gate);
    let cloud = slot::cloud_status_line(3, &gate);

    assert!(review.contains("anthropic 1 of 3"), "{review}");
    assert!(local.contains("1 of 3 held"), "{local}");
    assert!(cloud.contains("1 of 3 held"), "{cloud}");
    // Status reads only.
    for ((pool, _), before) in pools.iter().zip(&broken) {
        assert_eq!(&std::fs::read(slot_file(pool, 2)).unwrap(), before);
        assert!(slot_file(pool, 1).exists());
    }
}

#[test]
fn status_counts_a_holder_once_when_two_file_names_map_to_its_slot() {
    let env = Env::new();
    let config = config(&env, "[resources.review_slots]\nopenai = 1");
    let pools = [
        dir(&env, "openai"),
        local_data(&env).join("slots"),
        local_data(&env).join("cloud-slots"),
    ];
    for pool in &pools {
        write(&slot_file(pool, 1), &holder(A, 2000, "issue-1"));
        // A stray name that parses as slot 1 too.
        std::fs::write(pool.join("slot-01.json"), "").unwrap();
    }
    let (gate, _) = gate(&env, vec![(A, 2000)], |_| panic!("status waited"));

    let review = slot::review_status_line(|p| config.review_slots(p), &gate);
    let local = slot::status_line(1, &gate);
    let cloud = slot::cloud_status_line(1, &gate);

    assert!(review.contains("openai 1 of 1"), "{review}");
    assert!(local.contains("1 of 1 held"), "{local}");
    assert!(cloud.contains("1 of 1 held"), "{cloud}");
    assert_eq!(local.matches("process 4300001").count(), 1, "{local}");
    assert_eq!(cloud.matches("process 4300001").count(), 1, "{cloud}");
}
