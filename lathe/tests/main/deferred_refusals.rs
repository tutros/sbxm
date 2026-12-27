//! What `sbx` 0.55 can't do yet is refused before anything is created (issue 755, decisions 357,
//! 358, 362 (7)): templates and strict profiles (#752), Pi and Antigravity (#753), Jev (#754).

use lathe::commands::{
    run, run_show, task_gates, task_ready_check, task_resume, task_review, task_run, task_start,
};
use lathe::github::IssueText;
use lathe::github::fake::FakeGitHub;
use lathe::task::TemplateTasks;
use lathe::task::config::TaskConfig;
use lathe::task::pipeline::{self, Tiers};
use lathe::task::record::{self, Stage, Status};
use sbxm::backend::{FakeBackend, Location, SandboxInfo};
use sbxm::commands::{template_build, template_ls, template_rm};
use sbxm::harness::Harness;

use lathe::task::gates::FakeHostRunner;

use crate::common::task_fixture::{self, Fixture, Probe};
use crate::common::{self, Env, cloud_task, slot};

const TEMPLATES: &str = "is not on sbx 0.55 yet; follow-up #752";

fn nothing_changed(backend: &FakeBackend) {
    assert!(backend.log().is_empty(), "{:?}", backend.log());
    assert!(backend.creates().is_empty());
}

#[test]
fn template_build_is_refused_naming_752() {
    let env = Env::new();
    env.write_profile("default", "[template]\nallow = []\n");
    let backend = FakeBackend::default();
    let err = template_build::run(
        &env.config_dir(),
        &template_build::Options {
            profile: "default".to_owned(),
            harness: Harness::Claude,
            ..Default::default()
        },
        &backend,
        &lathe::task::record::SystemProbe,
        &TemplateTasks,
        &mut Vec::new(),
        &mut Vec::new(),
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        format!("`sbxm template build` {TEMPLATES}")
    );
    nothing_changed(&backend);
}

#[test]
fn template_ls_is_refused_naming_752() {
    let env = Env::new();
    let backend = FakeBackend::default();
    let err = template_ls::run(
        &env.config_dir(),
        &template_ls::Options::default(),
        &backend,
        Some(&lathe::task::TemplateTasks),
        &mut Vec::new(),
    )
    .unwrap_err();
    assert_eq!(err.to_string(), format!("`sbxm template ls` {TEMPLATES}"));
    nothing_changed(&backend);
}

#[test]
fn template_rm_is_refused_naming_752() {
    let env = Env::new();
    let backend = FakeBackend::default();
    let err = template_rm::run(
        &env.config_dir(),
        &template_rm::Options {
            profile: "default".to_owned(),
            harness: Harness::Claude,
        },
        &backend,
        &lathe::task::TemplateTasks,
        &mut Vec::new(),
    )
    .unwrap_err();
    assert_eq!(err.to_string(), format!("`sbxm template rm` {TEMPLATES}"));
    nothing_changed(&backend);
}

const STRICT: &str = "[template]\nstrict = true\nallow = []\n";

fn refused_strict(err: &anyhow::Error) {
    assert!(
        format!("{err:#}").contains(&format!("strict profile 'default' {TEMPLATES}")),
        "{err:#}"
    );
}

/// Prepares issue 41 at `location` against `backend`, expecting a refusal that leaves no task.
fn prepare_refused(f: &Fixture, backend: &FakeBackend, location: Location) -> anyhow::Error {
    let github = FakeGitHub::default();
    let source = task_fixture::source(f);
    let ctx = task_fixture::ctx(f, &source, backend, &github);
    let err = pipeline::prepare_at(&ctx, &task_fixture::issue_text(41), location)
        .map(|_| ())
        .unwrap_err();
    assert!(backend.creates().is_empty(), "{:?}", backend.log());
    let base = f.env.base_dir();
    assert!(!base.join("tasks").join("issue-41").exists());
    assert!(!base.join(".sbxm").join("tasks").join("issue-41").exists());
    err
}

#[test]
fn a_local_task_refuses_a_strict_profile_naming_752() {
    let f = task_fixture::fixture();
    f.env.write_profile("default", STRICT);

    let err = prepare_refused(&f, &task_fixture::backend(), Location::Local);

    refused_strict(&err);
}

#[test]
fn a_cloud_task_refuses_a_strict_profile_naming_752() {
    let f = task_fixture::fixture();
    f.env.write_profile("default", STRICT);
    let root = f.env.tmp.path().join("cloud");
    let backend = cloud_task::cloud_backend(&root, "issue-41", &[]);

    let err = prepare_refused(&f, &backend, Location::Cloud);

    refused_strict(&err);
}

const HARNESSES: &str = "is not on sbx 0.55 yet; follow-up #753";

/// `sbxm run` of a claude contestant followed by one of `harness`, expecting a refusal that left
/// no sandbox and no run.
fn run_refused(env: &Env, extra: &str) -> String {
    let config = env.tmp.path().join("run.toml");
    let claude = "[[contestants]]\nharness = \"claude\"\nmodel = \"m\"\n";
    std::fs::write(
        &config,
        format!("[task]\nprompt = \"p\"\n{claude}{claude}{extra}"),
    )
    .unwrap();
    let backend = FakeBackend::with_secrets(&["anthropic", "openai", "google"]);
    let err = run::run(
        &env.config_dir(),
        &config,
        &Default::default(),
        &backend,
        &mut Vec::new(),
        &mut Vec::new(),
    )
    .map(|_| ())
    .unwrap_err();
    assert!(backend.creates().is_empty(), "{:?}", backend.log());
    assert_eq!(std::fs::read_dir(env.base_dir()).unwrap().count(), 0);
    format!("{err:#}")
}

