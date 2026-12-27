//! M2b slice 9, step 4: reviewing a pull request (spec §5.2 "PR"): the gates run on a clean
//! checkout of the PR's head (the sandbox tier inside the reviewer's own sandbox: a PR has no
//! worker), the reviewer runs once, there is no fix round, and the review is posted as a PR
//! comment. Nothing is posted unless the review is valid.

use crate::common;

use std::fs;

use common::task_fixture::{
    CODEX_DONE, Fixture, Probe, add_pr_head, ctx, ctx_with_host, fixture_with, issue_text, ok,
    play_reviews, source,
};
use lathe::commands::task_review::{Options, Target, run};
use lathe::github::fake::{FakeGitHub, GhCall};
use lathe::github::{PrInfo, PrState};
use lathe::task::gates::FakeHostRunner;
use lathe::task::pipeline::{self, PrReview, Prepared};
use lathe::task::record::{self, Stage, Status};
use lathe::task::review;
use sbxm::backend::{ExecOutput, FakeBackend};

const CLEAN: &str = "Must-fix findings: 0\n\nNothing found.\n";
const ONE: &str = "Must-fix findings: 1\n\n## Must fix\n\n### M-1 - pr.txt:1 is wrong.\n";

fn config(host_gates: &str) -> Fixture {
    fixture_with(&format!(
        "[sandbox]\nprofile = \"default\"\n\n[gates]\nsandbox = [\"cargo test\"]\nhost = [{host_gates}]\n\n\
         [reviewer]\nharness = \"codex\"\n"
    ))
}

fn pr() -> PrInfo {
    PrInfo {
        number: 7,
        head_ref: "feature-x".into(),
        head_oid: "0000000000000000000000000000000000000000".into(),
        is_cross_repository: false,
        head_repo: String::new(),
        state: PrState::Open,
        title: "Add the x feature".into(),
        body: "Adds x.\n\nFixes #4".into(),
        closing_issues: vec![4],
        base_moved: false,
    }
}

fn github() -> FakeGitHub {
    FakeGitHub::default()
        .with_pr(pr())
        .with_issue_text(issue_text(4))
}

fn backend(f: &Fixture, reviews: &[&str]) -> FakeBackend {
    FakeBackend::with_secrets(&["anthropic", "openai"])
        .with_exec_output_matching("codex", ok(CODEX_DONE))
        .with_exec_hook(play_reviews(
            &f.env.base_dir(),
            "pr-7",
            reviews.iter().map(|s| (*s).to_owned()).collect(),
        ))
}

fn meta(f: &Fixture) -> std::path::PathBuf {
    record::task_dir(&f.env.base_dir(), "pr-7")
}

fn saved(f: &Fixture) -> record::Record {
    record::read(&meta(f).join("task.json")).unwrap()
}

fn prepared(f: &Fixture, backend: &FakeBackend, github: &FakeGitHub) -> Prepared {
    add_pr_head(f, 7);
    let source = source(f);
    pipeline::prepare_pr(&ctx(f, &source, backend, github), &pr()).unwrap()
}

fn review_it(
    f: &Fixture,
    backend: &FakeBackend,
    github: &FakeGitHub,
    host: &FakeHostRunner,
    prepared: &mut Prepared,
) -> anyhow::Result<PrReview> {
    review_it_forced(f, backend, github, host, prepared, false)
}

fn review_it_forced(
    f: &Fixture,
    backend: &FakeBackend,
    github: &FakeGitHub,
    host: &FakeHostRunner,
    prepared: &mut Prepared,
    force: bool,
) -> anyhow::Result<PrReview> {
    let source = source(f);
    let context = ctx_with_host(f, &source, backend, github, host);
    pipeline::review_pr(&context.env(), github, prepared, force)
}

fn count(backend: &FakeBackend, needle: &str) -> usize {
    backend
        .execs()
        .iter()
        .filter(|(_, spec)| spec.argv.iter().any(|a| a.contains(needle)))
        .count()
}

fn options(f: &Fixture, number: u32) -> Options {
    Options {
        repo_root: f.env.tmp.path().join("target-repo"),
        target: Target::Pr(number),
        repo: Some("o/r".into()),
        base: Some("main".into()),
        clone_source: Some(source(f)),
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
    }
}

/// `commands::task_review::run`, not `pipeline::review_pr` directly: the printed round line and
/// risk warning are the command's own job, done after `review_pr` returns.
fn run_it(
    f: &Fixture,
    backend: &FakeBackend,
    github: &FakeGitHub,
) -> (anyhow::Result<()>, String, String) {
    let (mut out, mut warn) = (Vec::new(), Vec::new());
    let result = run_into(f, backend, github, &mut out, &mut warn);
    (
        result,
        String::from_utf8(out).unwrap(),
        String::from_utf8(warn).unwrap(),
    )
}

fn run_into(
    f: &Fixture,
    backend: &FakeBackend,
    github: &FakeGitHub,
    out: &mut dyn std::io::Write,
    warn: &mut dyn std::io::Write,
) -> anyhow::Result<()> {
    run(
        &f.env.config_dir(),
        &options(f, 7),
        backend,
        github,
        &Probe,
        &FakeHostRunner::default(),
        out,
        warn,
    )
}

// ---- The machine's sandbox slot (issue 504, decision 304) ----

fn run_with_disk(
    f: &Fixture,
    disk: sbxm::disk::Guard,
    backend: &FakeBackend,
    github: &FakeGitHub,
) -> (anyhow::Result<()>, String) {
    let mut warn = Vec::new();
    let result = run(
        &f.env.config_dir(),
        &Options {
            disk,
            ..options(f, 7)
        },
        backend,
        github,
        &Probe,
        &FakeHostRunner::default(),
        &mut Vec::new(),
        &mut warn,
    );
    (result, String::from_utf8(warn).unwrap())
}

#[test]
fn a_pr_review_with_no_free_slot_and_no_wait_refuses_creating_nothing() {
    let f = config("");
    let (backend, github) = (backend(&f, &[CLEAN]), github());

    let (result, _) = run_with_disk(&f, common::slot::full(&f.env, true), &backend, &github);

    let err = format!("{:#}", result.unwrap_err());
    assert!(err.starts_with(&common::slot::refusal()), "{err}");
    assert!(backend.creates().is_empty(), "{:?}", backend.log());
    assert!(!meta(&f).exists());
}

#[test]
fn a_pr_review_waits_for_the_slot_then_reviews_and_gives_it_back() {
    let f = config("");
    add_pr_head(&f, 7);
    let (backend, github) = (backend(&f, &[CLEAN]), github());

    let (result, warn) = run_with_disk(
        &f,
        common::slot::full_until_first_wait(&f.env),
        &backend,
        &github,
    );

    result.unwrap();
    let wait = format!(
        "waiting for a sandbox slot: held by {}\n",
        common::slot::HOLDER
    );
    assert!(warn.starts_with(&wait), "{warn}");
    assert_eq!(warn.matches("sandbox slot").count(), 1, "{warn}");
    assert_eq!(count(&backend, "codex"), 1);
    assert!(common::slot::holder(&f.env).is_none());
}

/// A `Write` that always fails, modeling output that can't be delivered (e.g. a closed pipe).
struct FailingWrite;

