//! M2b slice 10, steps 4-5: `finish` pushes the branch from `repo.git` to the remote (a local
//! bare repo standing in for GitHub) and opens the PR (spec §4, decisions 153, 158).

use crate::common;

use std::fs;

use common::git;
use common::task_fixture::{
    CLAUDE_DONE, Fixture, Play, Probe, backend, fixture, ok, play, worked_task,
};
use lathe::github::fake::{FakeGitHub, GhCall};
use lathe::github::{ListedPr, PrState};
use lathe::task::finish::{
    SECTION_CAP, check_can_finish, finish, pr_body, risk_section, unresolved_section,
};
use lathe::task::pipeline::Prepared;
use lathe::task::record::{self, Kind, NewTask, Process, Record, Stage, Status};
use lathe::task::review::must_fix_findings;
use lathe::task::risk::Level;

/// As `review::with_header` saves it: the reviewer's line, a blank line, then the review.
const REVIEW: &str = "Reviewer: codex (default)\n\nMust-fix findings: 0\n\nNothing found.\n";

/// Issue 41 worked, its gates and review done by hand: `ready`, with a result and a review.
fn ready(f: &Fixture) -> Prepared {
    ready_with(f, &["a.txt"])
}

/// [`ready`], where the worker commits `files` (paths inside the repo).
fn ready_with(f: &Fixture, files: &[&str]) -> Prepared {
    let b = backend()
        .with_exec_output_matching("claude", ok(CLAUDE_DONE))
        .with_exec_hook(play(
            &f.env.base_dir().join("tasks").join("issue-41"),
            "main",
            "issue-41",
            Play {
                commits: files.iter().map(|s| (*s).to_owned()).collect(),
                result_md: Some(b"done\n".to_vec()),
                bundle_bytes: None,
            },
        ));
    let mut prepared = worked_task(f, &b);
    let p = || Process::new(1, 0);
    let r = &mut prepared.record;
    r.begin_gating(1, p()).unwrap();
    r.finish(Status::Passed).unwrap();
    r.begin_review(2, p()).unwrap();
    r.finish(Status::Completed).unwrap();
    r.advance(Stage::Ready, 3, p()).unwrap();
    record::write(&prepared.meta, &prepared.record).unwrap();
    fs::write(prepared.meta.join("review.md"), REVIEW).unwrap();
    prepared
}

fn origin_has(f: &Fixture, branch: &str) -> bool {
    std::process::Command::new("git")
        .current_dir(&f.origin)
        .args([
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ])
        .status()
        .unwrap()
        .success()
}

fn reread(f: &Fixture) -> record::Record {
    Prepared::open(&f.env.base_dir(), "issue-41")
        .unwrap()
        .record
}

fn run(f: &Fixture, github: &FakeGitHub) -> anyhow::Result<lathe::task::finish::Finished> {
    finish(&f.env.base_dir(), "issue-41", github, &Probe)
}

#[test]
fn a_ready_task_is_pushed_and_its_pr_is_opened_with_the_result_and_review() {
    let f = fixture();
    let prepared = ready(&f);
    let github = FakeGitHub::default();

    let done = run(&f, &github).unwrap();

    // The branch really went to the remote, and it is the commits of repo.git.
    assert!(origin_has(&f, "issue-41"));
    assert_eq!(
        git(&f.origin, &["rev-parse", "issue-41"]),
        git(&prepared.meta.join("repo.git"), &["rev-parse", "issue-41"])
    );
    let calls = writes(&github);
    let [GhCall::PrCreate(repo, request)] = calls.as_slice() else {
        panic!("{calls:?}")
    };
    assert_eq!(repo, "o/r");
    assert_eq!(
        (request.head.as_str(), request.base.as_str()),
        ("issue-41", "main")
    );
    assert_eq!(request.title, "Fix 41");
    // Issue 123: the PR description starts with the risk section (a record with no recorded
    // review, as `ready` leaves it, reads as "unknown").
    assert!(
        request.body.starts_with("## Risk: \u{26aa} unknown\n"),
        "{}",
        request.body
    );
    assert!(request.body.contains("Fixes #41\n"), "{}", request.body);
    assert!(
        request.body.contains("## Result\n\ndone\n"),
        "{}",
        request.body
    );
    assert!(
        request.body.contains("## Review\n\nReviewer: codex"),
        "{}",
        request.body
    );
    // A clean task gets a normal PR, as before issue 120.
    assert!(!request.draft);
    assert!(!done.draft);
    assert!(!request.body.contains("## Unresolved"), "{}", request.body);
    let record = reread(&f);
    assert_eq!((record.stage, record.status), (Stage::Finished, Status::Ok));
    assert_eq!(record.pr.as_deref(), Some(done.url.as_str()));
}

/// Issue 123, decision 176: a recorded risk level and reasons are shown at the top of a normal
/// PR's description, above `Fixes #N`.
#[test]
fn a_recorded_risk_level_opens_the_pr_description() {
    let f = fixture();
    let prepared = ready(&f);
    let mut record = reread(&f);
    record.review = Some(record::ReviewResult {
        round: 1,
        commit: None,
        posted: None,
        must_fix: 0,
        full: true,
        repeat: false,
        risk: lathe::task::risk::Level::High,
        risk_reasons: vec!["touches the git trust boundary".to_owned()],
        not_run: None,
    });
    record::write(&prepared.meta, &record).unwrap();
    let github = FakeGitHub::default();

    run(&f, &github).unwrap();

    let request = only_pr_request(&github);
    let body = &request.body;
    assert!(body.starts_with("## Risk: \u{1f534} high\n"), "{body}");
    let risk_end = body.find("Fixes #41\n").expect(body);
    assert!(
        body[..risk_end].contains("touches the git trust boundary"),
        "{body}"
    );
}

const REVIEW_WITH_MUST_FIX: &str = "Reviewer: codex (default)\n\nMust-fix findings: 2\n\n\
## Must fix\n\n\
### M-1: The lock is never released\n\n\
**Where:** `src/lock.rs:10`\n\
**What happens:** x\n\
**Why it matters:** y\n\
**Fix:** z\n\n\
### M-2: The count is off by one\n\n\
**Where:** `src/count.rs:3`\n\
**What happens:** x\n\
**Why it matters:** y\n\
**Fix:** z\n\n\
## Should fix\n\n\
### S-1: A name is unclear\n\n\
**Where:** `src/name.rs:1`\n\
**What happens:** x\n\
**Why it matters:** y\n\
**Fix:** z\n";

/// The PR request `finish` made, after checking it made exactly one.
fn only_pr_request(github: &FakeGitHub) -> lathe::github::PrRequest {
    let calls = writes(github);
    let [GhCall::PrCreate(_, request)] = calls.as_slice() else {
        panic!("{calls:?}")
    };
    request.clone()
}

