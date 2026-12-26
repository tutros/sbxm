//! `sbxm template ls` (decision 206).

use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;

use crate::backend::SandboxBackend;
use crate::config::GlobalConfig;
use crate::disk::gib;
use crate::harness::Harness;
use crate::shared::time::format_duration;
use crate::shared::time::parse_timestamp;
use crate::template;

#[derive(Debug, Default)]
pub struct Options {
    /// Seconds since the Unix epoch for the ages; the clock when `None`.
    pub now: Option<u64>,
}

/// One line per template record: profile, harness, tag, warm or cold, size, age and how many
/// sandboxes and tasks use any of its tags, flagging a record whose image is gone. Asks `sbx`
/// only when there is a record. Without `tasks` (`sbxm`, issue 805) only the sandboxes are
/// counted, and a line after the list says so.
pub fn run(
    config_dir: &Path,
    options: &Options,
    backend: &dyn SandboxBackend,
    tasks: Option<&dyn template::Tasks>,
    out: &mut dyn Write,
) -> Result<()> {
    template::check_available("`sbxm template ls`", backend)?;
    let config = GlobalConfig::load(config_dir)?;
    let records = template::records(&config.base_dir)?;
    if records.is_empty() {
        writeln!(
            out,
            "no templates; build one with `sbxm template build <profile>`"
        )?;
        return Ok(());
    }
    let now = match options.now {
        Some(now) => now,
        None => SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
    };
    let images = backend.template_ls()?;
    for (profile, harness, record) in records {
        let users = std::iter::once(&record.tag)
            .chain(&record.previous)
            .map(|tag| {
                let users = match tasks {
                    Some(tasks) => template::users(&config.base_dir, tag, tasks),
                    None => template::sandbox_users(&config.base_dir, tag),
                };
                users.map(|u| u.len())
            })
            .sum::<Result<usize>>()
            .map_or_else(|err| format!("? ({err:#})"), |n| n.to_string());
        let age = parse_timestamp(&record.created_at)
            .map_or("?".to_owned(), |at| format_duration(now.saturating_sub(at)));
        let mut line = format!(
            "{profile}  {}  {}  {}  {}  {age} old  used by {users}",
            harness.as_str(),
            record.tag,
            if record.warm { "warm" } else { "cold" },
            gib(record.size_bytes),
        );
        if !record.previous.is_empty() {
            line += &format!("  (+{} previous)", record.previous.len());
        }
        if !images.iter().any(|t| t.reference() == record.tag) {
            let flag = match harness {
                Harness::Claude => String::new(),
                other => format!(" --harness {}", other.as_str()),
            };
            line += &format!(
                "  image missing; rebuild it with `sbxm template build {profile}{flag}` or \
                 remove the record with `sbxm template rm {profile}{flag}`"
            );
        }
        writeln!(out, "{line}")?;
    }
    if tasks.is_none() {
        writeln!(out, "tasks aren't counted; `lathe template ls` counts them")?;
    }
    Ok(())
}