impl std::io::Write for FailingWrite {
    fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("output failed"))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_pr_review_runs_gates_then_the_reviewer_posts_the_review_and_ends_ready() {
    let f = config("");
    let (backend, github) = (backend(&f, &[CLEAN]), github());
    let mut prepared = prepared(&f, &backend, &github);

    let report = review_it(
        &f,
        &backend,
        &github,
        &FakeHostRunner::default(),
        &mut prepared,
    )
    .unwrap();

    assert_eq!(
        report.reviewed.as_ref().map(|r| (r.round, r.must_fix)),
        Some((1, 0))
    );
    assert!(report.gates_failed.is_none() && report.posted);
    let record = saved(&f);
    assert_eq!((record.stage, record.status), (Stage::Ready, Status::Ok));
    assert!(record.fix_rounds == 0 && record.round == 0 && record.worker.is_none());
    assert_eq!(
        record.reviewer.as_ref().unwrap().sandbox,
        "sbxm-task-pr-7-review-codex"
    );
    // The review is saved under the reviewer's name, and posted as a comment on the PR.
    let saved_review = fs::read_to_string(meta(&f).join("review.md")).unwrap();
    assert!(
        saved_review.starts_with("Reviewer: codex (default model)\n\n"),
        "{saved_review}"
    );
    let calls = github.calls();
    let comment = calls.iter().find_map(|c| match c {
        GhCall::PrComment(repo, number, body) => Some((repo.clone(), *number, body.clone())),
        _ => None,
    });
    let (repo, number, body) = comment.expect("a comment was posted");
    assert_eq!((repo.as_str(), number), ("o/r", 7));
    assert!(
        body.contains("Nothing found.") && body.contains("Reviewer: codex"),
        "{body}"
    );
    // Reviewer sandbox and clone are gone; no worker clone ever existed.
    assert!(
        backend
            .removes()
            .contains(&"sbxm-task-pr-7-review-codex".to_owned())
    );
    assert!(!f.env.base_dir().join("tasks").join("pr-7-review").exists());
    assert!(!f.env.base_dir().join("tasks").join("pr-7").exists());
}

// Issue 445, review M-1: a PR reviewer's lapsed harness sign-in names `task review --pr N` to go
// on, the way a PR task continues (decision 282(a)), never a `task resume --pr` the CLI rejects.

#[test]
fn a_pr_reviewers_lapsed_sign_in_names_task_review_pr_to_go_on() {
    let f = fixture_with(
        "[sandbox]\nprofile = \"default\"\n\n[gates]\nsandbox = [\"cargo test\"]\n\n\
         [reviewer]\nharness = \"claude\"\n",
    );
    add_pr_head(&f, 7);
    let event = serde_json::json!({
        "type": "result",
        "subtype": "success",
        "is_error": true,
        "result": "OAuth session expired and could not be refreshed",
        "session_id": "s-1",
    });
    let backend = FakeBackend::with_secrets(&["anthropic", "openai"]).with_exec_output_matching(
        "claude",
        ExecOutput {
            stdout: format!("{event}\n"),
            stderr: String::new(),
            exit_code: Some(1),
        },
    );

    let (result, _, _) = run_it(&f, &backend, &github());

    let e = result.unwrap_err();
    assert!(e.is::<pipeline::HarnessSignedOut>(), "{e:#}");
    let message = format!("{e:#}");
    assert!(
        message.contains("the reviewer's claude sign-in has lapsed"),
        "{message}"
    );
    assert!(
        message.contains("continue with `sbxm task review --pr 7`"),
        "{message}"
    );
    assert!(!message.contains("task resume"), "{message}");
}

#[test]
fn the_sandbox_gates_run_inside_the_reviewers_sandbox_before_the_reviewer_does() {
    let f = config("");
    let (backend, github) = (backend(&f, &[CLEAN]), github());
    let mut prepared = prepared(&f, &backend, &github);

    review_it(
        &f,
        &backend,
        &github,
        &FakeHostRunner::default(),
        &mut prepared,
    )
    .unwrap();

    let execs = backend.execs();
    let gate = execs
        .iter()
        .position(|(_, s)| s.argv.iter().any(|a| a.ends_with("cargo test")))
        .unwrap();
    let reviewer = execs
        .iter()
        .position(|(_, s)| s.argv.iter().any(|a| a == "codex"))
        .unwrap();
    assert!(gate < reviewer, "gates first: {execs:?}");
    assert_eq!(
        execs[gate].0, "sbxm-task-pr-7-review-codex",
        "a PR has no worker sandbox"
    );
    assert_eq!(
        execs[gate].1.workdir.as_deref(),
        Some(
            lathe::run::orchestrate::in_sandbox_path(
                &f.env.base_dir().join("tasks").join("pr-7-review")
            )
            .as_path()
        ),
        "on the reviewer's clone of the PR head"
    );
    assert_eq!(
        backend.creates().len(),
        1,
        "one sandbox only: the reviewer's"
    );
    assert_eq!(saved(&f).gates.len(), 1);
    assert_eq!(saved(&f).gates[0].phase, "pr");
}

#[test]
fn there_is_no_fix_round_even_with_must_fix_findings() {
    let f = config("");
    let (backend, github) = (backend(&f, &[ONE]), github());
    let mut prepared = prepared(&f, &backend, &github);

    let report = review_it(
        &f,
        &backend,
        &github,
        &FakeHostRunner::default(),
        &mut prepared,
    )
    .unwrap();

    assert_eq!(report.reviewed.unwrap().must_fix, 1);
    assert_eq!(count(&backend, "codex"), 1, "one review only");
    assert_eq!(count(&backend, "fix-prompt.md"), 0);
    let record = saved(&f);
    assert_eq!((record.stage, record.status), (Stage::Ready, Status::Ok));
    assert!(
        github.calls().iter().any(
            |c| matches!(c, GhCall::PrComment(_, 7, body) if body.contains("pr.txt:1 is wrong"))
        )
    );
}

#[test]
fn failing_gates_stop_the_review_nothing_is_posted_and_everything_is_removed() {
    let f = config("");
    let github = github();
    let ok_backend = backend(&f, &[CLEAN]);
    let mut prepared = prepared(&f, &ok_backend, &github);
    let red = FakeBackend::with_secrets(&["anthropic", "openai"]).with_exec_output_matching(
        "cargo test",
        ExecOutput {
            stdout: String::new(),
            stderr: "red\n".into(),
            exit_code: Some(101),
        },
    );

    let report = review_it(&f, &red, &github, &FakeHostRunner::default(), &mut prepared).unwrap();

    assert_eq!(report.gates_failed.as_ref().unwrap().command, "cargo test");
    assert!(report.reviewed.is_none() && !report.posted);
    assert_eq!(count(&red, "codex"), 0, "the reviewer never ran");
    assert!(
        !github
            .calls()
            .iter()
            .any(|c| matches!(c, GhCall::PrComment(..)))
    );
    let record = saved(&f);
    assert_eq!(
        (record.stage, record.status),
        (Stage::Gating, Status::GatesFailed)
    );
    assert!(
        red.removes()
            .contains(&"sbxm-task-pr-7-review-codex".to_owned())
    );
    assert!(!f.env.base_dir().join("tasks").join("pr-7-review").exists());
    assert!(
        fs::read_to_string(meta(&f).join("gates.log"))
            .unwrap()
            .contains("cargo test")
    );
}

