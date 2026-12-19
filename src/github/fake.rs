//! `FakeGitHub`: records calls, answers from what a test scripted.

use std::sync::Mutex;

use anyhow::{Result, anyhow};

use super::{
    CommitStatus, FailedJob, GitHubBackend, Issue, IssueRequest, IssueText, JobLog, LabelEvent,
    ListedPr, Mergeable, MergedPr, PostedStatus, PrComment, PrFiles, PrInfo, PrMergeState,
    PrRequest, PrState, RunStatus, WorkflowRun,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GhCall {
    Whoami,
    DefaultBranch(String),
    IssuesOpen(String),
    /// Repo, label.
    IssuesOpenLabeled(String, String),
    IssuesLabeled(String, String),
    Issue(String, u32),
    Pr(String, u32),
    PrMergeState(String, u32),
    /// Repo, number, head commit.
    PrArmAutoMerge(String, u32, String),
    PrDisarmAutoMerge(String, u32),
    /// Repo, branch.
    BranchHead(String, String),
    /// Repo, branch.
    BranchExists(String, String),
    /// Repo, head, base.
    OpenPrFor(String, String, String),
    PrCreate(String, PrRequest),
    PrComment(String, u32, String),
    PrComments(String, u32),
    /// Repo, issue, body.
    IssueComment(String, u32, String),
    /// Repo, comment id, body.
    IssueCommentEdit(String, u64, String),
    IssueCreate(String, IssueRequest),
    Labels(String),
    IssuesAll(String, u32),
    IssueEdit(String, u32, String),
    /// Repo, number, labels added, labels removed.
    IssueLabels(String, u32, Vec<String>, Vec<String>),
    /// Repo, commit, status.
    CommitStatus(String, String, CommitStatus),
    /// Repo, commit, context.
    CommitStatusState(String, String, String),
    /// Repo, commit.
    CommitRuns(String, String),
    /// Repo, run id.
    RunRerunFailed(String, u64),
    /// Repo, run id.
    RunFailedLog(String, u64),
    RunFailedSteps(String, u64),
    PrMergeCommit(String, u32),
    PrFiles(String, u32),
    PrLabels(String, u32),
    IssueLabelNames(String, u32),
    /// Repo, number, label.
    PrRemoveLabel(String, u32, String),
    /// Repo, commit.
    CommitStatuses(String, String),
    IssueCommentBodies(String, u32),
    LabelEvents(String, u32),
    PrMergedAt(String, u32),
    /// Repo, day.
    PrsMergedSince(String, String),
    /// Repo, branch, folder.
    DirFiles(String, String, String),
    /// Repo, branch, path.
    FileText(String, String, String),
    /// Repo, branch.
    RepoPaths(String, String),
    PrsOpen(String),
}

#[derive(Default)]
pub struct FakeGitHub {
    user: String,
    default_branch: String,
    open_issues: Mutex<Vec<Issue>>,
    issue_texts: Vec<IssueText>,
    prs: Mutex<Vec<PrInfo>>,
    /// The scripted PRs with auto-merge armed.
    auto_merge: Mutex<Vec<u32>>,
    /// The scripted draft PRs.
    drafts: Vec<u32>,
    /// What `pr_merge_state` says of a PR's mergeability; mergeable when not scripted.
    mergeable: Mutex<Vec<(u32, Mergeable)>>,
    /// What `branch_head` answers, by branch.
    branch_heads: Mutex<Vec<(String, String)>>,
    disarm_failure: Option<String>,
    /// How many of the first `pr_disarm_auto_merge` calls fail, with the message.
    disarm_failures_first: Mutex<(u32, String)>,
    /// What `open_pr_for` searches: repo, PR, state. `pr_create` adds the PRs it opens.
    listed: Mutex<Vec<(String, ListedPr, PrState)>>,
    lookups: Mutex<usize>,
    fail_lookup_from: Option<usize>,
    create_failure: Option<(String, bool)>,
    pr_comments: Vec<(u32, Vec<PrComment>)>,
    labels: Vec<String>,
    /// Every issue in any state: the scripted ones, then those created through the fake.
    all_issues: Mutex<Vec<Issue>>,
    next_issue: Mutex<u32>,
    creates: Mutex<usize>,
    edits: Mutex<usize>,
    fail_create_at: Option<usize>,
    fail_edit_at: Option<usize>,
    fail_issues_all: bool,
    issues_labeled_failure: Option<String>,
    failure: Option<String>,
    comment_failure: Option<String>,
    /// The id the next `issue_comment` returns; 1 when not scripted.
    next_comment_id: Mutex<u64>,
    /// The issues whose `issue_comment` fails.
    failing_issue_comments: Mutex<Vec<u32>>,
    failing_comment_edits: bool,
    status_failure: Option<String>,
    status_state_failure: Option<String>,
    /// The statuses `commit_status` posted, by commit, oldest first: what `commit_status_state`
    /// reads.
    statuses: Mutex<Vec<(String, CommitStatus)>>,
    arm_failure: Option<String>,
    /// What `commit_runs` answers, by commit; no runs for a commit not scripted.
    runs: Mutex<Vec<(String, Vec<WorkflowRun>)>>,
    /// What `run_failed_log` answers, by run; no failed jobs for a run not scripted.
    run_logs: Mutex<Vec<(u64, Vec<JobLog>)>>,
    run_steps: Mutex<Vec<(u64, Vec<FailedJob>)>>,
    run_steps_failure: Mutex<Option<String>>,
    /// What `pr_merge_commit` answers, by PR; not merged when not scripted.
    merge_commits: Mutex<Vec<(u32, String)>>,
    /// What `pr_files` answers, by PR; an error for a PR not scripted.
    pr_files: Vec<(u32, PrFiles)>,
    /// What `pr_labels` answers, by PR; none for a PR not scripted. `pr_remove_label` takes
    /// from it.
    pr_labels: Mutex<Vec<(u32, Vec<String>)>>,
    pr_labels_failure: Option<String>,
    remove_label_failure: Option<String>,
    /// Only `issue_labels` fails (and is still recorded; issue 623).
    issue_labels_failure: Option<String>,
    /// What `issue_label_names` answers, by issue, before the open issues' labels (issue 709).
    issue_label_names: Vec<(u32, Vec<String>)>,
    issue_label_reads_failure: Option<String>,
    /// What `commit_statuses` answers, by commit; none for a commit not scripted.
    posted_statuses: Vec<(String, Vec<PostedStatus>)>,
    statuses_failure: Option<String>,
    /// What `issue_comment_bodies` answers, by issue, oldest first: the scripted ones, then those
    /// `issue_comment` posted (issue 550).
    issue_comments: Mutex<Vec<(u32, String)>>,
    issue_comments_failure: Option<String>,
    /// What `label_events` answers, by PR; none for a PR not scripted.
    label_events: Mutex<Vec<(u32, Vec<LabelEvent>)>>,
    label_events_failure: Mutex<Option<String>>,
    /// What `pr_merged_at` answers, by PR; not merged when not scripted.
    merged_at: Mutex<Vec<(u32, u64)>>,
    /// The next `issues_open` fails with this, once (issue 687).
    issues_open_failure: Mutex<Option<String>>,
    /// The files of the default branch, by path (issue 714): `None` when not scripted, and then
    /// `dir_files` and `file_text` fail, so a loop test that scripts none sees no retro alert.
    repo_files: Mutex<Option<Vec<(String, String)>>>,
    /// What `prs_merged_since` lists from (issue 714); none when not scripted.
    merged_prs: Mutex<Vec<MergedPr>>,
    /// `dir_files`, `file_text` and `prs_merged_since` fail with this while set (issue 714).
    retro_reads_failure: Mutex<Option<String>>,
    calls: Mutex<Vec<GhCall>>,
}

impl FakeGitHub {
    pub fn with_user(mut self, user: &str) -> Self {
        self.user = user.to_owned();
        self
    }

    pub fn with_default_branch(mut self, branch: &str) -> Self {
        self.default_branch = branch.to_owned();
        self
    }

    pub fn with_open_issues(self, issues: Vec<Issue>) -> Self {
        Self {
            open_issues: Mutex::new(issues),
            ..self
        }
    }

    /// Changes what `issues_open` returns from now on, e.g. to model an issue closing or becoming
    /// blocked while a `--restart` confirmation is pending (issue #207): a test's
    /// `Confirm::confirm` can call this to change the answer `pipeline::choose_issues`' later call
    /// gives, after `check_restartable`'s own call already ran.
    pub fn set_open_issues(&self, issues: Vec<Issue>) {
        *self.open_issues.lock().unwrap() = issues;
    }

    pub fn with_issue_text(mut self, text: IssueText) -> Self {
        self.issue_texts.push(text);
        self
    }

    pub fn with_pr_files(mut self, number: u32, files: PrFiles) -> Self {
        self.pr_files.push((number, files));
        self
    }

    /// The labels PR `number` has (issue 548).
    pub fn with_pr_labels(self, number: u32, labels: &[&str]) -> Self {
        self.set_pr_labels(number, labels);
        self
    }

    /// The labels PR `number` has from now on, as the user labelling it does.
    pub fn set_pr_labels(&self, number: u32, labels: &[&str]) {
        let mut all = self.pr_labels.lock().unwrap();
        all.retain(|(n, _)| *n != number);
        all.push((number, labels.iter().map(|l| (*l).to_owned()).collect()));
    }

    /// The labels PR `number` has now.
    pub fn pr_labels_now(&self, number: u32) -> Vec<String> {
        self.pr_labels
            .lock()
            .unwrap()
            .iter()
            .find(|(n, _)| *n == number)
            .map(|(_, labels)| labels.clone())
            .unwrap_or_default()
    }

    /// Only `pr_labels` fails (and is still recorded).
    pub fn failing_pr_labels(mut self, message: &str) -> Self {
        self.pr_labels_failure = Some(message.to_owned());
        self
    }

    /// Only `pr_remove_label` fails (and is still recorded).
    pub fn failing_label_removal(mut self, message: &str) -> Self {
        self.remove_label_failure = Some(message.to_owned());
        self
    }

    /// Only `issue_labels` fails (and is still recorded; issue 623).
    pub fn failing_issue_labels(mut self, message: &str) -> Self {
        self.issue_labels_failure = Some(message.to_owned());
        self
    }

    /// The labels `issue_label_names` reads on issue `number`, open or closed, listed or not
    /// (issue 709); an issue not scripted here answers with its open issue's labels.
    pub fn with_issue_label_names(mut self, number: u32, labels: &[&str]) -> Self {
        let labels = labels.iter().map(|l| (*l).to_owned()).collect();
        self.issue_label_names.push((number, labels));
        self
    }

    /// Only `issue_label_names` fails (and is still recorded).
    pub fn failing_issue_label_reads(mut self, message: &str) -> Self {
        self.issue_label_reads_failure = Some(message.to_owned());
        self
    }

    /// The statuses posted on commit `sha`, newest first (issue 548).
    pub fn with_statuses(mut self, sha: &str, statuses: Vec<PostedStatus>) -> Self {
        self.posted_statuses.push((sha.to_owned(), statuses));
        self
    }

    /// Only `commit_statuses` fails (and is still recorded).
    pub fn failing_commit_statuses(mut self, message: &str) -> Self {
        self.statuses_failure = Some(message.to_owned());
        self
    }

    pub fn with_pr(self, pr: PrInfo) -> Self {
        self.prs.lock().unwrap().push(pr);
        self
    }

    /// Moves the scripted PR `number`'s head to `head`, as a push onto its branch does.
    pub fn set_pr_head(&self, number: u32, head: &str) {
        for pr in self.prs.lock().unwrap().iter_mut() {
            if pr.number == number {
                pr.head_oid = head.to_owned();
            }
        }
    }

    /// Marks the scripted PR `number` a draft.
    pub fn with_draft(mut self, number: u32) -> Self {
        self.drafts.push(number);
        self
    }

    /// What `pr_merge_state` says of PR `number`'s mergeability from now on.
    pub fn set_mergeable(&self, number: u32, mergeable: Mergeable) {
        let mut all = self.mergeable.lock().unwrap();
        all.retain(|(n, _)| *n != number);
        all.push((number, mergeable));
    }

    pub fn with_mergeable(self, number: u32, mergeable: Mergeable) -> Self {
        self.set_mergeable(number, mergeable);
        self
    }

    /// What `branch_head` answers for `branch` from now on.
    pub fn set_branch_head(&self, branch: &str, head: &str) {
        let mut all = self.branch_heads.lock().unwrap();
        all.retain(|(b, _)| b != branch);
        all.push((branch.to_owned(), head.to_owned()));
    }

    pub fn with_branch_head(self, branch: &str, head: &str) -> Self {
        self.set_branch_head(branch, head);
        self
    }

    /// Only the first `pr_disarm_auto_merge` call fails (and is still recorded); later ones work.
    pub fn failing_first_disarm(self, message: &str) -> Self {
        *self.disarm_failures_first.lock().unwrap() = (1, message.to_owned());
        self
    }

    /// Only `pr_disarm_auto_merge` fails (and is still recorded).
    pub fn failing_disarm(mut self, message: &str) -> Self {
        self.disarm_failure = Some(message.to_owned());
        self
    }

    /// Arms auto-merge on the scripted PR `number`, as `pr_merge_state` reports it.
    pub fn with_auto_merge(self, number: u32) -> Self {
        self.auto_merge.lock().unwrap().push(number);
        self
    }

    /// A PR of `repo` that `open_pr_for` finds while `state` is open.
    pub fn with_listed_pr(self, repo: &str, pr: ListedPr, state: PrState) -> Self {
        self.listed
            .lock()
            .unwrap()
            .push((repo.to_owned(), pr, state));
        self
    }

    /// `pr_create` fails with `message` (and is still recorded); with `opened`, GitHub opened the
    /// PR all the same, as when only its answer is lost, so `open_pr_for` finds it afterwards.
    pub fn failing_pr_create(mut self, message: &str, opened: bool) -> Self {
        self.create_failure = Some((message.to_owned(), opened));
        self
    }

    /// The nth `open_pr_for` (1-based) and every later one fail.
    pub fn failing_pr_lookup_from(mut self, n: usize) -> Self {
        self.fail_lookup_from = Some(n);
        self
    }

    /// What `pr_comments` returns for PR `number` (no comments for a PR not scripted).
    pub fn with_pr_comments(mut self, number: u32, comments: Vec<PrComment>) -> Self {
        self.pr_comments.push((number, comments));
        self
    }

    pub fn with_labels(mut self, labels: &[&str]) -> Self {
        self.labels = labels.iter().map(|l| (*l).to_owned()).collect();
        self
    }

    pub fn with_issues(self, issues: Vec<Issue>) -> Self {
        *self.all_issues.lock().unwrap() = issues;
        self
    }

    /// The nth `issue_create` (1-based) fails and creates nothing.
    pub fn failing_issue_create_at(mut self, n: usize) -> Self {
        self.fail_create_at = Some(n);
        self
    }

    /// The nth `issue_edit` (1-based) fails and changes nothing.
    pub fn failing_issue_edit_at(mut self, n: usize) -> Self {
        self.fail_edit_at = Some(n);
        self
    }

    /// The next `issues_open` fails with `message`; the ones after it answer (issue 687).
    pub fn failing_issues_open_once(self, message: &str) -> Self {
        *self.issues_open_failure.lock().unwrap() = Some(message.to_owned());
        self
    }

    pub fn failing_issues_all(mut self) -> Self {
        self.fail_issues_all = true;
        self
    }

    pub fn with_next_issue_number(self, number: u32) -> Self {
        *self.next_issue.lock().unwrap() = number;
        self
    }

    /// Only `pr_comment` fails (and is still recorded).
    pub fn failing_comments(mut self, message: &str) -> Self {
        self.comment_failure = Some(message.to_owned());
        self
    }

    /// The id the next `issue_comment` returns; each one after it is one higher.
    pub fn with_next_comment_id(self, id: u64) -> Self {
        *self.next_comment_id.lock().unwrap() = id;
        self
    }

    /// `issue_comment` on issue `number` fails (and is still recorded).
    pub fn failing_issue_comments_on(self, number: u32) -> Self {
        self.set_issue_comments_failing(number, true);
        self
    }

    /// Every `issue_comment_edit` fails (and is still recorded).
    pub fn failing_issue_comment_edits(mut self) -> Self {
        self.failing_comment_edits = true;
        self
    }

    /// Only `commit_status` fails (and is still recorded).
    pub fn failing_statuses(mut self, message: &str) -> Self {
        self.status_failure = Some(message.to_owned());
        self
    }

    /// A status already posted on commit `sha`, as if `commit_status` had posted it: what
    /// `commit_status_state` reads (issue 586).
    pub fn with_commit_status(self, sha: &str, status: CommitStatus) -> Self {
        self.statuses.lock().unwrap().push((sha.to_owned(), status));
        self
    }

    /// Only `commit_status_state` fails (and is still recorded).
    pub fn failing_status_state(mut self, message: &str) -> Self {
        self.status_state_failure = Some(message.to_owned());
        self
    }

    /// Only `pr_arm_auto_merge` fails (and is still recorded).
    pub fn failing_arm(mut self, message: &str) -> Self {
        self.arm_failure = Some(message.to_owned());
        self
    }

    /// What `commit_runs` answers for `sha` from now on.
    pub fn set_runs(&self, sha: &str, runs: Vec<WorkflowRun>) {
        let mut all = self.runs.lock().unwrap();
        all.retain(|(s, _)| s != sha);
        all.push((sha.to_owned(), runs));
    }

    pub fn with_runs(self, sha: &str, runs: Vec<WorkflowRun>) -> Self {
        self.set_runs(sha, runs);
        self
    }

    /// What `run_failed_steps` answers for run `id` from now on (none scripted: no failed job).
    pub fn set_run_steps(&self, id: u64, jobs: Vec<FailedJob>) {
        let mut all = self.run_steps.lock().unwrap();
        all.retain(|(i, _)| *i != id);
        all.push((id, jobs));
    }

    pub fn with_run_steps(self, id: u64, jobs: Vec<FailedJob>) -> Self {
        self.set_run_steps(id, jobs);
        self
    }

    /// Makes every `run_failed_steps` fail with `message`.
    pub fn with_run_steps_failure(self, message: &str) -> Self {
        self.set_run_steps_failure(Some(message));
        self
    }

    /// Starts (`Some`) or ends (`None`) the failure of `run_failed_steps`.
    pub fn set_run_steps_failure(&self, message: Option<&str>) {
        *self.run_steps_failure.lock().unwrap() = message.map(str::to_owned);
    }

    /// What `run_failed_log` answers for run `id`.
    pub fn with_run_log(self, id: u64, jobs: Vec<JobLog>) -> Self {
        self.run_logs.lock().unwrap().push((id, jobs));
        self
    }

    /// Merges the scripted PR `number` into `sha`: `pr_merge_commit` names it, and `pr` and
    /// `pr_merge_state` say merged.
    pub fn set_merged(&self, number: u32, sha: &str) {
        let mut all = self.merge_commits.lock().unwrap();
        all.retain(|(n, _)| *n != number);
        all.push((number, sha.to_owned()));
        for pr in self.prs.lock().unwrap().iter_mut() {
            if pr.number == number {
                pr.state = PrState::Merged;
            }
        }
    }

    /// The comments issue `number` has, oldest first (issue 550).
    pub fn with_issue_comments(self, number: u32, bodies: &[&str]) -> Self {
        self.issue_comments
            .lock()
            .unwrap()
            .extend(bodies.iter().map(|b| (number, (*b).to_owned())));
        self
    }

    /// The comments issue `number` has now, oldest first.
    pub fn issue_comments_now(&self, number: u32) -> Vec<String> {
        self.issue_comments
            .lock()
            .unwrap()
            .iter()
            .filter(|(n, _)| *n == number)
            .map(|(_, body)| body.clone())
            .collect()
    }

    /// From now on `issue_comment` on issue `number` fails, or no longer does (issue 550).
    pub fn set_issue_comments_failing(&self, number: u32, failing: bool) {
        let mut all = self.failing_issue_comments.lock().unwrap();
        all.retain(|n| *n != number);
        if failing {
            all.push(number);
        }
    }

    /// From now on `label_events` fails with `message`, or no longer does (issue 550).
    pub fn set_label_events_failure(&self, message: Option<&str>) {
        *self.label_events_failure.lock().unwrap() = message.map(str::to_owned);
    }

    /// Only `issues_labeled` fails (and is still recorded).
    pub fn failing_issues_labeled(mut self, message: &str) -> Self {
        self.issues_labeled_failure = Some(message.to_owned());
        self
    }

    /// Only `issue_comment_bodies` fails (and is still recorded).
    pub fn failing_issue_comment_reads(mut self, message: &str) -> Self {
        self.issue_comments_failure = Some(message.to_owned());
        self
    }

    /// PR `number`'s label history, oldest first (issue 550).
    pub fn set_label_events(&self, number: u32, events: Vec<LabelEvent>) {
        let mut all = self.label_events.lock().unwrap();
        all.retain(|(n, _)| *n != number);
        all.push((number, events));
    }

    /// When PR `number` merged (issue 550).
    pub fn set_merged_at(&self, number: u32, at: u64) {
        let mut all = self.merged_at.lock().unwrap();
        all.retain(|(n, _)| *n != number);
        all.push((number, at));
    }

    /// Every call fails with `message` (and is still recorded).
    pub fn failing(mut self, message: &str) -> Self {
        self.failure = Some(message.to_owned());
        self
    }

    /// The files of the default branch, by path (issue 714); an empty list is a repository with
    /// none.
    pub fn with_repo_files(self, files: &[(&str, &str)]) -> Self {
        self.set_repo_files(files);
        self
    }

    /// The files of the default branch from now on, as a merge landing a file makes them.
    pub fn set_repo_files(&self, files: &[(&str, &str)]) {
        *self.repo_files.lock().unwrap() = Some(
            files
                .iter()
                .map(|(path, text)| ((*path).to_owned(), (*text).to_owned()))
                .collect(),
        );
    }

    /// The merged PRs `prs_merged_since` lists from (issue 714).
    pub fn with_merged_prs(self, prs: Vec<MergedPr>) -> Self {
        *self.merged_prs.lock().unwrap() = prs;
        self
    }

    /// From now on the reads of the retro alert fail with `message`, or no longer do (`None`).
    pub fn set_retro_reads_failing(&self, message: Option<&str>) {
        *self.retro_reads_failure.lock().unwrap() = message.map(str::to_owned);
    }

    fn retro_read(&self, call: GhCall) -> Result<()> {
        self.record(call)?;
        match self.retro_reads_failure.lock().unwrap().as_ref() {
            Some(message) => Err(anyhow!("{message}")),
            None => Ok(()),
        }
    }

    pub fn calls(&self) -> Vec<GhCall> {
        self.calls.lock().unwrap().clone()
    }

    fn record(&self, call: GhCall) -> Result<()> {
        self.calls.lock().unwrap().push(call);
        match &self.failure {
            Some(message) => Err(anyhow!("{message}")),
            None => Ok(()),
        }
    }
}

impl GitHubBackend for FakeGitHub {
    fn whoami(&self) -> Result<String> {
        self.record(GhCall::Whoami)?;
        Ok(self.user.clone())
    }

    fn default_branch(&self, repo: &str) -> Result<String> {
        self.record(GhCall::DefaultBranch(repo.to_owned()))?;
        Ok(self.default_branch.clone())
    }

    fn issues_open(&self, repo: &str) -> Result<Vec<Issue>> {
        self.record(GhCall::IssuesOpen(repo.to_owned()))?;
        if let Some(message) = self.issues_open_failure.lock().unwrap().take() {
            return Err(anyhow!("{message}"));
        }
        Ok(self.open_issues.lock().unwrap().clone())
    }

    /// The scripted open issues and the open ones created through the fake, with the label.
    fn issues_open_labeled(&self, repo: &str, label: &str) -> Result<Vec<Issue>> {
        self.record(GhCall::IssuesOpenLabeled(repo.to_owned(), label.to_owned()))?;
        let mut found: Vec<Issue> = Vec::new();
        let open = self.open_issues.lock().unwrap().clone();
        let created = self.all_issues.lock().unwrap().clone();
        for issue in open
            .into_iter()
            .chain(created.into_iter().filter(|i| i.open))
        {
            if issue.labels.iter().any(|l| l == label)
                && !found.iter().any(|f| f.number == issue.number)
            {
                found.push(issue);
            }
        }
        Ok(found)
    }

    fn issues_labeled(&self, repo: &str, label: &str) -> Result<Vec<Issue>> {
        self.record(GhCall::IssuesLabeled(repo.to_owned(), label.to_owned()))?;
        if let Some(message) = &self.issues_labeled_failure {
            return Err(anyhow!("{message}"));
        }
        let mut found: Vec<Issue> = Vec::new();
        let open = self.open_issues.lock().unwrap().clone();
        let all = self.all_issues.lock().unwrap().clone();
        for issue in open.into_iter().chain(all) {
            if issue.labels.iter().any(|l| l == label)
                && !found.iter().any(|f| f.number == issue.number)
            {
                found.push(issue);
            }
        }
        Ok(found)
    }

    fn issue(&self, repo: &str, number: u32) -> Result<IssueText> {
        self.record(GhCall::Issue(repo.to_owned(), number))?;
        self.issue_texts
            .iter()
            .find(|t| t.number == number)
            .cloned()
            .ok_or_else(|| anyhow!("FakeGitHub: issue {number} is not scripted"))
    }

    fn pr(&self, repo: &str, number: u32) -> Result<PrInfo> {
        self.record(GhCall::Pr(repo.to_owned(), number))?;
        self.prs
            .lock()
            .unwrap()
            .iter()
            .find(|p| p.number == number)
            .cloned()
            .ok_or_else(|| anyhow!("FakeGitHub: pr {number} is not scripted"))
    }

    fn pr_merge_state(&self, repo: &str, number: u32) -> Result<PrMergeState> {
        self.record(GhCall::PrMergeState(repo.to_owned(), number))?;
        let state = self
            .prs
            .lock()
            .unwrap()
            .iter()
            .find(|p| p.number == number)
            .map(|p| p.state)
            .ok_or_else(|| anyhow!("FakeGitHub: pr {number} is not scripted"))?;
        Ok(PrMergeState {
            state,
            auto_merge: self.auto_merge.lock().unwrap().contains(&number),
            draft: self.drafts.contains(&number),
            mergeable: self
                .mergeable
                .lock()
                .unwrap()
                .iter()
                .find(|(n, _)| *n == number)
                .map_or(Mergeable::Mergeable, |(_, m)| *m),
        })
    }

    fn pr_disarm_auto_merge(&self, repo: &str, number: u32) -> Result<()> {
        self.record(GhCall::PrDisarmAutoMerge(repo.to_owned(), number))?;
        if let Some(message) = &self.disarm_failure {
            return Err(anyhow!("{message}"));
        }
        {
            let mut first = self.disarm_failures_first.lock().unwrap();
            if first.0 > 0 {
                first.0 -= 1;
                return Err(anyhow!("{}", first.1));
            }
        }
        self.auto_merge.lock().unwrap().retain(|n| *n != number);
        Ok(())
    }

    fn branch_head(&self, repo: &str, branch: &str) -> Result<String> {
        self.record(GhCall::BranchHead(repo.to_owned(), branch.to_owned()))?;
        self.branch_heads
            .lock()
            .unwrap()
            .iter()
            .find(|(b, _)| b == branch)
            .map(|(_, head)| head.clone())
            .ok_or_else(|| anyhow!("FakeGitHub: branch {branch} is not scripted"))
    }

    /// The branches `branch_head` answers for are the ones that exist.
    fn branch_exists(&self, repo: &str, branch: &str) -> Result<bool> {
        self.record(GhCall::BranchExists(repo.to_owned(), branch.to_owned()))?;
        Ok(self
            .branch_heads
            .lock()
            .unwrap()
            .iter()
            .any(|(b, _)| b == branch))
    }

    fn pr_arm_auto_merge(&self, repo: &str, number: u32, head_commit: &str) -> Result<()> {
        self.record(GhCall::PrArmAutoMerge(
            repo.to_owned(),
            number,
            head_commit.to_owned(),
        ))?;
        if let Some(message) = &self.arm_failure {
            return Err(anyhow!("{message}"));
        }
        self.auto_merge.lock().unwrap().push(number);
        Ok(())
    }

    fn open_pr_for(&self, repo: &str, head: &str, base: &str) -> Result<Option<ListedPr>> {
        self.record(GhCall::OpenPrFor(
            repo.to_owned(),
            head.to_owned(),
            base.to_owned(),
        ))?;
        let attempt = {
            let mut lookups = self.lookups.lock().unwrap();
            *lookups += 1;
            *lookups
        };
        if self.fail_lookup_from.is_some_and(|n| attempt >= n) {
            return Err(anyhow!("FakeGitHub: `gh pr list` {attempt} fails"));
        }
        let listed = self.listed.lock().unwrap();
        let candidates: Vec<&ListedPr> = listed
            .iter()
            .filter(|(r, p, state)| {
                r == repo && *state == PrState::Open && p.head_ref == head && !p.is_cross_repository
            })
            .map(|(_, p, _)| p)
            .collect();
        Ok(candidates
            .iter()
            .find(|p| p.base_ref == base)
            .or(candidates.first())
            .map(|p| (*p).clone()))
    }

    fn pr_create(&self, repo: &str, request: &PrRequest) -> Result<String> {
        self.record(GhCall::PrCreate(repo.to_owned(), request.clone()))?;
        let number = u32::try_from(request.head.len()).unwrap_or(u32::MAX - 1) + 1;
        let url = format!("https://github.com/{repo}/pull/{number}");
        let opened = self
            .create_failure
            .as_ref()
            .is_none_or(|(_, opened)| *opened);
        if opened {
            let pr = ListedPr {
                number,
                url: url.clone(),
                head_ref: request.head.clone(),
                base_ref: request.base.clone(),
                is_cross_repository: false,
            };
            self.listed
                .lock()
                .unwrap()
                .push((repo.to_owned(), pr, PrState::Open));
        }
        match &self.create_failure {
            Some((message, _)) => Err(anyhow!("{message}")),
            None => Ok(url),
        }
    }

    fn pr_comment(&self, repo: &str, number: u32, body: &str) -> Result<()> {
        self.record(GhCall::PrComment(repo.to_owned(), number, body.to_owned()))?;
        match &self.comment_failure {
            Some(message) => Err(anyhow!("{message}")),
            None => Ok(()),
        }
    }

    fn pr_comments(&self, repo: &str, number: u32) -> Result<Vec<PrComment>> {
        self.record(GhCall::PrComments(repo.to_owned(), number))?;
        Ok(self
            .pr_comments
            .iter()
            .find(|(n, _)| *n == number)
            .map(|(_, comments)| comments.clone())
            .unwrap_or_default())
    }

    fn issue_comment(&self, repo: &str, number: u32, body: &str) -> Result<u64> {
        self.record(GhCall::IssueComment(
            repo.to_owned(),
            number,
            body.to_owned(),
        ))?;
        if self
            .failing_issue_comments
            .lock()
            .unwrap()
            .contains(&number)
        {
            return Err(anyhow!("FakeGitHub: the comment on issue {number} fails"));
        }
        self.issue_comments
            .lock()
            .unwrap()
            .push((number, body.to_owned()));
        let mut next = self.next_comment_id.lock().unwrap();
        let id = (*next).max(1);
        *next = id + 1;
        Ok(id)
    }

    fn issue_comment_edit(&self, repo: &str, id: u64, body: &str) -> Result<()> {
        self.record(GhCall::IssueCommentEdit(
            repo.to_owned(),
            id,
            body.to_owned(),
        ))?;
        if self.failing_comment_edits {
            return Err(anyhow!("FakeGitHub: the edit of comment {id} fails"));
        }
        Ok(())
    }

    fn issue_create(&self, repo: &str, request: &IssueRequest) -> Result<u32> {
        self.record(GhCall::IssueCreate(repo.to_owned(), request.clone()))?;
        let attempt = {
            let mut creates = self.creates.lock().unwrap();
            *creates += 1;
            *creates
        };
        if self.fail_create_at == Some(attempt) {
            return Err(anyhow!("FakeGitHub: issue create {attempt} fails"));
        }
        let mut next = self.next_issue.lock().unwrap();
        let number = *next;
        *next += 1;
        self.all_issues.lock().unwrap().push(Issue {
            number,
            open: true,
            title: request.title.clone(),
            labels: request.labels.clone(),
            body: request.body.clone(),
        });
        Ok(number)
    }

    fn labels(&self, repo: &str) -> Result<Vec<String>> {
        self.record(GhCall::Labels(repo.to_owned()))?;
        Ok(self.labels.clone())
    }

    fn issues_all(&self, repo: &str, limit: u32) -> Result<Vec<Issue>> {
        self.record(GhCall::IssuesAll(repo.to_owned(), limit))?;
        if self.fail_issues_all {
            return Err(anyhow!("FakeGitHub: `gh issue list` fails"));
        }
        Ok(self
            .all_issues
            .lock()
            .unwrap()
            .iter()
            .take(limit as usize)
            .cloned()
            .collect())
    }

    fn issue_edit(&self, repo: &str, number: u32, body: &str) -> Result<()> {
        self.record(GhCall::IssueEdit(repo.to_owned(), number, body.to_owned()))?;
        let attempt = {
            let mut edits = self.edits.lock().unwrap();
            *edits += 1;
            *edits
        };
        if self.fail_edit_at == Some(attempt) {
            return Err(anyhow!("FakeGitHub: issue edit {attempt} fails"));
        }
        let mut all = self.all_issues.lock().unwrap();
        match all.iter_mut().find(|i| i.number == number) {
            Some(issue) => {
                issue.body = body.to_owned();
                Ok(())
            }
            None => Err(anyhow!("FakeGitHub: issue {number} does not exist")),
        }
    }

    fn issue_labels(
        &self,
        repo: &str,
        number: u32,
        add: &[String],
        remove: &[String],
    ) -> Result<()> {
        self.record(GhCall::IssueLabels(
            repo.to_owned(),
            number,
            add.to_vec(),
            remove.to_vec(),
        ))?;
        if let Some(message) = &self.issue_labels_failure {
            return Err(anyhow!("{message}"));
        }
        // The same issue in both lists, as GitHub has it once: `issues_open` sees the change too.
        let mut all = self.all_issues.lock().unwrap();
        let mut open = self.open_issues.lock().unwrap();
        let mut found = false;
        for issue in all
            .iter_mut()
            .chain(open.iter_mut())
            .filter(|i| i.number == number)
        {
            found = true;
            issue.labels.retain(|l| !remove.contains(l));
            for label in add {
                if !issue.labels.contains(label) {
                    issue.labels.push(label.clone());
                }
            }
        }
        if !found {
            return Err(anyhow!("FakeGitHub: issue {number} does not exist"));
        }
        Ok(())
    }

    fn commit_status(&self, repo: &str, sha: &str, status: &CommitStatus) -> Result<()> {
        self.record(GhCall::CommitStatus(
            repo.to_owned(),
            sha.to_owned(),
            status.clone(),
        ))?;
        match &self.status_failure {
            Some(message) => Err(anyhow!("{message}")),
            None => {
                self.statuses
                    .lock()
                    .unwrap()
                    .push((sha.to_owned(), status.clone()));
                Ok(())
            }
        }
    }

    fn commit_status_state(&self, repo: &str, sha: &str, context: &str) -> Result<Option<String>> {
        self.record(GhCall::CommitStatusState(
            repo.to_owned(),
            sha.to_owned(),
            context.to_owned(),
        ))?;
        if let Some(message) = &self.status_state_failure {
            return Err(anyhow!("{message}"));
        }
        Ok(self
            .statuses
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(s, status)| s == sha && status.context == context)
            .map(|(_, status)| status.state.word().to_owned()))
    }

    fn commit_runs(&self, repo: &str, sha: &str) -> Result<Vec<WorkflowRun>> {
        self.record(GhCall::CommitRuns(repo.to_owned(), sha.to_owned()))?;
        Ok(self
            .runs
            .lock()
            .unwrap()
            .iter()
            .find(|(s, _)| s == sha)
            .map(|(_, runs)| runs.clone())
            .unwrap_or_default())
    }

    /// As GitHub does: the run's next attempt, queued.
    fn run_rerun_failed(&self, repo: &str, id: u64) -> Result<()> {
        self.record(GhCall::RunRerunFailed(repo.to_owned(), id))?;
        for (_, runs) in self.runs.lock().unwrap().iter_mut() {
            for run in runs.iter_mut().filter(|r| r.id == id) {
                run.attempt += 1;
                run.status = RunStatus::Going;
            }
        }
        Ok(())
    }

    fn run_failed_steps(&self, repo: &str, id: u64) -> Result<Vec<FailedJob>> {
        self.record(GhCall::RunFailedSteps(repo.to_owned(), id))?;
        if let Some(message) = &*self.run_steps_failure.lock().unwrap() {
            return Err(anyhow!("{message}"));
        }
        Ok(self
            .run_steps
            .lock()
            .unwrap()
            .iter()
            .find(|(i, _)| *i == id)
            .map(|(_, jobs)| jobs.clone())
            .unwrap_or_default())
    }

    fn run_failed_log(&self, repo: &str, id: u64) -> Result<Vec<JobLog>> {
        self.record(GhCall::RunFailedLog(repo.to_owned(), id))?;
        Ok(self
            .run_logs
            .lock()
            .unwrap()
            .iter()
            .find(|(i, _)| *i == id)
            .map(|(_, jobs)| jobs.clone())
            .unwrap_or_default())
    }

    fn pr_merge_commit(&self, repo: &str, number: u32) -> Result<Option<String>> {
        self.record(GhCall::PrMergeCommit(repo.to_owned(), number))?;
        Ok(self
            .merge_commits
            .lock()
            .unwrap()
            .iter()
            .find(|(n, _)| *n == number)
            .map(|(_, sha)| sha.clone()))
    }

    fn pr_files(&self, repo: &str, number: u32) -> Result<PrFiles> {
        self.record(GhCall::PrFiles(repo.to_owned(), number))?;
        self.pr_files
            .iter()
            .find(|(n, _)| *n == number)
            .map(|(_, files)| files.clone())
            .ok_or_else(|| anyhow!("FakeGitHub: the files of pr {number} are not scripted"))
    }

    fn pr_labels(&self, repo: &str, number: u32) -> Result<Vec<String>> {
        self.record(GhCall::PrLabels(repo.to_owned(), number))?;
        if let Some(message) = &self.pr_labels_failure {
            return Err(anyhow!("{message}"));
        }
        Ok(self.pr_labels_now(number))
    }

    /// The scripted labels of issue `number`, else its open issue's; an error for neither.
    fn issue_label_names(&self, repo: &str, number: u32) -> Result<Vec<String>> {
        self.record(GhCall::IssueLabelNames(repo.to_owned(), number))?;
        if let Some(message) = &self.issue_label_reads_failure {
            return Err(anyhow!("{message}"));
        }
        if let Some((_, labels)) = self.issue_label_names.iter().find(|(n, _)| *n == number) {
            return Ok(labels.clone());
        }
        self.open_issues
            .lock()
            .unwrap()
            .iter()
            .find(|i| i.number == number)
            .map(|i| i.labels.clone())
            .ok_or_else(|| anyhow!("no labels scripted for issue #{number}"))
    }

    fn pr_remove_label(&self, repo: &str, number: u32, label: &str) -> Result<()> {
        self.record(GhCall::PrRemoveLabel(
            repo.to_owned(),
            number,
            label.to_owned(),
        ))?;
        if let Some(message) = &self.remove_label_failure {
            return Err(anyhow!("{message}"));
        }
        let mut all = self.pr_labels.lock().unwrap();
        let labels = all
            .iter_mut()
            .find(|(n, _)| *n == number)
            .map(|(_, labels)| labels)
            .filter(|labels| labels.iter().any(|l| l == label))
            .ok_or_else(|| anyhow!("FakeGitHub: PR {number} has no label {label}"))?;
        labels.retain(|l| l != label);
        Ok(())
    }

    fn commit_statuses(&self, repo: &str, sha: &str) -> Result<Vec<PostedStatus>> {
        self.record(GhCall::CommitStatuses(repo.to_owned(), sha.to_owned()))?;
        if let Some(message) = &self.statuses_failure {
            return Err(anyhow!("{message}"));
        }
        Ok(self
            .posted_statuses
            .iter()
            .find(|(s, _)| s == sha)
            .map(|(_, statuses)| statuses.clone())
            .unwrap_or_default())
    }

    fn issue_comment_bodies(&self, repo: &str, number: u32) -> Result<Vec<String>> {
        self.record(GhCall::IssueCommentBodies(repo.to_owned(), number))?;
        if let Some(message) = &self.issue_comments_failure {
            return Err(anyhow!("{message}"));
        }
        Ok(self.issue_comments_now(number))
    }

    fn label_events(&self, repo: &str, number: u32) -> Result<Vec<LabelEvent>> {
        self.record(GhCall::LabelEvents(repo.to_owned(), number))?;
        if let Some(message) = self.label_events_failure.lock().unwrap().as_ref() {
            return Err(anyhow!("{message}"));
        }
        Ok(self
            .label_events
            .lock()
            .unwrap()
            .iter()
            .find(|(n, _)| *n == number)
            .map(|(_, events)| events.clone())
            .unwrap_or_default())
    }

    fn pr_merged_at(&self, repo: &str, number: u32) -> Result<Option<u64>> {
        self.record(GhCall::PrMergedAt(repo.to_owned(), number))?;
        Ok(self
            .merged_at
            .lock()
            .unwrap()
            .iter()
            .find(|(n, _)| *n == number)
            .map(|(_, at)| *at))
    }

    /// The scripted merged PRs that merged on `day` or later, as GitHub's `merged:>=` search
    /// lists them.
    fn prs_merged_since(&self, repo: &str, day: &str) -> Result<Vec<MergedPr>> {
        self.retro_read(GhCall::PrsMergedSince(repo.to_owned(), day.to_owned()))?;
        let from = crate::run::results::parse_day(day)
            .ok_or_else(|| anyhow!("FakeGitHub: {day:?} isn't a day"))?;
        Ok(self
            .merged_prs
            .lock()
            .unwrap()
            .iter()
            .filter(|pr| pr.merged_at >= from)
            .cloned()
            .collect())
    }

    fn dir_files(&self, repo: &str, branch: &str, dir: &str) -> Result<Vec<String>> {
        self.retro_read(GhCall::DirFiles(
            repo.to_owned(),
            branch.to_owned(),
            dir.to_owned(),
        ))?;
        let files = self.repo_files.lock().unwrap();
        let files = files
            .as_ref()
            .ok_or_else(|| anyhow!("FakeGitHub: the repository's files are not scripted"))?;
        let prefix = format!("{dir}/");
        Ok(files
            .iter()
            .filter_map(|(path, _)| path.strip_prefix(&prefix))
            .filter(|name| !name.contains('/'))
            .map(str::to_owned)
            .collect())
    }

    fn file_text(&self, repo: &str, branch: &str, path: &str) -> Result<String> {
        self.retro_read(GhCall::FileText(
            repo.to_owned(),
            branch.to_owned(),
            path.to_owned(),
        ))?;
        self.repo_files
            .lock()
            .unwrap()
            .iter()
            .flatten()
            .find(|(p, _)| p == path)
            .map(|(_, text)| text.clone())
            .ok_or_else(|| anyhow!("FakeGitHub: {path} is not scripted"))
    }

    /// The scripted files of the default branch and the folders they are in (issue 725).
    fn repo_paths(&self, repo: &str, branch: &str) -> Result<Vec<String>> {
        self.retro_read(GhCall::RepoPaths(repo.to_owned(), branch.to_owned()))?;
        let files = self.repo_files.lock().unwrap();
        let files = files
            .as_ref()
            .ok_or_else(|| anyhow!("FakeGitHub: the repository's files are not scripted"))?;
        let mut paths: Vec<String> = Vec::new();
        for (path, _) in files {
            let mut at = 0;
            while let Some(slash) = path[at..].find('/') {
                let folder = &path[..at + slash];
                if !paths.iter().any(|p| p == folder) {
                    paths.push(folder.to_owned());
                }
                at += slash + 1;
            }
            paths.push(path.clone());
        }
        Ok(paths)
    }

    /// The scripted listed PRs of `repo` that are open ([`Self::with_listed_pr`]), in order.
    fn prs_open(&self, repo: &str) -> Result<Vec<u32>> {
        self.record(GhCall::PrsOpen(repo.to_owned()))?;
        let mut numbers: Vec<u32> = self
            .listed
            .lock()
            .unwrap()
            .iter()
            .filter(|(r, _, state)| r == repo && *state == PrState::Open)
            .map(|(_, pr, _)| pr.number)
            .collect();
        numbers.sort_unstable();
        Ok(numbers)
    }
}