#[test]
fn a_run_with_a_pi_contestant_among_claude_ones_is_refused_naming_753() {
    let env = Env::new();

    let err = run_refused(&env, "[[contestants]]\nharness = \"pi\"\nmodel = \"m\"\n");

    assert!(
        err.contains(&format!("contestants[2].harness \"pi\" {HARNESSES}")),
        "{err}"
    );
}

#[test]
fn a_run_with_an_antigravity_contestant_or_judge_is_refused_naming_753() {
    for (extra, at) in [
        (
            "[[contestants]]\nharness = \"antigravity\"\nmodel = \"m\"\n",
            "contestants[2]",
        ),
        (
            "[[eval.rubric]]\nid = \"a\"\nkind = \"pass_fail\"\nweight = 1.0\n\
             [eval.judge]\nharness = \"antigravity\"\nmodel = \"m\"\n",
            "eval.judge",
        ),
    ] {
        let env = Env::new();

        let err = run_refused(&env, extra);

        assert!(
            err.contains(&format!("{at}: the antigravity harness {HARNESSES}")),
            "{err}"
        );
    }
}

#[test]
fn a_task_with_an_antigravity_worker_or_reviewer_is_refused_naming_753() {
    for role in ["worker", "reviewer"] {
        for location in [Location::Local, Location::Cloud] {
            let f = task_fixture::fixture_with(&format!(
                "[sandbox]\nprofile = \"default\"\n[{role}]\nharness = \"antigravity\"\n[gates]\nsandbox = [\"true\"]\n"
            ));
            let backend = task_fixture::backend();

            let err = prepare_refused(&f, &backend, location);

            assert!(
                format!("{err:#}")
                    .contains(&format!("{role}: the antigravity harness {HARNESSES}")),
                "{err:#}"
            );
        }
    }
}

#[test]
fn a_task_config_naming_pi_is_refused_naming_753() {
    let env = Env::new();
    std::fs::write(
        env.tmp.path().join("sbxm-task.toml"),
        "[reviewer]\nharness = \"pi\"\n",
    )
    .unwrap();

    let err = lathe::task::config::TaskConfig::load(env.tmp.path()).unwrap_err();

    assert!(
        format!("{err:#}").contains(&format!("reviewer.harness \"pi\" {HARNESSES}")),
        "{err:#}"
    );
}

const JEV: &str = "eval.jev is not on sbx 0.55 yet; follow-up #754";

#[test]
fn a_run_with_eval_jev_is_refused_naming_754() {
    let env = Env::new();
    let helper = env.tmp.path().join("token");
    std::fs::write(&helper, "").unwrap();
    let helper = common::toml_path(&helper);

    let err = run_refused(
        &env,
        &format!(
            "[[eval.rubric]]\nid = \"a\"\nkind = \"pass_fail\"\nweight = 1.0\n\
             [eval.jev]\ntoken_command = {helper}\n"
        ),
    );

    assert_eq!(err, JEV);
}

#[test]
fn run_show_on_a_stored_jev_result_still_prints() {
    let env = Env::new();
    let id = "2026-12-01-abc123";
    let meta = env.base_dir().join(".sbxm").join("runs").join(id);
    let pair = meta.join("0").join("0");
    std::fs::create_dir_all(&pair).unwrap();
    let helper = env.tmp.path().join("token");
    std::fs::write(&helper, "").unwrap();
    let helper = common::toml_path(&helper);
    let pair1 = meta.join("1").join("0");
    std::fs::create_dir_all(&pair1).unwrap();
    std::fs::write(
        meta.join("run-config.toml"),
        format!(
            "[task]\nprompt = \"p\"\n\
             [[contestants]]\nharness = \"claude\"\nmodel = \"m\"\n\
             [[contestants]]\nharness = \"codex\"\nmodel = \"m2\"\n\
             [[eval.rubric]]\nid = \"correct\"\nkind = \"pass_fail\"\nweight = 1.0\n\
             [eval.jev]\ntoken_command = {helper}\n"
        ),
    )
    .unwrap();
    std::fs::write(
        meta.join("run.json"),
        serde_json::json!({
            "run_id": id,
            "started_at": "2026-12-01T10:00:00Z",
            "completed_at": "2026-12-01T10:01:00Z",
            "sbxm_version": "0.1.0",
            "sbx_version": "0.46.0",
            "skills": null,
            "profile": "default",
            "resources": {"cpus": 4, "memory": "8g"},
            "repeat": 1,
            "contestants": [
                {"index": 0, "harness": "claude", "model": "m", "profile": "default"},
                {"index": 1, "harness": "codex", "model": "m2", "profile": "default"},
            ],
            "harnesses": [],
        })
        .to_string(),
    )
    .unwrap();
    for (p, score) in [(&pair, 0.9), (&pair1, 0.4)] {
        std::fs::write(
            p.join("result.json"),
            serde_json::json!({"status": "completed", "error": null, "usage": {}, "diff": {"status": "ok", "skipped": []}}).to_string(),
        )
        .unwrap();
        std::fs::write(
            p.join("evals.json"),
            serde_json::json!({
                "jev": {
                    "status": "ok",
                    "model": "jev-1.13.0",
                    "chunks": 1,
                    "truncated": false,
                    "criteria": {"correct": {"score": score, "confidence": 0.95}},
                }
            })
            .to_string(),
        )
        .unwrap();
    }

    let shown = run_show::render(&env.config_dir(), id, &Default::default()).unwrap();

    assert!(shown.contains("Jev ranking"), "{shown}");
    assert!(shown.contains("jev-1.13.0"), "{shown}");
    assert!(shown.contains("correct 0.90"), "{shown}");
}