#[test]
fn host_gates_run_on_a_clean_checkout_of_the_prs_head_and_only_after_the_sandbox_tier() {
    let f = config("\"cargo build\"");
    let github = github();
    let backend = backend(&f, &[CLEAN]);
    let mut prepared = prepared(&f, &backend, &github);
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_in_hook = std::sync::Arc::clone(&seen);
    let host = FakeHostRunner::default().with_hook(move |cwd, command| {
        seen_in_hook.lock().unwrap().push((
            cwd.to_path_buf(),
            command.to_owned(),
            cwd.join("pr.txt").is_file(),
        ));
    });

    review_it(&f, &backend, &github, &host, &mut prepared).unwrap();

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0, f.env.base_dir().join("tasks").join("pr-7-gates"));
    assert!(seen[0].2, "the PR's own file is in the checkout");
    assert!(
        !f.env.base_dir().join("tasks").join("pr-7-gates").exists(),
        "removed after"
    );
    assert_eq!(
        saved(&f).gates.iter().filter(|g| g.tier == "host").count(),
        1
    );
}

#[test]
fn an_invalid_review_posts_nothing_and_fails_the_task_review() {
    let f = config("");
    let (backend, github) = (backend(&f, &["Looks fine to me.\n"]), github());
    let mut prepared = prepared(&f, &backend, &github);

    let message = format!(
        "{:#}",
        review_it(
            &f,
            &backend,
            &github,
            &FakeHostRunner::default(),
            &mut prepared
        )
        .unwrap_err()
    );

    assert!(
        message.contains("Must-fix findings: <count>") && message.contains("isn't used"),
        "{message}"
    );
    assert!(
        !github
            .calls()
            .iter()
            .any(|c| matches!(c, GhCall::PrComment(..)))
    );
    let record = saved(&f);
    assert_eq!(
        (record.stage, record.status),
        (Stage::Reviewing, Status::Failed)
    );
    assert!(
        backend
            .removes()
            .contains(&"sbxm-task-pr-7-review-codex".to_owned())
    );
    assert!(!f.env.base_dir().join("tasks").join("pr-7-review").exists());
}

#[test]
fn a_failed_post_keeps_the_review_and_says_where_it_is() {
    let f = config("");
    let (backend, github) = (
        backend(&f, &[CLEAN]),
        github().failing_comments("rate limited"),
    );
    let mut prepared = prepared(&f, &backend, &github);

    let report = review_it(
        &f,
        &backend,
        &github,
        &FakeHostRunner::default(),
        &mut prepared,
    )
    .unwrap();

    assert!(!report.posted);
    assert_eq!(
        report.reviewed.as_ref().map(|r| r.risk),
        Some(lathe::task::risk::Level::Unknown),
        "{report:?}"
    );
    let message = format!("{:#}", report.post_error.expect("a post error"));
    assert!(
        message.contains("rate limited") && message.contains("review.md"),
        "{message}"
    );
    assert!(message.contains("gh pr comment 7"), "{message}");
    assert!(meta(&f).join("review.md").is_file(), "the review is saved");
    let record = saved(&f);
    assert_eq!((record.stage, record.status), (Stage::Ready, Status::Ok));
    assert_eq!(
        record.review.as_ref().map(|r| r.risk),
        Some(lathe::task::risk::Level::Unknown)
    );
    assert!(
        record.notes.iter().any(|n| n.contains("not posted")),
        "{:?}",
        record.notes
    );
}

/// Issue 179, M-1: a failed post must not swallow the round line or the unknown-risk warning
/// (decision 176(e)); the command still exits non-zero with the posting error.
#[test]
fn a_failed_post_still_prints_the_round_line_and_the_unknown_risk_warning() {
    let f = config("");
    add_pr_head(&f, 7);
    let (backend, github) = (
        backend(&f, &[CLEAN]),
        github().failing_comments("rate limited"),
    );

    let (result, out, warn) = run_it(&f, &backend, &github);

    let message = format!("{:#}", result.unwrap_err());
    assert!(message.contains("rate limited"), "{message}");
    assert!(
        out.contains("pr-7: review round 1 by codex (default model): 0 must-fix finding(s)"),
        "{out}"
    );
    assert!(warn.contains("risk is \"unknown\""), "{warn}");
}

/// A failed post with a readable `Risk:` line prints the round line and the posting error, but
/// no risk warning (decision 176(e): the warning is only for an unreadable risk level).
#[test]
fn a_failed_post_with_a_readable_risk_line_prints_no_risk_warning() {
    let f = config("");
    add_pr_head(&f, 7);
    let review = "Must-fix findings: 0\n\nRisk: low\n\nNothing found.\n";
    let (backend, github) = (
        backend(&f, &[review]),
        github().failing_comments("rate limited"),
    );

    let (result, out, warn) = run_it(&f, &backend, &github);

    let message = format!("{:#}", result.unwrap_err());
    assert!(message.contains("rate limited"), "{message}");
    assert!(
        out.contains("pr-7: review round 1 by codex (default model): 0 must-fix finding(s)"),
        "{out}"
    );
    assert!(!warn.contains("risk is"), "{warn}");
}

/// Issue 179 review M-1: when the unknown-risk warning can't be written, the command still
/// returns the posting error, not the write error.
#[test]
fn a_failed_post_with_a_failing_warning_writer_still_returns_the_post_error() {
    let f = config("");
    add_pr_head(&f, 7);
    let (backend, github) = (
        backend(&f, &[CLEAN]),
        github().failing_comments("rate limited"),
    );
    let mut out = Vec::new();

    let result = run_into(&f, &backend, &github, &mut out, &mut FailingWrite);

    let message = format!("{:#}", result.unwrap_err());
    assert!(
        message.contains("rate limited") && !message.contains("output failed"),
        "{message}"
    );
    let out = String::from_utf8(out).unwrap();
    assert!(
        out.contains("pr-7: review round 1 by codex (default model): 0 must-fix finding(s)"),
        "{out}"
    );
}

/// Issue 179 review M-1, the same kind for the other writer: when the round line can't be
/// written, the command still returns the posting error, not the write error.
#[test]
fn a_failed_post_with_a_failing_output_writer_still_returns_the_post_error() {
    let f = config("");
    add_pr_head(&f, 7);
    let (backend, github) = (
        backend(&f, &[CLEAN]),
        github().failing_comments("rate limited"),
    );
    let mut warn = Vec::new();

    let result = run_into(&f, &backend, &github, &mut FailingWrite, &mut warn);

    let message = format!("{:#}", result.unwrap_err());
    assert!(
        message.contains("rate limited") && !message.contains("output failed"),
        "{message}"
    );
}