#[test]
fn a_ready_task_with_must_fix_left_opens_a_draft_that_lists_the_findings() {
    let f = fixture();
    let prepared = ready(&f);
    fs::write(prepared.meta.join("review.md"), REVIEW_WITH_MUST_FIX).unwrap();
    let github = FakeGitHub::default();

    let done = run(&f, &github).unwrap();

    let request = only_pr_request(&github);
    assert!(request.draft);
    assert!(done.draft);
    let body = &request.body;
    // Issue 123, decision 176: the risk section at the very top names the same must-fix reason
    // as `## Unresolved` below it, so it's visible without reading past the result and review.
    assert!(body.starts_with("## Risk: \u{26aa} unknown\n"), "{body}");
    let risk_end = body.find("Fixes #41\n").expect(body);
    let risk_section = &body[..risk_end];
    assert!(
        risk_section.contains("2 must-fix finding(s) left"),
        "{risk_section}"
    );
    assert!(body.contains("Fixes #41\n"), "{body}");
    let unresolved = body.find("## Unresolved").expect(body);
    assert!(unresolved < body.find("## Result").unwrap(), "{body}");
    assert!(body.contains("2 must-fix finding(s) left"), "{body}");
    assert!(
        body.contains("- M-1: The lock is never released (`src/lock.rs:10`)"),
        "{body}"
    );
    assert!(
        body.contains("- M-2: The count is off by one (`src/count.rs:3`)"),
        "{body}"
    );
    // Only must-fix findings are the reason for the draft; the rest is in the review below.
    let section = &body[unresolved..body.find("## Result").unwrap()];
    assert!(!section.contains("S-1"), "{section}");
    let record = reread(&f);
    assert_eq!(record.stage, Stage::Finished);
    assert_eq!(record.pr.as_deref(), Some(done.url.as_str()));
}

/// Issue 220 part 2, decision 283: a draft carries the worker's hand-back sections the same way,
/// after the risk section and above the result.
#[test]
fn a_draft_carries_the_results_needs_a_decision_and_choices_made_sections() {
    let f = fixture();
    let prepared = ready(&f);
    fs::write(prepared.meta.join("review.md"), REVIEW_WITH_MUST_FIX).unwrap();
    fs::write(
        prepared.meta.join("result.md"),
        "## Done\n\nyes\n\n## Choices made\n\n- A over B.\n\n## Needs a decision\n\n- Q? I'd pick A.\n",
    )
    .unwrap();
    let github = FakeGitHub::default();

    let done = run(&f, &github).unwrap();

    let request = only_pr_request(&github);
    assert!(request.draft && done.draft);
    let body = &request.body;
    let risk = body.find("## Risk:").expect(body);
    let needs = body
        .find("## Needs a decision\n\n- Q? I'd pick A.\n")
        .expect(body);
    let choices = body.find("## Choices made\n\n- A over B.\n").expect(body);
    let result = body.find("## Result\n").expect(body);
    assert!(
        risk < needs && needs < choices && choices < result,
        "{body}"
    );
}

#[test]
fn a_stopped_task_opens_a_draft_that_names_the_reason() {
    let f = fixture();
    let mut prepared = ready(&f);
    fs::write(prepared.meta.join("review.md"), REVIEW_WITH_MUST_FIX).unwrap();
    prepared.record.stopped = Some(record::Stopped::RepeatFinding);
    record::write(&prepared.meta, &prepared.record).unwrap();
    let github = FakeGitHub::default();

    run(&f, &github).unwrap();

    let request = only_pr_request(&github);
    assert!(request.draft);
    assert!(request.body.contains("repeat-finding"), "{}", request.body);
    assert!(request.body.contains("- M-1: The lock"), "{}", request.body);
}

#[test]
fn a_stopped_task_with_no_must_fix_left_is_still_a_draft() {
    let f = fixture();
    let mut prepared = ready(&f);
    prepared.record.stopped = Some(record::Stopped::RoundsExhausted);
    record::write(&prepared.meta, &prepared.record).unwrap();
    let github = FakeGitHub::default();

    run(&f, &github).unwrap();

    let request = only_pr_request(&github);
    assert!(request.draft);
    assert!(
        request.body.contains("rounds-exhausted"),
        "{}",
        request.body
    );
    assert!(request.body.contains("## Unresolved"), "{}", request.body);
}

#[test]
fn the_recorded_review_decides_the_draft_not_an_edited_review_md() {
    // Decision 177(f): `finish` reads the review result recorded in task.json, so a review.md
    // edited to say 0 can't turn a task with must-fix left into a normal PR.
    let f = fixture();
    let mut prepared = ready(&f);
    prepared.record.review = Some(record::ReviewResult {
        round: 1,
        commit: None,
        posted: None,
        must_fix: 1,
        full: true,
        repeat: false,
        ..Default::default()
    });
    record::write(&prepared.meta, &prepared.record).unwrap();
    let github = FakeGitHub::default();

    run(&f, &github).unwrap();

    let request = only_pr_request(&github);
    assert!(request.draft);
    assert!(
        request.body.contains("1 must-fix finding(s) left"),
        "{}",
        request.body
    );
}

#[test]
fn a_review_md_without_a_must_fix_count_and_no_recorded_review_is_a_draft() {
    let f = fixture();
    let prepared = ready(&f);
    fs::write(
        prepared.meta.join("review.md"),
        "Reviewer: codex (default)\n\nLooks fine.\n",
    )
    .unwrap();
    let github = FakeGitHub::default();

    run(&f, &github).unwrap();

    let request = only_pr_request(&github);
    assert!(request.draft);
    assert!(
        request.body.contains("no must-fix count"),
        "{}",
        request.body
    );
}

#[test]
fn a_task_that_is_not_ready_is_refused_before_anything_is_pushed_or_opened() {
    let f = fixture();
    let b = backend().with_exec_output_matching("claude", ok(CLAUDE_DONE));
    worked_task(&f, &b);
    let github = FakeGitHub::default();

    let err = run(&f, &github).unwrap_err();

    let message = format!("{err:#}");
    assert!(
        message.contains("not ready; run `sbxm task review --issue 41`"),
        "{message}"
    );
    assert!(writes(&github).is_empty());
    assert!(!origin_has(&f, "issue-41"));
}

#[test]
fn a_task_with_a_pr_pushes_and_opens_nothing_again() {
    let f = fixture();
    ready(&f);
    let github = FakeGitHub::default();
    run(&f, &github).unwrap();
    let before = git(&f.origin, &["rev-parse", "issue-41"]);

    // Issue 430: the second finish only updates the issue's summary.
    let done = run(&f, &github).unwrap();

    assert!(done.summaries_only);
    assert_eq!(writes(&github).len(), 1);
    assert_eq!(git(&f.origin, &["rev-parse", "issue-41"]), before);
}

#[test]
fn a_pr_that_cannot_be_opened_leaves_a_ready_task_with_a_note_and_a_rerun_opens_it() {
    let f = fixture();
    ready(&f);
    let down = FakeGitHub::default().failing_pr_create("gh: HTTP 502", false);

    let err = run(&f, &down).unwrap_err();

    let message = format!("{err:#}");
    assert!(
        message.contains("pushed issue-41 but could not open the PR"),
        "{message}"
    );
    assert!(message.contains("gh: HTTP 502"), "{message}");
    assert!(origin_has(&f, "issue-41"));
    let record = reread(&f);
    assert_eq!((record.stage, record.status), (Stage::Ready, Status::Ok));
    assert!(record.pr.is_none());
    assert_eq!(record.notes.len(), 1, "{:?}", record.notes);

    let up = FakeGitHub::default();
    let done = run(&f, &up).unwrap();

    let record = reread(&f);
    assert_eq!(record.stage, Stage::Finished);
    assert_eq!(record.pr.as_deref(), Some(done.url.as_str()));
    assert!(record.notes.is_empty(), "{:?}", record.notes);
}