#[test]
fn a_restart_with_a_strict_profile_removes_nothing() {
    let f = task_fixture::fixture();
    let repo_root = f.env.tmp.path().join("target-repo");
    let options = task_start::Options {
        repo_root,
        issues: vec![41],
        workers: None,
        worker_harness: None,
        worker_model: None,
        time_limit: None,
        reviewer_harness: None,
        reviewer_time_limit: None,
        profile: None,
        base: None,
        repo: Some("o/r".into()),
        clone_source: Some(task_fixture::source(&f)),
        identity: Some(f.identity.clone()),
        disk: Default::default(),
        location: None,
    };
    let github = FakeGitHub::default()
        .with_default_branch("main")
        .with_issue_text(task_fixture::issue_text(41))
        .with_open_issues(vec![task_fixture::open_issue(41, &["should-fix"], "")]);
    let worker = task_fixture::backend()
        .with_exec_output_matching("claude", task_fixture::ok(task_fixture::CLAUDE_DONE));
    task_fixture::worked_task(&f, &worker);
    let meta = lathe::task::record::task_dir(&f.env.base_dir(), "issue-41");
    f.env.write_profile("default", STRICT);
    let backend = task_fixture::backend();

    let err = task_start::run_with(
        &f.env.config_dir(),
        &options,
        Some(&task_start::Restart {
            confirm: &sbxm::confirm::Terminal,
            yes: true,
        }),
        &backend,
        &github,
        &task_fixture::Probe,
        &mut Vec::new(),
        &mut Vec::new(),
    )
    .unwrap_err();

    refused_strict(&err);
    assert!(backend.removes().is_empty() && backend.creates().is_empty());
    assert!(meta.join("task.json").exists());
}

#[test]
fn ready_judge_refuses_a_strict_profile_naming_752() {
    let env = Env::new();
    env.write_profile("ready-check", STRICT);
    let backend = FakeBackend::default();
    let github = FakeGitHub::default()
        .with_default_branch("main")
        .with_issue_text(IssueText {
            number: 7,
            title: "Demo".into(),
            state: "OPEN".into(),
            text: "title:\tDemo\nstate:\tOPEN\nlabels:\tsize:M\n--\nBody".into(),
        })
        .with_issue_label_names(7, &["size:M"])
        .with_repo_files(&[("src/lib.rs", "")]);
    let opts = task_ready_check::Options {
        repo_root: std::env::temp_dir(),
        repo: Some("o/r".into()),
        issue: 7,
        json: false,
    };
    let judge = task_ready_check::Judge {
        config_dir: env.config_dir(),
        guard: sbxm::disk::Guard::default(),
        time_limit: std::time::Duration::from_secs(60),
        write_files: false,
        yes: false,
    };

    let err = task_ready_check::run_judged(
        &opts,
        &judge,
        &backend,
        &github,
        &mut Vec::new(),
        &mut Vec::new(),
    )
    .unwrap_err();

    assert!(
        format!("{err:#}").contains(&format!("strict profile 'ready-check' {TEMPLATES}")),
        "{err:#}"
    );
    nothing_changed(&backend);
}

#[test]
fn a_codex_reviewer_override_passes_check_on_sbx_despite_an_antigravity_file() {
    let env = Env::new();
    std::fs::write(
        env.tmp.path().join("sbxm-task.toml"),
        "[sandbox]\nprofile = \"default\"\n[reviewer]\nharness = \"antigravity\"\n\
         [gates]\nsandbox = [\"true\"]\n",
    )
    .unwrap();
    let mut config = TaskConfig::load(env.tmp.path()).unwrap();
    config.set_reviewer_harness(Harness::Codex);
    let backend = FakeBackend::default();

    pipeline::check_on_sbx(&env.config_dir(), &config, &backend).unwrap();
}

#[test]
fn an_antigravity_reviewer_without_an_override_is_still_refused() {
    let env = Env::new();
    std::fs::write(
        env.tmp.path().join("sbxm-task.toml"),
        "[sandbox]\nprofile = \"default\"\n[reviewer]\nharness = \"antigravity\"\n\
         [gates]\nsandbox = [\"true\"]\n",
    )
    .unwrap();
    let config = TaskConfig::load(env.tmp.path()).unwrap();
    let backend = FakeBackend::default();

    let err = pipeline::check_on_sbx(&env.config_dir(), &config, &backend).unwrap_err();

    assert!(
        format!("{err:#}").contains(&format!("reviewer: the antigravity harness {HARNESSES}")),
        "{err:#}"
    );
}