/// Issue 195, gap G34: a `ready` PR task refuses a second review while the PR's head hasn't
/// changed, unless `--force`, and nothing is written for either a refused or a forced attempt
/// that changes nothing else about the task's recorded state at that point.
#[test]
fn an_unchanged_pr_head_is_refused_unless_forced() {
    let f = config("");
    let (backend, github) = (backend(&f, &[CLEAN, ONE]), github());
    let mut prepared = prepared(&f, &backend, &github);
    review_it(
        &f,
        &backend,
        &github,
        &FakeHostRunner::default(),
        &mut prepared,
    )
    .unwrap();
    let head = saved(&f).review.unwrap().commit.unwrap();

    let message = format!(
        "{:#}",
        review_it(
            &f,
            &backend,
            &github,
            &FakeHostRunner::default(),
            &mut prepared
        )
        .unwrap_err()
    );

    assert!(message.contains(&head), "{message}");
    assert!(message.contains("--force"), "{message}");
    assert_eq!(review::saved_rounds(&meta(&f)), vec![1]);
    assert_eq!(saved(&f).review.unwrap().round, 1, "task.json is unchanged");

    let report = review_it_forced(
        &f,
        &backend,
        &github,
        &FakeHostRunner::default(),
        &mut prepared,
        true,
    )
    .unwrap();

    assert_eq!(report.reviewed.unwrap().round, 2, "forced anyway");
    assert_eq!(saved(&f).review.unwrap().must_fix, 1);
    assert_eq!(
        saved(&f).gates.len(),
        2,
        "a forced review runs the gates again too, same as a changed head"
    );
}

// ---- Issue 586: a head counts as reviewed only with its `sbxm/review` status on it ----

/// The first round posted its review but not its status (as after PR #564): the head is reviewed
/// again with no `--force`.
#[test]
fn an_unchanged_head_with_no_review_status_is_reviewed_again_without_force() {
    let f = config("");
    let backend = backend(&f, &[CLEAN, ONE]);
    let unposted = github().failing_statuses("HTTP 403");
    let mut prepared = prepared(&f, &backend, &unposted);
    review_it(
        &f,
        &backend,
        &unposted,
        &FakeHostRunner::default(),
        &mut prepared,
    )
    .unwrap();
    let head = saved(&f).review.unwrap().commit.unwrap();
    let github = github();

    let report = review_it(
        &f,
        &backend,
        &github,
        &FakeHostRunner::default(),
        &mut prepared,
    )
    .unwrap();

    assert_eq!(report.reviewed.unwrap().round, 2);
    assert!(github.calls().contains(&GhCall::CommitStatusState(
        "o/r".into(),
        head,
        review::STATUS_CONTEXT.into()
    )));
}

/// A status that can't be read refuses as a posted one does, and says so: no silent re-review.
#[test]
fn an_unchanged_head_whose_review_status_cannot_be_read_is_refused_and_says_so() {
    let f = config("");
    let (backend, github) = (
        backend(&f, &[CLEAN, ONE]),
        github().failing_status_state("HTTP 502"),
    );
    let mut prepared = prepared(&f, &backend, &github);
    review_it(
        &f,
        &backend,
        &github,
        &FakeHostRunner::default(),
        &mut prepared,
    )
    .unwrap();
    let before = saved(&f);

    let message = format!(
        "{:#}",
        review_it(
            &f,
            &backend,
            &github,
            &FakeHostRunner::default(),
            &mut prepared
        )
        .unwrap_err()
    );

    assert!(message.contains("already reviewed"), "{message}");
    assert!(
        message.contains("status could not be read") && message.contains("HTTP 502"),
        "{message}"
    );
    assert!(message.contains("--force"), "{message}");
    assert_eq!(saved(&f), before, "task.json is unchanged");
    assert_eq!(review::saved_rounds(&meta(&f)), vec![1]);
}

/// Issue 195, decision 190(d): a failed fetch of the PR's new head leaves the task exactly as
/// the first round's review left it.
#[test]
fn a_failed_fetch_of_the_new_head_leaves_the_task_unchanged() {
    let f = config("");
    let (backend, github) = (backend(&f, &[CLEAN]), github());
    let mut prepared = prepared(&f, &backend, &github);
    review_it(
        &f,
        &backend,
        &github,
        &FakeHostRunner::default(),
        &mut prepared,
    )
    .unwrap();
    let before = saved(&f);
    let review_before = fs::read_to_string(meta(&f).join("review.md")).unwrap();
    // The PR's head is gone from the stand-in origin: the fetch `review_pr` must do before
    // anything else now fails.
    common::git(&f.origin, &["update-ref", "-d", "refs/pull/7/head"]);

    let message = format!(
        "{:#}",
        review_it_forced(
            &f,
            &backend,
            &github,
            &FakeHostRunner::default(),
            &mut prepared,
            true,
        )
        .unwrap_err()
    );

    assert!(message.contains("cannot fetch"), "{message}");
    assert_eq!(saved(&f), before, "task.json is unchanged");
    assert_eq!(
        fs::read_to_string(meta(&f).join("review.md")).unwrap(),
        review_before,
        "review.md is unchanged"
    );
}

/// Issue 195, gap G34: a changed head is reviewed again without `--force`, in place, keeping the
/// earlier round's saved review and the gates running again for the new commits.
#[test]
fn a_changed_pr_head_is_reviewed_again_keeping_the_earlier_round() {
    let f = config("");
    let (backend, github) = (backend(&f, &[CLEAN, ONE]), github());
    let mut prepared = prepared(&f, &backend, &github);
    review_it(
        &f,
        &backend,
        &github,
        &FakeHostRunner::default(),
        &mut prepared,
    )
    .unwrap();
    let first_head = saved(&f).review.unwrap().commit.unwrap();
    let new_head = add_pr_head(&f, 7);
    assert_ne!(first_head, new_head);

    let report = review_it(
        &f,
        &backend,
        &github,
        &FakeHostRunner::default(),
        &mut prepared,
    )
    .unwrap();

    assert_eq!(report.reviewed.as_ref().map(|r| r.round), Some(2));
    let record = saved(&f);
    assert_eq!((record.stage, record.status), (Stage::Ready, Status::Ok));
    let result = record.review.unwrap();
    assert_eq!(result.round, 2);
    assert_eq!(result.commit.as_deref(), Some(new_head.as_str()));
    assert_eq!(result.must_fix, 1);
    assert!(
        review::saved_rounds(&meta(&f)).contains(&1),
        "round 1's review is kept"
    );
    assert!(meta(&f).join("review-1.md").is_file());
    assert!(meta(&f).join("review-2.md").is_file());
    let latest = fs::read_to_string(meta(&f).join("review.md")).unwrap();
    assert!(
        latest.contains("pr.txt:1 is wrong"),
        "review.md is the latest round: {latest}"
    );
    // The gates ran again, for the new head.
    assert_eq!(record.gates.len(), 2);
    // A new comment was posted for round 2.
    let comments = github
        .calls()
        .iter()
        .filter(|c| matches!(c, GhCall::PrComment(..)))
        .count();
    assert_eq!(comments, 2);
}

