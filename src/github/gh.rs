//! `GhBackend`: `GitHubBackend` over the `gh` CLI. Bodies go through stdin (`--body-file -`),
//! never the command line.

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;

use super::{
    CommitStatus, FailedJob, GitHubBackend, Issue, IssueRequest, IssueText, JobLog, LabelEvent,
    ListedPr, Mergeable, MergedPr, PostedStatus, PrComment, PrFile, PrFiles, PrInfo, PrMergeState,
    PrRequest, PrState, RunStatus, WorkflowRun,
};

/// Runs `gh` with arguments and optional stdin, returning stdout.
pub trait GhRunner: Send + Sync {
    fn run(&self, args: &[String], stdin: Option<&str>) -> Result<String>;
}

struct Process;

impl GhRunner for Process {
    fn run(&self, args: &[String], stdin: Option<&str>) -> Result<String> {
        let mut child = Command::new("gh")
            .args(args)
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("could not run `gh`; install the GitHub CLI and run `gh auth login`")?;
        if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
            pipe.write_all(text.as_bytes())?;
        }
        let output = child.wait_with_output()?;
        if !output.status.success() {
            bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

/// How many issues [`GitHubBackend::issues_open_labeled`] and [`GitHubBackend::issues_labeled`]
/// list at most; a listing that reaches it
/// may have been cut off, so it is an error.
pub const LABELED_LIMIT: u32 = 1000;

/// The waits before each new try of a read that failed with a network error (issue 639): three
/// retries, about 65 s in all, then the read fails.
pub const RETRY_WAITS: [Duration; 3] = [
    Duration::from_secs(5),
    Duration::from_secs(15),
    Duration::from_secs(45),
];

/// The words of a `gh` failure that make it a network error (issue 639), matched in any case.
/// Anything else, an auth error included, fails at once.
const NETWORK_WORDS: [&str; 11] = [
    "tls handshake timeout",
    "connection reset",
    "i/o timeout",
    "unexpected eof",
    "eof",
    "connection refused",
    "no such host",
    "timeout awaiting response headers",
    "502",
    "503",
    "504",
];

/// Whether `error`, a failed `gh` run's text, is a network error worth trying again.
fn network_error(error: &str) -> bool {
    let error = error.to_lowercase();
    NETWORK_WORDS.iter().any(|word| error.contains(word))
}

type Sleep = Box<dyn Fn(Duration) + Send + Sync>;
type Warn = Box<dyn Fn(&str) + Send + Sync>;
type WarningSink = Box<dyn FnMut(&str) + Send>;

/// Where a retry's line goes when the backend was given no `warn` of its own: set once by the
/// program (`set_warning_sink`) to its warning stream; with none set, standard error.
static WARNING_SINK: std::sync::Mutex<Option<WarningSink>> = std::sync::Mutex::new(None);

/// Sends each later retry line of a backend given no `warn` of its own (as
/// [`GhBackend::default`] is) to `sink`, in place of the one before.
pub fn set_warning_sink(sink: impl FnMut(&str) + Send + 'static) {
    *WARNING_SINK.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(sink));
}

fn sink_warning(line: &str) {
    match &mut *WARNING_SINK.lock().unwrap_or_else(|e| e.into_inner()) {
        Some(sink) => sink(line),
        None => eprintln!("warning: {line}"),
    }
}

pub struct GhBackend {
    runner: Box<dyn GhRunner>,
    sleep: Sleep,
    warn: Warn,
}

impl Default for GhBackend {
    fn default() -> Self {
        Self::with_runner(Box::new(Process))
    }
}

/// The command a `gh` failure names: its first two arguments.
fn command(args: &[String]) -> String {
    args.iter().take(2).cloned().collect::<Vec<_>>().join(" ")
}

/// The context of a failed `gh` run that wasn't a network error, with the fix hint.
fn failed(args: &[String]) -> String {
    format!(
        "`gh {}` failed (is `gh` installed and logged in? try `gh auth status`)",
        command(args)
    )
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| (*a).to_owned()).collect()
}

impl GhBackend {
    pub fn with_runner(runner: Box<dyn GhRunner>) -> Self {
        Self {
            runner,
            sleep: Box::new(std::thread::sleep),
            warn: Box::new(sink_warning),
        }
    }

    /// The same backend, waiting between the tries of a read through `sleep` and saying each
    /// retry through `warn` (issue 639), so tests don't wait.
    pub fn retrying_with(
        self,
        sleep: impl Fn(Duration) + Send + Sync + 'static,
        warn: impl Fn(&str) + Send + Sync + 'static,
    ) -> Self {
        Self {
            sleep: Box::new(sleep),
            warn: Box::new(warn),
            ..self
        }
    }

    /// Runs `gh` once, naming the command in any failure; fix hint included. Every write goes
    /// through here: a write that landed but whose answer was lost would run twice if tried
    /// again (issue 639).
    fn run(&self, args: &[String], stdin: Option<&str>) -> Result<String> {
        self.runner.run(args, stdin).with_context(|| failed(args))
    }

