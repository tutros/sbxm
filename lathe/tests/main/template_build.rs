//! Milestone 3 slice 4: `sbxm template build` (decisions 201, 204-206, 209-213).

use crate::common;
use common::Env;
use lathe::task::record::SystemProbe;
use sbxm::backend::{FakeBackend, SandboxBackend};
use sbxm::commands::template_build;
use sbxm::harness::Harness;

fn options(harness: Harness) -> template_build::Options {
    template_build::Options {
        profile: "default".into(),
        harness,
        disk: sbxm::disk::Guard::default(),
        now: None,
        warm: None,
    }
}

fn build(
    env: &Env,
    options: &template_build::Options,
    backend: &FakeBackend,
) -> anyhow::Result<()> {
    template_build::run(
        &env.config_dir(),
        options,
        backend,
        &SystemProbe,
        &lathe::task::TemplateTasks,
        &mut Vec::new(),
        &mut Vec::new(),
    )
}

/// The refusal, after checking that nothing was written and no backend call was made.
fn refused(env: &Env, options: &template_build::Options, backend: &FakeBackend) -> String {
    let err = build(env, options, backend).unwrap_err();
    assert!(backend.log().is_empty(), "{:?}", backend.log());
    assert!(!env.base_dir().join(".sbxm").exists());
    format!("{err:#}")
}

fn sbx_min() -> FakeBackend {
    FakeBackend::default()
        .with_deferred_features()
        .with_version(sbxm::backend::SBX_MIN)
}

// Step 4.2: a cold build, end to end.

/// 2023-11-14T22:13:20Z.
const NOW: u64 = 1_700_000_000;

const BUILD_PROFILE: &str = "[network]\n\
     allow = [\"archive.ubuntu.com\"]\n\
     \n\
     [[setup.install]]\n\
     command = \"apt-get install -y ripgrep\"\n\
     \n\
     [template]\n\
     allow = []\n";

fn at_now(harness: Harness) -> template_build::Options {
    template_build::Options {
        now: Some(NOW),
        ..options(harness)
    }
}

fn expected_tag(env: &Env, harness: Harness) -> String {
    let config = sbxm::config::GlobalConfig::load(&env.config_dir()).unwrap();
    let profile = sbxm::config::Profile::load(config.profiles_dir(), "default").unwrap();
    let hash = sbxm::kit::template_hash(&profile, harness, false);
    format!(
        "sbxm-default-{}:{}-20231114t2213",
        harness.as_str(),
        &hash[..12]
    )
}

fn build_dir(env: &Env) -> std::path::PathBuf {
    env.base_dir().join(".sbxm").join("templates").join("build")
}