/// Issue 195: the second round's reviewer is given the earlier round's findings as context, the
/// same way a re-review of an issue task's worker is (issue 169).
#[test]
fn the_second_rounds_reviewer_gets_the_earlier_rounds_findings_as_context() {
    let f = config("");
    let github = github();
    let captured: std::sync::Arc<std::sync::Mutex<Option<String>>> = Default::default();
    let captured_in_hook = captured.clone();
    let clone = f.env.base_dir().join("tasks").join("pr-7-review");
    let reviews = [CLEAN.to_owned(), ONE.to_owned()];
    let runs = std::sync::atomic::AtomicUsize::new(0);
    let backend = FakeBackend::with_secrets(&["anthropic", "openai"])
        .with_exec_output_matching("codex", ok(CODEX_DONE))
        .with_exec_hook(move |sandbox: &str, spec: &sbxm::backend::ExecSpec| {
            let headless = spec.argv.iter().any(|a| a == "codex" || a == "claude");
            if !sandbox.contains("-review-") || !headless {
                return;
            }
            let n = runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n == 1 {
                *captured_in_hook.lock().unwrap() =
                    fs::read_to_string(clone.join(".sbxm-task").join("previous-review.md")).ok();
            }
            let dir = clone.join(".sbxm-task");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("review.md"), &reviews[n.min(reviews.len() - 1)]).unwrap();
        });
    let mut prepared = prepared(&f, &backend, &github);
    review_it(
        &f,
        &backend,
        &github,
        &FakeHostRunner::default(),
        &mut prepared,
    )
    .unwrap();
    add_pr_head(&f, 7);

    review_it(
        &f,
        &backend,
        &github,
        &FakeHostRunner::default(),
        &mut prepared,
    )
    .unwrap();

    let context = captured
        .lock()
        .unwrap()
        .clone()
        .expect("round 2 saw the earlier review as previous-review.md");
    assert!(context.contains("Nothing found."), "{context}");
    assert!(context.contains("Review round 1"), "{context}");
    // The prompt itself points the reviewer at that file and the status it must write.
    let prompt = fs::read_to_string(meta(&f).join("reviewer-prompt-2.md")).unwrap();
    assert!(prompt.contains(".sbxm-task/previous-review.md"), "{prompt}");
    assert!(prompt.contains("Status of earlier findings"), "{prompt}");
}

/// Issue 195, review finding M-2: a PR closed or merged after the first round is refused like a
/// new PR task would be, before any sandbox, gate or write.
#[test]
fn a_pr_closed_or_merged_after_the_first_round_is_refused_before_anything_runs() {
    for (state, word) in [(PrState::Closed, "closed"), (PrState::Merged, "merged")] {
        let f = config("");
        let (backend, github) = (backend(&f, &[CLEAN, ONE]), github());
        let mut prepared = prepared(&f, &backend, &github);
        review_it(
            &f,
            &backend,
            &github,
            &FakeHostRunner::default(),
            &mut prepared,
        )
        .unwrap();
        add_pr_head(&f, 7);
        let before = saved(&f);
        let review_before = fs::read_to_string(meta(&f).join("review.md")).unwrap();
        let creates = backend.creates().len();
        let now = FakeGitHub::default()
            .with_pr(PrInfo { state, ..pr() })
            .with_issue_text(issue_text(4));

        let message = format!(
            "{:#}",
            review_it(
                &f,
                &backend,
                &now,
                &FakeHostRunner::default(),
                &mut prepared
            )
            .unwrap_err()
        );

        assert!(message.contains(word), "{message}");
        assert_eq!(backend.creates().len(), creates, "no sandbox for {word}");
        assert_eq!(saved(&f), before, "task.json is unchanged ({word})");
        assert_eq!(
            fs::read_to_string(meta(&f).join("review.md")).unwrap(),
            review_before,
            "review.md is unchanged ({word})"
        );
        assert!(
            !now.calls()
                .iter()
                .any(|c| matches!(c, GhCall::PrComment(..))),
            "nothing posted ({word})"
        );
    }
}

/// Issue 195, round 3 review finding M-1: a second round refused by the reviewer's own checks (here
/// a missing secret) leaves the task folder as round 1 left it, the PR's changed description
/// included, and runs nothing.
#[test]
fn a_second_round_refused_by_the_reviewers_checks_keeps_the_old_context() {
    let f = config("");
    let (backend, github) = (backend(&f, &[CLEAN]), github());
    let mut prepared = prepared(&f, &backend, &github);
    review_it(
        &f,
        &backend,
        &github,
        &FakeHostRunner::default(),
        &mut prepared,
    )
    .unwrap();
    add_pr_head(&f, 7);
    let before = saved(&f);
    let issue_before = fs::read_to_string(meta(&f).join("issue.md")).unwrap();
    let review_before = fs::read_to_string(meta(&f).join("review.md")).unwrap();
    let now = FakeGitHub::default()
        .with_pr(PrInfo {
            body: "A changed description that must not be written on a refusal".into(),
            ..pr()
        })
        .with_issue_text(issue_text(4));
    let no_secret = FakeBackend::with_secrets(&["anthropic"]);

    let message = format!(
        "{:#}",
        review_it(
            &f,
            &no_secret,
            &now,
            &FakeHostRunner::default(),
            &mut prepared
        )
        .unwrap_err()
    );

    assert!(message.contains("openai"), "{message}");
    assert_eq!(
        fs::read_to_string(meta(&f).join("issue.md")).unwrap(),
        issue_before,
        "issue.md is unchanged"
    );
    assert_eq!(saved(&f), before, "task.json is unchanged");
    assert_eq!(
        fs::read_to_string(meta(&f).join("review.md")).unwrap(),
        review_before,
        "review.md is unchanged"
    );
    assert!(no_secret.creates().is_empty(), "no sandbox");
    assert!(no_secret.execs().is_empty(), "no gate ran");
}

/// Issue 195, review finding M-2: round 2's reviewer gets the PR's current description and the
/// issues it closes now, not the ones saved at round 1.
#[test]
fn a_second_round_gets_the_prs_current_description_and_issues() {
    let f = config("");
    let (backend, github) = (backend(&f, &[CLEAN, ONE]), github());
    let mut prepared = prepared(&f, &backend, &github);
    review_it(
        &f,
        &backend,
        &github,
        &FakeHostRunner::default(),
        &mut prepared,
    )
    .unwrap();
    add_pr_head(&f, 7);
    let mut issue_5 = issue_text(5);
    issue_5.text = "Issue five's own text\n".into();
    let now = FakeGitHub::default()
        .with_pr(PrInfo {
            title: "Add the x and y features".into(),
            body: "Adds x and now y.\n\nFixes #4, fixes #5".into(),
            closing_issues: vec![4, 5],
            base_moved: false,
            ..pr()
        })
        .with_issue_text(issue_text(4))
        .with_issue_text(issue_5);

    review_it(
        &f,
        &backend,
        &now,
        &FakeHostRunner::default(),
        &mut prepared,
    )
    .unwrap();

    let context = fs::read_to_string(meta(&f).join("issue.md")).unwrap();
    assert!(context.contains("Add the x and y features"), "{context}");
    assert!(context.contains("Adds x and now y."), "{context}");
    assert!(context.contains("Issue five's own text"), "{context}");
    assert_eq!(saved(&f).review.unwrap().round, 2);
}

// ---- The comment text ----

#[test]
fn the_comment_names_the_pr_and_keeps_the_review() {
    let text = review::pr_comment(
        7,
        "",
        "Reviewer: codex (m)\n\nMust-fix findings: 0\n\nAll good.\n",
    );
    assert!(text.starts_with("sbxm review of PR #7"), "{text}");
    assert!(text.contains("All good."), "{text}");
}

