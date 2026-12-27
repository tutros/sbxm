//! `lathe`'s command line.

use clap::{Parser, Subcommand};
pub use sbxm::cli::TemplateCommand;

use crate::factory::cli::FactoryCommand;

/// The software factory: carry GitHub issues and PRs through agents in sbxm's sandboxes.
#[derive(Debug, Parser)]
#[command(name = "lathe", bin_name = "lathe", version)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    #[command(flatten)]
    Factory(FactoryCommand),
    /// Manage lathe's own config.toml.
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Check sbx, the configs and the base dir; exits non-zero if any check fails.
    Doctor,
    /// Build and manage prebuilt sandbox templates of a profile.
    Template {
        #[command(subcommand)]
        command: TemplateCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// Write a starter config.toml in LATHE_CONFIG_DIR, else ~/.config/lathe; refuses to
    /// overwrite.
    Init,
}

#[cfg(test)]
mod run_target_order_tests {
    use super::Cli;
    use crate::factory::cli::{RunTarget, run_target_order};
    use clap::{CommandFactory, FromArgMatches};
    use std::path::PathBuf;

    fn order(args: &[&str]) -> Vec<RunTarget> {
        let mut argv = vec!["lathe", "task", "run"];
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