#[test]
fn a_failed_push_opens_no_pr_and_leaves_the_record_as_it_was() {
    let f = fixture();
    let prepared = ready(&f);
    let before = fs::read_to_string(prepared.meta.join("task.json")).unwrap();
    // The remote is gone.
    fs::remove_dir_all(&f.origin).unwrap();
    let github = FakeGitHub::default();

    let err = run(&f, &github).unwrap_err();

    // Issue 598: the branch on the remote is read before the push, so a gone remote fails there;
    // a push that fails after that read is `task_finish_adopt_branch.rs`'s to test.
    assert!(
        format!("{err:#}").contains("cannot read issue-41 on the remote"),
        "{err:#}"
    );
    assert!(writes(&github).is_empty());
    assert_eq!(
        fs::read_to_string(prepared.meta.join("task.json")).unwrap(),
        before
    );
}

#[test]
fn a_task_without_commits_beyond_the_base_is_refused() {
    let f = fixture();
    let prepared = ready(&f);
    let repo_git = prepared.meta.join("repo.git");
    git(&repo_git, &["branch", "-f", "issue-41", "main"]);
    let github = FakeGitHub::default();

    let err = run(&f, &github).unwrap_err();

    assert!(format!("{err:#}").contains("no commits"), "{err:#}");
    assert!(writes(&github).is_empty());
    assert!(!origin_has(&f, "issue-41"));
}

#[test]
fn a_secret_in_review_or_result_stops_the_publish_without_echoing_it() {
    let f = fixture();
    let prepared = ready(&f);
    fs::write(
        prepared.meta.join("review.md"),
        "Must-fix findings: 0\nkey: ghp_abcdefghijklmnopqrstuvwxyz0123456789\n",
    )
    .unwrap();
    let github = FakeGitHub::default();

    let err = run(&f, &github).unwrap_err();

    let message = format!("{err:#}");
    assert!(
        message.contains("review.md line 2 looks like a secret"),
        "{message}"
    );
    assert!(!message.contains("ghp_abc"), "{message}");
    assert!(writes(&github).is_empty());
    assert!(!origin_has(&f, "issue-41"));
}

#[test]
fn a_huge_file_is_cut_to_the_cap_and_the_body_says_so() {
    let big = "x".repeat(SECTION_CAP * 2);

    let (body, cuts) = pr_body(7, "## Risk: \u{26aa} unknown\n", None, Some(&big), None);

    assert!(body.chars().count() < 65_536, "{}", body.len());
    assert!(
        body.contains("(cut: result.md has 50000 characters"),
        "{body}"
    );
    assert!(body.contains("(no review.md)"), "{body}");
    assert_eq!(cuts.len(), 1);
}

/// Review finding M-4 (issue 123): the risk section had no cap, so an overlong risk reason
/// could by itself push the PR body past GitHub's 65,536-character limit.
#[test]
fn a_huge_risk_section_is_cut_to_what_github_accepts() {
    let long_risk = format!("## Risk: \u{1f534} high\n\n- {}\n", "x".repeat(70_000));

    let (body, cuts) = pr_body(7, &long_risk, None, None, None);

    assert!(body.chars().count() < 65_536, "{}", body.chars().count());
    assert!(body.contains("cut"), "{body}");
    assert_eq!(cuts.len(), 1, "{cuts:?}");
}

/// PR #178 review round 3, M-1: the draft's own reason came after the reviewer's, so a long
/// reviewer reason pushed it past the cap and out of the risk section.
#[test]
fn a_drafts_reason_survives_the_cap_of_a_long_risk_section() {
    let f = fixture();
    let mut task = ready(&f).record;
    task.review = Some(record::ReviewResult {
        round: 1,
        commit: None,
        posted: None,
        must_fix: 2,
        full: true,
        repeat: false,
        risk: Level::High,
        risk_reasons: vec!["x".repeat(4_000)],
        not_run: None,
    });
    let section = risk_section(&task, &["2 must-fix finding(s) left".to_owned()]);

    let (body, _) = pr_body(41, &section, None, None, None);

    let risk_end = body.find("Fixes #41\n").expect(&body);
    assert!(
        body[..risk_end].contains("2 must-fix finding(s) left"),
        "{body}"
    );
}

#[test]
fn a_record_that_names_a_hostile_branch_is_refused() {
    let f = fixture();
    let mut prepared = ready(&f);
    prepared.record.branch = "--upload-pack=x".into();
    record::write(&prepared.meta, &prepared.record).unwrap();
    let github = FakeGitHub::default();

    let err = run(&f, &github).unwrap_err();

    assert!(
        format!("{err:#}").contains("isn't a usable branch name"),
        "{err:#}"
    );
    assert!(writes(&github).is_empty());
}

// ---- Slice 10 review, must-fix 2: the agent's commits must not start CI before anyone looks ----

#[test]
fn a_branch_that_changes_a_workflow_is_refused_before_anything_is_pushed() {
    for path in [
        ".github/workflows/ci.yml",
        ".github/actions/setup/action.yml",
        // GitHub reads these paths as written; sbxm must not be fooled by letter case.
        ".GitHub/Workflows/ci.yml",
    ] {
        let f = fixture();
        ready_with(&f, &["a.txt", path]);
        let before =
            fs::read_to_string(record::task_dir(&f.env.base_dir(), "issue-41").join("task.json"))
                .unwrap();
        let github = FakeGitHub::default();

        let message = format!("{:#}", run(&f, &github).unwrap_err());

        assert!(message.contains(path), "{path}: {message}");
        assert!(
            message.contains("secrets") || message.contains("run"),
            "{message}"
        );
        assert!(
            !origin_has(&f, "issue-41"),
            "{path}: the branch must not have been pushed"
        );
        assert!(writes(&github).is_empty(), "{path}: no PR may be opened");
        let after =
            fs::read_to_string(record::task_dir(&f.env.base_dir(), "issue-41").join("task.json"))
                .unwrap();
        assert_eq!(before, after, "{path}: the task stays ready and unchanged");
    }
}

#[test]
fn only_the_workflow_files_are_named_in_the_refusal() {
    let f = fixture();
    ready_with(&f, &["src/a.rs", ".github/workflows/ci.yml", "README.md"]);

    let message = format!("{:#}", run(&f, &FakeGitHub::default()).unwrap_err());

    assert!(message.contains(".github/workflows/ci.yml"), "{message}");
    assert!(
        !message.contains("src/a.rs") && !message.contains("README.md"),
        "{message}"
    );
}

/// Issue 143, decision 174(e): a spec task can be finished once `ready` (through its sink, not a
/// PR); before that the refusal names the spec form of the review command. The issue 142 version
/// of this test refused it at every stage, since no sink existed yet.
#[test]
fn a_spec_task_is_refused_until_ready_and_may_be_finished_once_ready() {
    let mut record = Record::new(
        &NewTask {
            kind: Kind::Spec,
            number: 0,
            repo: "o/r",
            title: "idea.md",
            base: "main",
            branch: "spec-idea-abc123",
            config_hash: "h",
            id: Some("spec-idea-abc123"),
        },
        0,
        Process::new(1, 0),
    );

    let message = format!("{:#}", check_can_finish(&record, &Probe).unwrap_err());
    assert!(
        message.contains("spec-idea-abc123") && message.contains("not ready"),
        "{message}"
    );
    assert!(message.contains("task review --spec"), "{message}");
    assert!(!message.contains("--issue"), "{message}");

    for (stage, done) in [
        (Stage::Working, Status::Completed),
        (Stage::Gating, Status::Passed),
        (Stage::Reviewing, Status::Completed),
    ] {
        record.advance(stage, 0, Process::new(1, 0)).unwrap();
        record.finish(done).unwrap();
    }
    record.advance(Stage::Ready, 0, Process::new(1, 0)).unwrap();
    check_can_finish(&record, &Probe).unwrap();
}

