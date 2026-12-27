//! Tests against the real `sbx`. Run both crates' with:
//! `SBXM_REAL_BASE_DIR=<existing dir, not on C: (decision 56)> cargo test --workspace --test real_sbx -- --ignored`
//! Needs a logged-in `sbx` with the `anthropic` secret stored.

#[path = "common/mod.rs"]
mod common;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use sbxm::backend::{SandboxBackend, SbxBackend};
use tempfile::TempDir;

/// Removes the sandbox, workspace and metadata even if the test fails.
struct Cleanup {
    sandbox: String,
    dirs: Vec<PathBuf>,
    /// Removed only if empty.
    shared_dirs: Vec<PathBuf>,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        // Usually already gone (the test removes it), so hide sbx's "not found".
        let _ = Command::new("sbx")
            .args(["rm", "-f", &self.sandbox])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        for dir in &self.dirs {
            let _ = std::fs::remove_dir_all(dir);
        }
        for dir in &self.shared_dirs {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

fn real_base_dir() -> PathBuf {
    let dir = std::env::var_os("SBXM_REAL_BASE_DIR")
        .expect("set SBXM_REAL_BASE_DIR to an existing dir, not on C: (decision 56)");
    PathBuf::from(dir)
}

// Issue 726: `task ready-check --judge` on a fixture issue, with the repo's `ready-check` profile.

#[test]
#[ignore = "needs a logged-in sbx, the anthropic secret and SBXM_REAL_BASE_DIR"]
fn ready_check_judge_against_real_sbx() {
    use lathe::commands::task_ready_check::{self, Judge};
    use lathe::github::fake::{FakeGitHub, GhCall};
    use lathe::github::{IssueText, ListedPr, PrFile, PrFiles, PrState};

    let base_dir = real_base_dir();
    let config_dir = TempDir::new().unwrap();
    let base = toml::Value::String(base_dir.to_str().unwrap().to_owned());
    let profiles = common::repo_root().to_owned().join("profiles");
    let profiles = toml::Value::String(profiles.to_str().unwrap().to_owned());
    std::fs::write(
        config_dir.path().join("config.toml"),
        format!("base_dir = {base}\nprofiles_dir = {profiles}\n\n[resources]\ncpus = 2\nmemory = \"2g\"\n"),
    )
    .unwrap();
    // An issue with an open point in its prose and no **Files:** line.
    let body = "**Size:** S: one function.\n\n\
                Make `src/project.rs` reject names longer than some limit; we could use 40 or 63, \
                maybe.\n\n**Depends on:** none\n\n## Acceptance criteria\n\n- [ ] Long names fail\n";
    let issue = lathe::github::Issue {
        number: 1,
        open: true,
        title: "Limit project names".into(),
        labels: vec!["size:S".into()],
        body: body.into(),
    };
    let gh = FakeGitHub::default()
        .with_default_branch("main")
        .with_issue_text(IssueText {
            number: 1,
            title: issue.title.clone(),
            state: "OPEN".into(),
            text: format!(
                "title:\t{}\nstate:\tOPEN\nlabels:\tsize:S\n--\n{body}",
                issue.title
            ),
        })
        .with_issue_label_names(1, &["size:S"])
        .with_issues(vec![issue])
        .with_repo_files(&[
            ("src/project.rs", ""),
            ("src/cli.rs", ""),
            ("README.md", ""),
        ])
        .with_listed_pr(
            "o/r",
            ListedPr {
                number: 2,
                url: String::new(),
                head_ref: "issue-2".into(),
                base_ref: "main".into(),
                is_cross_repository: false,
            },
            PrState::Open,
        )
        .with_pr_files(
            2,
            PrFiles {
                changed_files: 1,
                files: vec![PrFile {
                    filename: "src/cli.rs".into(),
                    previous_filename: None,
                }],
            },
        );
    let mut out = Vec::new();
    let mut warn = Vec::new();

    let code = task_ready_check::run_judged(
        &task_ready_check::Options {
            repo_root: std::env::temp_dir(),
            repo: Some("o/r".into()),
            issue: 1,
            json: false,
        },
        &Judge {
            config_dir: config_dir.path().to_owned(),
            guard: sbxm::disk::Guard::real(false),
            time_limit: lathe::task::ready_judge::TIME_LIMIT,
            write_files: true,
            yes: true,
        },
        &SbxBackend::LOCAL,
        &gh,
        &mut out,
        &mut warn,
    );

    let out = String::from_utf8(out).unwrap();
    let warn = String::from_utf8(warn).unwrap();
    println!("{out}{warn}");
    assert_eq!(code.unwrap(), 0, "{out}{warn}");
    assert!(out.contains("judge (claude, "), "{out}");
    assert!(out.contains("open_points:"), "{out}");
    let edited = gh.calls().into_iter().find_map(|c| match c {
        GhCall::IssueEdit(_, 1, body) => Some(body),
        _ => None,
    });
    let edited = edited.expect("the **Files:** line was written");
    assert!(edited.contains("**Files:** "), "{edited}");
    assert!(edited.contains("src/project.rs"), "{edited}");
    // Nothing of the run is left.
    let left: Vec<String> = SbxBackend::LOCAL
        .list()
        .unwrap()
        .into_iter()
        .map(|s| s.name)
        .filter(|n| n.starts_with("sbxm-ready-issue-1-"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
#[ignore = "needs a logged-in sbx and SBXM_REAL_BASE_DIR"]
fn run_against_real_sbx() {
    use lathe::commands::run;
    use sbxm::headless::RunStatus;

    // A base dir of its own, so the whole run vanishes with it.
    let base = real_base_dir().join(format!("sbxm-it-{}-run", std::process::id()));
    let _cleanup = Cleanup {
        sandbox: String::new(),
        dirs: vec![base.clone()],
        shared_dirs: vec![],
    };
    std::fs::create_dir_all(&base).unwrap();
    let config_dir = TempDir::new().unwrap();
    let base_toml = toml::Value::String(base.to_str().unwrap().to_owned());
    std::fs::write(
        config_dir.path().join("config.toml"),
        format!("base_dir = {base_toml}\n\n[resources]\ncpus = 2\nmemory = \"2g\"\n"),
    )
    .unwrap();
    let profile_dir = config_dir.path().join("profiles").join("default");
    std::fs::create_dir_all(&profile_dir).unwrap();
    std::fs::write(
        profile_dir.join("profile.toml"),
        "description = \"real run test\"\n\n[skills]\nstore = \"off\"\n",
    )
    .unwrap();
    let run_config = config_dir.path().join("run.toml");
    std::fs::write(
        &run_config,
        "[task]\nprompt = \"Reply with exactly: PONG\"\n\n[run]\ntimeout = \"3m\"\n\n\
         [[contestants]]\nharness = \"claude\"\nmodel = \"claude-haiku-4-5-20251001\"\n\n\
         [[contestants]]\nharness = \"codex\"\nmodel = \"gpt-5.6-luna\"\n",
    )
    .unwrap();

    let (mut out, mut warn) = (Vec::new(), Vec::new());
    let summary = run::run(
        config_dir.path(),
        &run_config,
        &Default::default(),
        &SbxBackend::LOCAL,
        &mut out,
        &mut warn,
    )
    .unwrap();
    println!(
        "{}{}",
        String::from_utf8_lossy(&out),
        String::from_utf8_lossy(&warn)
    );

    // Both contestants ran in their own sandbox and answered.
    assert_eq!(summary.outcomes.len(), 2);
    for outcome in &summary.outcomes {
        let result = outcome.result.as_ref().unwrap();
        assert_eq!(result.status, RunStatus::Completed, "{result:?}");
        assert!(result.answer.contains("PONG"), "{result:?}");
        assert!(outcome.remove_error.is_none(), "{outcome:?}");
        // The workspace stays after the sandbox is gone.
        assert!(outcome.workspace.is_dir());
    }
    // The results are on disk: run.json is complete, each pair has its files.
    let meta = base.join(".sbxm").join("runs").join(&summary.run_id);
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(meta.join("run.json")).unwrap()).unwrap();
    assert_eq!(record["run_id"], summary.run_id.as_str());
    assert!(record["completed_at"].is_string(), "{record}");
    assert!(record["sbx_version"].is_string(), "{record}");
    assert_eq!(record["harnesses"].as_array().unwrap().len(), 2);
    for i in 0..2 {
        let dir = meta.join(i.to_string()).join("0");
        let result: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("result.json")).unwrap())
                .unwrap();
        assert_eq!(result["status"], "completed", "{result}");
        assert!(
            std::fs::read_to_string(dir.join("answer.md"))
                .unwrap()
                .contains("PONG")
        );
        assert!(
            !std::fs::read_to_string(dir.join("transcript.jsonl"))
                .unwrap()
                .is_empty()
        );
        assert!(dir.join("diff.patch").is_file());
    }
    assert!(meta.join("run-config.toml").is_file());
    // No run sandbox is left behind.
    let ls = Command::new("sbx").args(["ls", "--json"]).output().unwrap();
    let ls = String::from_utf8_lossy(&ls.stdout).into_owned();
    assert!(
        !ls.contains(&format!("sbxm-run-{}", summary.run_id)),
        "{ls}"
    );
}

#[test]
#[ignore = "needs a logged-in sbx and SBXM_REAL_BASE_DIR"]
fn run_diffs_against_real_sbx() {
    use lathe::commands::run;
    use sbxm::headless::RunStatus;

    let base = real_base_dir().join(format!("sbxm-it-{}-diff", std::process::id()));
    let _cleanup = Cleanup {
        sandbox: String::new(),
        dirs: vec![base.clone()],
        shared_dirs: vec![],
    };
    std::fs::create_dir_all(&base).unwrap();
    let config_dir = TempDir::new().unwrap();
    let base_toml = toml::Value::String(base.to_str().unwrap().to_owned());
    std::fs::write(
        config_dir.path().join("config.toml"),
        format!("base_dir = {base_toml}\n\n[resources]\ncpus = 2\nmemory = \"2g\"\n"),
    )
    .unwrap();
    let profile_dir = config_dir.path().join("profiles").join("default");
    std::fs::create_dir_all(&profile_dir).unwrap();
    std::fs::write(
        profile_dir.join("profile.toml"),
        "description = \"real diff test\"\n\n[skills]\nstore = \"off\"\n",
    )
    .unwrap();
    // A seed with history and a remote, to check it arrives as one clean commit.
    let seed = config_dir.path().join("seed");
    std::fs::create_dir_all(&seed).unwrap();
    std::fs::write(seed.join("a.txt"), "alpha\n").unwrap();
    let seed_git = |args: &[&str]| {
        let ok = Command::new("git")
            .current_dir(&seed)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    };
    seed_git(&["init", "-q"]);
    seed_git(&["add", "-A"]);
    seed_git(&["commit", "-q", "-m", "old history"]);
    seed_git(&["remote", "add", "origin", "https://example.com/private.git"]);

    let contestants = "[[contestants]]\nharness = \"claude\"\nmodel = \"claude-haiku-4-5-20251001\"\n\n\
                       [[contestants]]\nharness = \"codex\"\nmodel = \"gpt-5.6-luna\"\n";
    let go = |name: &str, task: &str| {
        let run_config = config_dir.path().join(name);
        std::fs::write(
            &run_config,
            format!("{task}\n[run]\ntimeout = \"4m\"\n\n{contestants}"),
        )
        .unwrap();
        let (mut out, mut warn) = (Vec::new(), Vec::new());
        let summary = run::run(
            config_dir.path(),
            &run_config,
            &Default::default(),
            &SbxBackend::LOCAL,
            &mut out,
            &mut warn,
        )
        .unwrap();
        println!(
            "{}{}",
            String::from_utf8_lossy(&out),
            String::from_utf8_lossy(&warn)
        );
        summary
    };

    // Seeded: each agent edits the seed's file and adds one.
    let toml_seed = toml::Value::String(seed.to_str().unwrap().to_owned());
    let seeded = go(
        "seeded.toml",
        &format!(
            "[task]\nprompt = \"Append the line 'edited by agent' to a.txt, and create hello.txt containing the word hi. Do not use git.\"\nseed = {toml_seed}\n"
        ),
    );
    for outcome in &seeded.outcomes {
        let result = outcome.result.as_ref().unwrap();
        assert_eq!(result.status, RunStatus::Completed, "{result:?}");
        let patch = &outcome.diff.as_ref().unwrap().as_ref().unwrap().patch;
        assert!(
            patch.contains("diff --git a/a.txt b/a.txt") && patch.contains("+edited by agent"),
            "{patch}"
        );
        assert!(
            patch.contains("diff --git a/hello.txt b/hello.txt"),
            "{patch}"
        );
        assert!(!patch.contains(".git/"), "{patch}");
        // One commit, no remote, in the workspace the agent had.
        let git_out = |args: &[&str]| {
            let out = Command::new("git")
                .current_dir(&outcome.workspace)
                .args(args)
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        assert_eq!(git_out(&["remote"]), "");
    }

    // Unseeded: a plain folder, every new file in the diff, no `.git/` paths.
    let unseeded = go(
        "unseeded.toml",
        "[task]\nprompt = \"Create a file hello.txt containing the word hi. Do not use git.\"\n",
    );
    for outcome in &unseeded.outcomes {
        assert_eq!(
            outcome.result.as_ref().unwrap().status,
            RunStatus::Completed,
            "{outcome:?}"
        );
        let patch = &outcome.diff.as_ref().unwrap().as_ref().unwrap().patch;
        assert!(
            patch.contains("diff --git a/hello.txt b/hello.txt") && patch.contains("+hi"),
            "{patch}"
        );
        assert!(!outcome.workspace.join(".git").exists());
    }
    let ls = Command::new("sbx").args(["ls", "--json"]).output().unwrap();
    let ls = String::from_utf8_lossy(&ls.stdout).into_owned();
    assert!(!ls.contains("sbxm-run-"), "{ls}");
}

#[test]
#[ignore = "needs a logged-in sbx and SBXM_REAL_BASE_DIR"]
fn run_checks_against_real_sbx() {
    use lathe::commands::run;
    use sbxm::headless::RunStatus;

    let base = real_base_dir().join(format!("sbxm-it-{}-checks", std::process::id()));
    let _cleanup = Cleanup {
        sandbox: String::new(),
        dirs: vec![base.clone()],
        shared_dirs: vec![],
    };
    std::fs::create_dir_all(&base).unwrap();
    let config_dir = TempDir::new().unwrap();
    let base_toml = toml::Value::String(base.to_str().unwrap().to_owned());
    std::fs::write(
        config_dir.path().join("config.toml"),
        format!("base_dir = {base_toml}\n\n[resources]\ncpus = 2\nmemory = \"2g\"\n"),
    )
    .unwrap();
    let profile_dir = config_dir.path().join("profiles").join("default");
    std::fs::create_dir_all(&profile_dir).unwrap();
    std::fs::write(
        profile_dir.join("profile.toml"),
        "description = \"real checks test\"\n\n[skills]\nstore = \"off\"\n",
    )
    .unwrap();
    let seed = config_dir.path().join("seed");
    std::fs::create_dir_all(&seed).unwrap();
    std::fs::write(seed.join("a.txt"), "alpha\n").unwrap();
    let seed_toml = toml::Value::String(seed.to_str().unwrap().to_owned());
    let run_config = config_dir.path().join("run.toml");
    std::fs::write(
        &run_config,
        format!(
            "[task]\nprompt = \"Create a file hello.txt containing the word hi. Do not use git.\"\nseed = {seed_toml}\n\n\
             [run]\ntimeout = \"4m\"\n\n\
             [[contestants]]\nharness = \"claude\"\nmodel = \"claude-haiku-4-5-20251001\"\n\n\
             [[contestants]]\nharness = \"codex\"\nmodel = \"gpt-5.6-luna\"\n\n\
             [[eval.checks]]\nid = \"has-hello\"\ncommand = \"test -f hello.txt && grep -q hi hello.txt\"\n\n\
             [[eval.checks]]\nid = \"seed-intact\"\ncommand = \"test -f a.txt\"\n\n\
             [[eval.checks]]\nid = \"deliberate-fail\"\ncommand = \"echo nope >&2; test -f does-not-exist.txt\"\n\n\
             [[eval.checks]]\nid = \"slow\"\ncommand = \"sleep 120\"\ntimeout = \"3s\"\n"
        ),
    )
    .unwrap();

    let (mut out, mut warn) = (Vec::new(), Vec::new());
    let summary = run::run(
        config_dir.path(),
        &run_config,
        &Default::default(),
        &SbxBackend::LOCAL,
        &mut out,
        &mut warn,
    )
    .unwrap();
    println!(
        "{}{}",
        String::from_utf8_lossy(&out),
        String::from_utf8_lossy(&warn)
    );

    let meta = base.join(".sbxm").join("runs").join(&summary.run_id);
    for outcome in &summary.outcomes {
        let result = outcome.result.as_ref().unwrap();
        assert_eq!(result.status, RunStatus::Completed, "{result:?}");
        // The checks ran in the sandbox and were judged by exit code.
        let verdicts: Vec<(&str, bool, bool)> = outcome
            .checks
            .iter()
            .map(|c| (c.id.as_str(), c.passed, c.timed_out))
            .collect();
        assert_eq!(
            verdicts,
            [
                ("has-hello", true, false),
                ("seed-intact", true, false),
                ("deliberate-fail", false, false),
                ("slow", false, true)
            ],
            "{:?}",
            outcome.checks
        );
        assert!(outcome.checks[2].output_tail.contains("nope"));
        // Saved next to the pair's other results, and the run finished normally.
        let evals: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(
                meta.join(outcome.contestant.to_string())
                    .join("0")
                    .join("evals.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(evals["checks"].as_array().unwrap().len(), 4);
        // The checks' side effects stay out of the diff.
        let patch = &outcome.diff.as_ref().unwrap().as_ref().unwrap().patch;
        assert!(patch.contains("hello.txt"), "{patch}");
    }
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(meta.join("run.json")).unwrap()).unwrap();
    assert!(record["completed_at"].is_string());
    let ls = Command::new("sbx").args(["ls", "--json"]).output().unwrap();
    let ls = String::from_utf8_lossy(&ls.stdout).into_owned();
    assert!(!ls.contains("sbxm-run-"), "{ls}");
}

#[test]
#[ignore = "needs a logged-in sbx and SBXM_REAL_BASE_DIR"]
fn run_judge_against_real_sbx() {
    use lathe::commands::{run, run_show};
    use sbxm::headless::RunStatus;

    let base = real_base_dir().join(format!("sbxm-it-{}-judge", std::process::id()));
    let _cleanup = Cleanup {
        sandbox: String::new(),
        dirs: vec![base.clone()],
        shared_dirs: vec![],
    };
    std::fs::create_dir_all(&base).unwrap();
    let config_dir = TempDir::new().unwrap();
    let base_toml = toml::Value::String(base.to_str().unwrap().to_owned());
    std::fs::write(
        config_dir.path().join("config.toml"),
        format!("base_dir = {base_toml}\n\n[resources]\ncpus = 2\nmemory = \"2g\"\n"),
    )
    .unwrap();
    let profile_dir = config_dir.path().join("profiles").join("default");
    std::fs::create_dir_all(&profile_dir).unwrap();
    std::fs::write(
        profile_dir.join("profile.toml"),
        "description = \"real judge test\"\n\n[skills]\nstore = \"off\"\n",
    )
    .unwrap();
    let run_config = config_dir.path().join("run.toml");
    std::fs::write(
        &run_config,
        "[task]\nprompt = \"In one sentence, explain what a mutex is. Reply with just that sentence.\"\n\n\
         [run]\ntimeout = \"4m\"\n\n\
         [[contestants]]\nharness = \"claude\"\nmodel = \"claude-haiku-4-5-20251001\"\n\n\
         [[contestants]]\nharness = \"codex\"\nmodel = \"gpt-5.6-luna\"\n\n\
         [[eval.rubric]]\nid = \"correct\"\nkind = \"pass_fail\"\nweight = 1.0\nnotes = \"Says a mutex gives one thread at a time exclusive access\"\n\n\
         [[eval.rubric]]\nid = \"clarity\"\nkind = \"scale\"\nlevels = [\"poor\", \"fair\", \"good\"]\nweight = 0.5\n\n\
         [eval.judge]\nharness = \"claude\"\nmodel = \"claude-haiku-4-5-20251001\"\n",
    )
    .unwrap();

    let (mut out, mut warn) = (Vec::new(), Vec::new());
    let summary = run::run(
        config_dir.path(),
        &run_config,
        &Default::default(),
        &SbxBackend::LOCAL,
        &mut out,
        &mut warn,
    )
    .unwrap();
    let (out, warn) = (
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&warn).into_owned(),
    );
    println!("{out}{warn}");

    for outcome in &summary.outcomes {
        assert_eq!(
            outcome.result.as_ref().unwrap().status,
            RunStatus::Completed,
            "{outcome:?}"
        );
    }
    // The judge ran in its own sandbox, once, and scored both contestants.
    assert!(
        out.contains("Judge claude (claude-haiku-4-5-20251001): repeat 1/1 scored 2 contestants"),
        "{out}"
    );
    let meta = base.join(".sbxm").join("runs").join(&summary.run_id);
    let read = |path: std::path::PathBuf| -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    };
    let record = read(meta.join("judge").join("0").join("judge.json"));
    assert_eq!(record["status"], "ok", "{record}");
    let mut labels: Vec<String> = record["labels"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    labels.sort();
    assert_eq!(labels, ["A", "B"]);
    assert!(
        !std::fs::read_to_string(meta.join("judge").join("0").join("reply.txt"))
            .unwrap()
            .is_empty()
    );
    for contestant in 0..2 {
        let evals = read(
            meta.join(contestant.to_string())
                .join("0")
                .join("evals.json"),
        );
        let judge = &evals["judge"];
        assert_eq!(judge["status"], "ok", "{judge}");
        assert_eq!(judge["unscored"], serde_json::json!([]), "{judge}");
        assert!(
            judge["criteria"]["correct"]["value"].is_boolean(),
            "{judge}"
        );
        let clarity = judge["criteria"]["clarity"]["value"].as_str().unwrap();
        assert!(["poor", "fair", "good"].contains(&clarity), "{judge}");
        let score = judge["criteria"]["clarity"]["score"].as_f64().unwrap();
        assert!((0.0..=1.0).contains(&score));
    }
    // `run show` reveals which contestant was which candidate.
    let shown = run_show::render(
        config_dir.path(),
        &summary.run_id,
        &run_show::Options { full_diff: false },
    )
    .unwrap();
    assert!(
        shown.contains("Judge claude (claude-haiku-4-5-20251001) (candidate A):")
            && shown.contains("Judge claude (claude-haiku-4-5-20251001) (candidate B):"),
        "{shown}"
    );
    // The claude judge shares a provider with a claude contestant: warned, not refused.
    assert!(
        warn.contains("the judge (claude) uses the same provider (anthropic)"),
        "{warn}"
    );
    let ls = Command::new("sbx").args(["ls", "--json"]).output().unwrap();
    let ls = String::from_utf8_lossy(&ls.stdout).into_owned();
    assert!(!ls.contains("sbxm-run-"), "{ls}");
}

#[test]
#[ignore = "needs a logged-in sbx and SBXM_REAL_BASE_DIR"]
fn run_profiles_against_real_sbx() {
    use lathe::commands::run;
    use sbxm::headless::RunStatus;

    let base = real_base_dir().join(format!("sbxm-it-{}-profiles", std::process::id()));
    let _cleanup = Cleanup {
        sandbox: String::new(),
        dirs: vec![base.clone()],
        shared_dirs: vec![],
    };
    std::fs::create_dir_all(&base).unwrap();
    let config_dir = TempDir::new().unwrap();
    let base_toml = toml::Value::String(base.to_str().unwrap().to_owned());
    std::fs::write(
        config_dir.path().join("config.toml"),
        format!("base_dir = {base_toml}\n\n[resources]\ncpus = 2\nmemory = \"2g\"\n"),
    )
    .unwrap();
    // Two profiles that differ in a visible setting: an environment variable.
    for (name, who) in [
        ("default", "from-the-default-profile"),
        ("strict", "from-the-strict-profile"),
    ] {
        let dir = config_dir.path().join("profiles").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("profile.toml"),
            format!("description = \"real profiles test\"\n\n[env]\nWHO = \"{who}\"\n\n[skills]\nstore = \"off\"\n"),
        )
        .unwrap();
    }
    let run_config = config_dir.path().join("run.toml");
    std::fs::write(
        &run_config,
        "[task]\nprompt = \"Run `printenv WHO` in the shell and reply with exactly its output and nothing else.\"\n\n\
         [run]\ntimeout = \"4m\"\n\n\
         [[contestants]]\nharness = \"claude\"\nmodel = \"claude-haiku-4-5-20251001\"\n\n\
         [[contestants]]\nharness = \"claude\"\nmodel = \"claude-haiku-4-5-20251001\"\nprofile = \"strict\"\n",
    )
    .unwrap();

    let (mut out, mut warn) = (Vec::new(), Vec::new());
    let summary = run::run(
        config_dir.path(),
        &run_config,
        &Default::default(),
        &SbxBackend::LOCAL,
        &mut out,
        &mut warn,
    )
    .unwrap();
    println!(
        "{}{}",
        String::from_utf8_lossy(&out),
        String::from_utf8_lossy(&warn)
    );

    // Each contestant's sandbox got its own profile's environment.
    let answers: Vec<String> = summary
        .outcomes
        .iter()
        .map(|o| {
            let result = o.result.as_ref().unwrap();
            assert_eq!(result.status, RunStatus::Completed, "{result:?}");
            result.answer.clone()
        })
        .collect();
    assert!(
        answers[0].contains("from-the-default-profile"),
        "{answers:?}"
    );
    assert!(
        answers[1].contains("from-the-strict-profile"),
        "{answers:?}"
    );
    // And the run recorded which profile each pair used.
    let meta = base.join(".sbxm").join("runs").join(&summary.run_id);
    let read = |path: std::path::PathBuf| -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    };
    let record = read(meta.join("run.json"));
    assert_eq!(record["contestants"][0]["profile"], "default");
    assert_eq!(record["contestants"][1]["profile"], "strict");
    assert_eq!(record["harnesses"].as_array().unwrap().len(), 2);
    assert_eq!(
        read(meta.join("1").join("0").join("result.json"))["profile"],
        "strict"
    );
    let ls = Command::new("sbx").args(["ls", "--json"]).output().unwrap();
    assert!(!String::from_utf8_lossy(&ls.stdout).contains("sbxm-run-"));
}

#[test]
#[ignore = "needs a logged-in sbx and SBXM_REAL_BASE_DIR"]
fn run_kits_validate_against_real_sbx() {
    use lathe::run::config::RunConfig;
    use lathe::run::kits;

    let base_dir = real_base_dir();
    let run_dir = base_dir.join(format!("sbxm-it-{}-runkits", std::process::id()));
    let _cleanup = Cleanup {
        sandbox: String::new(),
        dirs: vec![run_dir.clone()],
        shared_dirs: vec![],
    };
    let config_dir = TempDir::new().unwrap();
    let base = toml::Value::String(base_dir.to_str().unwrap().to_owned());
    std::fs::write(
        config_dir.path().join("config.toml"),
        format!("base_dir = {base}\n\n[resources]\ncpus = 2\nmemory = \"2g\"\n"),
    )
    .unwrap();
    let profile_dir = config_dir.path().join("profiles").join("default");
    std::fs::create_dir_all(&profile_dir).unwrap();
    std::fs::write(
        profile_dir.join("profile.toml"),
        "[network]\nallow = [\"example.org\"]\n\n[env]\nREAL_TEST = \"run-kit\"\n\n[instructions]\nmandatory = \"mandatory.md\"\n",
    )
    .unwrap();
    std::fs::write(profile_dir.join("mandatory.md"), "Real test canary.\n").unwrap();
    // Contestants: Claude and Codex; the judge is Antigravity, a harness no contestant uses.
    let run_config = config_dir.path().join("run.toml");
    std::fs::write(
        &run_config,
        "[task]\nprompt = \"p\"\n\n[run]\ncpus = 1\nmemory = \"1g\"\n\n\
         [[contestants]]\nharness = \"claude\"\nmodel = \"m\"\n\n\
         [[contestants]]\nharness = \"codex\"\nmodel = \"m\"\n\n\
         [[eval.rubric]]\nid = \"a\"\nkind = \"pass_fail\"\nweight = 1.0\n\n\
         [eval.judge]\nharness = \"antigravity\"\nmodel = \"m\"\n",
    )
    .unwrap();
    let run_config = RunConfig::load(&run_config).unwrap();

    let before = Command::new("sbx")
        .args(["ls", "--json"])
        .output()
        .unwrap()
        .stdout;
    let run = kits::build(
        config_dir.path(),
        &run_config,
        &run_dir.join("kits"),
        &SbxBackend::LOCAL,
    )
    .unwrap();

    // `sbx kit validate` accepted a common and a harness mixin for each of the three harnesses.
    assert_eq!(run.harnesses.len(), 3);
    for kit in &run.harnesses {
        assert_eq!(kit.dirs.len(), 2);
        assert!(kit.dirs.iter().all(|d| d.join("kit.yaml").is_file()));
    }
    assert_eq!(
        (run.resources.cpus, run.resources.memory.as_str()),
        (1, "1g")
    );
    // Validation only: no sandbox was created.
    let after = Command::new("sbx")
        .args(["ls", "--json"])
        .output()
        .unwrap()
        .stdout;
    assert_eq!(before, after);
}

/// A scratch world for `sbxm task` tests against a real `sbx`: a base dir on E:, a config with an
/// empty profile, a local bare repo standing in for GitHub, a target repo holding
/// `sbxm-task.toml` (and `files`), and a scripted GitHub with one open issue, #41. Everything is
/// removed when the test ends, sandboxes included.
struct RealTask {
    base_dir: PathBuf,
    config_dir: lathe::settings::Dirs,
    target: PathBuf,
    origin: PathBuf,
    github: lathe::github::fake::FakeGitHub,
    _tmp: TempDir,
    _cleanups: Vec<Cleanup>,
}

fn real_git(dir: &std::path::Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn real_task_world(
    tag: &str,
    task_toml: &str,
    files: &[(&str, &str)],
    sandboxes: &[&str],
) -> RealTask {
    use lathe::github::fake::FakeGitHub;
    use lathe::github::{Issue, IssueText};

    let base_dir = real_base_dir().join(format!("sbxm-it-{}-{tag}", std::process::id()));
    let mut cleanups = vec![Cleanup {
        sandbox: String::new(),
        dirs: vec![base_dir.clone()],
        shared_dirs: vec![],
    }];
    cleanups.extend(sandboxes.iter().map(|name| Cleanup {
        sandbox: (*name).to_owned(),
        dirs: vec![],
        shared_dirs: vec![],
    }));
    std::fs::create_dir_all(&base_dir).unwrap();
    let tmp = TempDir::new().unwrap();

    // The config: base dir on E:, an empty profile.
    let config_dir = tmp.path().join("config");
    std::fs::create_dir_all(config_dir.join("profiles").join("default")).unwrap();
    let base = toml::Value::String(base_dir.to_str().unwrap().to_owned());
    let profiles = toml::Value::String(config_dir.join("profiles").to_str().unwrap().to_owned());
    std::fs::write(
        config_dir.join("config.toml"),
        format!(
            "base_dir = {base}\nprofiles_dir = {profiles}\ndefault_profile = \"default\"\n\n\
             [resources]\ncpus = 2\nmemory = \"2g\"\n"
        ),
    )
    .unwrap();
    std::fs::write(
        config_dir
            .join("profiles")
            .join("default")
            .join("profile.toml"),
        "description = \"real task test\"\n",
    )
    .unwrap();

    // GitHub's stand-in, and the target repo's config.
    let origin = tmp.path().join("origin.git");
    let seed = tmp.path().join("seed");
    std::fs::create_dir_all(&origin).unwrap();
    std::fs::create_dir_all(&seed).unwrap();
    real_git(&origin, &["init", "--bare", "-b", "main"]);
    real_git(&seed, &["init", "-b", "main"]);
    std::fs::write(seed.join("README.md"), "hello\n").unwrap();
    real_git(&seed, &["add", "-A"]);
    real_git(&seed, &["commit", "-m", "first"]);
    real_git(&seed, &["push", origin.to_str().unwrap(), "main"]);
    let target = tmp.path().join("target");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("sbxm-task.toml"), task_toml).unwrap();
    for (name, text) in files {
        std::fs::write(target.join(name), text).unwrap();
    }
    let github = FakeGitHub::default()
        .with_default_branch("main")
        .with_open_issues(vec![Issue {
            number: 41,
            open: true,
            title: "Add hello.txt".into(),
            labels: vec![],
            body: String::new(),
        }])
        .with_issue_text(IssueText {
            number: 41,
            title: "Add hello.txt".into(),
            state: "OPEN".into(),
            text: "title:\tAdd hello.txt\nstate:\tOPEN\n--\nAdd a hello.txt file that contains the word hi.\n".into(),
        });
    RealTask {
        base_dir,
        config_dir: {
            // Lathe's own config, empty: every key is optional (issue 812).
            let lathe = config_dir.join("lathe");
            std::fs::create_dir_all(&lathe).unwrap();
            std::fs::write(lathe.join("config.toml"), "").unwrap();
            lathe::settings::Dirs {
                sbxm: config_dir,
                lathe,
            }
        },
        target,
        origin,
        github,
        _tmp: tmp,
        _cleanups: cleanups,
    }
}

const REAL_WORKER_PROMPT: &str = "This is issue #{{number}}, branch {{branch}}. Do exactly this and nothing else:\n\
     1. Create a file hello.txt containing the word hi.\n\
     2. Run: git add hello.txt && git commit -m \"Add hello.txt. Fixes #{{number}}\"\n\
     3. Write .sbxm-task/result.md saying: hello.txt added.\n\
     4. Stop.\n";

/// Runs `sbxm task start --issue 41` for the world with a small real Claude worker.
fn real_task_start(world: &RealTask) {
    use lathe::commands::task_start::{self, Options};
    use lathe::task::record::SystemProbe;
    use lathe::task::repo::Identity;

    let (mut out, mut warn) = (Vec::new(), Vec::new());
    let result = task_start::run(
        &world.config_dir,
        &Options {
            repo_root: world.target.clone(),
            issues: vec![41],
            workers: None,
            worker_harness: None,
            worker_model: Some("claude-haiku-4-5-20251001".into()),
            time_limit: Some("5m".into()),
            reviewer_harness: None,
            reviewer_time_limit: None,
            profile: None,
            base: None,
            repo: Some("o/r".into()),
            clone_source: Some(world.origin.to_str().unwrap().to_owned()),
            identity: Some(Identity {
                name: "Dev".into(),
                email: "dev@example.com".into(),
            }),
            disk: Default::default(),
            location: None,
        },
        &SbxBackend::LOCAL,
        &world.github,
        &SystemProbe,
        &mut out,
        &mut warn,
    );
    println!(
        "{}\n{}",
        String::from_utf8_lossy(&out),
        String::from_utf8_lossy(&warn)
    );
    result.unwrap();
}

/// `sbxm task start` with a real sandbox and a real (small) Claude worker, against a local
/// bare repo standing in for GitHub and a scripted GitHub: the worker's commit is collected
/// into the host-owned repo and its (empty) gates pass. Spends a few cents of Anthropic credit.
#[test]
#[ignore = "needs a logged-in sbx, the anthropic secret and SBXM_REAL_BASE_DIR; spends API credit"]
fn task_start_against_real_sbx() {
    use lathe::task::record::{self, Stage, Status};
    use lathe::task::repo;

    let world = real_task_world(
        "task",
        "[sandbox]\nprofile = \"default\"\n\n[gates]\nsandbox = []\n\n[prompts]\nworker = \"worker.md\"\n",
        &[("worker.md", REAL_WORKER_PROMPT)],
        &["sbxm-task-issue-41-claude"],
    );

    real_task_start(&world);

    let meta = record::task_dir(&world.base_dir, "issue-41");
    let task = record::read(&meta.join("task.json")).unwrap();
    // The worker finished, and `start` gated it (there are no gates, so they pass).
    assert_eq!(
        (task.stage, task.status),
        (Stage::Gating, Status::Passed),
        "{task:?}"
    );
    let repo_git = meta.join("repo.git");
    assert!(repo::commits_ahead(&repo_git, "main", "issue-41").unwrap() >= 1);
    assert!(real_git(&repo_git, &["show", "issue-41:hello.txt"]).contains("hi"));
    assert!(meta.join("result.md").is_file(), "{task:?}");
    assert!(meta.join("transcripts").join("worker.jsonl").is_file());
    // The clone's files match what the sandbox's git expects: no line-ending noise.
    assert!(
        !task.notes.iter().any(|n| n.contains("uncommitted")),
        "{:?}",
        task.notes
    );
}

/// The whole path of `sbxm task start` then `sbxm task review` with a real sandbox, a real
/// (small) Claude worker, a real sandbox gate and a real Codex reviewer: the reviewer follows
/// the embedded prompt, writes `review.md` with its count line, and its sandbox and clone are
/// gone afterwards. Spends a little Anthropic and OpenAI credit.
#[test]
#[ignore = "needs a logged-in sbx, the anthropic and openai secrets and SBXM_REAL_BASE_DIR; spends API credit"]
fn task_review_against_real_sbx() {
    use lathe::commands::task_review::{self, Options};
    use lathe::task::gates::ShellHostRunner;
    use lathe::task::record::{self, Stage, Status, SystemProbe};

    let world = real_task_world(
        "review",
        "[sandbox]\nprofile = \"default\"\n\n[gates]\nsandbox = [\"test -f hello.txt\"]\n\n\
         [reviewer]\nharness = \"codex\"\n\n[prompts]\nworker = \"worker.md\"\n",
        &[("worker.md", REAL_WORKER_PROMPT)],
        &[
            "sbxm-task-issue-41-claude",
            "sbxm-task-issue-41-review-codex",
        ],
    );
    real_task_start(&world);

    let (mut out, mut warn) = (Vec::new(), Vec::new());
    let result = task_review::run(
        &world.config_dir,
        &Options {
            repo_root: world.target.clone(),
            target: task_review::Target::Issue(41),
            repo: None,
            base: None,
            clone_source: None,
            reviewer_harness: None,
            reviewer_model: None,
            reviewer_time_limit: Some("10m".into()),
            time_limit: Some("5m".into()),
            profile: None,
            resolved_spec_id: None,
            force: false,
            disk: Default::default(),
            location: None,
            identity: None,
        },
        &SbxBackend::LOCAL,
        &world.github,
        &SystemProbe,
        &ShellHostRunner,
        &mut out,
        &mut warn,
    );
    println!(
        "{}\n{}",
        String::from_utf8_lossy(&out),
        String::from_utf8_lossy(&warn)
    );
    result.unwrap();

    let meta = record::task_dir(&world.base_dir, "issue-41");
    let task = record::read(&meta.join("task.json")).unwrap();
    assert_eq!(
        (task.stage, task.status),
        (Stage::Ready, Status::Ok),
        "{task:?}"
    );
    let review = std::fs::read_to_string(meta.join("review.md")).unwrap();
    println!("{review}");
    assert!(review.starts_with("Reviewer: codex ("), "{review}");
    assert!(review.contains("Must-fix findings: "), "{review}");
    assert!(meta.join("review-1.md").is_file());
    assert!(meta.join("transcripts").join("review-1.jsonl").is_file());
    // The reviewer's clone is gone, and so is its sandbox.
    assert!(
        !world
            .base_dir
            .join("tasks")
            .join("issue-41-review")
            .exists()
    );
    let listing = Command::new("sbx").args(["ls", "--json"]).output().unwrap();
    assert!(
        !String::from_utf8_lossy(&listing.stdout).contains("sbxm-task-issue-41-review-codex"),
        "the reviewer's sandbox is still there"
    );
}

/// Sandbox gates in a real sandbox: each command runs as `sh -c` in the workspace under the
/// in-sandbox timeout, a failure stops the tier, and a command that outlives its limit is killed
/// there (nothing left running).
#[test]
#[ignore = "needs a logged-in sbx and SBXM_REAL_BASE_DIR"]
fn task_sandbox_gates_against_real_sbx() {
    use std::time::Duration;

    use lathe::run::orchestrate::in_sandbox_path;
    use lathe::task::gates::run_sandbox_tier;
    use sbxm::backend::{CreateSpec, ExecSpec, SkillsStore, Stdin};

    let base_dir = real_base_dir();
    let name = format!("sbxm-it-{}-gates", std::process::id());
    let workspace = base_dir.join(&name);
    let _cleanup = Cleanup {
        sandbox: name.clone(),
        dirs: vec![workspace.clone()],
        shared_dirs: vec![],
    };
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("marker.txt"), "here\n").unwrap();
    SbxBackend::LOCAL
        .create(
            &CreateSpec {
                name: name.clone(),
                agent: "claude".into(),
                workspace: Some(workspace.clone()),
                cpus: 2,
                memory: "2g".into(),
                skills: SkillsStore::Off,
                kits: vec![],
                template: None,
                deny_network: Vec::new(),
                allow_network: Vec::new(),
                ttl: None,
            },
            None,
        )
        .unwrap();
    let dir = in_sandbox_path(&workspace);
    let cmds = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();