const CLEAN_REVIEW: &str = "Must-fix findings: 0\n\nNothing found.\n";

fn antigravity_reviewer_fixture() -> Fixture {
    task_fixture::fixture_with(
        "[sandbox]\nprofile = \"default\"\n\
         [gates]\nsandbox = [\"true\"]\n\
         [reviewer]\nharness = \"antigravity\"\n",
    )
}

fn run_issue_backend(f: &Fixture) -> FakeBackend {
    let worker = task_fixture::play_tasks(
        &f.env.base_dir(),
        "main",
        task_fixture::Play {
            commits: vec!["a.txt".into()],
            result_md: Some(b"done\n".to_vec()),
            bundle_bytes: None,
        },
    );
    let reviewer =
        task_fixture::play_reviews(&f.env.base_dir(), "issue-41", vec![CLEAN_REVIEW.to_owned()]);
    FakeBackend::with_secrets(&["anthropic", "openai"])
        .with_exec_output_matching("claude", task_fixture::ok(task_fixture::CLAUDE_DONE))
        .with_exec_output_matching("codex", task_fixture::ok(task_fixture::CODEX_DONE))
        .with_exec_hook(move |sandbox, spec| {
            worker(sandbox, spec);
            reviewer(sandbox, spec);
        })
}

fn run_issue_github() -> FakeGitHub {
    FakeGitHub::default()
        .with_default_branch("main")
        .with_issue_text(task_fixture::issue_text(41))
        .with_open_issues(vec![task_fixture::open_issue(41, &["should-fix"], "")])
}

fn run_issue_options(f: &Fixture, reviewer_harness: Option<Harness>) -> task_run::Options {
    task_run::Options {
        repo_root: f.env.tmp.path().join("target-repo"),
        issue: 41,
        worker_harness: None,
        worker_model: None,
        reviewer_harness,
        reviewer_model: None,
        time_limit: None,
        reviewer_time_limit: None,
        profile: None,
        base: None,
        repo: Some("o/r".into()),
        clone_source: Some(task_fixture::source(f)),
        identity: Some(f.identity.clone()),
        disk: Default::default(),
        location: None,
    }
}

#[test]
fn task_run_with_a_codex_reviewer_override_reaches_the_review() {
    let f = antigravity_reviewer_fixture();
    let backend = run_issue_backend(&f);
    let github = run_issue_github();
    let opts = run_issue_options(&f, Some(Harness::Codex));
    let mut out = Vec::new();
    let mut warn = Vec::new();

    let result = task_run::run(
        &f.env.config_dir(),
        &opts,
        None,
        &backend,
        &github,
        &Probe,
        &FakeHostRunner::default(),
        &mut out,
        &mut warn,
    );

    result.unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("review round 1"), "{text}");
    assert!(
        backend
            .execs()
            .iter()
            .any(|(_, spec)| spec.argv.iter().any(|a| a == "codex")),
        "codex never ran: {:?}",
        backend.execs()
    );
}

#[test]
fn task_run_without_a_reviewer_override_refuses_the_antigravity_reviewer() {
    let f = antigravity_reviewer_fixture();
    let backend = run_issue_backend(&f);
    let github = run_issue_github();
    let opts = run_issue_options(&f, None);

    let err = task_run::run(
        &f.env.config_dir(),
        &opts,
        None,
        &backend,
        &github,
        &Probe,
        &FakeHostRunner::default(),
        &mut Vec::new(),
        &mut Vec::new(),
    )
    .unwrap_err();

    assert!(
        format!("{err:#}").contains(&format!("reviewer: the antigravity harness {HARNESSES}")),
        "{err:#}"
    );
    assert!(backend.creates().is_empty(), "{:?}", backend.log());
}

fn run_spec_options(
    f: &Fixture,
    spec: std::path::PathBuf,
    reviewer_harness: Option<Harness>,
) -> task_run::SpecOptions {
    task_run::SpecOptions {
        repo_root: f.env.tmp.path().join("target-repo"),
        spec,
        worker_harness: None,
        worker_model: None,
        reviewer_harness,
        reviewer_model: None,
        time_limit: None,
        reviewer_time_limit: None,
        profile: None,
        base: Some("main".into()),
        repo: Some("o/r".into()),
        clone_source: Some(task_fixture::source(f)),
        identity: Some(f.identity.clone()),
        disk: Default::default(),
        location: None,
    }
}

