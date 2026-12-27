//! The software factory (`lathe task`, `run` and `status`), with sbxm's library as its sandbox
//! side (milestone 7). The dependency runs one way: nothing in sbxm names this crate.

/// sbxm's modules under the paths the factory's code names them by.
pub(crate) use sbxm::{
    backend, config, confirm, disk, entry, git, harness, headless, hint, kit, project,
    sandbox_name, screen, seed, shared, slot, state, template,
};

pub mod cli;
pub mod commands;
pub mod eval;
pub mod factory;
pub mod github;
pub mod notify;
pub mod run;
pub mod settings;
pub mod status;
pub mod task;
pub mod title;