/// Issue 123, decision 176(b): the risk section comes first, ahead of the review itself.
#[test]
fn the_risk_section_opens_the_comment() {
    let text = review::pr_comment(
        7,
        "## Risk: \u{1f7e1} medium\n\n- a behavior change in one area\n",
        "Reviewer: codex (m)\n\nMust-fix findings: 0\n\nAll good.\n",
    );
    assert!(text.starts_with("## Risk: \u{1f7e1} medium\n"), "{text}");
    let risk_end = text.find("sbxm review of PR #7").expect(&text);
    assert!(
        text[..risk_end].contains("a behavior change in one area"),
        "{text}"
    );
}

#[test]
fn mentions_in_the_review_do_not_ping_anyone() {
    let text = review::pr_comment(
        7,
        "",
        "Ask @someone and @team/leads; mail a@b.com; (@x) too.\n",
    );
    assert!(
        !text.contains("@someone") && !text.contains("@team") && !text.contains("(@x)"),
        "{text}"
    );
    assert!(
        text.contains("someone") && text.contains("a@b.com"),
        "{text}"
    );
}

/// Review finding M-3 (issue 123): `pr_comment` neutralised mentions in the review text but
/// prepended the risk section unchanged, so a mention in a risk reason still pinged.
#[test]
fn mentions_in_the_risk_section_do_not_ping_anyone() {
    let text = review::pr_comment(
        7,
        "## Risk: \u{1f534} high\n\n- ask @someone and @team/leads about this\n",
        "Must-fix findings: 0\n\nAll good.\n",
    );
    assert!(
        !text.contains("@someone") && !text.contains("@team"),
        "{text}"
    );
    assert!(text.contains("someone"), "{text}");
}

#[test]
fn a_very_long_review_is_cut_to_what_github_accepts_and_the_comment_says_so() {
    let long = "x".repeat(100_000);
    let text = review::pr_comment(7, "", &long);
    assert!(text.chars().count() < 65_536, "{}", text.chars().count());
    assert!(
        text.contains("cut") && text.contains("review.md"),
        "{}",
        &text[text.len() - 300..]
    );
}

/// Review finding M-4 (issue 123): the risk section had no cap of its own, so an overlong risk
/// reason could by itself push the whole comment past GitHub's 65,536-character limit even
/// though the review text's own cap left room.
#[test]
fn a_very_long_risk_section_is_cut_to_what_github_accepts_and_the_comment_says_so() {
    let long_risk = format!("## Risk: \u{1f534} high\n\n- {}\n", "x".repeat(100_000));
    let text = review::pr_comment(7, &long_risk, "Must-fix findings: 0\n\nAll good.\n");
    assert!(text.chars().count() < 65_536, "{}", text.chars().count());
    assert!(text.contains("cut"), "{text}");
    assert!(text.contains("All good."), "{text}");
}

#[test]
fn a_pr_record_names_the_reviewers_sandbox_before_it_is_created() {
    let f = config("");
    let github = github();
    let meta = meta(&f);
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let in_hook = seen.clone();
    let backend = backend(&f, &[CLEAN]).with_create_hook(move |spec| {
        if spec.name.contains("-review-") {
            let named = record::read(&meta.join("task.json"))
                .ok()
                .and_then(|r| r.reviewer)
                .map(|a| a.sandbox);
            in_hook.lock().unwrap().push((spec.name.clone(), named));
        }
    });
    let mut prepared = prepared(&f, &backend, &github);

    review_it(
        &f,
        &backend,
        &github,
        &FakeHostRunner::default(),
        &mut prepared,
    )
    .unwrap();

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert_eq!(seen[0].1.as_deref(), Some(seen[0].0.as_str()));
}

/// Issue 123, decision 176(b): a review-only PR task gets a risk assessment too, recorded the
/// same way as an issue task's.
#[test]
fn a_pr_reviews_risk_level_and_reasons_are_recorded() {
    let f = config("");
    let review_text = "Must-fix findings: 0\n\nRisk: medium\n\n## Risk\n\n\
        - a behavior change in one area\n\nNothing else found.\n";
    let (backend, github) = (backend(&f, &[review_text]), github());
    let mut prepared = prepared(&f, &backend, &github);

    review_it(
        &f,
        &backend,
        &github,
        &FakeHostRunner::default(),
        &mut prepared,
    )
    .unwrap();

    let result = saved(&f).review.unwrap();
    assert_eq!(result.risk, lathe::task::risk::Level::Medium);
    assert_eq!(result.risk_reasons, ["a behavior change in one area"]);
}

/// Issue 123, decision 176(b): the posted comment opens with the risk section too.
#[test]
fn the_posted_comment_opens_with_the_risk_section() {
    let f = config("");
    let review_text = "Must-fix findings: 0\n\nRisk: medium\n\n## Risk\n\n\
        - a behavior change in one area\n\nNothing else found.\n";
    let (backend, github) = (backend(&f, &[review_text]), github());
    let mut prepared = prepared(&f, &backend, &github);

    review_it(
        &f,
        &backend,
        &github,
        &FakeHostRunner::default(),
        &mut prepared,
    )
    .unwrap();

    let calls = github.calls();
    let comment = calls
        .iter()
        .find_map(|c| match c {
            GhCall::PrComment(_, _, body) => Some(body.clone()),
            _ => None,
        })
        .expect("a comment was posted");
    assert!(
        comment.starts_with("## Risk: \u{1f7e1} medium\n"),
        "{comment}"
    );
    let risk_end = comment.find("sbxm review of PR #7").expect(&comment);
    assert!(
        comment[..risk_end].contains("a behavior change in one area"),
        "{comment}"
    );
}

/// Issue 379: a PR task left at `stage`/`status` by an earlier run, as its `task.json` says. With
/// `alive`, the recorded process is this one (the fixture's `Probe` finds it); otherwise it is a
/// process that is gone.
fn leave_stuck(f: &Fixture, stage: Stage, status: Status, alive: bool) -> record::Record {
    let mut record = saved(f);
    record.stage = stage;
    record.status = status;
    record.process = Some(if alive {
        record::Process::current(&Probe)
    } else {
        record::Process::new(4321, 1_790_000_000)
    });
    record::write(&meta(f), &record).unwrap();
    record
}

/// Where a stuck PR task ends after `task review --pr 7`.
fn assert_reviewed_to_ready(f: &Fixture, round: u32, gates: usize) {
    let record = saved(f);
    assert_eq!((record.stage, record.status), (Stage::Ready, Status::Ok));
    let result = record.review.unwrap();
    assert_eq!(result.round, round);
    assert_eq!(record.gates.len(), gates, "{:?}", record.gates);
    assert!(meta(f).join(format!("review-{round}.md")).is_file());
}

fn posted(github: &FakeGitHub) -> usize {
    github
        .calls()
        .iter()
        .filter(|c| matches!(c, GhCall::PrComment(..)))
        .count()
}