    // Runs in the workspace; a failing command (exit 3) stops the tier.
    let outcomes = run_sandbox_tier(
        &SbxBackend::LOCAL,
        &name,
        &dir,
        "after-worker",
        &cmds(&["test -f marker.txt && echo found", "exit 3", "echo never"]),
        Duration::from_secs(60),
    );
    assert_eq!(outcomes.len(), 2, "{outcomes:?}");
    assert!(
        outcomes[0].result.passed && outcomes[0].output_tail.contains("found"),
        "{outcomes:?}"
    );
    assert_eq!(
        (outcomes[1].result.exit, outcomes[1].result.passed),
        (Some(3), false)
    );

    // A command that outlives its limit is killed inside the sandbox.
    let outcomes = run_sandbox_tier(
        &SbxBackend::LOCAL,
        &name,
        &dir,
        "after-worker",
        &cmds(&["sleep 60"]),
        Duration::from_secs(3),
    );
    assert!(
        outcomes[0].timed_out && !outcomes[0].result.passed,
        "{outcomes:?}"
    );
    let left = SbxBackend::LOCAL
        .exec(
            &name,
            &ExecSpec {
                workdir: None,
                // The sandbox has its own keep-alive `sleep`, so look for the gate's command line.
                argv: vec!["pgrep".into(), "-f".into(), "sleep 60".into()],
                stdin: Stdin::Closed,
            },
        )
        .unwrap();
    assert_eq!(
        left.exit_code,
        Some(1),
        "the gate's sleep is still running: {left:?}"
    );
}