/// The issue path never publishes a spec task as a PR, even a ready one.
#[test]
fn the_pr_path_refuses_a_spec_task() {
    let f = fixture();
    let spec = f.env.tmp.path().join("idea.md");
    fs::write(&spec, "Build a thing.\n").unwrap();
    let b = backend();
    let github = FakeGitHub::default();
    let source = common::task_fixture::source(&f);
    let prepared = lathe::task::pipeline::prepare_spec(
        &common::task_fixture::ctx(&f, &source, &b, &github),
        &spec,
    )
    .unwrap();

    let result = finish(&f.env.base_dir(), &prepared.record.id, &github, &Probe);

    let message = format!("{:#}", result.unwrap_err());
    assert!(message.contains("never a PR"), "{message}");
    assert!(writes(&github).is_empty());
}

#[test]
fn other_files_under_dot_github_and_look_alike_paths_are_fine() {
    let f = fixture();
    ready_with(
        &f,
        &[
            ".github/ISSUE_TEMPLATE/bug.md",
            ".github/workflows-notes.md",
            "docs/.github/workflows/example.yml",
        ],
    );
    let github = FakeGitHub::default();

    run(&f, &github).unwrap();

    assert!(origin_has(&f, "issue-41"));
}

#[test]
fn a_long_list_of_must_fix_findings_is_cut_and_counted() {
    let mut review = "Must-fix findings: 200\n\n## Must fix\n\n".to_owned();
    for n in 1..=200 {
        review.push_str(&format!(
            "### M-{n}: {}\n\n**Where:** `src/a.rs:{n}`\n\n",
            "t".repeat(100)
        ));
    }

    let section = unresolved_section(&["why".to_owned()], &must_fix_findings(&review, 0));

    assert!(section.chars().count() < 6_000, "{}", section.len());
    assert!(section.contains("- M-1: "), "{section}");
    assert!(!section.contains("- M-200: "), "{section}");
    assert!(section.trim_end().ends_with("more"), "{section}");
}

#[test]
fn one_overlong_must_fix_finding_is_cut_to_the_cap() {
    let review = format!(
        "Must-fix findings: 1\n\n## Must fix\n\n### M-1: {}\n\n**Where:** `{}`\n\n",
        "t".repeat(6_000),
        "w".repeat(6_000)
    );

    let section = unresolved_section(&["why".to_owned()], &must_fix_findings(&review, 0));

    assert!(section.chars().count() <= 5_000, "{}", section.len());
    assert!(section.contains("- M-1: ttt"), "{section}");
    assert!(section.contains("(cut)"), "{section}");
}

#[test]
fn every_multi_finding_unresolved_section_obeys_the_five_thousand_character_cap() {
    // Review S-1, round 2: a first finding that fits, then one that doesn't, must leave room for
    // the `and N more` line, whatever the first one's length.
    for len in 4_700..5_000 {
        let review = format!(
            "Must-fix findings: 2\n\n## Must fix\n\n### M-1: {}\n\n### M-2: second\n\n",
            "t".repeat(len)
        );

        let section = unresolved_section(&["why".to_owned()], &must_fix_findings(&review, 0));

        let chars = section.chars().count();
        assert!(chars <= 5_000, "title length {len} produced {chars} chars");
        assert!(section.contains("- M-1: "), "{len}");
        assert!(
            section.contains("- M-2: ") || section.contains("- and 1 more"),
            "title length {len} lost M-2 without counting it"
        );
    }
}

/// Round 2's narrow review, which repeats only M-1 of round 1's M-1 and M-2.
const NARROW_REVIEW: &str = "Reviewer: codex (default)\n\nMust-fix findings: 1\n\n## Must fix\n\n\
    ### M-1: First problem remains\n\n**Where:** `src/a.rs:5`\n\n**Repeat of:** M-1\n";

/// [`ready`], stopped by a narrow review that repeated M-1, with round 1's M-2 still open.
fn stopped_after_a_narrow_review(f: &Fixture) -> Prepared {
    let mut prepared = ready(f);
    prepared.record.stopped = Some(record::Stopped::RepeatFinding);
    prepared.record.review = Some(record::ReviewResult {
        round: 2,
        commit: None,
        posted: None,
        must_fix: 1,
        full: false,
        repeat: true,
        ..Default::default()
    });
    prepared.record.open_findings = Some(vec![
        record::OpenFinding {
            round: 1,
            id: "M-2".into(),
            title: "Second problem".into(),
            place: Some("`src/b.rs:9`".into()),
        },
        record::OpenFinding {
            round: 2,
            id: "M-1".into(),
            title: "First problem remains".into(),
            place: Some("`src/a.rs:5`".into()),
        },
    ]);
    record::write(&prepared.meta, &prepared.record).unwrap();
    fs::write(prepared.meta.join("review.md"), NARROW_REVIEW).unwrap();
    prepared
}

#[test]
fn a_stopped_narrow_review_lists_every_finding_still_open_from_the_full_review() {
    let f = fixture();
    stopped_after_a_narrow_review(&f);
    let github = FakeGitHub::default();

    run(&f, &github).unwrap();

    let request = only_pr_request(&github);
    assert!(request.draft);
    let section = request.body.split("## Result").next().unwrap();
    assert!(
        section.contains("- M-1 (review 2): First problem remains (`src/a.rs:5`)"),
        "{section}"
    );
    assert!(
        section.contains("- M-2 (review 1): Second problem (`src/b.rs:9`)"),
        "{section}"
    );
}

#[test]
fn an_edited_or_deleted_review_md_cannot_change_the_recorded_open_findings() {
    for edit in [
        Some(
            "Reviewer: codex (default)\n\nMust-fix findings: 1\n\n## Must fix\n\n### M-7: Invented\n",
        ),
        Some("Reviewer: codex (default)\n\nMust-fix findings: 0\n\nNothing found.\n"),
        None,
    ] {
        let f = fixture();
        let prepared = stopped_after_a_narrow_review(&f);
        match edit {
            Some(text) => fs::write(prepared.meta.join("review.md"), text).unwrap(),
            None => fs::remove_file(prepared.meta.join("review.md")).unwrap(),
        }
        let github = FakeGitHub::default();

        run(&f, &github).unwrap();

        let request = only_pr_request(&github);
        assert!(request.draft, "{edit:?}");
        let section = request.body.split("## Result").next().unwrap();
        assert!(
            section.contains("M-2 (review 1): Second problem"),
            "{section}"
        );
        assert!(
            section.contains("M-1 (review 2): First problem remains"),
            "{section}"
        );
        assert!(!section.contains("M-7"), "{section}");
        assert!(!section.contains("review.md has no"), "{section}");
    }
}