/// Issue 379, case 1 and its boundary case: a preparation that failed before `repo.git` was
/// fetched is moved on by `task review --pr` itself: it fetches the PR's head, runs the gates and
/// the reviewer, and posts the review.
#[test]
fn a_prepared_failed_pr_task_with_no_repo_is_fetched_and_reviewed_to_ready() {
    let f = config("");
    let (backend, github) = (backend(&f, &[CLEAN]), github());
    prepared(&f, &backend, &github);
    leave_stuck(&f, Stage::Prepared, Status::Failed, false);
    fs::remove_dir_all(meta(&f).join("repo.git")).unwrap();
    fs::remove_file(meta(&f).join("issue.md")).unwrap();

    let (result, out, _) = run_it(&f, &backend, &github);

    result.unwrap();
    assert_reviewed_to_ready(&f, 1, 1);
    assert!(meta(&f).join("repo.git").is_dir());
    assert!(
        fs::read_to_string(meta(&f).join("issue.md"))
            .unwrap()
            .contains("Add the x feature")
    );
    assert_eq!(posted(&github), 1);
    assert!(out.contains("review round 1"), "{out}");
}

/// Issue 379, case 2 and its boundary cases: gates whose process is gone run again on the PR's
/// head fetched again, the reviewer sandbox and clone the interrupted run left are removed before
/// a new one is made, and the earlier round's `review-1.md` is kept with the new round numbered 2.
#[test]
fn interrupted_pr_gates_run_again_after_the_leftover_reviewer_goes() {
    let f = config("");
    let (backend, github) = (backend(&f, &[CLEAN, ONE]), github());
    let mut prepared = prepared(&f, &backend, &github);
    review_it(
        &f,
        &backend,
        &github,
        &FakeHostRunner::default(),
        &mut prepared,
    )
    .unwrap();
    // The first command has ended: its task lock (issue 58) goes with it.
    drop(prepared);
    let new_head = add_pr_head(&f, 7);
    leave_stuck(&f, Stage::Gating, Status::Running, false);
    let clone = f.env.base_dir().join("tasks").join("pr-7-review");
    fs::create_dir_all(&clone).unwrap();
    let before = backend.log().len();

    let (result, _, _) = run_it(&f, &backend, &github);

    result.unwrap();
    assert_reviewed_to_ready(&f, 2, 2);
    assert!(meta(&f).join("review-1.md").is_file(), "round 1 is kept");
    assert_eq!(
        saved(&f).review.unwrap().commit.as_deref(),
        Some(new_head.as_str()),
        "the PR's head was fetched again"
    );
    let log = backend.log()[before..].to_vec();
    let sandbox = "sbxm-task-pr-7-review-codex";
    let removed = log.iter().position(|l| l == &format!("rm {sandbox}"));
    let created = log.iter().position(|l| l == &format!("create {sandbox}"));
    assert!(
        removed.is_some() && removed < created,
        "the leftover goes before the new one is made: {log:?}"
    );
    assert!(!clone.exists());
    assert_eq!(posted(&github), 2);
}

/// Issue 379, case 3: a review whose process is gone runs the gates and the reviewer again, on
/// the PR's head fetched again, as the next round.
#[test]
fn an_interrupted_pr_review_runs_the_gates_and_the_reviewer_again() {
    let f = config("");
    let (backend, github) = (backend(&f, &[ONE]), github());
    let mut prepared = prepared(&f, &backend, &github);
    review_it(
        &f,
        &backend,
        &github,
        &FakeHostRunner::default(),
        &mut prepared,
    )
    .unwrap();
    // The first command has ended: its task lock (issue 58) goes with it.
    drop(prepared);
    leave_stuck(&f, Stage::Reviewing, Status::Running, false);

    let (result, _, _) = run_it(&f, &backend, &github);

    result.unwrap();
    assert_reviewed_to_ready(&f, 2, 2);
    assert!(meta(&f).join("review-1.md").is_file(), "round 1 is kept");
    assert_eq!(saved(&f).review.unwrap().must_fix, 1);
    assert_eq!(posted(&github), 2);
}

/// Issue 379, case 4: a review recorded `completed` but never `ready` (a hand-written
/// `task.json`: `review_pr` never saves this state itself) runs the reviewer again, like a failed
/// one, without the gates.
#[test]
fn a_completed_but_unrecorded_pr_review_runs_the_reviewer_again() {
    let f = config("");
    let (backend, github) = (backend(&f, &[CLEAN]), github());
    prepared(&f, &backend, &github);
    leave_stuck(&f, Stage::Reviewing, Status::Completed, false);

    let (result, _, _) = run_it(&f, &backend, &github);

    result.unwrap();
    assert_reviewed_to_ready(&f, 1, 0);
    assert_eq!(posted(&github), 1);
}

/// Issue 379's boundary case: while the recorded process is still alive, the gates or the review
/// are in flight, so `task review --pr` still refuses, with nothing changed.
#[test]
fn a_pr_task_whose_gates_or_review_are_still_running_is_refused() {
    for stage in [Stage::Gating, Stage::Reviewing] {
        let f = config("");
        let (backend, github) = (backend(&f, &[CLEAN]), github());
        prepared(&f, &backend, &github);
        let before = leave_stuck(&f, stage, Status::Running, true);
        let log = backend.log().len();

        let (result, _, _) = run_it(&f, &backend, &github);

        let message = format!("{:#}", result.unwrap_err());
        assert!(message.contains("sbxm task status --pr 7"), "{message}");
        assert_eq!(saved(&f), before, "task.json is unchanged");
        assert_eq!(backend.log().len(), log, "{:?}", backend.log());
        assert_eq!(posted(&github), 0);
    }
}

// ---- Issue 317: the `sbxm/review` status on the reviewed commit ----

/// `review` with a `Scope:` line from `main` to `end` after its must-fix line, as the reviewer
/// writes it (review M-1).
fn scoped(f: &Fixture, review: &str, end: &str) -> String {
    let base = common::git(&f.origin, &["rev-parse", "main"]);
    let (line, rest) = review.split_at(review.find('\n').unwrap() + 1);
    format!("{line}\nScope: `{base}..{end}`\n{rest}")
}

/// [`prepared`] on the PR head already pushed, so a review can name it beforehand.
fn prepared_on_head(f: &Fixture, backend: &FakeBackend, github: &FakeGitHub) -> Prepared {
    let source = source(f);
    pipeline::prepare_pr(&ctx(f, &source, backend, github), &pr()).unwrap()
}