#[test]
fn task_run_spec_with_a_codex_reviewer_override_reaches_the_review() {
    let f = antigravity_reviewer_fixture();
    let spec = task_fixture::spec_file(&f, "Build a thing.\n");
    let id = lathe::task::record::spec_id(&spec).unwrap().0;
    let worker = task_fixture::play(
        &f.env.base_dir().join("tasks").join(&id),
        "main",
        &id,
        task_fixture::Play {
            commits: vec!["a.txt".into()],
            result_md: Some(b"done\n".to_vec()),
            bundle_bytes: None,
        },
    );
    let reviewer =
        task_fixture::play_reviews(&f.env.base_dir(), &id, vec![CLEAN_REVIEW.to_owned()]);
    let backend = FakeBackend::with_secrets(&["anthropic", "openai"])
        .with_exec_output_matching("claude", task_fixture::ok(task_fixture::CLAUDE_DONE))
        .with_exec_output_matching("codex", task_fixture::ok(task_fixture::CODEX_DONE))
        .with_exec_hook(move |sandbox, exec| {
            worker(sandbox, exec);
            reviewer(sandbox, exec);
        });
    let github = FakeGitHub::default().with_default_branch("main");
    let opts = run_spec_options(&f, spec, Some(Harness::Codex));
    let mut out = Vec::new();
    let mut warn = Vec::new();

    let result = task_run::run_spec(
        &f.env.config_dir(),
        &opts,
        None,
        &backend,
        &github,
        &Probe,
        &FakeHostRunner::default(),
        &mut out,
        &mut warn,
    );

    result.unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("review round 1"), "{text}");
}

#[test]
fn task_run_spec_without_a_reviewer_override_refuses_the_antigravity_reviewer() {
    let f = antigravity_reviewer_fixture();
    let spec = task_fixture::spec_file(&f, "Build a thing.\n");
    let backend = FakeBackend::with_secrets(&["anthropic", "openai"]);
    let github = FakeGitHub::default().with_default_branch("main");
    let opts = run_spec_options(&f, spec, None);

    let err = task_run::run_spec(
        &f.env.config_dir(),
        &opts,
        None,
        &backend,
        &github,
        &Probe,
        &FakeHostRunner::default(),
        &mut Vec::new(),
        &mut Vec::new(),
    )
    .unwrap_err();

    assert!(
        format!("{err:#}").contains(&format!("reviewer: the antigravity harness {HARNESSES}")),
        "{err:#}"
    );
    assert!(backend.creates().is_empty(), "{:?}", backend.log());
}

// ---- `task resume`, `task gates` and `list`: the same check ----

/// A saved local task of an Antigravity worker with its sandbox gone, at `stage`, made while the
/// harness still ran.
fn antigravity_task(stage: Stage, status: Status) -> Fixture {
    let f = task_fixture::fixture_with(
        "[sandbox]\nprofile = \"default\"\n[worker]\nharness = \"antigravity\"\n\
         [reviewer]\nharness = \"codex\"\n[gates]\nsandbox = [\"true\"]\n",
    );
    let backend = FakeBackend::with_secrets(&["anthropic", "openai", "google"])
        .with_deferred_features()
        .with_exec_output_matching("agy", task_fixture::ok(AGY_DONE))
        .with_exec_hook(task_fixture::play_tasks(
            &f.env.base_dir(),
            "main",
            task_fixture::Play {
                commits: vec!["a.txt".into()],
                result_md: Some(b"done\n".to_vec()),
                bundle_bytes: None,
            },
        ));
    let mut prepared = task_fixture::worked_task(&f, &backend);
    pipeline::release_local_worker(&backend, &mut prepared);
    prepared.record.stage = stage;
    prepared.record.status = status;
    record::write(&prepared.meta, &prepared.record).unwrap();
    f
}

const AGY_DONE: &str = include_str!("../../src/fixtures/antigravity-stream-json-pong.jsonl");

/// The process that made the task has ended.
struct Gone;

impl record::ProcessProbe for Gone {
    fn start_time(&self, _pid: u32) -> Option<u64> {
        None
    }
}

#[test]
fn a_resume_that_needs_a_deferred_worker_is_refused_before_the_slot() {
    let f = antigravity_task(Stage::Working, Status::Failed);
    let backend = FakeBackend::with_secrets(&["anthropic", "openai"]);
    let opts = task_resume::Options {
        repo_root: f.env.tmp.path().join("target-repo"),
        target: task_resume::Target::Issue(41),
        rounds: None,
        forget_ambiguous: false,
        should_fix: false,
        identity: None,
        disk: slot::full(&f.env, true),
    };

    let err = task_resume::run(
        &f.env.config_dir(),
        &opts,
        &backend,
        &FakeGitHub::default(),
        &Gone,
        &FakeHostRunner::default(),
        &mut Vec::new(),
        &mut Vec::new(),
    )
    .unwrap_err();

    assert_eq!(
        format!("{err:#}"),
        format!("worker: the antigravity harness {HARNESSES}")
    );
    nothing_changed(&backend);
}

#[test]
fn gates_that_would_make_a_deferred_worker_are_refused_before_the_slot() {
    let f = antigravity_task(Stage::Working, Status::Completed);
    let backend = FakeBackend::with_secrets(&["anthropic", "openai"]);
    let opts = task_gates::Options {
        repo_root: f.env.tmp.path().join("target-repo"),
        issue: 41,
        tiers: Tiers {
            sandbox: true,
            host: true,
        },
        dry_run: false,
        identity: None,
        disk: slot::full(&f.env, true),
    };

    let err = task_gates::run(
        &f.env.config_dir(),
        &opts,
        &backend,
        &Probe,
        &FakeHostRunner::default(),
        &mut Vec::new(),
    )
    .unwrap_err();

    assert_eq!(
        format!("{err:#}"),
        format!("worker: the antigravity harness {HARNESSES}")
    );
    nothing_changed(&backend);
}