    /// Runs a `gh` call that changes nothing on GitHub, trying it again after a network error
    /// with the waits of [`RETRY_WAITS`]; any other failure fails at once (issue 639).
    fn read(&self, args: &[String]) -> Result<String> {
        let command = command(args);
        let mut waits = RETRY_WAITS.iter().enumerate();
        loop {
            let error = match self.runner.run(args, None) {
                Ok(out) => return Ok(out),
                Err(error) => error,
            };
            if !network_error(&format!("{error:#}")) {
                return Err(error.context(failed(args)));
            }
            let Some((at, wait)) = waits.next() else {
                let tries = RETRY_WAITS.len() + 1;
                return Err(error.context(format!(
                    "`gh {command}` failed with a network error after {tries} tries"
                )));
            };
            (self.warn)(&format!(
                "gh {command}: network error, trying again in {} s ({} of {})",
                wait.as_secs(),
                at + 1,
                RETRY_WAITS.len()
            ));
            (self.sleep)(*wait);
        }
    }

    fn json<T: for<'de> Deserialize<'de>>(&self, args: &[String]) -> Result<T> {
        let out = self.read(args)?;
        let command = command(args);
        serde_json::from_str(&out)
            .with_context(|| format!("could not parse the output of `gh {command}`"))
    }

    fn list_issues(&self, repo: &str, state: &str, limit: u32) -> Result<Vec<Issue>> {
        self.list_issues_with(repo, state, &[], limit)
    }

    /// `gh issue list` with `filter` (such as `--label <name>`) before its limit.
    fn list_issues_with(
        &self,
        repo: &str,
        state: &str,
        filter: &[&str],
        limit: u32,
    ) -> Result<Vec<Issue>> {
        let mut args = strings(&["issue", "list", "--repo", repo, "--state", state]);
        args.extend(strings(filter));
        let limit = limit.to_string();
        args.extend(strings(&[
            "--limit",
            &limit,
            "--json",
            "number,title,labels,body,state",
        ]));
        let raw: Vec<RawIssue> = self.json(&args)?;
        Ok(raw
            .into_iter()
            .map(|i| Issue {
                number: i.number,
                open: i.state.eq_ignore_ascii_case("open"),
                title: i.title,
                labels: i.labels.into_iter().map(|l| l.name).collect(),
                body: i.body,
            })
            .collect())
    }
}

/// The part of a posted comment sbxm reads back (issue 430).
#[derive(Deserialize)]
struct RawPosted {
    id: u64,
}

#[derive(Deserialize)]
struct Named {
    name: String,
}

#[derive(Deserialize)]
struct RawIssue {
    number: u32,
    state: String,
    title: String,
    #[serde(default)]
    labels: Vec<Named>,
    #[serde(default)]
    body: String,
}

