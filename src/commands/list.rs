use std::path::Path;

use anyhow::Result;
use clap::ValueEnum;
use serde::Serialize;

use super::{open, open_harness_flag};
use crate::backend::SandboxBackend;
use crate::config::GlobalConfig;
use crate::harness::Harness;
use crate::{project, state};

/// One row of `sbxm list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Entry {
    pub project: String,
    pub harness: String,
    pub sandbox: String,
    pub status: String,
    pub problem: Option<Problem>,
    /// `None` when sbxm has no state for the sandbox.
    pub config: Option<ConfigStatus>,
    /// Why sbxm can't make the sandbox again, when it can't: the note then advises neither
    /// opening, removing nor rebuilding it. Only for the table.
    #[serde(skip)]
    pub cannot_recreate: Option<String>,
}

/// Whether the config a sandbox was built from still matches (decision 55).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigStatus {
    Current,
    /// Changed since creation, or created before sbxm recorded hashes.
    Changed,
    /// The profile or project config doesn't load, so the hash can't be computed.
    Unknown,
}

/// An orphan: `sbx` and sbxm's state disagree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    /// The sandbox exists but sbxm has no state for it.
    NoState,
    /// sbxm has state but the sandbox is gone.
    NoSandbox,
}

pub fn entries(config_dir: &Path, backend: &dyn SandboxBackend) -> Result<Vec<Entry>> {
    let config = GlobalConfig::load(config_dir)?;
    let mut known = Vec::new();
    for (project, state) in state::load_all(&config.base_dir)? {
        // A project an old sbxm made under a name `new` now refuses: `open` would refuse it too.
        if project::check_not_reserved(&project).is_err() {
            continue;
        }
        for (harness, sandbox) in state.sandboxes {
            let status = config_status(&config, &project, &harness, &sandbox);
            let profile = sandbox.profile;
            known.push((project.clone(), harness, sandbox.sandbox, status, profile));
        }
    }
    let blocked = |project: &str, harness: &str, profile: Option<&str>| {
        let harness = Harness::from_str(harness, false).ok()?;
        open::cannot_recreate(&config, project, harness, profile, backend)
    };

    let local_refused = config.require_local().is_err();
    let mut entries = Vec::new();
    for sandbox in backend.list()? {
        let Some((project, harness)) = project::parse_sandbox_name(&sandbox.name) else {
            continue;
        };
        let state = known
            .iter()
            .find(|(_, _, name, _, _)| *name == sandbox.name);
        let config = state.map(|(_, _, _, status, _)| *status);
        // An unreadable profile is shown by `open` itself, which also gives its path and line:
        // only a refusal of local sandboxes (which `open` gives first) replaces that advice.
        let cannot_recreate = blocked(
            &project,
            &harness,
            state.and_then(|(_, _, _, _, profile)| profile.as_deref()),
        )
        .filter(|_| config != Some(ConfigStatus::Unknown) || local_refused);
        entries.push(Entry {
            cannot_recreate,
            project,
            harness,
            sandbox: sandbox.name,
            status: sandbox.status,
            problem: config.is_none().then_some(Problem::NoState),
            config,
        });
    }
    for (project, harness, sandbox, status, profile) in &known {
        if !entries.iter().any(|e| e.sandbox == *sandbox) {
            entries.push(Entry {
                cannot_recreate: blocked(project, harness, profile.as_deref()),
                project: project.clone(),
                harness: harness.clone(),
                sandbox: sandbox.clone(),
                status: "missing".into(),
                problem: Some(Problem::NoSandbox),
                config: Some(*status),
            });
        }
    }
    entries.sort_by(|a, b| (&a.project, &a.harness).cmp(&(&b.project, &b.harness)));
    Ok(entries)
}

/// A profile or project config that doesn't load is `Unknown`, not an error,
/// so one broken file doesn't hide every other sandbox.
fn config_status(
    config: &GlobalConfig,
    project: &str,
    harness: &str,
    sandbox: &state::SandboxState,
) -> ConfigStatus {
    let Some(stored) = &sandbox.config_hash else {
        return ConfigStatus::Changed;
    };
    let profile = sandbox
        .profile
        .as_deref()
        .unwrap_or(&config.default_profile);
    let Ok(harness) = Harness::from_str(harness, false) else {
        return ConfigStatus::Unknown;
    };
    match config.current_hash(project, profile, harness, sandbox.template.is_some()) {
        Ok(current) if current == *stored => ConfigStatus::Current,
        Ok(_) => ConfigStatus::Changed,
        Err(_) => ConfigStatus::Unknown,
    }
}

