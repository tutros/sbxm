use std::path::PathBuf;

use clap::{Parser, Subcommand};

pub use crate::factory::cli::{
    FactoryCommand, GateTier, QueueCommand, RunArgs, RunCommand, RunTarget, TaskCommand,
    location_flag, run_target_order,
};
use crate::harness::Harness;

/// Per-project Docker Sandboxes from a shared, versioned config.
#[derive(Debug, Parser)]
#[command(name = "sbxm", bin_name = "sbxm", version)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Create a project and its sandbox.
    New {
        /// Project name: lowercase letters, digits and '-'.
        project: String,
        /// Copy this directory's contents into the new project.
        #[arg(long)]
        seed: Option<PathBuf>,
        /// Profile to apply (default: `default_profile` in the global config).
        #[arg(long)]
        profile: Option<String>,
        /// Agent harness to run in the sandbox.
        #[arg(long, value_enum, default_value_t)]
        harness: Harness,
        /// Create the sandbox even when the drive of sbx's sandbox state has less than
        /// min_free_disk free.
        #[arg(long)]
        ignore_disk: bool,
    },
    /// List sbxm sandboxes and flag orphans.
    List {
        /// Print JSON instead of a table.
        #[arg(long)]
        json: bool,
    },
    /// Attach to a project's sandbox, creating it if needed.
    Open {
        /// Project name.
        project: String,
        /// Recreate the sandbox from the current config; its session history is lost,
        /// the workspace is kept.
        #[arg(long)]
        rebuild: bool,
        /// Which of the project's sandboxes to open.
        #[arg(long, value_enum)]
        harness: Harness,
        /// Create or rebuild the sandbox even when the drive of sbx's sandbox state has less
        /// than min_free_disk free.
        #[arg(long)]
        ignore_disk: bool,
    },
    /// Stop a project's sandbox.
    Stop {
        /// Project name.
        project: String,
        /// Which of the project's sandboxes to stop.
        #[arg(long, value_enum)]
        harness: Harness,
    },
    /// Remove a project's sandbox and state; the workspace is kept unless --purge.
    Rm {
        /// Project name.
        project: String,
        /// Also delete the workspace and sbxm's metadata, after confirmation.
        #[arg(long)]
        purge: bool,
        /// Don't ask for confirmation (needed for --purge without a terminal).
        #[arg(long, requires = "purge")]
        yes: bool,
        /// Which of the project's sandboxes to remove (--purge removes all).
        #[arg(
            long,
            value_enum,
            conflicts_with = "purge",
            required_unless_present = "purge"
        )]
        harness: Option<Harness>,
    },
    /// Check sbx, the config and the base dir; exits non-zero if any check fails.
    Doctor,
    /// The factory's commands: `run`, `task` and `status`.
    #[command(flatten)]
    Factory(FactoryCommand),
    /// Manage sbxm configuration.
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Build and manage prebuilt sandbox templates of a profile.
    Template {
        #[command(subcommand)]
        command: TemplateCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// Write a starter global config and `default` profile.
    Init,
    /// Print the merged config and its hash, without creating anything.
    Show {
        /// Merge this project's sandbox.toml and use its recorded profile.
        project: Option<String>,
        /// Profile to show (default: the project's recorded one, then `default_profile`).
        #[arg(long)]
        profile: Option<String>,
        /// Also print the kits `sbxm new` would generate.
        #[arg(long)]
        kits: bool,
        /// Which harness's config and kits to show.
        #[arg(long, value_enum, default_value_t)]
        harness: Harness,
    },
    /// Print the folder profiles are read from (for scripts), or fail like any command would.
    ProfilesDir,
}

#[derive(Debug, Subcommand)]
pub enum TemplateCommand {
    /// Build a template from a profile with a [template] table: its install steps run once, in
    /// a build sandbox that is saved and then removed.
    Build {
        /// The profile to build from.
        profile: String,
        /// The harness the template is for.
        #[arg(long, value_enum, default_value_t)]
        harness: Harness,
        /// Warm the template's caches from this repo: its [warm] steps, or the cargo steps for a
        /// repo with a Cargo.toml.
        #[arg(long, value_name = "REPO", hide = true)]
        warm: Option<PathBuf>,
        /// Build even when the drive of sbx's sandbox state has less than min_free_disk free.
        #[arg(long)]
        ignore_disk: bool,
        /// When sandbox_slots in config.toml has no free slot, refuse at once, naming its holder,
        /// instead of waiting for one.
        #[arg(long)]
        no_wait: bool,
    },
    /// List the templates sbxm built, with their size, age and how many sandboxes and tasks
    /// use them (only `lathe` counts the tasks).
    Ls,
    /// Remove a profile's template and its record; refused while a sandbox or task uses it
    /// (`sbxm` reads no task, so it refuses while there is any).
    Rm {
        /// The profile whose template goes.
        profile: String,
        /// The harness the template is for.
        #[arg(long, value_enum, default_value_t)]
        harness: Harness,
    },
}

#[cfg(test)]
mod run_target_order_tests {
    use super::{Cli, RunTarget, run_target_order};
    use clap::{CommandFactory, FromArgMatches};
    use std::path::PathBuf;

    fn order(args: &[&str]) -> Vec<RunTarget> {
        let mut argv = vec!["sbxm", "task", "run"];
        argv.extend_from_slice(args);
        let matches = Cli::command().try_get_matches_from(argv).unwrap();
        // The parsed `Cli` isn't used; this only checks that the matches parse the way `main`
        // expects before reading the order back from them.
        Cli::from_arg_matches(&matches).unwrap();
        run_target_order(&matches)
    }

    /// Decision 193, point 6: run in the order written, whichever flag each one used.
    #[test]
    fn issues_then_a_spec_stay_in_that_order() {
        let got = order(&["--issue", "210", "--issue", "202", "--spec", "x.md"]);
        assert_eq!(
            got,
            vec![
                RunTarget::Issue(210),
                RunTarget::Issue(202),
                RunTarget::Spec(PathBuf::from("x.md")),
            ]
        );
    }

    /// The written order holds even when the flags interleave across kinds, not just when every
    /// `--issue` is grouped before every `--spec`.
    #[test]
    fn interleaved_flags_keep_their_written_order() {
        let got = order(&["--spec", "a.md", "--issue", "5", "--spec", "b.md"]);
        assert_eq!(
            got,
            vec![
                RunTarget::Spec(PathBuf::from("a.md")),
                RunTarget::Issue(5),
                RunTarget::Spec(PathBuf::from("b.md")),
            ]
        );
    }

    #[test]
    fn a_single_issue_is_a_one_target_list() {
        assert_eq!(order(&["--issue", "41"]), vec![RunTarget::Issue(41)]);
    }
}