// ---- A deferred worker blocks only what would make its sandbox ----

/// [`antigravity_task`] with `fix_rounds` in its record, changed further by `change`.
fn antigravity_task_with(
    stage: Stage,
    status: Status,
    fix_rounds: u32,
    change: impl FnOnce(&mut record::Record),
) -> Fixture {
    let f = antigravity_task(stage, status);
    let meta = record::task_dir(&f.env.base_dir(), "issue-41");
    let mut task = record::read(&meta.join("task.json")).unwrap();
    task.fix_rounds = fix_rounds;
    change(&mut task);
    record::write(&meta, &task).unwrap();
    f
}

fn reviewed(must_fix: u32) -> impl FnOnce(&mut record::Record) {
    move |task| {
        task.review = Some(record::ReviewResult {
            round: 1,
            commit: None,
            posted: None,
            must_fix,
            full: true,
            repeat: false,
            risk: Default::default(),
            risk_reasons: Vec::new(),
            not_run: None,
        });
    }
}

/// A backend without the deferred features, with a clean codex reviewer; with `listed`, the
/// task's worker sandbox is still there, though the record has no open entry for it.
fn supported_backend(f: &Fixture, listed: bool) -> FakeBackend {
    let reviewer =
        task_fixture::play_reviews(&f.env.base_dir(), "issue-41", vec![CLEAN_REVIEW.to_owned()]);
    let worker = task_fixture::play_tasks(
        &f.env.base_dir(),
        "main",
        task_fixture::Play {
            commits: Vec::new(),
            result_md: None,
            bundle_bytes: None,
        },
    );
    let sandboxes = if listed {
        vec![SandboxInfo {
            name: "sbxm-task-issue-41-antigravity".into(),
            agent: "antigravity".into(),
            status: "running".into(),
        }]
    } else {
        Vec::new()
    };
    FakeBackend::with_secrets(&["anthropic", "openai"])
        .and_sandboxes(sandboxes)
        .with_exec_output_matching("codex", task_fixture::ok(task_fixture::CODEX_DONE))
        .with_exec_hook(move |sandbox, spec| {
            worker(sandbox, spec);
            reviewer(sandbox, spec);
        })
}

fn resume_task(f: &Fixture, backend: &FakeBackend, disk: sbxm::disk::Guard) -> anyhow::Result<()> {
    task_resume::run(
        &f.env.config_dir(),
        &task_resume::Options {
            repo_root: f.env.tmp.path().join("target-repo"),
            target: task_resume::Target::Issue(41),
            rounds: None,
            forget_ambiguous: false,
            should_fix: false,
            identity: None,
            disk,
        },
        backend,
        &FakeGitHub::default(),
        &Gone,
        &FakeHostRunner::default(),
        &mut Vec::new(),
        &mut Vec::new(),
    )
}

fn stage_of(f: &Fixture) -> Stage {
    let meta = record::task_dir(&f.env.base_dir(), "issue-41");
    record::read(&meta.join("task.json")).unwrap().stage
}

fn only_the_reviewer_was_made(backend: &FakeBackend) {
    let made: Vec<_> = backend.creates().iter().map(|c| c.name.clone()).collect();
    assert_eq!(made, ["sbxm-task-issue-41-review-codex"]);
}

#[test]
fn an_interrupted_review_with_no_fix_round_left_runs_only_its_reviewer() {
    let f = antigravity_task_with(Stage::Reviewing, Status::Running, 0, |_| {});
    let backend = supported_backend(&f, false);

    resume_task(&f, &backend, Default::default()).unwrap();

    only_the_reviewer_was_made(&backend);
    assert_eq!(stage_of(&f), Stage::Ready);
}

#[test]
fn a_clean_full_review_is_replayed_without_the_deferred_worker() {
    let f = antigravity_task_with(Stage::Reviewing, Status::Completed, 1, reviewed(0));
    let backend = supported_backend(&f, false);

    resume_task(&f, &backend, Default::default()).unwrap();

    nothing_changed(&backend);
    assert_eq!(stage_of(&f), Stage::Ready);
}

/// [`antigravity_task_with`] whose completed review repeats a must-fix finding, with 2 of 3 fix
/// rounds used; `tolerated` says whether an earlier repeat had its extra round (decision 325).
fn repeated_review_task(tolerated: bool) -> Fixture {
    antigravity_task_with(Stage::Reviewing, Status::Completed, 3, |task| {
        reviewed(1)(task);
        task.review.as_mut().unwrap().repeat = true;
        task.round = 2;
        task.repeat_tolerated = tolerated;
    })
}

#[test]
fn a_replayed_second_repeat_stops_ready_without_the_deferred_worker() {
    let f = repeated_review_task(true);
    let backend = supported_backend(&f, false);

    resume_task(&f, &backend, Default::default()).unwrap();

    nothing_changed(&backend);
    let meta = record::task_dir(&f.env.base_dir(), "issue-41");
    let task = record::read(&meta.join("task.json")).unwrap();
    assert_eq!(task.stage, Stage::Ready);
    assert_eq!(task.stopped, Some(record::Stopped::RepeatFinding));
}

