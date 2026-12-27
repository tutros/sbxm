//! M2b slice 2: `FakeGitHub` records calls and is scripted per test (spec §9).

use lathe::github::fake::{FakeGitHub, GhCall};
use lathe::github::{
    CommitStatus, GitHubBackend, Issue, IssueRequest, IssueText, ListedPr, PrInfo, PrRequest,
    PrState, StatusState,
};

fn issue(number: u32) -> Issue {
    Issue {
        number,
        open: true,
        title: format!("issue {number}"),
        labels: vec!["bug".into()],
        body: String::new(),
    }
}

fn pr_info() -> PrInfo {
    PrInfo {
        number: 5,
        head_ref: "feature".into(),
        head_oid: "0000000000000000000000000000000000000000".into(),
        is_cross_repository: false,
        head_repo: String::new(),
        state: PrState::Open,
        title: "t".into(),
        body: "b".into(),
        closing_issues: vec![4],
        base_moved: false,
    }
}

#[test]
fn scripted_answers_come_back_and_every_call_is_recorded_in_order() {
    let fake = FakeGitHub::default()
        .with_user("tutros")
        .with_default_branch("main")
        .with_open_issues(vec![issue(1), issue(2)])
        .with_issue_text(IssueText {
            number: 1,
            title: "issue 1".into(),
            state: "OPEN".into(),
            text: "text".into(),
        })
        .with_pr(pr_info())
        .with_labels(&["bug", "must-fix"]);

    assert_eq!(fake.whoami().unwrap(), "tutros");
    assert_eq!(fake.default_branch("o/r").unwrap(), "main");
    assert_eq!(fake.issues_open("o/r").unwrap().len(), 2);
    assert_eq!(fake.issue("o/r", 1).unwrap().text, "text");
    assert_eq!(fake.pr("o/r", 5).unwrap().head_ref, "feature");
    assert_eq!(fake.labels("o/r").unwrap(), ["bug", "must-fix"]);

    assert_eq!(
        fake.calls(),
        [
            GhCall::Whoami,
            GhCall::DefaultBranch("o/r".into()),
            GhCall::IssuesOpen("o/r".into()),
            GhCall::Issue("o/r".into(), 1),
            GhCall::Pr("o/r".into(), 5),
            GhCall::Labels("o/r".into()),
        ]
    );
}

#[test]
fn something_unscripted_is_an_error_naming_it() {
    let fake = FakeGitHub::default();
    let message = format!("{:#}", fake.issue("o/r", 9).unwrap_err());
    assert!(message.contains("issue 9"), "{message}");
    let message = format!("{:#}", fake.pr("o/r", 9).unwrap_err());
    assert!(message.contains("pr 9"), "{message}");
}

#[test]
fn writes_are_recorded_and_answered_with_plausible_values() {
    let fake = FakeGitHub::default().with_next_issue_number(60);
    let request = PrRequest {
        head: "issue-4".into(),
        base: "main".into(),
        title: "t".into(),
        body: "Fixes #4".into(),
        draft: false,
    };
    let issue_request = IssueRequest {
        title: "F1".into(),
        body: "b".into(),
        labels: vec!["must-fix".into()],
    };

    let url = fake.pr_create("o/r", &request).unwrap();
    fake.pr_comment("o/r", 5, "review").unwrap();
    assert_eq!(fake.issue_create("o/r", &issue_request).unwrap(), 60);
    assert_eq!(fake.issue_create("o/r", &issue_request).unwrap(), 61);

    assert!(url.starts_with("https://github.com/o/r/pull/"), "{url}");
    assert_eq!(
        fake.calls(),
        [
            GhCall::PrCreate("o/r".into(), request),
            GhCall::PrComment("o/r".into(), 5, "review".into()),
            GhCall::IssueCreate("o/r".into(), issue_request.clone()),
            GhCall::IssueCreate("o/r".into(), issue_request),
        ]
    );
}

#[test]
fn a_failing_fake_fails_every_call_but_still_records_it() {
    let fake = FakeGitHub::default().failing("gh is down");
    let message = format!("{:#}", fake.whoami().unwrap_err());
    assert!(message.contains("gh is down"), "{message}");
    assert_eq!(fake.calls(), [GhCall::Whoami]);
}

#[test]
fn a_draft_pr_request_is_recorded_as_a_draft() {
    let fake = FakeGitHub::default();
    let request = PrRequest {
        head: "issue-4".into(),
        base: "main".into(),
        title: "t".into(),
        body: "Fixes #4".into(),
        draft: true,
    };

    fake.pr_create("o/r", &request).unwrap();

    let calls = fake.calls();
    let [GhCall::PrCreate(_, recorded)] = calls.as_slice() else {
        panic!("{calls:?}")
    };
    assert!(recorded.draft);
}

