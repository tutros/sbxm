//! The factory's commands, and the sandbox side's ones they call, from sbxm's library.

pub mod run;
pub mod run_init;
pub mod run_review;
pub mod run_show;
pub mod status;
pub mod task_facts;
pub mod task_file_findings;
pub mod task_finish;
pub mod task_fix;
pub mod task_gates;
pub mod task_init;
pub mod task_log;
pub mod task_logs;
pub mod task_loop;
pub mod task_queue;
pub mod task_ready_check;
pub mod task_real_check;
pub mod task_resume;
pub mod task_review;
pub mod task_rm;
pub mod task_run;
pub mod task_start;
pub mod task_states;
pub mod task_status;

pub(crate) use sbxm::commands::{
    doctor, invalid_kit_check, new, rm, template_build, template_ls, template_rm,
};