#[test]
fn a_replayed_first_repeat_with_a_round_left_is_refused_before_the_slot() {
    let f = repeated_review_task(false);
    let backend = supported_backend(&f, false);

    let err = resume_task(&f, &backend, slot::full(&f.env, true)).unwrap_err();

    assert_eq!(
        format!("{err:#}"),
        format!("worker: the antigravity harness {HARNESSES}")
    );
    nothing_changed(&backend);
    assert_eq!(stage_of(&f), Stage::Reviewing);
}

#[test]
fn a_replayed_review_that_needs_a_fix_is_refused_before_the_slot() {
    let f = antigravity_task_with(Stage::Reviewing, Status::Completed, 1, reviewed(1));
    let backend = supported_backend(&f, false);

    let err = resume_task(&f, &backend, slot::full(&f.env, true)).unwrap_err();

    assert_eq!(
        format!("{err:#}"),
        format!("worker: the antigravity harness {HARNESSES}")
    );
    nothing_changed(&backend);
    assert_eq!(stage_of(&f), Stage::Reviewing);
}

/// The finished fix round is the last one, though not counted yet.
#[test]
fn a_resume_after_the_last_fix_round_reuses_the_listed_worker() {
    let f = antigravity_task_with(Stage::Fixing, Status::Completed, 1, |_| {});
    let backend = supported_backend(&f, true);

    resume_task(&f, &backend, Default::default()).unwrap();

    only_the_reviewer_was_made(&backend);
    assert_eq!(stage_of(&f), Stage::Ready);
}

#[test]
fn a_resume_that_would_remake_the_worker_for_passed_gates_is_refused_before_the_slot() {
    let f = antigravity_task_with(Stage::Gating, Status::Passed, 0, |_| {});
    // The gates passed for the branch as it is, so no review would run them again.
    let meta = record::task_dir(&f.env.base_dir(), "issue-41");
    let mut task = record::read(&meta.join("task.json")).unwrap();
    task.gate_run = Some(record::GateRun {
        commit: Some(common::git(
            &meta.join("repo.git"),
            &["rev-parse", &task.branch],
        )),
        sandbox: true,
        host: false,
    });
    record::write(&meta, &task).unwrap();
    let backend = supported_backend(&f, false);

    let err = resume_task(&f, &backend, slot::full(&f.env, true)).unwrap_err();

    assert_eq!(
        format!("{err:#}"),
        format!("worker: the antigravity harness {HARNESSES}")
    );
    nothing_changed(&backend);
}

#[test]
fn a_review_reuses_a_listed_worker_that_has_no_open_entry() {
    let f = antigravity_task_with(Stage::Working, Status::Completed, 0, |_| {});
    let backend = supported_backend(&f, true);
    let opts = task_review::Options {
        repo_root: f.env.tmp.path().join("target-repo"),
        target: task_review::Target::Issue(41),
        repo: Some("o/r".into()),
        base: None,
        clone_source: None,
        reviewer_harness: None,
        reviewer_model: None,
        reviewer_time_limit: None,
        time_limit: None,
        profile: None,
        resolved_spec_id: None,
        force: false,
        disk: Default::default(),
        location: None,
        identity: None,
    };

    task_review::run(
        &f.env.config_dir(),
        &opts,
        &backend,
        &FakeGitHub::default(),
        &Gone,
        &FakeHostRunner::default(),
        &mut Vec::new(),
        &mut Vec::new(),
    )
    .unwrap();

    only_the_reviewer_was_made(&backend);
}

#[test]
fn gates_reuse_a_listed_worker_that_has_no_open_entry() {
    let f = antigravity_task_with(Stage::Working, Status::Completed, 0, |_| {});
    let backend = supported_backend(&f, true);
    let opts = task_gates::Options {
        repo_root: f.env.tmp.path().join("target-repo"),
        issue: 41,
        tiers: Tiers {
            sandbox: true,
            host: true,
        },
        dry_run: false,
        identity: None,
        disk: Default::default(),
    };

    task_gates::run(
        &f.env.config_dir(),
        &opts,
        &backend,
        &Gone,
        &FakeHostRunner::default(),
        &mut Vec::new(),
    )
    .unwrap();

    assert!(backend.creates().is_empty(), "{:?}", backend.log());
}

// ---- Issue 759: a fix-round counter that can't advance is a diagnostic ----

/// A task at `fixing` with `round` fix rounds counted, of a budget of [`u32::MAX`].
fn task_at_fix_round(status: Status, round: u32) -> Fixture {
    antigravity_task_with(Stage::Fixing, status, u32::MAX, |task| task.round = round)
}

fn task_json(f: &Fixture) -> Vec<u8> {
    std::fs::read(record::task_dir(&f.env.base_dir(), "issue-41").join("task.json")).unwrap()
}

/// Resumes a task at the maximum count with the only slot taken, expecting the counter's
/// diagnostic and nothing done.
fn counter_refused(status: Status) {
    let f = task_at_fix_round(status, u32::MAX);
    let backend = supported_backend(&f, false);
    let before = task_json(&f);

    let err = resume_task(&f, &backend, slot::full(&f.env, true)).unwrap_err();

    assert_eq!(
        format!("{err:#}"),
        "task issue-41 has no fix round number left after 4294967295; remove the task with \
         `sbxm task rm --issue 41`"
    );
    nothing_changed(&backend);
    assert_eq!(task_json(&f), before);
}

