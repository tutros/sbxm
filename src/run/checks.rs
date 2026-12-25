//! `sbxm run`'s executable checks. The runner is in `shared::checks`, since gates and
//! `template build` run commands with it too (issue 800).

pub(crate) use crate::shared::checks::timed_exec;
pub use crate::shared::checks::{CheckOutcome, run_checks};
