use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

/// Keeps `sbxm-<project>-<harness>` well under the 63-character hostname
/// limit (decision 44).
const MAX_NAME_LEN: usize = 40;

/// Checks a project name against decision 33 before anything is touched.
pub fn validate_name(name: &str) -> Result<()> {
    if name.is_empty() {
        return invalid(name, "the name must not be empty");
    }
    if name.len() > MAX_NAME_LEN {
        return invalid(name, &format!("use at most {MAX_NAME_LEN} characters"));
    }
    let allowed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    if !name.chars().all(allowed) {
        return invalid(name, "use only lowercase letters, digits and '-'");
    }
    if name.starts_with('-') {
        return invalid(name, "the name must start with a letter or digit");
    }
    if is_windows_device_name(name) {
        return invalid(name, "it is a reserved Windows device name");
    }
    if name == "default" {
        return invalid(name, "'default' is reserved by sbx");
    }
    Ok(())
}

/// The words after `sbxm-` that sbxm's own, non-project sandboxes start with: comparisons
/// (`sbxm-run-`), task workers and reviewers (`sbxm-task-`), the readiness judge (`sbxm-ready-`)
/// and template builds (`sbxm-template-`). One list for [`parse_sandbox_name`] and
/// [`check_not_reserved`], so they can't drift apart (issue 770).
pub const RESERVED_WORDS: [&str; 4] = ["run", "task", "ready", "template"];

/// Refuses a project name that starts with `<word>-` for a [`RESERVED_WORDS`] word: its sandbox
/// would be named like one of sbxm's own. Separate from [`validate_name`], which spec task ids
/// also pass; only the commands that create a project's sandbox ask it.
pub fn check_not_reserved(name: &str) -> Result<()> {
    if let Some(word) = reserved_word(name) {
        bail!(
            "project names can't start with `{word}-`: sbxm uses `sbxm-{word}-` for its own sandboxes"
        );
    }
    Ok(())
}

/// The [`RESERVED_WORDS`] word `name` starts with, followed by `-`.
fn reserved_word(name: &str) -> Option<&'static str> {
    RESERVED_WORDS
        .into_iter()
        .find(|word| name.strip_prefix(word).is_some_and(|r| r.starts_with('-')))
}

/// `con`, `prn`, `aux`, `nul`, `com0`–`com9`, `lpt0`–`lpt9`. Names are already
/// lowercase and dot-free, so only exact matches matter.
fn is_windows_device_name(name: &str) -> bool {
    match name {
        "con" | "prn" | "aux" | "nul" => true,
        _ => match name.strip_prefix("com").or(name.strip_prefix("lpt")) {
            Some(n) => n.len() == 1 && n.as_bytes()[0].is_ascii_digit(),
            None => false,
        },
    }
}

fn invalid(name: &str, reason: &str) -> Result<()> {
    bail!("invalid project name '{name}': {reason}")
}

/// `sbxm-<project>-<harness>` (decision 41).
pub fn sandbox_name(project: &str, harness: &str) -> String {
    format!("sbxm-{project}-{harness}")
}

/// Splits `sbxm-<project>-<harness>` into project and harness. Harness names
/// contain no `-`, so the last `-` separates them. `None` for other names, and for sbxm's own
/// sandboxes that are no project's ([`RESERVED_WORDS`]).
pub fn parse_sandbox_name(name: &str) -> Option<(String, String)> {
    let (project, harness) = name.strip_prefix("sbxm-")?.rsplit_once('-')?;
    if harness.is_empty() || validate_name(project).is_err() || reserved_word(project).is_some() {
        return None;
    }
    Some((project.to_owned(), harness.to_owned()))
}

/// `<base>/.sbxm/<project>/`: sbxm's metadata, never mounted (decision 40).
pub fn metadata_dir(base_dir: &Path, project: &str) -> PathBuf {
    base_dir.join(".sbxm").join(project)
}