#[test]
fn a_resume_of_a_completed_fix_at_the_maximum_round_is_refused_before_the_slot() {
    counter_refused(Status::Completed);
}

#[test]
fn a_resume_of_a_timed_out_fix_at_the_maximum_round_is_refused_before_the_slot() {
    counter_refused(Status::TimedOut);
}

/// A fix round run again is counted once it is over too.
#[test]
fn a_resume_of_an_unfinished_fix_at_the_maximum_round_is_refused_before_the_slot() {
    for status in [Status::Running, Status::Failed] {
        counter_refused(status);
    }
}

/// The counter reaches the maximum, so what is left to run out is the next review's number.
#[test]
fn a_fix_round_one_below_the_maximum_is_counted_once() {
    for status in [Status::Completed, Status::TimedOut] {
        let f = task_at_fix_round(status, u32::MAX - 1);
        let backend = supported_backend(&f, true);

        let err = resume_task(&f, &backend, Default::default()).unwrap_err();

        assert_eq!(
            format!("{err:#}"),
            "task issue-41 has no review round number left after 4294967295; remove the task \
             with `sbxm task rm`"
        );
    }
}

// ---- M-2: a deferred harness is refused before taking a slot ----

#[test]
fn an_antigravity_worker_on_an_issue_run_is_refused_before_taking_the_slot() {
    let f = task_fixture::fixture_with(
        "[sandbox]\nprofile = \"default\"\n\
         [gates]\nsandbox = [\"true\"]\n",
    );
    let backend = FakeBackend::with_secrets(&["anthropic", "openai"]);
    let github = run_issue_github();
    let mut opts = run_issue_options(&f, None);
    opts.worker_harness = Some(Harness::Antigravity);
    opts.disk = slot::full(&f.env, false);

    let err = task_run::run(
        &f.env.config_dir(),
        &opts,
        None,
        &backend,
        &github,
        &Probe,
        &FakeHostRunner::default(),
        &mut Vec::new(),
        &mut Vec::new(),
    )
    .unwrap_err();

    assert!(
        format!("{err:#}").contains(&format!("worker: the antigravity harness {HARNESSES}")),
        "{err:#}"
    );
    assert!(backend.creates().is_empty(), "{:?}", backend.log());
    assert!(slot::queue(&f.env).is_empty());
}

#[test]
fn an_antigravity_worker_on_a_spec_run_is_refused_before_taking_the_slot() {
    let f = task_fixture::fixture_with(
        "[sandbox]\nprofile = \"default\"\n\
         [gates]\nsandbox = [\"true\"]\n",
    );
    let spec = task_fixture::spec_file(&f, "Build a thing.\n");
    let backend = FakeBackend::with_secrets(&["anthropic", "openai"]);
    let github = FakeGitHub::default().with_default_branch("main");
    let mut opts = run_spec_options(&f, spec, None);
    opts.worker_harness = Some(Harness::Antigravity);
    opts.disk = slot::full(&f.env, false);

    let err = task_run::run_spec(
        &f.env.config_dir(),
        &opts,
        None,
        &backend,
        &github,
        &Probe,
        &FakeHostRunner::default(),
        &mut Vec::new(),
        &mut Vec::new(),
    )
    .unwrap_err();

    assert!(
        format!("{err:#}").contains(&format!("worker: the antigravity harness {HARNESSES}")),
        "{err:#}"
    );
    assert!(backend.creates().is_empty(), "{:?}", backend.log());
    assert!(slot::queue(&f.env).is_empty());
}

#[test]
fn an_antigravity_reviewer_on_a_standalone_spec_start_is_refused_before_taking_the_slot() {
    let f = task_fixture::fixture_with(
        "[sandbox]\nprofile = \"default\"\n\
         [gates]\nsandbox = [\"true\"]\n\
         [reviewer]\nharness = \"antigravity\"\n",
    );
    let spec = task_fixture::spec_file(&f, "Build a thing.\n");
    let backend = FakeBackend::with_secrets(&["anthropic", "openai"]);
    let github = FakeGitHub::default().with_default_branch("main");
    let opts = task_start::SpecOptions {
        repo_root: f.env.tmp.path().join("target-repo"),
        spec,
        worker_harness: None,
        worker_model: None,
        time_limit: None,
        reviewer_harness: None,
        reviewer_time_limit: None,
        profile: None,
        base: Some("main".into()),
        repo: Some("o/r".into()),
        clone_source: Some(task_fixture::source(&f)),
        identity: Some(f.identity.clone()),
        disk: slot::full(&f.env, false),
        location: None,
    };

    let err = task_start::run_spec(
        &f.env.config_dir(),
        &opts,
        &backend,
        &github,
        &Probe,
        &mut Vec::new(),
        &mut Vec::new(),
    )
    .unwrap_err();

    assert!(
        format!("{err:#}").contains(&format!("reviewer: the antigravity harness {HARNESSES}")),
        "{err:#}"
    );
    assert!(backend.creates().is_empty(), "{:?}", backend.log());
    assert!(slot::queue(&f.env).is_empty());
}