#[test]
fn the_fake_answers_a_pr_merge_state_from_its_scripted_prs() {
    use lathe::github::{PrInfo, PrState};
    let pr = |number, state| PrInfo {
        number,
        head_ref: "b".into(),
        head_oid: "abc".into(),
        is_cross_repository: false,
        head_repo: String::new(),
        state,
        title: "t".into(),
        body: String::new(),
        closing_issues: Vec::new(),
        base_moved: false,
    };
    let gh = lathe::github::fake::FakeGitHub::default()
        .with_pr(pr(7, PrState::Open))
        .with_pr(pr(8, PrState::Open))
        .with_auto_merge(8);
    assert!(!gh.pr_merge_state("o/r", 7).unwrap().auto_merge);
    assert!(gh.pr_merge_state("o/r", 8).unwrap().auto_merge);
    assert!(gh.pr_merge_state("o/r", 9).is_err());
    assert!(
        gh.calls()
            .contains(&lathe::github::fake::GhCall::PrMergeState("o/r".into(), 7))
    );
}

fn a_status() -> CommitStatus {
    CommitStatus {
        state: StatusState::Success,
        context: "sbxm/review".into(),
        description: "0 must-fix".into(),
    }
}

#[test]
fn a_commit_status_is_recorded_and_can_fail_alone() {
    let fake = FakeGitHub::default().failing_statuses("HTTP 422");

    let message = format!(
        "{:#}",
        fake.commit_status("o/r", "abc", &a_status()).unwrap_err()
    );
    fake.pr_comment("o/r", 7, "hi").unwrap();

    assert!(message.contains("HTTP 422"), "{message}");
    assert_eq!(
        fake.calls(),
        [
            GhCall::CommitStatus("o/r".into(), "abc".into(), a_status()),
            GhCall::PrComment("o/r".into(), 7, "hi".into()),
        ]
    );
}

#[test]
fn scripted_pr_comments_come_back_for_their_pr_only_and_the_call_is_recorded() {
    use lathe::github::PrComment;
    let comment = PrComment {
        author: "tutros".into(),
        body: "hello".into(),
    };
    let fake = FakeGitHub::default().with_pr_comments(5, vec![comment.clone()]);

    assert_eq!(fake.pr_comments("o/r", 5).unwrap(), [comment]);
    assert!(fake.pr_comments("o/r", 6).unwrap().is_empty());
    assert_eq!(
        fake.calls(),
        [
            GhCall::PrComments("o/r".into(), 5),
            GhCall::PrComments("o/r".into(), 6)
        ]
    );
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

/// Issue 60: the fake finds an open PR by repo, head and state, preferring the base.
#[test]
fn open_pr_for_finds_only_an_open_same_repo_pr_of_the_head() {
    let fork = ListedPr {
        is_cross_repository: true,
        ..listed(3, "issue-4", "main")
    };
    let fake = FakeGitHub::default()
        .with_listed_pr("o/r", listed(1, "issue-4", "main"), PrState::Merged)
        .with_listed_pr("o/r", fork, PrState::Open)
        .with_listed_pr("x/y", listed(4, "issue-4", "main"), PrState::Open)
        .with_listed_pr("o/r", listed(5, "issue-40", "main"), PrState::Open)
        .with_listed_pr("o/r", listed(6, "issue-4", "release"), PrState::Open)
        .with_listed_pr("o/r", listed(7, "issue-4", "main"), PrState::Open);

    assert_eq!(
        fake.open_pr_for("o/r", "issue-4", "main")
            .unwrap()
            .unwrap()
            .number,
        7
    );
    assert_eq!(
        fake.open_pr_for("o/r", "issue-4", "dev")
            .unwrap()
            .unwrap()
            .number,
        6
    );
    assert_eq!(fake.open_pr_for("o/r", "issue-9", "main").unwrap(), None);
    assert_eq!(
        fake.calls()[0],
        GhCall::OpenPrFor("o/r".into(), "issue-4".into(), "main".into())
    );
}

#[test]
fn a_pr_create_that_fails_after_opening_leaves_a_pr_to_find() {
    let request = PrRequest {
        head: "issue-4".into(),
        base: "main".into(),
        title: "t".into(),
        body: "Fixes #4".into(),
        draft: false,
    };
    let lost = FakeGitHub::default().failing_pr_create("gh: HTTP 502", true);
    let refused = FakeGitHub::default().failing_pr_create("gh: HTTP 502", false);

    assert!(lost.pr_create("o/r", &request).is_err());
    assert!(refused.pr_create("o/r", &request).is_err());

    assert!(
        lost.open_pr_for("o/r", "issue-4", "main")
            .unwrap()
            .is_some()
    );
    assert_eq!(refused.open_pr_for("o/r", "issue-4", "main").unwrap(), None);
}

#[test]
fn pr_lookups_fail_from_the_nth() {
    let fake = FakeGitHub::default().failing_pr_lookup_from(2);

    assert!(fake.open_pr_for("o/r", "issue-4", "main").is_ok());
    assert!(fake.open_pr_for("o/r", "issue-4", "main").is_err());
    assert!(fake.open_pr_for("o/r", "issue-4", "main").is_err());
}
