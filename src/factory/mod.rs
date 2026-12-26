//! The software factory's command handling: the clap types of `run`, `task` and `status` and what
//! they run, shared by `sbxm` and `lathe` (issue 802), and `lathe`'s `template` (issue 805).

pub mod cli;
pub mod run;
pub mod template;

/// The commands `lathe` has, and so the ones its hints name by its own path: the variants of
/// [`cli::FactoryCommand`], which `sbxm` has too, and `template`, which `sbxm` has with no task
/// check.
pub const COMMANDS: &[&str] = &["run", "task", "status", "template"];
