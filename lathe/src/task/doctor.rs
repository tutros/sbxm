//! What `lathe doctor` checks after sbxm's own checks: lathe's config and the cloud account's
//! network mode (issue 812), then the `/tmp` gates of a cloud repo (issue 800). The sandbox side
//! names no factory code.

use std::path::{Path, PathBuf};

use anyhow::Result;

use super::config::{self, TaskConfig};
use crate::backend::{Location, SandboxBackend};
use crate::commands::doctor::Report;
use crate::settings::Settings;

/// Lathe's config, from the folder `lathe_dir` names (`Err`: why it names none), then the check
/// of the cloud account that depends on it, which is left out when the config doesn't load. Run
/// after [`crate::commands::doctor::run`], into its report; like the other checks, it needs sbxm's
/// config to have loaded.
pub fn check_settings(
    report: &mut Report,
    lathe_dir: Result<PathBuf>,
    backend: &dyn SandboxBackend,
) {
    if !report.config_loaded() {
        return;
    }
    let settings = match lathe_dir.and_then(|dir| Settings::load(&dir)) {
        Ok(settings) => settings,
        Err(err) => {
            report.fail(format!("config: {}", one_line(&err)));
            return;
        }
    };
    report.pass(format!("config {}", settings.path.display()));
    check_cloud_policy(report, &settings, backend);
}

/// Why lathe's config didn't load, on one line as every check is. The TOML parser's own text
/// spreads the place, a source excerpt and the reason over several; the excerpt's source line is
/// kept, since it names the setting.
fn one_line(err: &anyhow::Error) -> String {
    // The file couldn't be read at all (not UTF-8, a folder): the reason alone says no remedy.
    if err.downcast_ref::<std::io::Error>().is_some() {
        return format!(
            "{err:#}; make that path a readable UTF-8 file, or move it aside and run \
             `lathe config init`"
        );
    }
    let Some(parse) = err.downcast_ref::<toml::de::Error>() else {
        return format!("{err:#}");
    };
    let text = parse.to_string();
    let place = text.lines().next().unwrap_or_default();
    // The excerpt's source line is the one numbered before its `|`.
    let source = text
        .lines()
        .skip(1)
        .filter_map(|line| line.split_once('|'))
        .find(|(number, _)| number.trim().parse::<usize>().is_ok())
        .map(|(_, source)| source.trim())
        .filter(|source| !source.is_empty())
        .map(|source| format!(", in `{source}`"))
        .unwrap_or_default();
    let reason: Vec<&str> = parse.message().lines().collect();
    format!(
        "{err}: {place}{source}: {}; fix that setting, or move the file aside and run \
         `lathe config init` for one that lists every setting",
        reason.join(" ")
    )
}

/// The cloud account's network mode must be deny-all (milestone 6, P8): sbxm's per-sandbox
/// allows only narrow egress under it. Checked only with `cloud_slots` set, since a PC whose loop
/// runs no cloud tasks may have no cloud login; one skip line otherwise. `doctor` changes nothing.
fn check_cloud_policy(report: &mut Report, settings: &Settings, backend: &dyn SandboxBackend) {
    const WHAT: &str = "cloud account network policy";
    if settings.cloud_slots.is_none() {
        report.skip(format!(
            "{WHAT}: cloud_slots isn't set in {}, so the loop runs no cloud tasks; set it to \
             check that the account is deny-all, or check by hand with \
             `sbx --cloud policy ls --json`",
            settings.path.display()
        ));
        return;
    }
    match backend.located(Location::Cloud).cloud_policy_mode() {
        Ok(mode) if mode == "deny-all" => report.pass(format!("{WHAT} is deny-all")),
        Ok(mode) => report.fail(format!(
            "{WHAT} is {mode}, not deny-all, so cloud sandboxes reach hosts sbxm never allowed; \
             set it with `sbx --cloud policy init deny-all` (it applies to every cloud sandbox \
             of the account)"
        )),
        Err(err) => report.fail(format!(
            "{WHAT} can't be read ({err:#}); check `sbx --cloud policy ls --json`, or log in \
             with `sbx login`"
        )),
    }
}

/// A cloud repo's sandbox gates that name `/tmp` (P13 (a) with (i), decision 262): the current
/// directory's `sbxm-task.toml` says `location = "cloud"`. The file is read only for this: one
/// that doesn't load is left to the `task` commands to report. The cloud's own `sbx` floor went
/// into the single one (decision 362 (6)). Run after [`crate::commands::doctor::run`], into its
/// report (issue 800); like the other checks, it needs the config to have loaded.
pub fn check_cloud_use(report: &mut Report, current_dir: Option<&Path>) {
    if !report.config_loaded() {
        return;
    }
    let cloud_repo = current_dir.and_then(|dir| {
        let path = dir.join(config::FILE_NAME);
        let config = TaskConfig::load(dir).ok()?;
        (config.sandbox.location == Location::Cloud).then_some((path, config))
    });
    let Some((path, config)) = cloud_repo else {
        return;
    };
    for gate in config.gates.sandbox.iter().filter(|gate| names_tmp(gate)) {
        report.warn(format!(
            "gate `{gate}` in {} uses /tmp, which is a small tmpfs in a cloud sandbox; build \
             under $HOME instead (e.g. $HOME/target)",
            path.display()
        ));
    }
}

/// Whether a gate command names `/tmp` (P13 (i)): `/tmp/`, or `/tmp` ending a path, followed by
/// the end or a character that can't continue a file name, so `/tmpfoo`, `/tmp2`, `/tmp-x` and
/// `/tmp.d` don't count. What comes before `/tmp` isn't looked at.
fn names_tmp(command: &str) -> bool {
    command.match_indices("/tmp").any(|(at, _)| {
        command[at + "/tmp".len()..]
            .chars()
            .next()
            .is_none_or(|c| c == '/' || !(c.is_alphanumeric() || matches!(c, '_' | '-' | '.')))
    })
}

#[cfg(test)]
mod tests {
    use super::names_tmp;

    #[test]
    fn tmp_counts_only_as_a_whole_path_part() {
        for command in [
            "CARGO_TARGET_DIR=/tmp/target cargo test",
            "cd /tmp",
            "cd /tmp && cargo build",
            "cd /tmp; ls",
            "TMPDIR='/tmp' cargo test",
            "/tmp",
        ] {
            assert!(names_tmp(command), "{command}");
        }
        for command in [
            "ls /tmpfoo",
            "ls /var/tmp2",
            "ls /tmp-x",
            "ls /tmp.d",
            "ls /tmp_x",
            "CARGO_TARGET_DIR=$HOME/target cargo build",
            "cargo test",
        ] {
            assert!(!names_tmp(command), "{command}");
        }
    }
}
