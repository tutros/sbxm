//! The software factory's command handling: the clap types of `run`, `task` and `status` and what
//! they run, shared by `sbxm` and `lathe` (issue 802).

pub mod cli;
pub mod run;

/// The factory's commands (the variants of [`cli::FactoryCommand`]): the ones `lathe` has, and so
/// the ones its hints name by its own path.
pub const COMMANDS: &[&str] = &["run", "task", "status"];
