//! The software factory's command handling: the clap types of `run`, `task` and `status` and what
//! they run (issue 802), and `lathe`'s `template` (issue 805).

pub mod cli;
pub mod run;
pub mod template;

/// The commands `lathe` has, and so the ones its hints name by its own path: the variants of
/// [`cli::FactoryCommand`], and `template` and `doctor`, which `sbxm` has with no task check.
pub const COMMANDS: &[&str] = &["run", "task", "status", "template", "doctor"];