/// Spike S10 as a test (decision 161): a bundle an agent makes in its sandbox is verified and
/// fetched into the host-owned repo, with the sandbox's own `git` and no host git in the
/// workspace; `rewrite::rebuild` then rebuilds the delivered branch from the agent ref it landed
/// on (issue 244).
#[test]
#[ignore = "needs a logged-in sbx and SBXM_REAL_BASE_DIR"]
fn task_bundle_round_trip_against_real_sbx() {
    use lathe::run::orchestrate::in_sandbox_path;
    use lathe::task::repo::{self, BUNDLE_CAP, Identity};
    use lathe::task::rewrite;
    use sbxm::backend::{CreateSpec, ExecSpec, SkillsStore, Stdin};

    let base_dir = real_base_dir();
    let name = format!("sbxm-it-{}-bundle", std::process::id());
    let root = base_dir.join(&name);
    let _cleanup = Cleanup {
        sandbox: name.clone(),
        dirs: vec![root.clone()],
        shared_dirs: vec![],
    };
    let git = |dir: &std::path::Path, args: &[&str]| {
        let out = Command::new("git")
            .current_dir(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };

    // A local bare repo plays GitHub; the task repo and the agent's clone come from it.
    let origin = root.join("origin.git");
    let seed = root.join("seed");
    std::fs::create_dir_all(&origin).unwrap();
    std::fs::create_dir_all(&seed).unwrap();
    git(&origin, &["init", "--bare", "-b", "main"]);
    git(&seed, &["init", "-b", "main"]);
    std::fs::write(seed.join("README.md"), "hello\n").unwrap();
    git(&seed, &["add", "-A"]);
    git(&seed, &["commit", "-m", "first"]);
    git(&seed, &["push", origin.to_str().unwrap(), "main"]);
    let repo_git = root.join("task").join("repo.git");
    let workspace = root.join("task").join("workspace");
    repo::clone_bare(origin.to_str().unwrap(), &repo_git).unwrap();
    repo::create_branch(&repo_git, "issue-4", "main").unwrap();
    let identity = Identity {
        name: "Dev Person".into(),
        email: "dev@example.com".into(),
    };
    repo::clone_workspace(&repo_git, &workspace, "issue-4", &identity).unwrap();

    SbxBackend::LOCAL
        .create(
            &CreateSpec {
                name: name.clone(),
                agent: "claude".into(),
                workspace: Some(workspace.clone()),
                cpus: 2,
                memory: "2g".into(),
                skills: SkillsStore::Off,
                kits: vec![],
                template: None,
                deny_network: Vec::new(),
                allow_network: Vec::new(),
                ttl: None,
            },
            None,
        )
        .unwrap();

    // What the agent does, then the fixed bundle command (spec §6): all inside the sandbox.
    let sandbox_ws = in_sandbox_path(&workspace);
    let script = "echo agent > agent.txt && git add -A && git commit -q -m 'agent work' \
                  && mkdir -p .sbxm-task \
                  && git bundle create .sbxm-task/branch.bundle issue-4 ^origin/main";
    let out = SbxBackend::LOCAL
        .exec(
            &name,
            &ExecSpec {
                workdir: Some(sandbox_ws),
                argv: vec!["sh".into(), "-c".into(), script.into()],
                stdin: Stdin::Closed,
            },
        )
        .unwrap();
    assert_eq!(out.exit_code, Some(0), "sandbox git failed: {}", out.stderr);

    repo::fetch_bundle(&repo_git, &workspace, "issue-4", BUNDLE_CAP).unwrap();
    rewrite::rebuild(&repo_git, "refs/heads/main", "issue-4").unwrap();

    assert_eq!(
        repo::commits_ahead(&repo_git, "main", "issue-4").unwrap(),
        1
    );
}