fn record(env: &Env) -> serde_json::Value {
    let path = env
        .base_dir()
        .join(".sbxm")
        .join("templates")
        .join("default-claude.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

// Step 4.3: a failed build leaves nothing behind.

/// The build's leftovers after a failed build: build folder entries, the record, and the
/// templates sbxm saved.
fn assert_nothing_left(env: &Env, backend: &FakeBackend) {
    let left: Vec<_> = std::fs::read_dir(build_dir(env))
        .map(|d| d.map(|e| e.unwrap().file_name()).collect())
        .unwrap_or_default();
    assert!(left.is_empty(), "{left:?}");
    let record = env
        .base_dir()
        .join(".sbxm")
        .join("templates")
        .join("default-claude.json");
    assert!(!record.exists());
    assert!(backend.template_ls().unwrap().is_empty());
}

// Step 4.4: the previous tag goes unless a sandbox or task still records it (decision 205a).

/// One minute after [`NOW`], so a second build gets a fresh tag.
const LATER: u64 = NOW + 60;

fn build_at(env: &Env, now: u64, backend: &FakeBackend) -> String {
    let mut out = Vec::new();
    let options = template_build::Options {
        now: Some(now),
        ..options(Harness::Claude)
    };
    template_build::run(
        &env.config_dir(),
        &options,
        backend,
        &SystemProbe,
        &lathe::task::TemplateTasks,
        &mut out,
        &mut Vec::new(),
    )
    .unwrap();
    String::from_utf8(out).unwrap()
}

/// Writes a task whose worker records `tag` as its template; returns the task's id.
fn task_uses(env: &Env, tag: &str) -> String {
    use lathe::task::record::{self, Agent, Kind, NewTask, Process, Record};
    let mut task = Record::new(
        &NewTask {
            kind: Kind::Issue,
            number: 7,
            repo: "o/r",
            title: "t",
            base: "main",
            branch: "b",
            config_hash: "h",
            id: None,
        },
        NOW,
        Process::new(1, NOW),
    );
    task.worker = Some(Agent {
        harness: "claude".into(),
        model: None,
        sandbox: "sbxm-task-7-claude".into(),
        workspace: "w".into(),
        profile: Some("default".into()),
        cpus: None,
        memory: None,
        template: Some(tag.into()),
        run: None,
        session: None,
    });
    record::write(&record::task_dir(&env.base_dir(), &task.id), &task).unwrap();
    task.id
}

fn tag_at(env: &Env, now: u64) -> String {
    let tag = expected_tag(env, Harness::Claude);
    let stamp = if now == NOW {
        "20231114t2213"
    } else {
        "20231114t2214"
    };
    format!("{}{stamp}", &tag[..tag.len() - 13])
}

#[test]
fn a_rebuild_keeps_a_previous_tag_a_task_uses() {
    let env = Env::new();
    env.write_profile("default", BUILD_PROFILE);
    let backend = sbx_min();
    build_at(&env, NOW, &backend);
    let old = tag_at(&env, NOW);
    let id = task_uses(&env, &old);

    let out = build_at(&env, LATER, &backend);

    assert!(!backend.log().iter().any(|l| l.starts_with("template-rm")));
    assert_eq!(record(&env)["previous"], serde_json::json!([old]));
    assert!(out.contains(&format!("still used by task {id};")), "{out}");
}

#[test]
fn a_previous_tag_is_kept_when_a_task_record_cannot_be_read() {
    let env = Env::new();
    env.write_profile("default", BUILD_PROFILE);
    let backend = sbx_min();
    build_at(&env, NOW, &backend);
    let old = tag_at(&env, NOW);
    let task = env.base_dir().join(".sbxm").join("tasks").join("broken");
    std::fs::create_dir_all(&task).unwrap();
    std::fs::write(task.join("task.json"), "not json").unwrap();

    let out = build_at(&env, LATER, &backend);

    assert!(
        out.contains(&format!(
            "kept previous template {old}: cannot tell whether it is in use ("
        )),
        "{out}"
    );
    assert!(!backend.log().iter().any(|l| l.starts_with("template-rm")));
    assert_eq!(record(&env)["previous"], serde_json::json!([old]));
}

// Slice 5: `template build --warm <repo>` with the built-in cargo steps (decision 207).

const METADATA: &str = r#"{"packages":[{"name":"app"},{"name":"app-core"}],"version":1}"#;

/// A repo with a Cargo.toml, a Cargo.lock, a source file, a `.git` and a `target` folder.
fn cargo_repo(env: &Env) -> std::path::PathBuf {
    let repo = env.tmp.path().join("repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(repo.join("target").join("debug")).unwrap();
    std::fs::write(repo.join("Cargo.toml"), "[package]\nname = \"app\"\n").unwrap();
    std::fs::write(repo.join("Cargo.lock"), "version = 4\n").unwrap();
    std::fs::write(repo.join("src").join("main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(repo.join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(repo.join("target").join("debug").join("app"), "binary").unwrap();
    repo
}

fn warm(repo: &std::path::Path) -> template_build::Options {
    template_build::Options {
        warm: Some(repo.to_path_buf()),
        ..at_now(Harness::Claude)
    }
}

fn warm_backend() -> FakeBackend {
    sbx_min().with_exec_output_matching(
        "cargo metadata",
        sbxm::backend::ExecOutput {
            stdout: METADATA.into(),
            stderr: String::new(),
            exit_code: Some(0),
        },
    )
}

/// The `sh -c` text of each exec, in order.
fn exec_commands(backend: &FakeBackend) -> Vec<String> {
    backend
        .execs()
        .into_iter()
        .map(|(_, spec)| spec.argv.last().unwrap().clone())
        .collect()
}

const STEP_ENV: &str = "CARGO_PROFILE_DEV_DEBUG=0 CARGO_TARGET_DIR=$HOME/target";

#[test]
fn a_warm_build_runs_the_cargo_steps_before_the_stop() {
    let env = Env::new();
    env.write_profile("default", BUILD_PROFILE);
    let repo = cargo_repo(&env);
    let backend = warm_backend();

    build(&env, &warm(&repo), &backend).unwrap();

    let log = backend.log();
    let create = log.iter().position(|l| l.starts_with("create ")).unwrap();
    let stop = log.iter().position(|l| l.starts_with("stop ")).unwrap();
    let execs: Vec<_> = log
        .iter()
        .enumerate()
        .filter(|(_, l)| l.starts_with("exec "))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(execs.len(), 6, "{log:?}");
    assert!(execs.iter().all(|&i| create < i && i < stop), "{log:?}");
    let commands = exec_commands(&backend);
    for (command, step) in commands.iter().zip([
        format!("{STEP_ENV} cargo fetch --locked"),
        format!("{STEP_ENV} cargo clippy --all-targets --locked"),
        format!("{STEP_ENV} cargo test --no-run --locked"),
        "cargo metadata --no-deps --format-version 1".to_owned(),
        format!("{STEP_ENV} cargo clean -p app"),
        format!("{STEP_ENV} cargo clean -p app-core"),
    ]) {
        assert!(command.ends_with(&step), "{command} should end with {step}");
    }
}

#[test]
fn warm_steps_run_in_the_build_workspace_under_the_in_sandbox_timeout() {
    let env = Env::new();
    env.write_profile("default", BUILD_PROFILE);
    let repo = cargo_repo(&env);
    let backend = warm_backend();

    build(&env, &warm(&repo), &backend).unwrap();

    let workdir = lathe::run::orchestrate::in_sandbox_path(&build_dir(&env).join("default-claude"));
    for (sandbox, spec) in backend.execs() {
        assert_eq!(sandbox, "sbxm-template-default-claude");
        assert_eq!(spec.workdir.as_deref(), Some(workdir.as_path()));
        assert_eq!(spec.argv[0], "timeout", "{:?}", spec.argv);
        assert!(
            spec.argv.last().unwrap().contains(".cargo/env"),
            "{:?}",
            spec.argv
        );
    }
}

#[test]
fn a_warm_build_copies_the_repo_without_git_or_target() {
    let env = Env::new();
    env.write_profile("default", BUILD_PROFILE);
    let repo = cargo_repo(&env);
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let hook_seen = seen.clone();
    let backend = warm_backend().with_create_hook(move |spec| {
        let ws = spec.workspace.as_ref().unwrap();
        *hook_seen.lock().unwrap() = vec![
            ws.join("Cargo.toml").is_file(),
            ws.join("Cargo.lock").is_file(),
            ws.join("src").join("main.rs").is_file(),
            ws.join(".git").exists(),
            ws.join("target").exists(),
        ];
    });

    build(&env, &warm(&repo), &backend).unwrap();

    assert_eq!(*seen.lock().unwrap(), vec![true, true, true, false, false]);
    assert!(
        repo.join(".git").join("HEAD").is_file(),
        "the repo is left alone"
    );
}

#[test]
fn a_warm_build_records_its_lock_file_and_hash() {
    let env = Env::new();
    env.write_profile("default", BUILD_PROFILE);
    let repo = cargo_repo(&env);
    let backend = warm_backend();

    build(&env, &warm(&repo), &backend).unwrap();

    let config = sbxm::config::GlobalConfig::load(&env.config_dir()).unwrap();
    let profile = sbxm::config::Profile::load(config.profiles_dir(), "default").unwrap();
    let hash = sbxm::kit::template_hash(&profile, Harness::Claude, true);
    let record = record(&env);
    assert_eq!(record["warm"], true);
    assert_eq!(record["template_hash"], hash.as_str());
    assert_eq!(
        record["tag"],
        format!("sbxm-default-claude:{}-20231114t2213", &hash[..12]).as_str()
    );
    assert_eq!(record["lock_files"], serde_json::json!(["Cargo.lock"]));
    let lock_hash = sbxm::template::lock_hash(&repo, &["Cargo.lock".to_owned()]).unwrap();
    assert_eq!(record["lock_hash"], lock_hash.as_str());
}

#[test]
fn a_failing_warm_step_saves_nothing() {
    let env = Env::new();
    env.write_profile("default", BUILD_PROFILE);
    let repo = cargo_repo(&env);
    let backend = warm_backend().with_exec_output_matching(
        "cargo clippy",
        sbxm::backend::ExecOutput {
            stdout: String::new(),
            stderr: "error: could not compile `app`\n".into(),
            exit_code: Some(101),
        },
    );

    let err = build(&env, &warm(&repo), &backend).unwrap_err();

    let message = format!("{err:#}");
    assert!(
        message.contains(&format!(
            "warm-up step `{STEP_ENV} cargo clippy --all-targets --locked` failed with exit 101"
        )),
        "{message}"
    );
    assert!(message.contains("could not compile `app`"), "{message}");
    assert_eq!(
        exec_commands(&backend).len(),
        2,
        "no step after the failing one"
    );
    assert!(
        !backend.log().iter().any(|l| l.starts_with("template-save")),
        "{:?}",
        backend.log()
    );
    assert!(
        backend
            .log()
            .contains(&"rm sbxm-template-default-claude".to_owned())
    );
    assert_nothing_left(&env, &backend);
}

#[test]
fn a_package_name_cargo_would_not_allow_is_refused() {
    let env = Env::new();
    env.write_profile("default", BUILD_PROFILE);
    let repo = cargo_repo(&env);
    let backend = sbx_min().with_exec_output_matching(
        "cargo metadata",
        sbxm::backend::ExecOutput {
            stdout: r#"{"packages":[{"name":"app; rm -rf ~"}]}"#.into(),
            stderr: String::new(),
            exit_code: Some(0),
        },
    );

    let err = build(&env, &warm(&repo), &backend).unwrap_err();

    let message = format!("{err:#}");
    assert!(
        message.contains("cargo metadata named the package `app; rm -rf ~`"),
        "{message}"
    );
    assert!(
        !exec_commands(&backend)
            .iter()
            .any(|c| c.contains("cargo clean"))
    );
    assert_nothing_left(&env, &backend);
}

#[test]
fn a_warm_repo_without_cargo_toml_is_refused_naming_warm() {
    let env = Env::new();
    env.write_profile("default", BUILD_PROFILE);
    let repo = env.tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("package.json"), "{}").unwrap();

    let message = refused(&env, &warm(&repo), &sbx_min());

    assert!(
        message.contains(&format!(
            "repo {} has neither a Cargo.toml nor a [warm] table in its sbxm-task.toml; add \
             [warm] with the commands that fill its caches",
            repo.display()
        )),
        "{message}"
    );
}

#[test]
fn a_warm_repo_without_cargo_lock_is_refused() {
    let env = Env::new();
    env.write_profile("default", BUILD_PROFILE);
    let repo = cargo_repo(&env);
    std::fs::remove_file(repo.join("Cargo.lock")).unwrap();

    let message = refused(&env, &warm(&repo), &sbx_min());

    assert!(
        message.contains(&format!(
            "lock file {} does not exist; run `cargo generate-lockfile` in {} and build again",
            repo.join("Cargo.lock").display(),
            repo.display()
        )),
        "{message}"
    );
}

#[test]
fn a_missing_warm_repo_is_refused() {
    let env = Env::new();
    env.write_profile("default", BUILD_PROFILE);
    let repo = env.tmp.path().join("nowhere");

    let message = refused(&env, &warm(&repo), &sbx_min());

    assert!(
        message.contains(&format!(
            "repo {} is not a directory; point --warm at the repo to warm the template with",
            repo.display()
        )),
        "{message}"
    );
}

#[test]
fn a_warm_repo_with_a_link_is_refused_before_any_write() {
    let env = Env::new();
    env.write_profile("default", BUILD_PROFILE);
    let repo = cargo_repo(&env);
    let outside = env.tmp.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    common::dir_link(&repo.join("src").join("linked"), &outside);

    let message = refused(&env, &warm(&repo), &sbx_min());

    assert!(message.contains("is a symlink or junction"), "{message}");
}

#[test]
fn links_inside_git_or_target_are_neither_copied_nor_refused() {
    let env = Env::new();
    env.write_profile("default", BUILD_PROFILE);
    let repo = cargo_repo(&env);
    let outside = env.tmp.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    common::dir_link(&repo.join("target").join("linked"), &outside);
    common::dir_link(&repo.join(".git").join("linked"), &outside);
    let backend = warm_backend();

    build(&env, &warm(&repo), &backend).unwrap();
}

// Slice 5b: `[warm]` in the repo's `sbxm-task.toml` (decision 207).

/// A repo with no Cargo.toml whose `sbxm-task.toml` holds `toml`, and a `package-lock.json`.
fn warm_repo(env: &Env, toml: &str) -> std::path::PathBuf {
    let repo = env.tmp.path().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::write(repo.join("sbxm-task.toml"), toml).unwrap();
    std::fs::write(repo.join("package-lock.json"), "{}").unwrap();
    std::fs::write(repo.join("package.json"), "{}").unwrap();
    repo
}

const NPM_WARM: &str = "[warm]\n\
     commands = [\"npm ci\", \"npm run build\"]\n\
     lock_files = [\"package-lock.json\"]\n";

#[test]
fn a_repo_with_warm_runs_its_commands_in_order_before_the_stop() {
    let env = Env::new();
    env.write_profile("default", BUILD_PROFILE);
    let repo = warm_repo(&env, NPM_WARM);
    let backend = sbx_min();

    build(&env, &warm(&repo), &backend).unwrap();

    let commands = exec_commands(&backend);
    assert_eq!(commands.len(), 2, "{commands:?}");
    assert!(commands[0].ends_with("npm ci"), "{commands:?}");
    assert!(commands[1].ends_with("npm run build"), "{commands:?}");
    let log = backend.log();
    let stop = log.iter().position(|l| l.starts_with("stop ")).unwrap();
    let last_exec = log.iter().rposition(|l| l.starts_with("exec ")).unwrap();
    assert!(last_exec < stop, "{log:?}");
    for (_, spec) in backend.execs() {
        assert_eq!(spec.argv[0], "timeout", "{:?}", spec.argv);
    }
}

#[test]
fn warm_replaces_the_cargo_steps_in_a_rust_repo() {
    let env = Env::new();
    env.write_profile("default", BUILD_PROFILE);
    let repo = cargo_repo(&env);
    std::fs::write(
        repo.join("sbxm-task.toml"),
        "[warm]\ncommands = [\"cargo fetch\"]\nlock_files = [\"Cargo.lock\"]\n",
    )
    .unwrap();
    let backend = sbx_min();

    build(&env, &warm(&repo), &backend).unwrap();

    let commands = exec_commands(&backend);
    assert_eq!(commands.len(), 1, "{commands:?}");
    assert!(commands[0].ends_with("cargo fetch"), "{commands:?}");
}

#[test]
fn a_repo_with_warm_records_its_lock_files_and_hash() {
    let env = Env::new();
    env.write_profile("default", BUILD_PROFILE);
    let repo = warm_repo(&env, NPM_WARM);
    let backend = sbx_min();

    build(&env, &warm(&repo), &backend).unwrap();

    let record = record(&env);
    assert_eq!(record["warm"], true);
    assert_eq!(
        record["lock_files"],
        serde_json::json!(["package-lock.json"])
    );
    let files = ["package-lock.json".to_owned()];
    let lock_hash = sbxm::template::lock_hash(&repo, &files).unwrap();
    assert_eq!(record["lock_hash"], lock_hash.as_str());
}

#[test]
fn a_failing_warm_command_saves_nothing() {
    let env = Env::new();
    env.write_profile("default", BUILD_PROFILE);
    let repo = warm_repo(&env, NPM_WARM);
    let backend = sbx_min().with_exec_output_matching(
        "npm ci",
        sbxm::backend::ExecOutput {
            stdout: String::new(),
            stderr: "npm ERR! missing script\n".into(),
            exit_code: Some(1),
        },
    );

    let err = build(&env, &warm(&repo), &backend).unwrap_err();

    let message = format!("{err:#}");
    assert!(
        message.contains("warm-up step `npm ci` failed with exit 1"),
        "{message}"
    );
    assert_eq!(exec_commands(&backend).len(), 1);
    assert_nothing_left(&env, &backend);
}

/// The refusal for a repo whose `sbxm-task.toml` is `toml`.
fn warm_refused(toml: &str) -> (String, std::path::PathBuf) {
    let env = Env::new();
    env.write_profile("default", BUILD_PROFILE);
    let repo = warm_repo(&env, toml);
    let message = refused(&env, &warm(&repo), &sbx_min());
    (message, repo)
}

#[test]
fn an_unknown_key_in_warm_is_refused() {
    let (message, repo) =
        warm_refused("[warm]\ncommands = [\"npm ci\"]\nlock_files = []\nlockfiles = []\n");

    let path = repo.join("sbxm-task.toml");
    assert!(
        message.contains(&format!("task config {}", path.display())),
        "{message}"
    );
    assert!(message.contains("lockfiles"), "{message}");
}

#[test]
fn warm_without_commands_is_refused() {
    for toml in [
        "[warm]\nlock_files = []\n",
        "[warm]\ncommands = []\nlock_files = []\n",
    ] {
        let (message, _) = warm_refused(toml);

        assert!(
            message.contains(
                "warm.commands is missing or empty; list the commands that fill the caches"
            ),
            "{message}"
        );
    }
}

#[test]
fn warm_without_lock_files_is_refused() {
    let (message, _) = warm_refused("[warm]\ncommands = [\"npm ci\"]\n");

    assert!(
        message.contains(
            "warm.lock_files is missing; list the files whose change needs a new template, or \
             write lock_files = [] for none"
        ),
        "{message}"
    );
}

#[test]
fn an_empty_or_multiline_warm_command_is_refused() {
    let (message, _) = warm_refused("[warm]\ncommands = [\"npm ci\", \" \"]\nlock_files = []\n");
    assert!(
        message.contains("warm.commands[1] is empty; write a command or remove it"),
        "{message}"
    );

    let (message, _) =
        warm_refused("[warm]\ncommands = [\"npm ci\\nrm -rf /\"]\nlock_files = []\n");
    assert!(
        message
            .contains("warm.commands[0] contains a line break; put one command in each list entry"),
        "{message}"
    );
}

#[test]
fn a_lock_file_outside_the_repo_is_refused() {
    for file in ["../outside.lock", "/etc/passwd", "sub/../../x.lock"] {
        let (message, _) = warm_refused(&format!(
            "[warm]\ncommands = [\"npm ci\"]\nlock_files = [\"{file}\"]\n"
        ));

        assert!(
            message.contains(&format!(
                "warm.lock_files entry `{file}` is not a relative path inside the repo"
            )),
            "{message}"
        );
    }
}

#[test]
fn a_missing_lock_file_is_refused() {
    let (message, repo) =
        warm_refused("[warm]\ncommands = [\"npm ci\"]\nlock_files = [\"yarn.lock\"]\n");

    assert!(
        message.contains(&format!(
            "lock file {} does not exist; create it or remove it from warm.lock_files",
            repo.join("yarn.lock").display()
        )),
        "{message}"
    );
}

#[test]
fn task_commands_accept_a_warm_table() {
    let env = Env::new();
    let repo = cargo_repo(&env);
    std::fs::write(
        repo.join("sbxm-task.toml"),
        "[sandbox]\nprofile = \"default\"\n\n[warm]\ncommands = [\"cargo fetch\"]\nlock_files = [\"Cargo.lock\"]\n",
    )
    .unwrap();

    lathe::task::config::TaskConfig::load(&repo).unwrap();
}

// Issue 277: one progress line on stderr before each warm-up step.

/// What a build wrote to stderr and what the backend ran, in one order.
type Events = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

/// A stderr writer that publishes its lines to `events` only when flushed, so a line that is
/// not flushed before the next exec shows up after it.
struct FlushedLines {
    events: Events,
    pending: Vec<u8>,
}

impl std::io::Write for FlushedLines {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.pending.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let text = String::from_utf8(std::mem::take(&mut self.pending)).unwrap();
        let mut events = self.events.lock().unwrap();
        events.extend(text.lines().map(|l| format!("err: {l}")));
        Ok(())
    }
}

/// Builds with `backend`, returning the result, the warm-up lines and execs in the order they
/// happened, and stdout.
fn traced_build(
    env: &Env,
    options: &template_build::Options,
    backend: FakeBackend,
) -> (anyhow::Result<()>, Vec<String>, String, FakeBackend) {
    let events = Events::default();
    let hook_events = events.clone();
    let backend = backend.with_exec_hook(move |_, spec| {
        let command = spec.argv.last().unwrap();
        hook_events.lock().unwrap().push(format!("exec: {command}"));
    });
    let mut warn = FlushedLines {
        events: events.clone(),
        pending: Vec::new(),
    };
    let mut out = Vec::new();
    let result = template_build::run(
        &env.config_dir(),
        options,
        &backend,
        &SystemProbe,
        &lathe::task::TemplateTasks,
        &mut out,
        &mut warn,
    );
    let events = events
        .lock()
        .unwrap()
        .iter()
        .filter(|e| e.starts_with("exec: ") || e.starts_with("err: warm-up"))
        .map(|e| match e.strip_prefix("exec: ") {
            // Keep only what the step runs, after the cargo environment and `sh -c` wrapping.
            Some(command) => format!("exec: {}", step_of(command)),
            None => e.clone(),
        })
        .collect();
    (result, events, String::from_utf8(out).unwrap(), backend)
}

/// The warm-up command an exec's shell text ends with, without the step environment.
fn step_of(command: &str) -> String {
    let tail = command.rsplit(STEP_ENV).next().unwrap();
    let tail = tail.rsplit(".cargo/env\"; ").next().unwrap();
    tail.trim().to_owned()
}

#[test]
fn a_single_warm_command_prints_one_of_one_before_its_exec() {
    let env = Env::new();
    env.write_profile("default", BUILD_PROFILE);
    let repo = warm_repo(
        &env,
        "[warm]\ncommands = [\"npm ci\"]\nlock_files = [\"package-lock.json\"]\n",
    );

    let (result, events, _, _) = traced_build(&env, &warm(&repo), sbx_min());

    result.unwrap();
    assert_eq!(events, ["err: warm-up 1 of 1: npm ci", "exec: npm ci"]);
}

#[test]
fn several_warm_commands_print_each_line_before_its_exec() {
    let env = Env::new();
    env.write_profile("default", BUILD_PROFILE);
    let repo = warm_repo(&env, NPM_WARM);

    let (result, events, _, _) = traced_build(&env, &warm(&repo), sbx_min());

    result.unwrap();
    assert_eq!(
        events,
        [
            "err: warm-up 1 of 2: npm ci",
            "exec: npm ci",
            "err: warm-up 2 of 2: npm run build",
            "exec: npm run build",
        ]
    );
}

#[test]
fn a_failing_first_warm_command_prints_no_later_line() {
    let env = Env::new();
    env.write_profile("default", BUILD_PROFILE);
    let repo = warm_repo(&env, NPM_WARM);
    let backend = sbx_min().with_exec_output_matching(
        "npm ci",
        sbxm::backend::ExecOutput {
            stdout: String::new(),
            stderr: "npm ERR! missing script\n".into(),
            exit_code: Some(1),
        },
    );

    let (result, events, _, backend) = traced_build(&env, &warm(&repo), backend);

    let message = format!("{:#}", result.unwrap_err());
    assert_eq!(events, ["err: warm-up 1 of 2: npm ci", "exec: npm ci"]);
    assert!(
        message.contains("warm-up step `npm ci` failed with exit 1"),
        "{message}"
    );
    assert!(message.contains("npm ERR! missing script"), "{message}");
    assert_nothing_left(&env, &backend);
}

/// The built-in warm-up's lines and execs up to the package cleans.
fn cargo_events_before_cleans() -> Vec<String> {
    let mut events = Vec::new();
    for (i, step) in [
        "cargo fetch --locked",
        "cargo clippy --all-targets --locked",
        "cargo test --no-run --locked",
    ]
    .iter()
    .enumerate()
    {
        events.push(format!("err: warm-up {} of 3: {step}", i + 1));
        events.push(format!("exec: {step}"));
    }
    events.push("err: warm-up: cargo metadata --no-deps".to_owned());
    events.push("exec: cargo metadata --no-deps --format-version 1".to_owned());
    events
}

#[test]
fn the_built_in_warm_up_with_one_package_prints_one_clean_line() {
    let env = Env::new();
    env.write_profile("default", BUILD_PROFILE);
    let repo = cargo_repo(&env);
    let backend = sbx_min().with_exec_output_matching(
        "cargo metadata",
        sbxm::backend::ExecOutput {
            stdout: r#"{"packages":[{"name":"app"}],"version":1}"#.into(),
            stderr: String::new(),
            exit_code: Some(0),
        },
    );

    let (result, events, _, _) = traced_build(&env, &warm(&repo), backend);

    result.unwrap();
    let mut expected = cargo_events_before_cleans();
    expected.push("err: warm-up: cargo clean -p app (1 of 1)".to_owned());
    expected.push("exec: cargo clean -p app".to_owned());
    assert_eq!(events, expected);
}

#[test]
fn the_built_in_warm_up_prints_one_clean_line_per_package() {
    let env = Env::new();
    env.write_profile("default", BUILD_PROFILE);
    let repo = cargo_repo(&env);

    let (result, events, _, _) = traced_build(&env, &warm(&repo), warm_backend());

    result.unwrap();
    let mut expected = cargo_events_before_cleans();
    expected.extend([
        "err: warm-up: cargo clean -p app (1 of 2)".to_owned(),
        "exec: cargo clean -p app".to_owned(),
        "err: warm-up: cargo clean -p app-core (2 of 2)".to_owned(),
        "exec: cargo clean -p app-core".to_owned(),
    ]);
    assert_eq!(events, expected);
}

#[test]
fn warm_up_progress_stays_off_stdout() {
    let env = Env::new();
    env.write_profile("default", BUILD_PROFILE);
    let repo = cargo_repo(&env);

    let (result, _, stdout, _) = traced_build(&env, &warm(&repo), warm_backend());

    result.unwrap();
    let tag = record(&env)["tag"].as_str().unwrap().to_owned();
    assert_eq!(stdout, format!("{tag}\n"));
}
