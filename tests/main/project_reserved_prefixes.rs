//! Issue 770 items 2 and 3: sbxm's own sandbox families (`sbxm-run-`, `sbxm-task-`, `sbxm-ready-`,
//! `sbxm-template-`) are no projects: `list` leaves them out, and `new` and `open` refuse a project
//! name that would clash with them. `rm`, `stop` and `config show` still find an old project.

use crate::common;

use common::Env;
use sbxm::backend::{FakeBackend, SandboxInfo};
use sbxm::commands::config_show::{self, Options as ShowOptions};
use sbxm::commands::list;
use sbxm::commands::open::{self, Options as OpenOptions};
use sbxm::commands::rm::{self, Options as RmOptions};
use sbxm::commands::stop;
use sbxm::confirm::Confirm;
use sbxm::harness::Harness;
use sbxm::project;
use sbxm::task::record::spec_id_for_canonical;

fn running(name: &str) -> SandboxInfo {
    SandboxInfo {
        name: name.into(),
        agent: "claude".into(),
        status: "running".into(),
    }
}

const FAMILIES: [&str; 6] = [
    "sbxm-run-2026-09-29-a1b2c3-0-1",
    "sbxm-run-x-judge-0",
    "sbxm-task-issue-757-claude",
    "sbxm-task-issue-757-review-codex",
    "sbxm-ready-issue-757-1765900000-4242-claude",
    "sbxm-template-sbxm-dev-claude",
];

#[test]
fn parse_sandbox_name_is_none_for_each_family() {
    for name in FAMILIES {
        assert_eq!(project::parse_sandbox_name(name), None, "{name}");
    }
    assert_eq!(
        project::parse_sandbox_name("sbxm-my-task-claude"),
        Some(("my-task".into(), "claude".into()))
    );
}

#[test]
fn list_and_json_leave_out_every_non_project_family() {
    for family in FAMILIES {
        let env = Env::new();
        env.run("demo", &FakeBackend::default()).unwrap();
        let backend =
            FakeBackend::with_sandboxes(vec![running("sbxm-demo-claude"), running(family)]);

        let entries = list::entries(&env.config_dir(), &backend).unwrap();

        let sandboxes: Vec<&str> = entries.iter().map(|e| e.sandbox.as_str()).collect();
        assert_eq!(sandboxes, ["sbxm-demo-claude"], "{family}");
        let json = list::render_json(&entries);
        assert!(!json.contains(family), "{family}: {json}");
        assert!(!list::render_table(&entries).contains(family), "{family}");
    }
}

#[test]
fn a_project_that_only_contains_a_stem_word_is_still_listed() {
    let env = Env::new();
    env.run("my-task", &FakeBackend::default()).unwrap();
    let backend = FakeBackend::with_sandboxes(vec![running("sbxm-my-task-claude")]);

    let entries = list::entries(&env.config_dir(), &backend).unwrap();

    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].project, "my-task");
}

#[test]
fn new_refuses_each_reserved_prefix_before_any_sbx_call() {
    for (name, prefix) in [
        ("task-x", "task-"),
        ("run-a", "run-"),
        ("ready-1", "ready-"),
        ("template-y", "template-"),
    ] {
        let env = Env::new();
        let backend = FakeBackend::default().failing_list();

        let err = env.run(name, &backend).unwrap_err();

        assert_eq!(
            err.to_string(),
            format!(
                "project names can't start with `{prefix}`: sbxm uses `sbxm-{prefix}` for its own sandboxes"
            )
        );
        assert!(backend.creates().is_empty(), "{name}");
        assert!(!env.base_dir().join(name).exists(), "{name}");
    }
}

#[test]
fn only_the_exact_prefix_is_reserved() {
    for name in ["tasks", "task", "runner", "my-task", "ready", "template"] {
        let env = Env::new();
        let backend = FakeBackend::default();
        env.run(name, &backend).unwrap();
        assert_eq!(backend.creates().len(), 1, "{name}");
    }
}