#[test]
fn a_secret_in_a_recorded_open_finding_stops_the_publish_without_echoing_it() {
    // Review round 3, M-1: the draft's section comes from task.json, not from a checked file, so
    // a deleted or benign review.md must not let a recorded secret-looking title through.
    for review in [None, Some(REVIEW)] {
        let f = fixture();
        let mut prepared = stopped_after_a_narrow_review(&f);
        prepared.record.open_findings.as_mut().unwrap()[0].title =
            "key ghp_abcdefghijklmnopqrstuvwxyz0123456789".into();
        record::write(&prepared.meta, &prepared.record).unwrap();
        match review {
            Some(text) => fs::write(prepared.meta.join("review.md"), text).unwrap(),
            None => fs::remove_file(prepared.meta.join("review.md")).unwrap(),
        }
        let github = FakeGitHub::default();

        let err = run(&f, &github).unwrap_err();

        let message = format!("{err:#}");
        assert!(message.contains("looks like a secret"), "{message}");
        assert!(message.contains("open findings"), "{message}");
        assert!(!message.contains("ghp_abc"), "{message}");
        assert!(writes(&github).is_empty(), "{review:?}");
        assert!(!origin_has(&f, "issue-41"), "{review:?}");
    }
}

#[test]
fn a_secret_past_the_cut_of_a_long_recorded_finding_still_stops_the_publish() {
    // PR #165 review, M-1: a finding longer than the section's cap is cut, so the check must read
    // the recorded finding itself, not only the cut section.
    let f = fixture();
    let mut prepared = stopped_after_a_narrow_review(&f);
    prepared.record.open_findings.as_mut().unwrap()[0].title = format!(
        "{} ghp_abcdefghijklmnopqrstuvwxyz0123456789",
        "x".repeat(4_843)
    );
    record::write(&prepared.meta, &prepared.record).unwrap();
    let github = FakeGitHub::default();

    let err = run(&f, &github).unwrap_err();

    let message = format!("{err:#}");
    assert!(message.contains("looks like a secret"), "{message}");
    assert!(!message.contains("ghp_abc"), "{message}");
    assert!(writes(&github).is_empty());
    assert!(!origin_has(&f, "issue-41"));
}

/// Round 1's full review: M-1 and M-2.
const FULL_REVIEW: &str = "Reviewer: codex (default)\n\nMust-fix findings: 2\n\n## Must fix\n\n\
    ### M-1: First problem\n\n**Where:** `src/a.rs:1`\n\n\
    ### M-2: Second problem\n\n**Where:** `src/b.rs:9`\n";

#[test]
fn an_older_record_without_open_findings_lists_them_from_its_saved_reviews() {
    // PR #165 review, M-2: a record from before `open_findings` rebuilds the list from its saved
    // review rounds, so a narrow last review.md doesn't hide round 1's M-2.
    let f = fixture();
    let mut prepared = stopped_after_a_narrow_review(&f);
    prepared.record.open_findings = None;
    record::write(&prepared.meta, &prepared.record).unwrap();
    fs::write(prepared.meta.join("review-1.md"), FULL_REVIEW).unwrap();
    fs::write(prepared.meta.join("review-2.md"), NARROW_REVIEW).unwrap();
    let github = FakeGitHub::default();

    run(&f, &github).unwrap();

    let request = only_pr_request(&github);
    assert!(request.draft);
    let section = request.body.split("## Result").next().unwrap();
    assert!(
        section.contains("- M-2 (review 1): Second problem (`src/b.rs:9`)"),
        "{section}"
    );
    assert!(
        section.contains("- M-1 (review 2): First problem remains (`src/a.rs:5`)"),
        "{section}"
    );
    assert!(
        !section.contains("First problem (`src/a.rs:1`)"),
        "{section}"
    );
}

#[test]
fn an_older_record_rebuilds_its_findings_when_review_rounds_do_not_start_at_one() {
    // PR #165 review round 2, M-1: gate failures can use fix rounds before the first review, so
    // the saved reviews may start at review-4.md; none of them may be missed.
    let f = fixture();
    let mut prepared = stopped_after_a_narrow_review(&f);
    prepared.record.open_findings = None;
    record::write(&prepared.meta, &prepared.record).unwrap();
    fs::write(prepared.meta.join("review-4.md"), FULL_REVIEW).unwrap();
    fs::write(prepared.meta.join("review-5.md"), NARROW_REVIEW).unwrap();
    let github = FakeGitHub::default();

    run(&f, &github).unwrap();

    let request = only_pr_request(&github);
    let section = request.body.split("## Result").next().unwrap();
    assert!(
        section.contains("- M-2 (review 4): Second problem (`src/b.rs:9`)"),
        "{section}"
    );
    assert!(
        section.contains("- M-1 (review 5): First problem remains (`src/a.rs:5`)"),
        "{section}"
    );
}

// ---- Issue 198: the in-task review counts as the PR's review ----

/// The tip of the task's branch in its `repo.git`.
fn tip(prepared: &Prepared) -> String {
    git(&prepared.meta.join("repo.git"), &["rev-parse", "issue-41"])
}

/// `review` with a `Scope:` line from the task's base to `end` after its must-fix line, as the
/// reviewer writes it (issue 317, review M-1).
fn scoped(prepared: &Prepared, review: &str, end: &str) -> String {
    let base = git(&prepared.meta.join("repo.git"), &["rev-parse", "main"]);
    let (count, rest) = review.split_at(review.find("Must-fix findings:").unwrap());
    let (line, rest) = rest.split_at(rest.find('\n').unwrap() + 1);
    format!("{count}{line}\nScope: `{base}..{end}`\n{rest}")
}

/// Records a review of `commit` with `must_fix` findings and a high risk, as the in-task review
/// would have, and saves `review` as review.md.
fn reviewed_at(prepared: &mut Prepared, commit: &str, must_fix: u32, review: &str) {
    prepared.record.review = Some(record::ReviewResult {
        round: 1,
        commit: Some(commit.to_owned()),
        posted: None,
        must_fix,
        full: true,
        repeat: false,
        risk: Level::High,
        risk_reasons: vec!["touches the git trust boundary".to_owned()],
        not_run: None,
    });
    record::write(&prepared.meta, &prepared.record).unwrap();
    fs::write(prepared.meta.join("review.md"), review).unwrap();
}

/// The one PR `finish` opened and the one comment it posted, after checking it made exactly
/// those calls, in that order, with the `sbxm/review` status last (issue 317).
fn pr_and_comment(github: &FakeGitHub) -> (lathe::github::PrRequest, u32, String) {
    let calls = writes(github);
    let [
        GhCall::PrCreate(_, request),
        GhCall::PrComment(repo, pr, body),
        GhCall::CommitStatus(..),
    ] = calls.as_slice()
    else {
        panic!("{calls:?}")
    };
    assert_eq!(repo, "o/r");
    (request.clone(), *pr, body.clone())
}

/// The one status `finish` posted, as (repo, commit, status).
fn the_status(github: &FakeGitHub) -> (String, String, lathe::github::CommitStatus) {
    let statuses: Vec<_> = github
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            GhCall::CommitStatus(repo, sha, status) => Some((repo, sha, status)),
            _ => None,
        })
        .collect();
    let [status] = statuses.try_into().unwrap();
    status
}

/// The risk section at the top of `text`: everything before `until`.
fn risk_part<'a>(text: &'a str, until: &str) -> &'a str {
    &text[..text.find(until).expect(text)]
}