#[derive(Deserialize)]
struct Number {
    number: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPr {
    head_ref_name: String,
    head_ref_oid: String,
    #[serde(default)]
    head_repository: Option<Named>,
    #[serde(default)]
    head_repository_owner: Option<Login>,
    is_cross_repository: bool,
    state: String,
    title: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    closing_issues_references: Vec<Number>,
    #[serde(default)]
    mergeable: String,
    #[serde(default)]
    merge_state_status: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawMergeState {
    state: String,
    /// `null` unless auto-merge is armed; its fields aren't read.
    #[serde(default)]
    auto_merge_request: Option<serde_json::Value>,
    #[serde(default)]
    is_draft: bool,
    #[serde(default)]
    mergeable: String,
    #[serde(default)]
    merge_state_status: String,
}

#[derive(Deserialize)]
struct RawBranch {
    commit: RawCommit,
}

#[derive(Deserialize)]
struct RawRef {
    #[serde(rename = "ref")]
    name: String,
}

#[derive(Deserialize)]
struct RawCommit {
    sha: String,
}

#[derive(Deserialize)]
struct RawRuns {
    #[serde(default)]
    total_count: usize,
    #[serde(default)]
    workflow_runs: Vec<RawRun>,
}

#[derive(Deserialize)]
struct RawRun {
    id: u64,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    run_attempt: Option<u32>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    conclusion: Option<String>,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    actor: Option<Login>,
}

/// A run's status and conclusion as GitHub names them (issue 442): anything not completed is
/// still going; only a failure, a time-out or a run that couldn't start counts as failed.
fn run_status(status: Option<&str>, conclusion: Option<&str>) -> RunStatus {
    if status != Some("completed") {
        return RunStatus::Going;
    }
    match conclusion {
        Some("failure" | "timed_out" | "startup_failure") => RunStatus::Failed,
        _ => RunStatus::Passed,
    }
}

#[derive(Deserialize)]
struct RawJobs {
    #[serde(default)]
    jobs: Vec<RawJob>,
}

#[derive(Deserialize)]
struct RawJob {
    name: String,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    conclusion: Option<String>,
    #[serde(default)]
    steps: Vec<RawStep>,
}

#[derive(Deserialize)]
struct RawStep {
    name: String,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    conclusion: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawMerged {
    state: String,
    #[serde(default)]
    merge_commit: Option<RawOid>,
}

/// The part of `gh api repos/<repo>/pulls/<n>` read for its file count (issue 549).
#[derive(Deserialize)]
struct RawPull {
    changed_files: u32,
}

/// One entry of `gh api repos/<repo>/commits/<sha>/statuses` (issue 547), newest first.
#[derive(Deserialize)]
struct RawStatus {
    state: String,
    context: String,
}

/// One entry of `gh api repos/<repo>/pulls/<n>/files` (issue 549).
#[derive(Deserialize)]
struct RawPrFile {
    filename: String,
    #[serde(default)]
    previous_filename: Option<String>,
}

/// One entry of `gh api repos/<repo>/commits/<sha>/statuses` (issue 548).
#[derive(Deserialize)]
struct RawPostedStatus {
    state: String,
    context: String,
    created_at: String,
}

/// One comment of `gh api repos/<repo>/issues/<n>/comments` (issue 550).
#[derive(Deserialize)]
struct RawIssueComment {
    #[serde(default)]
    body: String,
}

/// One event of `gh api repos/<repo>/issues/<n>/events` (issue 550); only label events have a
/// label.
#[derive(Deserialize)]
struct RawIssueEvent {
    event: String,
    #[serde(default)]
    label: Option<Named>,
    created_at: String,
}

/// A merged PR as `gh pr list --json number,mergedAt` lists it (issue 714).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawMergedPr {
    number: u32,
    merged_at: String,
}

/// An open PR as `gh pr list --json number` lists it (issue 726).
#[derive(Deserialize)]
struct RawOpenPr {
    number: u32,
}

/// How many open PRs [`GitHubBackend::prs_open`] lists at most; a listing that reaches it is
/// refused (issue 726).
const OPEN_LIMIT: usize = 100;

/// An entry of a folder as `gh api repos/<repo>/contents/<dir>` lists it (issue 714).
#[derive(Deserialize)]
struct RawContent {
    name: String,
    #[serde(rename = "type")]
    kind: String,
}

/// A branch's tree as `gh api repos/<repo>/git/trees/<branch>?recursive=1` gives it (issue 725).
#[derive(Deserialize)]
struct RawTree {
    tree: Vec<RawTreeEntry>,
    #[serde(default)]
    truncated: bool,
}

#[derive(Deserialize)]
struct RawTreeEntry {
    path: String,
}

/// How many merged PRs [`GitHubBackend::prs_merged_since`] asks for first; it doubles the limit
/// until fewer come back, so the count is complete (issue 721).
const MERGED_LIMIT: u32 = 500;

/// `path`, a repository path, with each of its segments percent-encoded for an API path.
fn repo_path(path: &str) -> String {
    path.split('/')
        .map(path_segment)
        .collect::<Vec<_>>()
        .join("/")
}

/// `gh api repos/<repo>/pulls/<n>`'s merge time (issue 550).
#[derive(Deserialize)]
struct RawMergedAt {
    merged_at: Option<String>,
}

/// `text`, `--paginate`'s output of one JSON array per page, read page by page.
fn pages<T: for<'de> Deserialize<'de>>(text: &str, path: &str) -> Result<Vec<T>> {
    let mut all = Vec::new();
    for page in serde_json::Deserializer::from_str(text).into_iter::<Vec<T>>() {
        all.extend(page.with_context(|| format!("could not parse the output of `gh api {path}`"))?);
    }
    Ok(all)
}

/// `text` as one segment of an API path: every byte but the unreserved ones percent-encoded.
fn path_segment(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

#[derive(Deserialize)]
struct RawOid {
    oid: String,
}

/// A full commit id: 40 or 64 hex digits.
fn full_commit(sha: &str) -> bool {
    matches!(sha.len(), 40 | 64) && sha.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Decision 298: conflicting only; `BEHIND` still merges, so it is mergeable.
fn mergeable(mergeable: &str, merge_state_status: &str) -> Mergeable {
    if mergeable == "CONFLICTING" || merge_state_status == "DIRTY" {
        Mergeable::Conflicting
    } else if mergeable == "UNKNOWN" || mergeable.is_empty() {
        Mergeable::Unknown
    } else {
        Mergeable::Mergeable
    }
}

/// A PR state as `gh` names it.
fn pr_state(number: u32, state: &str) -> Result<PrState> {
    match state {
        "OPEN" => Ok(PrState::Open),
        "CLOSED" => Ok(PrState::Closed),
        "MERGED" => Ok(PrState::Merged),
        other => Err(anyhow!(
            "`gh pr view {number}` reported an unknown state {other}"
        )),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawListedPr {
    number: u32,
    url: String,
    head_ref_name: String,
    base_ref_name: String,
    is_cross_repository: bool,
    state: String,
}

#[derive(Deserialize)]
struct Login {
    login: String,
}

#[derive(Deserialize)]
struct RawComment {
    /// `null` for a deleted account.
    #[serde(default)]
    author: Option<Login>,
    #[serde(default)]
    body: String,
}

#[derive(Deserialize)]
struct RawComments {
    comments: Vec<RawComment>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRepo {
    default_branch_ref: Named,
}

impl GitHubBackend for GhBackend {
    fn whoami(&self) -> Result<String> {
        let out = self.read(&strings(&["api", "user", "--jq", ".login"]))?;
        Ok(out.trim().to_owned())
    }

    fn default_branch(&self, repo: &str) -> Result<String> {
        let raw: RawRepo = self.json(&strings(&[
            "repo",
            "view",
            repo,
            "--json",
            "defaultBranchRef",
        ]))?;
        Ok(raw.default_branch_ref.name)
    }

    fn issues_open(&self, repo: &str) -> Result<Vec<Issue>> {
        self.list_issues(repo, "open", 200)
    }

    fn issues_open_labeled(&self, repo: &str, label: &str) -> Result<Vec<Issue>> {
        let issues = self.list_issues_with(repo, "open", &["--label", label], LABELED_LIMIT)?;
        if issues.len() >= LABELED_LIMIT as usize {
            bail!(
                "{repo} has {LABELED_LIMIT} or more open issues labeled `{label}`; `gh issue list` \
                 lists at most {LABELED_LIMIT}, so the lowest-numbered can't be told; close the \
                 extra ones"
            );
        }
        Ok(issues)
    }

    fn issues_labeled(&self, repo: &str, label: &str) -> Result<Vec<Issue>> {
        let issues = self.list_issues_with(repo, "all", &["--label", label], LABELED_LIMIT)?;
        if issues.len() >= LABELED_LIMIT as usize {
            bail!(
                "{repo} has {LABELED_LIMIT} or more issues labeled `{label}`; `gh issue list` lists \
                 at most {LABELED_LIMIT}, so some may be missed; remove the label from the old ones"
            );
        }
        Ok(issues)
    }

    fn issues_all(&self, repo: &str, limit: u32) -> Result<Vec<Issue>> {
        self.list_issues(repo, "all", limit)
    }

    fn issue_edit(&self, repo: &str, number: u32, body: &str) -> Result<()> {
        self.run(
            &strings(&[
                "issue",
                "edit",
                &number.to_string(),
                "--repo",
                repo,
                "--body-file",
                "-",
            ]),
            Some(body),
        )?;
        Ok(())
    }

    fn issue_labels(
        &self,
        repo: &str,
        number: u32,
        add: &[String],
        remove: &[String],
    ) -> Result<()> {
        let mut args = strings(&["issue", "edit", &number.to_string(), "--repo", repo]);
        for label in add {
            args.extend(strings(&["--add-label", label]));
        }
        for label in remove {
            args.extend(strings(&["--remove-label", label]));
        }
        self.run(&args, None)?;
        Ok(())
    }

    fn issue(&self, repo: &str, number: u32) -> Result<IssueText> {
        let text = self.read(&strings(&[
            "issue",
            "view",
            &number.to_string(),
            "--repo",
            repo,
        ]))?;
        let header = |key: &str| {
            text.lines()
                .take_while(|line| *line != "--")
                .find_map(|line| line.strip_prefix(key))
                .map(|value| value.trim().to_owned())
        };
        let (Some(title), Some(state)) = (header("title:"), header("state:")) else {
            bail!("`gh issue view {number}` printed no title/state header");
        };
        Ok(IssueText {
            number,
            title,
            state,
            text,
        })
    }

    fn pr(&self, repo: &str, number: u32) -> Result<PrInfo> {
        let raw: RawPr = self.json(&strings(&[
            "pr",
            "view",
            &number.to_string(),
            "--repo",
            repo,
            "--json",
            "headRefName,headRefOid,headRepository,headRepositoryOwner,isCrossRepository,state,title,body,closingIssuesReferences,mergeable,mergeStateStatus",
        ]))?;
        let state = pr_state(number, &raw.state)?;
        Ok(PrInfo {
            number,
            head_ref: raw.head_ref_name,
            head_oid: raw.head_ref_oid,
            is_cross_repository: raw.is_cross_repository,
            head_repo: match (raw.head_repository_owner, raw.head_repository) {
                (Some(owner), Some(repo)) => format!("{}/{}", owner.login, repo.name),
                _ => String::new(),
            },
            state,
            title: raw.title,
            body: raw.body,
            closing_issues: raw
                .closing_issues_references
                .into_iter()
                .map(|n| n.number)
                .collect(),
            base_moved: raw.mergeable == "CONFLICTING"
                || matches!(raw.merge_state_status.as_str(), "BEHIND" | "DIRTY"),
        })
    }

    fn pr_merge_state(&self, repo: &str, number: u32) -> Result<PrMergeState> {
        let raw: RawMergeState = self.json(&strings(&[
            "pr",
            "view",
            &number.to_string(),
            "--repo",
            repo,
            "--json",
            "state,autoMergeRequest,isDraft,mergeable,mergeStateStatus",
        ]))?;
        Ok(PrMergeState {
            state: pr_state(number, &raw.state)?,
            auto_merge: raw.auto_merge_request.is_some_and(|r| !r.is_null()),
            draft: raw.is_draft,
            mergeable: mergeable(&raw.mergeable, &raw.merge_state_status),
        })
    }

    fn pr_disarm_auto_merge(&self, repo: &str, number: u32) -> Result<()> {
        self.run(
            &strings(&[
                "pr",
                "merge",
                &number.to_string(),
                "--repo",
                repo,
                "--disable-auto",
            ]),
            None,
        )?;
        Ok(())
    }

    fn branch_head(&self, repo: &str, branch: &str) -> Result<String> {
        // The branch goes into the API path: only a usable branch name is accepted.
        if !crate::shared::names::valid_ref_name(branch) {
            bail!("{branch:?} isn't a usable branch name, so its head can't be read");
        }
        let raw: RawBranch = self.json(&strings(&[
            "api",
            &format!("repos/{repo}/branches/{branch}"),
        ]))?;
        let sha = raw.commit.sha;
        if !matches!(sha.len(), 40 | 64) || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("`gh api` named `{sha}` as the head of {branch}, which is not a full commit id");
        }
        Ok(sha)
    }

    fn branch_exists(&self, repo: &str, branch: &str) -> Result<bool> {
        // The branch goes into the API path: only a usable branch name is accepted.
        if !crate::shared::names::valid_ref_name(branch) {
            bail!("{branch:?} isn't a usable branch name, so it can't be looked up");
        }
        // Every ref whose name starts with this one: `issue-4` matches `issue-468` too.
        let refs: Vec<RawRef> = self.json(&strings(&[
            "api",
            &format!("repos/{repo}/git/matching-refs/heads/{branch}"),
        ]))?;
        let wanted = format!("refs/heads/{branch}");
        Ok(refs.iter().any(|r| r.name == wanted))
    }

    fn pr_arm_auto_merge(&self, repo: &str, number: u32, head_commit: &str) -> Result<()> {
        // The commit goes to `--match-head-commit`, which is what keeps a push after the review
        // from being merged: only a full commit id is accepted.
        if !matches!(head_commit.len(), 40 | 64)
            || !head_commit.bytes().all(|b| b.is_ascii_hexdigit())
        {
            bail!("`{head_commit}` is not a full commit id, so auto-merge can't be armed on it");
        }
        self.run(
            &strings(&[
                "pr",
                "merge",
                &number.to_string(),
                "--repo",
                repo,
                "--auto",
                "--merge",
                "--match-head-commit",
                head_commit,
            ]),
            None,
        )?;
        Ok(())
    }

    fn open_pr_for(&self, repo: &str, head: &str, base: &str) -> Result<Option<ListedPr>> {
        // No `--base`: an open PR of the same head with another base is returned too, so the
        // caller can name it. `--head` matches the branch name only, a fork's included, so the
        // head's repository and the state are checked here as well.
        let raw: Vec<RawListedPr> = self.json(&strings(&[
            "pr",
            "list",
            "--repo",
            repo,
            "--head",
            head,
            "--state",
            "open",
            "--limit",
            "100",
            "--json",
            "number,url,headRefName,baseRefName,isCrossRepository,state",
        ]))?;
        let mut candidates: Vec<ListedPr> = raw
            .into_iter()
            .filter(|p| p.state == "OPEN" && p.head_ref_name == head && !p.is_cross_repository)
            .map(|p| ListedPr {
                number: p.number,
                url: p.url,
                head_ref: p.head_ref_name,
                base_ref: p.base_ref_name,
                is_cross_repository: p.is_cross_repository,
            })
            .collect();
        let pick = candidates
            .iter()
            .position(|p| p.base_ref == base)
            .unwrap_or(0);
        Ok((!candidates.is_empty()).then(|| candidates.swap_remove(pick)))
    }

    fn pr_create(&self, repo: &str, request: &PrRequest) -> Result<String> {
        let mut args = strings(&[
            "pr",
            "create",
            "--repo",
            repo,
            "--head",
            &request.head,
            "--base",
            &request.base,
            "--title",
            &request.title,
        ]);
        if request.draft {
            args.push("--draft".into());
        }
        args.extend(strings(&["--body-file", "-"]));
        let out = self.run(&args, Some(&request.body))?;
        Ok(out.trim().to_owned())
    }

    fn pr_comment(&self, repo: &str, number: u32, body: &str) -> Result<()> {
        self.run(
            &strings(&[
                "pr",
                "comment",
                &number.to_string(),
                "--repo",
                repo,
                "--body-file",
                "-",
            ]),
            Some(body),
        )?;
        Ok(())
    }

    fn pr_comments(&self, repo: &str, number: u32) -> Result<Vec<PrComment>> {
        let raw: RawComments = self.json(&strings(&[
            "pr",
            "view",
            &number.to_string(),
            "--repo",
            repo,
            "--json",
            "comments",
        ]))?;
        Ok(raw
            .comments
            .into_iter()
            .map(|c| PrComment {
                author: c.author.map(|a| a.login).unwrap_or_default(),
                body: c.body,
            })
            .collect())
    }

    fn issue_comment(&self, repo: &str, number: u32, body: &str) -> Result<u64> {
        let input = serde_json::json!({ "body": body }).to_string();
        let out = self.run(
            &strings(&[
                "api",
                &format!("repos/{repo}/issues/{number}/comments"),
                "--method",
                "POST",
                "--input",
                "-",
            ]),
            Some(&input),
        )?;
        let posted: RawPosted = serde_json::from_str(&out)
            .context("could not read the comment's id from the output of `gh api`")?;
        Ok(posted.id)
    }

    fn issue_comment_edit(&self, repo: &str, id: u64, body: &str) -> Result<()> {
        let input = serde_json::json!({ "body": body }).to_string();
        self.run(
            &strings(&[
                "api",
                &format!("repos/{repo}/issues/comments/{id}"),
                "--method",
                "PATCH",
                "--input",
                "-",
            ]),
            Some(&input),
        )?;
        Ok(())
    }

    fn issue_create(&self, repo: &str, request: &IssueRequest) -> Result<u32> {
        let mut args = strings(&["issue", "create", "--repo", repo, "--title", &request.title]);
        for label in &request.labels {
            args.push("--label".into());
            args.push(label.clone());
        }
        args.extend(strings(&["--body-file", "-"]));
        let out = self.run(&args, Some(&request.body))?;
        out.trim()
            .rsplit('/')
            .next()
            .and_then(|last| last.parse().ok())
            .ok_or_else(|| {
                anyhow!(
                    "could not read the issue number from `gh issue create` output: {}",
                    out.trim()
                )
            })
    }

    fn labels(&self, repo: &str) -> Result<Vec<String>> {
        let raw: Vec<Named> = self.json(&strings(&[
            "label", "list", "--repo", repo, "--json", "name", "--limit", "200",
        ]))?;
        Ok(raw.into_iter().map(|l| l.name).collect())
    }

    fn commit_status(&self, repo: &str, sha: &str, status: &CommitStatus) -> Result<()> {
        // The sha goes into the API path: only a full commit id is accepted.
        if !matches!(sha.len(), 40 | 64) || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("`{sha}` is not a full commit id, so no status can be posted on it");
        }
        self.run(
            &strings(&[
                "api",
                &format!("repos/{repo}/statuses/{sha}"),
                "--method",
                "POST",
                "--silent",
                "-f",
                &format!("state={}", status.state.word()),
                "-f",
                &format!("context={}", status.context),
                "-f",
                &format!("description={}", status.description),
            ]),
            None,
        )?;
        Ok(())
    }

    fn commit_status_state(&self, repo: &str, sha: &str, context: &str) -> Result<Option<String>> {
        // The sha goes into the API path: only a full commit id is accepted.
        if !full_commit(sha) {
            bail!("`{sha}` is not a full commit id, so its statuses can't be read");
        }
        // Newest first, every page: the first of `context` is its latest.
        let path = format!("repos/{repo}/commits/{sha}/statuses?per_page=100");
        let out = self.read(&strings(&["api", &path, "--paginate"]))?;
        for page in serde_json::Deserializer::from_str(&out).into_iter::<Vec<RawStatus>>() {
            let page =
                page.with_context(|| format!("could not parse the output of `gh api {path}`"))?;
            if let Some(status) = page.into_iter().find(|s| s.context == context) {
                return Ok(Some(status.state));
            }
        }
        Ok(None)
    }

    fn commit_runs(&self, repo: &str, sha: &str) -> Result<Vec<WorkflowRun>> {
        // The sha goes into the API path: only a full commit id is accepted.
        if !full_commit(sha) {
            bail!("`{sha}` is not a full commit id, so its workflow runs can't be read");
        }
        // Every page (review M-4): a page that can't be read fails the whole read, and an empty
        // page ends it even if GitHub counted more (a run deleted meanwhile).
        let mut all = Vec::new();
        for page in 1u32.. {
            let raw: RawRuns = self.json(&strings(&[
                "api",
                &format!("repos/{repo}/actions/runs?head_sha={sha}&per_page=100&page={page}"),
            ]))?;
            let empty = raw.workflow_runs.is_empty();
            all.extend(raw.workflow_runs);
            if empty || all.len() >= raw.total_count {
                break;
            }
        }
        Ok(all
            .into_iter()
            .map(|r| WorkflowRun {
                id: r.id,
                workflow: r.name.unwrap_or_default(),
                attempt: r.run_attempt.unwrap_or(1),
                status: run_status(r.status.as_deref(), r.conclusion.as_deref()),
                url: r.html_url,
                actor: r.actor.map(|a| a.login).unwrap_or_default(),
            })
            .collect())
    }

    fn run_rerun_failed(&self, repo: &str, id: u64) -> Result<()> {
        self.run(
            &strings(&["run", "rerun", &id.to_string(), "--failed", "--repo", repo]),
            None,
        )?;
        Ok(())
    }

    fn run_failed_steps(&self, repo: &str, id: u64) -> Result<Vec<FailedJob>> {
        let id = id.to_string();
        let raw: RawJobs = self.json(&strings(&[
            "run", "view", &id, "--repo", repo, "--json", "jobs",
        ]))?;
        Ok(raw
            .jobs
            .into_iter()
            .filter(|j| {
                run_status(j.status.as_deref(), j.conclusion.as_deref()) == RunStatus::Failed
            })
            .map(|j| FailedJob {
                job: j.name,
                steps: j
                    .steps
                    .into_iter()
                    .filter(|s| {
                        run_status(s.status.as_deref(), s.conclusion.as_deref())
                            == RunStatus::Failed
                    })
                    .map(|s| s.name)
                    .collect(),
            })
            .collect())
    }

    fn run_failed_log(&self, repo: &str, id: u64) -> Result<Vec<JobLog>> {
        let id = id.to_string();
        let raw: RawJobs = self.json(&strings(&[
            "run", "view", &id, "--repo", repo, "--json", "jobs",
        ]))?;
        let mut jobs: Vec<JobLog> = raw
            .jobs
            .into_iter()
            .filter(|j| {
                run_status(j.status.as_deref(), j.conclusion.as_deref()) == RunStatus::Failed
            })
            .map(|j| JobLog {
                job: j.name,
                log: String::new(),
            })
            .collect();
        let log = self.read(&strings(&[
            "run",
            "view",
            &id,
            "--repo",
            repo,
            "--log-failed",
        ]))?;
        // Each line starts with its job's name and a tab; a line without one goes with the line
        // before it.
        let mut last = None;
        for line in log.split_inclusive('\n') {
            let at = match line.split_once('\t') {
                Some((name, _)) => match jobs.iter().position(|j| j.job == name) {
                    Some(at) => at,
                    None => {
                        jobs.push(JobLog {
                            job: name.to_owned(),
                            log: String::new(),
                        });
                        jobs.len() - 1
                    }
                },
                None => match last {
                    Some(at) => at,
                    None => continue,
                },
            };
            last = Some(at);
            jobs[at].log.push_str(line);
            if !line.ends_with('\n') {
                jobs[at].log.push('\n');
            }
        }
        Ok(jobs)
    }

    fn pr_merge_commit(&self, repo: &str, number: u32) -> Result<Option<String>> {
        let raw: RawMerged = self.json(&strings(&[
            "pr",
            "view",
            &number.to_string(),
            "--repo",
            repo,
            "--json",
            "state,mergeCommit",
        ]))?;
        if pr_state(number, &raw.state)? != PrState::Merged {
            return Ok(None);
        }
        let Some(commit) = raw.merge_commit else {
            bail!("`gh pr view {number}` reported it merged without a merge commit");
        };
        if !full_commit(&commit.oid) {
            bail!(
                "`gh pr view {number}` named `{}` as its merge commit, which is not a full commit id",
                commit.oid
            );
        }
        Ok(Some(commit.oid))
    }

    fn pr_files(&self, repo: &str, number: u32) -> Result<PrFiles> {
        let pull = format!("repos/{repo}/pulls/{number}");
        let files = format!("{pull}/files");
        // `--paginate` prints each page's array in turn, `[...][...]`: read them one by one.
        let out = self.read(&strings(&["api", &files, "--paginate"]))?;
        let mut listed = Vec::new();
        for page in serde_json::Deserializer::from_str(&out).into_iter::<Vec<RawPrFile>>() {
            let page =
                page.with_context(|| format!("could not parse the output of `gh api {files}`"))?;
            listed.extend(page.into_iter().map(|f| PrFile {
                filename: f.filename,
                previous_filename: f.previous_filename,
            }));
        }
        let raw: RawPull = self.json(&strings(&["api", &pull]))?;
        Ok(PrFiles {
            changed_files: raw.changed_files,
            files: listed,
        })
    }

    fn pr_labels(&self, repo: &str, number: u32) -> Result<Vec<String>> {
        self.issue_label_names(repo, number)
    }

    // GitHub serves a PR's labels as its issue's, so the two reads are one.
    fn issue_label_names(&self, repo: &str, number: u32) -> Result<Vec<String>> {
        let path = format!("repos/{repo}/issues/{number}/labels");
        let out = self.read(&strings(&["api", &path, "--paginate"]))?;
        let labels: Vec<Named> = pages(&out, &path)?;
        Ok(labels.into_iter().map(|l| l.name).collect())
    }

    fn pr_remove_label(&self, repo: &str, number: u32, label: &str) -> Result<()> {
        self.run(
            &strings(&[
                "api",
                &format!(
                    "repos/{repo}/issues/{number}/labels/{}",
                    path_segment(label)
                ),
                "--method",
                "DELETE",
                "--silent",
            ]),
            None,
        )?;
        Ok(())
    }

    fn commit_statuses(&self, repo: &str, sha: &str) -> Result<Vec<PostedStatus>> {
        // The sha goes into the API path: only a full commit id is accepted.
        if !full_commit(sha) {
            bail!("`{sha}` is not a full commit id, so its statuses can't be read");
        }
        let path = format!("repos/{repo}/commits/{sha}/statuses");
        let out = self.read(&strings(&["api", &path, "--paginate"]))?;
        let raw: Vec<RawPostedStatus> = pages(&out, &path)?;
        raw.into_iter()
            .map(|s| {
                let at = crate::run::results::parse_timestamp(&s.created_at).ok_or_else(|| {
                    anyhow!(
                        "`gh api {path}` gave a status time `{}` that can't be read",
                        s.created_at
                    )
                })?;
                Ok(PostedStatus {
                    context: s.context,
                    state: s.state,
                    at,
                })
            })
            .collect()
    }

    fn issue_comment_bodies(&self, repo: &str, number: u32) -> Result<Vec<String>> {
        let path = format!("repos/{repo}/issues/{number}/comments");
        let out = self.read(&strings(&["api", &path, "--paginate"]))?;
        let comments: Vec<RawIssueComment> = pages(&out, &path)?;
        Ok(comments.into_iter().map(|c| c.body).collect())
    }

    fn label_events(&self, repo: &str, number: u32) -> Result<Vec<LabelEvent>> {
        let path = format!("repos/{repo}/issues/{number}/events");
        let out = self.read(&strings(&["api", &path, "--paginate"]))?;
        let raw: Vec<RawIssueEvent> = pages(&out, &path)?;
        let mut events = Vec::new();
        for event in raw {
            let added = match event.event.as_str() {
                "labeled" => true,
                "unlabeled" => false,
                _ => continue,
            };
            let Some(label) = event.label else {
                continue;
            };
            let at = crate::run::results::parse_timestamp(&event.created_at).ok_or_else(|| {
                anyhow!(
                    "`gh api {path}` gave an event time `{}` that can't be read",
                    event.created_at
                )
            })?;
            events.push(LabelEvent {
                label: label.name,
                added,
                at,
            });
        }
        Ok(events)
    }

    fn pr_merged_at(&self, repo: &str, number: u32) -> Result<Option<u64>> {
        let path = format!("repos/{repo}/pulls/{number}");
        let raw: RawMergedAt = self.json(&strings(&["api", &path]))?;
        raw.merged_at
            .map(|at| {
                crate::run::results::parse_timestamp(&at).ok_or_else(|| {
                    anyhow!("`gh api {path}` gave a merge time `{at}` that can't be read")
                })
            })
            .transpose()
    }

    fn prs_merged_since(&self, repo: &str, day: &str) -> Result<Vec<MergedPr>> {
        // The day goes into a search query: only a date is accepted.
        if crate::run::results::parse_day(day).is_none() {
            bail!("{day:?} isn't a YYYY-MM-DD day, so merged PRs since it can't be listed");
        }
        // As many as the limit came back: there may be more, so ask again with twice the limit
        // until fewer come back (issue 721).
        let mut limit = MERGED_LIMIT;
        let raw = loop {
            let limit_arg = limit.to_string();
            let args = strings(&[
                "pr",
                "list",
                "--repo",
                repo,
                "--state",
                "merged",
                "--search",
                &format!("merged:>={day}"),
                "--limit",
                &limit_arg,
                "--json",
                "number,mergedAt",
            ]);
            let raw: Vec<RawMergedPr> = self.json(&args)?;
            if raw.len() < limit as usize {
                break raw;
            }
            limit = limit
                .checked_mul(2)
                .ok_or_else(|| anyhow!("{repo} has more merged PRs than can be listed"))?;
        };
        raw.into_iter()
            .map(|pr| {
                let merged_at =
                    crate::run::results::parse_timestamp(&pr.merged_at).ok_or_else(|| {
                        anyhow!(
                            "`gh pr list` gave PR #{} a merge time `{}` that can't be read",
                            pr.number,
                            pr.merged_at
                        )
                    })?;
                Ok(MergedPr {
                    number: pr.number,
                    merged_at,
                })
            })
            .collect()
    }

    fn prs_open(&self, repo: &str) -> Result<Vec<u32>> {
        let limit = OPEN_LIMIT.to_string();
        let raw: Vec<RawOpenPr> = self.json(&strings(&[
            "pr", "list", "--repo", repo, "--state", "open", "--limit", &limit, "--json", "number",
        ]))?;
        if raw.len() >= OPEN_LIMIT {
            bail!("{repo} has {OPEN_LIMIT} or more open PRs, more than `gh pr list` lists at once");
        }
        let mut numbers: Vec<u32> = raw.into_iter().map(|pr| pr.number).collect();
        numbers.sort_unstable();
        Ok(numbers)
    }

    fn dir_files(&self, repo: &str, branch: &str, dir: &str) -> Result<Vec<String>> {
        let path = format!(
            "repos/{repo}/contents/{}?ref={}",
            repo_path(dir),
            path_segment(branch)
        );
        let out = match self.read(&strings(&["api", &path])) {
            Ok(out) => out,
            // No such folder on the branch: no files in it.
            Err(e) if format!("{e:#}").contains("HTTP 404") => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let entries: Vec<RawContent> = serde_json::from_str(&out)
            .with_context(|| format!("could not parse the output of `gh api {path}`"))?;
        Ok(entries
            .into_iter()
            .filter(|e| e.kind == "file")
            .map(|e| e.name)
            .collect())
    }

    fn file_text(&self, repo: &str, branch: &str, path: &str) -> Result<String> {
        let api = format!(
            "repos/{repo}/contents/{}?ref={}",
            repo_path(path),
            path_segment(branch)
        );
        self.read(&strings(&[
            "api",
            &api,
            "-H",
            "Accept: application/vnd.github.raw+json",
        ]))
    }

    fn repo_paths(&self, repo: &str, branch: &str) -> Result<Vec<String>> {
        let path = format!(
            "repos/{repo}/git/trees/{}?recursive=1",
            path_segment(branch)
        );
        let raw: RawTree = self.json(&strings(&["api", &path]))?;
        if raw.truncated {
            bail!(
                "`gh api {path}` gave a listing cut short (the tree is too large to list at once)"
            );
        }
        Ok(raw.tree.into_iter().map(|e| e.path).collect())
    }
}