#[test]
fn open_refuses_a_reserved_prefix_before_any_sbx_call() {
    let env = Env::new();
    let backend = FakeBackend::default().failing_list();
    let options = OpenOptions {
        rebuild: false,
        harness: Harness::Claude,
        disk: common::low_disk(&env),
    };

    let err = open::run(
        &env.config_dir(),
        "task-x",
        &options,
        &backend,
        &mut std::io::sink(),
    )
    .unwrap_err();

    assert!(
        err.to_string()
            .contains("project names can't start with `task-`"),
        "{err}"
    );
    assert!(backend.creates().is_empty());
}

/// A project made as `demo`, moved to the reserved-looking `name`, as an old base dir could have it.
fn old_project(name: &str) -> Env {
    let env = Env::new();
    env.run("demo", &FakeBackend::default()).unwrap();
    let meta = env.base_dir().join(".sbxm");
    std::fs::rename(meta.join("demo"), meta.join(name)).unwrap();
    env
}

struct Yes;
impl Confirm for Yes {
    fn is_interactive(&self) -> bool {
        false
    }
    fn confirm(&self, _prompt: &str) -> anyhow::Result<bool> {
        Ok(true)
    }
}

#[test]
fn rm_stop_and_config_show_still_find_a_project_with_a_reserved_prefix() {
    let env = old_project("task-x");
    let backend = FakeBackend::default();

    stop::run(&env.config_dir(), "task-x", Harness::Claude, &backend).unwrap();
    assert_eq!(backend.stops(), ["sbxm-demo-claude"]);

    let shown = config_show::render(&env.config_dir(), Some("task-x"), &ShowOptions::default());
    assert!(shown.unwrap().contains("# config hash: "));

    rm::run(
        &env.config_dir(),
        "task-x",
        &RmOptions::default(),
        &backend,
        &Yes,
    )
    .unwrap();
    assert_eq!(backend.removes(), ["sbxm-demo-claude"]);
}

#[test]
fn spec_ids_of_files_with_a_reserved_prefix_still_work() {
    for (file, start) in [
        ("run-eval.md", "spec-run-eval-"),
        ("task-notes.md", "spec-task-notes-"),
    ] {
        let path = std::env::temp_dir().join(file);
        let (id, _) = spec_id_for_canonical(&path).unwrap();
        assert!(id.starts_with(start), "{id}");
    }
}

// ---- Review of issue 770, round 1 ----

#[test]
fn a_running_project_named_by_a_bare_reserved_word_is_listed_as_running() {
    for name in ["task", "run", "ready", "template"] {
        let env = Env::new();
        env.run(name, &FakeBackend::default()).unwrap();
        let sandbox = format!("sbxm-{name}-claude");
        let backend = FakeBackend::with_sandboxes(vec![running(&sandbox)]);

        let entries = list::entries(&env.config_dir(), &backend).unwrap();

        assert_eq!(entries.len(), 1, "{name}");
        assert_eq!(entries[0].project, name);
        assert_eq!(entries[0].problem, None, "{name}");
        assert!(
            list::render_json(&entries).contains(r#""status": "running""#),
            "{name}"
        );
    }
}

#[test]
fn an_old_project_with_a_reserved_prefix_is_not_listed_with_or_without_its_sandbox() {
    for present in [true, false] {
        let env = old_project("task-legacy");
        // The state names `sbxm-demo-claude`; make it name the legacy sandbox as the old binary did.
        let state = env.base_dir().join(".sbxm/task-legacy/state.json");
        let text = std::fs::read_to_string(&state).unwrap();
        std::fs::write(
            &state,
            text.replace("sbxm-demo-claude", "sbxm-task-legacy-claude"),
        )
        .unwrap();
        let sandboxes = if present {
            vec![running("sbxm-task-legacy-claude")]
        } else {
            vec![]
        };

        let entries =
            list::entries(&env.config_dir(), &FakeBackend::with_sandboxes(sandboxes)).unwrap();

        assert!(entries.is_empty(), "present={present}: {entries:?}");
    }
}

#[test]
fn stop_of_an_unknown_reserved_name_does_not_suggest_new() {
    let env = Env::new();
    let backend = FakeBackend::default();

    let err = stop::run(&env.config_dir(), "task-unseen", Harness::Claude, &backend).unwrap_err();

    let message = format!("{err:#}");
    assert!(
        message.contains("no sbxm sandbox for project 'task-unseen'"),
        "{message}"
    );
    assert!(!message.contains("sbxm new"), "{message}");
}
