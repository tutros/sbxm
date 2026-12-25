//! What the sandbox side and the software factory (`sbxm task`, `run`, `status`) both use
//! (issues 539 and 800): leaf helpers that name neither side's records. The dependency runs one
//! way, factory -> sandbox, so no sandbox-side file names a factory module
//! (`tests/main/task_boundary.rs` lists those); the factory modules re-export what moved here,
//! so their code keeps its paths.

pub mod checks;
pub mod cloud;
pub mod files;
pub mod gates;
pub mod kind;
pub mod lock;
pub mod names;
pub mod paths;
pub mod process;
pub mod runlog;
pub mod time;
