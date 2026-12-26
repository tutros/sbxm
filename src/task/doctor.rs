//! What `sbxm doctor` checks for `sbxm task`: the sandbox side names no factory code (issue
//! 800), so `src/main.rs` runs these after the sandbox checks.

use std::path::Path;

use super::config::{self, TaskConfig};
use crate::backend::Location;
use crate::commands::doctor::Report;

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