/// Aligned columns; orphans and changed configs get a note saying how to fix
/// them. Hints always name `--harness` explicitly, including the default
/// (claude), since `open` requires it.
pub fn render_table(entries: &[Entry]) -> String {
    if entries.is_empty() {
        return "No sbxm sandboxes.\n".into();
    }
    let rows: Vec<[String; 5]> = entries
        .iter()
        .map(|e| {
            [
                e.project.clone(),
                e.harness.clone(),
                e.status.clone(),
                e.config.map(ConfigStatus::label).unwrap_or_default().into(),
                note(e),
            ]
        })
        .collect();
    let header = ["PROJECT", "HARNESS", "STATUS", "CONFIG", "NOTE"].map(String::from);
    let mut widths = header.clone().map(|h| h.len());
    for row in &rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.len());
        }
    }
    let mut out = String::new();
    for row in std::iter::once(&header).chain(&rows) {
        let line: String = row
            .iter()
            .zip(widths)
            .map(|(cell, width)| format!("{cell:width$}  "))
            .collect();
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

impl ConfigStatus {
    fn label(self) -> &'static str {
        match self {
            ConfigStatus::Current => "current",
            ConfigStatus::Changed => "changed",
            ConfigStatus::Unknown => "unknown",
        }
    }
}

/// Orphan problems come first: a missing sandbox is recreated from the
/// current config anyway.
fn note(entry: &Entry) -> String {
    // `open` hints always name the harness, including the default.
    let open = match Harness::from_str(&entry.harness, false) {
        Ok(harness) => format!("sbxm open {}{}", entry.project, open_harness_flag(harness)),
        Err(_) => format!("sbxm open {} --harness {}", entry.project, entry.harness),
    };
    match (entry.problem, entry.config) {
        (None, Some(ConfigStatus::Changed)) if entry.cannot_recreate.is_some() => {
            format!(
                "config changed; keep it, sbxm can't recreate it: {}",
                entry.cannot_recreate.as_deref().unwrap_or_default()
            )
        }
        (Some(Problem::NoSandbox), _) if entry.cannot_recreate.is_some() => {
            format!(
                "sandbox missing; sbxm can't recreate it: {}",
                entry.cannot_recreate.as_deref().unwrap_or_default()
            )
        }
        (Some(Problem::NoState), _) if entry.cannot_recreate.is_some() => {
            format!(
                "no sbxm state under this base_dir; keep it, sbxm can't recreate it: {}",
                entry.cannot_recreate.as_deref().unwrap_or_default()
            )
        }
        (None, Some(ConfigStatus::Changed)) => {
            format!("config changed; `{open} --rebuild` recreates it")
        }
        (None, Some(ConfigStatus::Unknown)) if entry.cannot_recreate.is_some() => {
            format!(
                "its profile or sandbox.toml doesn't load; keep it, sbxm can't recreate it: {}",
                entry.cannot_recreate.as_deref().unwrap_or_default()
            )
        }
        // `open` checks an Antigravity sandbox's credentials before it loads the profile (decision
        // 284), so it would show a credential error instead.
        (None, Some(ConfigStatus::Unknown)) if entry.harness == Harness::Antigravity.as_str() => {
            format!(
                "its profile or sandbox.toml doesn't load; `sbxm config show {} --harness antigravity` shows why",
                entry.project
            )
        }
        (None, Some(ConfigStatus::Unknown)) => {
            format!("its profile or sandbox.toml doesn't load; `{open}` shows why")
        }
        (None, _) => String::new(),
        (Some(Problem::NoSandbox), _) => {
            format!("sandbox missing; `{open}` recreates it")
        }
        (Some(Problem::NoState), _) => {
            format!(
                "no sbxm state under this base_dir; remove it with `sbx rm {}` if it's stale",
                entry.sandbox
            )
        }
    }
}

pub fn render_json(entries: &[Entry]) -> String {
    serde_json::to_string_pretty(entries).expect("entries serialize") + "\n"
}