#[test]
fn a_ready_task_posts_its_in_task_review_on_the_new_pr_naming_the_reviewed_commit() {
    let f = fixture();
    let mut prepared = ready(&f);
    let commit = tip(&prepared);
    let review = scoped(&prepared, REVIEW, &commit);
    reviewed_at(&mut prepared, &commit, 0, &review);
    let github = FakeGitHub::default();

    let done = run(&f, &github).unwrap();

    let (request, pr, body) = pr_and_comment(&github);
    assert!(!request.draft);
    assert_eq!(done.url, format!("https://github.com/o/r/pull/{pr}"));
    // The risk section first, the same one the PR description opens with (decision 4 of the
    // issue: both come from task.json, so they always agree).
    assert!(body.starts_with("## Risk: \u{1f534} high\n"), "{body}");
    assert_eq!(
        risk_part(&body, "sbxm"),
        risk_part(&request.body, "Fixes #41")
    );
    assert!(body.contains(&commit), "{body}");
    assert!(body.contains("Nothing found."), "{body}");
    assert_eq!(done.review_posted.as_deref(), Some(commit.as_str()));
    let record = reread(&f);
    assert_eq!(record.stage, Stage::Finished);
    assert_eq!(record.pr.as_deref(), Some(done.url.as_str()));
    // PR review round 2, M-1: the proof `task review --pr` goes by, written after the post.
    assert_eq!(record.review.unwrap().posted, Some(commit.clone()));
    assert_eq!(
        lathe::task::finish::reviewed_pr_task(&f.env.base_dir(), "o/r", pr),
        Some(("issue-41".to_owned(), commit))
    );
}

#[test]
fn a_draft_pr_gets_the_failing_in_task_review_posted_the_same_way() {
    let f = fixture();
    let mut prepared = ready(&f);
    let commit = tip(&prepared);
    let review = scoped(&prepared, REVIEW_WITH_MUST_FIX, &commit);
    reviewed_at(&mut prepared, &commit, 2, &review);
    let github = FakeGitHub::default();

    let done = run(&f, &github).unwrap();

    let (request, _, body) = pr_and_comment(&github);
    assert!(request.draft && done.draft);
    assert!(body.starts_with("## Risk: \u{1f534} high\n"), "{body}");
    // The draft's must-fix reason is in both risk sections alike.
    assert_eq!(
        risk_part(&body, "sbxm"),
        risk_part(&request.body, "Fixes #41")
    );
    assert!(body.contains("2 must-fix finding(s) left"), "{body}");
    assert!(body.contains(&commit), "{body}");
    assert!(body.contains("The lock is never released"), "{body}");
    assert_eq!(done.review_posted.as_deref(), Some(commit.as_str()));
}

/// Issue 228: the risk section with `reason` as its one reason, as the PR description and the
/// in-task review comment carry it, after checking the two are byte for byte the same.
fn risk_sections_with(reason: &str) -> String {
    let f = fixture();
    let mut prepared = ready(&f);
    let commit = tip(&prepared);
    let review = scoped(&prepared, REVIEW, &commit);
    reviewed_at(&mut prepared, &commit, 0, &review);
    prepared.record.review.as_mut().unwrap().risk_reasons = vec![reason.to_owned()];
    record::write(&prepared.meta, &prepared.record).unwrap();
    let github = FakeGitHub::default();

    run(&f, &github).unwrap();

    let (request, _, body) = pr_and_comment(&github);
    let in_comment = risk_part(&body, "sbxm in-task review");
    let in_description = risk_part(&request.body, "Fixes #41");
    assert_eq!(in_comment, in_description);
    in_description.to_owned()
}

/// A reason whose risk section, once rendered and neutralised, is `len` characters, for a
/// reason starting with `prefix`, which neutralising makes `neutralised_extra` characters longer.
fn reason_of_section_len(len: usize, prefix: &str, neutralised_extra: usize) -> String {
    let one = lathe::task::risk::render_section(Level::High, &["x".to_owned()]);
    let fill =
        len + 1 - one.trim_end().chars().count() - prefix.chars().count() - neutralised_extra;
    format!("{prefix}{}", "x".repeat(fill))
}

#[test]
fn a_risk_reason_with_a_mention_is_the_same_neutralised_text_in_the_pr_and_its_comment() {
    let section = risk_sections_with("ask @user first");
    assert!(section.contains("ask @\u{200b}user first"), "{section}");
}

#[test]
fn a_risk_reason_with_a_closing_reference_is_the_same_neutralised_text_in_the_pr_and_its_comment() {
    for (reason, active) in [
        ("fixes #12 too", "fixes #12"),
        ("closes owner/repo#3 too", "closes owner/repo#3"),
        (
            "resolves https://github.com/o/r/issues/5 too",
            "resolves https://",
        ),
    ] {
        let section = risk_sections_with(reason);
        assert!(!section.contains(active), "{section}");
        assert!(section.contains('\u{200b}'), "{section}");
    }
}

#[test]
fn a_risk_section_at_the_cap_once_neutralised_is_whole_and_the_same_in_the_pr_and_its_comment() {
    let cap = lathe::task::risk::RISK_CAP;
    let section = risk_sections_with(&reason_of_section_len(cap, "@user fixes #12 ", 2));
    assert_eq!(section.trim_end().chars().count(), cap, "{section}");
    assert!(!section.contains("(cut:"), "{section}");
    assert!(
        section.contains("@\u{200b}user fixes\u{200b} #12"),
        "{section}"
    );
}

#[test]
fn a_risk_section_one_over_the_cap_once_neutralised_is_cut_the_same_in_the_pr_and_its_comment() {
    let cap = lathe::task::risk::RISK_CAP;
    let section = risk_sections_with(&reason_of_section_len(cap + 1, "@user fixes #12 ", 2));
    assert!(
        section.contains(&format!(
            "(cut: the risk section has {} characters",
            cap + 1
        )),
        "{section}"
    );
    assert!(
        section.contains("@\u{200b}user fixes\u{200b} #12"),
        "{section}"
    );
}

#[test]
fn a_review_of_another_commit_is_not_posted_as_the_prs_review() {
    let f = fixture();
    let mut prepared = ready(&f);
    let base = git(&prepared.meta.join("repo.git"), &["rev-parse", "main"]);
    reviewed_at(&mut prepared, &base, 0, REVIEW);
    let github = FakeGitHub::default();

    let done = run(&f, &github).unwrap();

    only_pr_request(&github);
    assert!(done.review_posted.is_none());
}

#[test]
fn a_review_that_cannot_be_posted_leaves_the_pr_recorded_and_says_how_to_go_on() {
    let f = fixture();
    let mut prepared = ready(&f);
    let commit = tip(&prepared);
    reviewed_at(&mut prepared, &commit, 0, REVIEW);
    let github = FakeGitHub::default().failing_comments("HTTP 502");

    let message = format!("{:#}", run(&f, &github).unwrap_err());

    let record = reread(&f);
    let url = record.pr.clone().expect("the PR is recorded");
    assert_eq!(record.stage, Stage::Finished);
    assert!(message.contains(&url), "{message}");
    assert!(message.contains("HTTP 502"), "{message}");
    // PR review M-2: the only way on is a review that posts a whole comment; the saved review.md
    // alone has neither the risk section nor the commit.
    assert!(!message.contains("gh pr comment"), "{message}");
    assert!(!message.contains("review.md"), "{message}");
    // No `--force`: with no post recorded, the PR is reviewed as usual.
    assert!(
        message.contains(&format!(
            "`sbxm task review --pr {} --repo {} --base {}`",
            url.rsplit('/').next().unwrap(),
            record.repo,
            record.base
        )),
        "{message}"
    );
    assert!(
        record.notes.iter().any(|n| n.contains("not posted")),
        "{:?}",
        record.notes
    );
    // And the task doesn't count as the PR's review: nothing was posted.
    assert_eq!(record.review.as_ref().unwrap().posted, None);
    let number = url.rsplit('/').next().unwrap().parse().unwrap();
    assert_eq!(
        lathe::task::finish::reviewed_pr_task(&f.env.base_dir(), &record.repo, number),
        None
    );
}