/// The statuses posted, as (repo, commit, status).
fn statuses(github: &FakeGitHub) -> Vec<(String, String, lathe::github::CommitStatus)> {
    github
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            GhCall::CommitStatus(repo, sha, status) => Some((repo, sha, status)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_clean_review_posts_success_on_the_reviewed_commit_after_its_comment() {
    let f = config("");
    let head = add_pr_head(&f, 7);
    let review = scoped(&f, CLEAN, &head);
    let (backend, github) = (backend(&f, &[&review]), github());
    let mut prepared = prepared_on_head(&f, &backend, &github);

    let report = review_it(
        &f,
        &backend,
        &github,
        &FakeHostRunner::default(),
        &mut prepared,
    )
    .unwrap();

    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    let reviewed = saved(&f).review.unwrap().commit.expect("a reviewed commit");
    let [(repo, sha, status)] = statuses(&github).try_into().unwrap();
    assert_eq!((repo.as_str(), sha.as_str()), ("o/r", reviewed.as_str()));
    // The PR's head as GitHub reports it now is another commit: it gets no status.
    assert_ne!(sha, pr().head_oid);
    assert_eq!(status.state, lathe::github::StatusState::Success);
    assert_eq!(status.context, "sbxm/review");
    assert!(
        status
            .description
            .starts_with("0 must-fix, 0 questions, risk unknown"),
        "{status:?}"
    );
    let calls = github.calls();
    let comment_at = calls
        .iter()
        .position(|c| matches!(c, GhCall::PrComment(..)))
        .unwrap();
    assert!(matches!(calls.last(), Some(GhCall::CommitStatus(..))));
    assert!(comment_at < calls.len() - 1);
}

#[test]
fn a_review_with_must_fix_posts_failure_on_the_reviewed_commit() {
    let f = config("");
    let head = add_pr_head(&f, 7);
    let review = scoped(&f, ONE, &head);
    let (backend, github) = (backend(&f, &[&review]), github());
    let mut prepared = prepared_on_head(&f, &backend, &github);

    review_it(
        &f,
        &backend,
        &github,
        &FakeHostRunner::default(),
        &mut prepared,
    )
    .unwrap();

    let reviewed = saved(&f).review.unwrap().commit.unwrap();
    let [(_, sha, status)] = statuses(&github).try_into().unwrap();
    assert_eq!(sha, reviewed);
    assert_eq!(status.state, lathe::github::StatusState::Failure);
    assert!(status.description.starts_with("1 must-fix"), "{status:?}");
}

#[test]
fn a_review_whose_comment_fails_posts_no_status() {
    let f = config("");
    let (backend, github) = (
        backend(&f, &[CLEAN]),
        github().failing_comments("rate limited"),
    );
    let mut prepared = prepared(&f, &backend, &github);

    review_it(
        &f,
        &backend,
        &github,
        &FakeHostRunner::default(),
        &mut prepared,
    )
    .unwrap();

    assert!(statuses(&github).is_empty());
}

#[test]
fn a_failed_status_is_a_warning_naming_the_commit_and_the_command_and_the_review_stands() {
    let f = config("");
    let head = add_pr_head(&f, 7);
    let review = scoped(&f, CLEAN, &head);
    let (backend, github) = (
        backend(&f, &[&review]),
        github().failing_statuses("HTTP 403"),
    );

    let (result, out, warn) = run_it(&f, &backend, &github);

    result.unwrap();
    let reviewed = saved(&f).review.unwrap().commit.unwrap();
    assert!(out.contains("the review was posted on PR #7"), "{out}");
    assert!(
        warn.contains(&format!("sbxm/review status on commit {reviewed}")),
        "{warn}"
    );
    assert!(warn.contains("HTTP 403"), "{warn}");
    assert!(
        warn.contains("`sbxm task review --pr 7 --repo o/r --base main --force`"),
        "{warn}"
    );
    assert!(
        github
            .calls()
            .iter()
            .any(|c| matches!(c, GhCall::PrComment(..)))
    );
}

/// Issue 565: whatever Scope line the reviewer wrote, the review posted carries sbxm's, from the
/// PR's base to the commit the reviewer was given, and the status is posted on that commit.
fn assert_rescoped_and_posted(
    f: &Fixture,
    (backend, github): (&FakeBackend, &FakeGitHub),
    prepared: &mut Prepared,
) {
    let report = review_it(f, backend, github, &FakeHostRunner::default(), prepared).unwrap();

    let reviewed = saved(f).review.unwrap().commit.unwrap();
    let base = common::git(&f.origin, &["rev-parse", "main"]);
    let line = format!("Scope: `{base}..{reviewed}`");
    assert!(report.posted);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    let calls = github.calls();
    let comment = calls
        .iter()
        .find_map(|c| match c {
            GhCall::PrComment(_, _, body) => Some(body.clone()),
            _ => None,
        })
        .unwrap();
    let scopes: Vec<&str> = comment
        .lines()
        .filter(|l| l.starts_with("Scope:"))
        .collect();
    assert_eq!(scopes, [line.as_str()], "{comment}");
    let [(_, sha, status)] = statuses(github).try_into().unwrap();
    assert_eq!(sha, reviewed);
    assert_eq!(status.state, lathe::github::StatusState::Success);
}

/// Review M-1 still holds for a review sbxm saved for another commit (`task_finish_cmd.rs`); a
/// reviewer's Scope naming an older head A no longer decides it (issue 565): the review covered
/// the fetched head B it was given, so it is posted with sbxm's line and B gets the status.
#[test]
fn a_review_scoped_to_an_older_head_is_posted_with_sbxms_scope_and_its_status() {
    let f = config("");
    let older = add_pr_head(&f, 7);
    let review = scoped(&f, CLEAN, &older);
    let (backend, github) = (backend(&f, &[&review]), github());
    let mut prepared = prepared(&f, &backend, &github);

    assert_rescoped_and_posted(&f, (&backend, &github), &mut prepared);
    assert_ne!(saved(&f).review.unwrap().commit.unwrap(), older);
}

#[test]
fn a_review_without_a_scope_is_posted_with_sbxms_and_its_status() {
    let f = config("");
    let (backend, github) = (backend(&f, &[CLEAN]), github());
    let mut prepared = prepared(&f, &backend, &github);

    assert_rescoped_and_posted(&f, (&backend, &github), &mut prepared);
}

#[test]
fn a_scope_ending_in_the_reviewed_commits_abbreviation_still_posts_on_the_full_commit() {
    let f = config("");
    let head = add_pr_head(&f, 7);
    let review = scoped(&f, CLEAN, &head[..12].to_ascii_uppercase());
    let (backend, github) = (backend(&f, &[&review]), github());
    let mut prepared = prepared_on_head(&f, &backend, &github);

    review_it(
        &f,
        &backend,
        &github,
        &FakeHostRunner::default(),
        &mut prepared,
    )
    .unwrap();

    let [(_, sha, status)] = statuses(&github).try_into().unwrap();
    assert_eq!(sha, head);
    assert_eq!(status.state, lathe::github::StatusState::Success);
}

#[test]
fn a_scope_ending_in_a_7_digit_prefix_of_another_commit_is_replaced_by_sbxms() {
    let f = config("");
    let head = add_pr_head(&f, 7);
    let other: String = head[..6].to_owned() + if &head[6..7] == "0" { "1" } else { "0" };
    let review = scoped(&f, CLEAN, &other);
    let (backend, github) = (backend(&f, &[&review]), github());
    let mut prepared = prepared_on_head(&f, &backend, &github);

    assert_rescoped_and_posted(&f, (&backend, &github), &mut prepared);
}

#[test]
fn a_scope_ending_at_a_revision_of_the_reviewed_commit_is_replaced_by_sbxms() {
    for suffix in ["^1", "~1"] {
        let f = config("");
        let head = add_pr_head(&f, 7);
        let review = scoped(&f, CLEAN, &format!("{head}{suffix}"));
        let (backend, github) = (backend(&f, &[&review]), github());
        let mut prepared = prepared_on_head(&f, &backend, &github);

        assert_rescoped_and_posted(&f, (&backend, &github), &mut prepared);
    }
}