// ---- Issue 317: the `sbxm/review` status on the reviewed commit ----

#[test]
fn a_clean_in_task_review_posts_success_on_the_reviewed_commit() {
    let f = fixture();
    let mut prepared = ready(&f);
    let commit = tip(&prepared);
    let review = scoped(&prepared, REVIEW, &commit);
    reviewed_at(&mut prepared, &commit, 0, &review);
    let github = FakeGitHub::default();

    let done = run(&f, &github).unwrap();

    pr_and_comment(&github);
    let (repo, sha, status) = the_status(&github);
    assert_eq!((repo.as_str(), sha.as_str()), ("o/r", commit.as_str()));
    assert_eq!(status.state, lathe::github::StatusState::Success);
    assert_eq!(status.context, "sbxm/review");
    // The risk level is the recorded one, and doesn't change the state.
    assert!(
        status
            .description
            .starts_with("0 must-fix, 0 questions, risk high"),
        "{status:?}"
    );
    assert!(done.warnings.is_empty(), "{:?}", done.warnings);
}

#[test]
fn a_draft_with_must_fix_left_posts_failure_on_the_reviewed_commit() {
    let f = fixture();
    let mut prepared = ready(&f);
    let commit = tip(&prepared);
    let review = scoped(&prepared, REVIEW_WITH_MUST_FIX, &commit);
    reviewed_at(&mut prepared, &commit, 2, &review);
    let github = FakeGitHub::default();

    let done = run(&f, &github).unwrap();

    assert!(done.draft);
    let (_, sha, status) = the_status(&github);
    assert_eq!(sha, commit);
    assert_eq!(status.state, lathe::github::StatusState::Failure);
    assert!(status.description.starts_with("2 must-fix"), "{status:?}");
}

#[test]
fn a_failed_status_is_a_warning_and_the_finish_and_its_comment_stand() {
    let f = fixture();
    let mut prepared = ready(&f);
    let commit = tip(&prepared);
    let review = scoped(&prepared, REVIEW, &commit);
    reviewed_at(&mut prepared, &commit, 0, &review);
    let github = FakeGitHub::default().failing_statuses("HTTP 403");

    let done = run(&f, &github).unwrap();

    let (_, pr, _) = pr_and_comment(&github);
    let [warning] = done.warnings.as_slice() else {
        panic!("{:?}", done.warnings)
    };
    assert!(
        warning.contains(&format!("sbxm/review status on commit {commit}")),
        "{warning}"
    );
    assert!(warning.contains("HTTP 403"), "{warning}");
    // The in-task review is recorded as the head's, so only `--force` reviews it again.
    assert!(
        warning.contains(&format!(
            "`sbxm task review --pr {pr} --repo o/r --base main --force`"
        )),
        "{warning}"
    );
    let record = reread(&f);
    assert_eq!(record.stage, Stage::Finished);
    assert_eq!(record.review.unwrap().posted, Some(commit));
}

#[test]
fn a_comment_that_fails_posts_no_status() {
    let f = fixture();
    let mut prepared = ready(&f);
    let commit = tip(&prepared);
    let review = scoped(&prepared, REVIEW, &commit);
    reviewed_at(&mut prepared, &commit, 0, &review);
    let github = FakeGitHub::default().failing_comments("HTTP 502");

    run(&f, &github).unwrap_err();

    assert!(
        !github
            .calls()
            .iter()
            .any(|c| matches!(c, GhCall::CommitStatus(..)))
    );
}

#[test]
fn a_review_scoped_to_another_commit_posts_no_status_and_the_comment_stands() {
    let f = fixture();
    let mut prepared = ready(&f);
    let commit = tip(&prepared);
    let other = git(&prepared.meta.join("repo.git"), &["rev-parse", "main"]);
    let review = scoped(&prepared, REVIEW, &other);
    reviewed_at(&mut prepared, &commit, 0, &review);
    let github = FakeGitHub::default();

    let done = run(&f, &github).unwrap();

    let calls = writes(&github);
    assert!(
        matches!(
            calls.as_slice(),
            [GhCall::PrCreate(..), GhCall::PrComment(..)]
        ),
        "{calls:?}"
    );
    let [warning] = done.warnings.as_slice() else {
        panic!("{:?}", done.warnings)
    };
    assert!(
        warning.contains(&format!(
            "the review's Scope ends at {other}, not at the reviewed commit {commit}"
        )),
        "{warning}"
    );
    assert!(warning.contains("--force`"), "{warning}");
}

#[test]
fn a_review_without_a_scope_posts_no_status() {
    let f = fixture();
    let mut prepared = ready(&f);
    let commit = tip(&prepared);
    reviewed_at(&mut prepared, &commit, 0, REVIEW);
    let github = FakeGitHub::default();

    let done = run(&f, &github).unwrap();

    assert!(
        !github
            .calls()
            .iter()
            .any(|c| matches!(c, GhCall::CommitStatus(..)))
    );
    let [warning] = done.warnings.as_slice() else {
        panic!("{:?}", done.warnings)
    };
    assert!(
        warning.contains(&format!(
            "the review has no `Scope: <base>..<head>` line to show it covered commit {commit}"
        )),
        "{warning}"
    );
}

#[test]
fn a_scope_ending_at_a_revision_of_the_reviewed_commit_posts_no_status() {
    for suffix in ["^1", "~1"] {
        let f = fixture();
        let mut prepared = ready(&f);
        let commit = tip(&prepared);
        let review = scoped(&prepared, REVIEW, &format!("{commit}{suffix}"));
        reviewed_at(&mut prepared, &commit, 0, &review);
        let github = FakeGitHub::default();

        let done = run(&f, &github).unwrap();

        let calls = writes(&github);
        assert!(
            matches!(
                calls.as_slice(),
                [GhCall::PrCreate(..), GhCall::PrComment(..)]
            ),
            "{suffix}: {calls:?}"
        );
        let [warning] = done.warnings.as_slice() else {
            panic!("{suffix}: {:?}", done.warnings)
        };
        assert!(warning.contains(&format!("{commit}{suffix}")), "{warning}");
        assert!(
            warning.contains(&format!("the reviewed commit {commit}")),
            "{warning}"
        );
        assert!(warning.contains("--force`"), "{warning}");
    }
}

fn listed(number: u32, head: &str, base: &str) -> ListedPr {
    ListedPr {
        number,
        url: format!("https://github.com/o/r/pull/{number}"),
        head_ref: head.into(),
        base_ref: base.into(),
        is_cross_repository: false,
    }
}

fn pr_creates(github: &FakeGitHub) -> usize {
    github
        .calls()
        .iter()
        .filter(|c| matches!(c, GhCall::PrCreate(..)))
        .count()
}

/// Issue 60: GitHub opened the PR but its answer was lost. The lookup after the failed create
/// finds it, so the task ends `finished` with its URL and no second create.
#[test]
fn a_pr_opened_remotely_whose_answer_was_lost_is_adopted_after_the_failed_create() {
    let f = fixture();
    ready(&f);
    let lost = FakeGitHub::default().failing_pr_create("gh: HTTP 502", true);

    let done = run(&f, &lost).unwrap();

    assert_eq!(pr_creates(&lost), 1, "{:?}", lost.calls());
    let record = reread(&f);
    assert_eq!((record.stage, record.status), (Stage::Finished, Status::Ok));
    assert_eq!(record.pr.as_deref(), Some(done.url.as_str()));
    assert!(done.adopted);
    assert!(record.notes.is_empty(), "{:?}", record.notes);
}

/// Issue 60, the acceptance criterion: the create failed and the PR wasn't visible yet, so the
/// task stayed `ready`; the next `task finish` finds the PR, records it and creates nothing.
#[test]
fn the_next_finish_adopts_a_pr_the_failed_create_opened_without_creating_another() {
    let f = fixture();
    ready(&f);
    let down = FakeGitHub::default().failing_pr_create("gh: HTTP 502", false);
    let err = run(&f, &down).unwrap_err();
    assert!(format!("{err:#}").contains("gh: HTTP 502"), "{err:#}");
    assert_eq!(reread(&f).stage, Stage::Ready);

    let up =
        FakeGitHub::default().with_listed_pr("o/r", listed(9, "issue-41", "main"), PrState::Open);
    let done = run(&f, &up).unwrap();

    assert_eq!(pr_creates(&up), 0, "{:?}", up.calls());
    assert_eq!(done.url, "https://github.com/o/r/pull/9");
    assert!(done.adopted);
    let record = reread(&f);
    assert_eq!((record.stage, record.status), (Stage::Finished, Status::Ok));
    assert_eq!(record.pr.as_deref(), Some("https://github.com/o/r/pull/9"));
    assert!(record.notes.is_empty(), "{:?}", record.notes);
}

#[test]
fn a_matching_open_pr_found_before_the_create_is_adopted_and_none_is_created() {
    let f = fixture();
    ready(&f);
    let github =
        FakeGitHub::default().with_listed_pr("o/r", listed(9, "issue-41", "main"), PrState::Open);

    let done = run(&f, &github).unwrap();

    assert_eq!(pr_creates(&github), 0, "{:?}", github.calls());
    assert_eq!(
        github.calls()[0],
        GhCall::OpenPrFor("o/r".into(), "issue-41".into(), "main".into())
    );
    assert!(origin_has(&f, "issue-41"));
    assert_eq!(done.url, "https://github.com/o/r/pull/9");
    assert_eq!(reread(&f).stage, Stage::Finished);
}

#[test]
fn no_open_pr_of_the_branch_means_one_is_created_as_before() {
    let f = fixture();
    ready(&f);
    let github = FakeGitHub::default();

    let done = run(&f, &github).unwrap();

    assert_eq!(pr_creates(&github), 1);
    assert!(!done.adopted);
    assert_eq!(reread(&f).stage, Stage::Finished);
}

/// An open PR of the branch into another base is named, not adopted, and no second PR is made;
/// nothing is pushed either, since a push would move that PR's head.
#[test]
fn an_open_pr_of_the_branch_on_another_base_is_named_and_nothing_is_pushed_or_created() {
    let f = fixture();
    let prepared = ready(&f);
    let before = fs::read_to_string(prepared.meta.join("task.json")).unwrap();
    let github = FakeGitHub::default().with_listed_pr(
        "o/r",
        listed(12, "issue-41", "release"),
        PrState::Open,
    );

    let err = run(&f, &github).unwrap_err();

    let message = format!("{err:#}");
    assert!(
        message.contains("https://github.com/o/r/pull/12"),
        "{message}"
    );
    assert!(message.contains("release"), "{message}");
    assert_eq!(pr_creates(&github), 0);
    assert!(!origin_has(&f, "issue-41"));
    assert_eq!(
        fs::read_to_string(prepared.meta.join("task.json")).unwrap(),
        before
    );
}

#[test]
fn a_closed_or_merged_pr_of_the_branch_is_not_adopted_and_one_is_created() {
    for state in [PrState::Closed, PrState::Merged] {
        let f = fixture();
        ready(&f);
        let github =
            FakeGitHub::default().with_listed_pr("o/r", listed(99, "issue-41", "main"), state);

        let done = run(&f, &github).unwrap();

        assert_eq!(pr_creates(&github), 1, "{state:?}");
        assert!(!done.adopted, "{state:?}");
        assert_ne!(done.url, "https://github.com/o/r/pull/99", "{state:?}");
    }
}

/// Only a PR whose repo, head and base all match is adopted: a fork's branch of the same name, a
/// PR of another repo or of another head is not this task's, and a PR is created.
#[test]
fn a_pr_differing_in_repo_or_head_is_not_adopted_and_one_is_created() {
    let fork = ListedPr {
        is_cross_repository: true,
        ..listed(9, "issue-41", "main")
    };
    let cases = [
        ("o/r", fork),
        ("x/y", listed(9, "issue-41", "main")),
        ("o/r", listed(9, "issue-410", "main")),
    ];
    for (repo, pr) in cases {
        let f = fixture();
        ready(&f);
        let github = FakeGitHub::default().with_listed_pr(repo, pr.clone(), PrState::Open);

        let done = run(&f, &github).unwrap();

        assert_eq!(pr_creates(&github), 1, "{repo} {pr:?}");
        assert!(!done.adopted, "{repo} {pr:?}");
    }
}

#[test]
fn a_lookup_that_fails_before_the_create_pushes_and_creates_nothing() {
    let f = fixture();
    let prepared = ready(&f);
    let before = fs::read_to_string(prepared.meta.join("task.json")).unwrap();
    let github = FakeGitHub::default().failing_pr_lookup_from(1);

    let err = run(&f, &github).unwrap_err();

    assert!(format!("{err:#}").contains("gh pr list"), "{err:#}");
    assert_eq!(pr_creates(&github), 0);
    assert!(!origin_has(&f, "issue-41"));
    assert_eq!(
        fs::read_to_string(prepared.meta.join("task.json")).unwrap(),
        before
    );
}

/// The create's own error is kept, never parsed: when the lookup after it can't answer, the task
/// stays `ready` with the retry note and that error.
#[test]
fn a_failed_create_whose_lookup_also_fails_keeps_the_retry_note_and_the_create_error() {
    let f = fixture();
    ready(&f);
    let github = FakeGitHub::default()
        .failing_pr_create("a pull request for branch issue-41 already exists", true)
        .failing_pr_lookup_from(2);

    let err = run(&f, &github).unwrap_err();

    let message = format!("{err:#}");
    assert!(message.contains("could not open the PR"), "{message}");
    assert!(message.contains("already exists"), "{message}");
    let record = reread(&f);
    assert_eq!((record.stage, record.status), (Stage::Ready, Status::Ok));
    assert!(record.pr.is_none());
    assert_eq!(record.notes.len(), 1, "{:?}", record.notes);
}

/// What `finish` asked of GitHub besides looking up the branch's open PR (issue 60).
fn writes(github: &FakeGitHub) -> Vec<GhCall> {
    github
        .calls()
        .into_iter()
        // The comment on the issue (issue 430) is `task_finish_issue_comment.rs`'s to test.
        .filter(|c| {
            !matches!(
                c,
                GhCall::OpenPrFor(..) | GhCall::IssueComment(..) | GhCall::IssueCommentEdit(..)
            )
        })
        .collect()
}
