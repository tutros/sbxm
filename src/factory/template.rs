//! What `lathe template build|ls|rm` does (issue 805): the library's template commands with the
//! factory's task check, [`TemplateTasks`](crate::task::TemplateTasks). `sbxm template` can't
//! read tasks, so these are the commands that refuse or keep a template by what a task records.

use std::io::Write;
use std::path::Path;

use anyhow::Result;

use crate::backend::SandboxBackend;
use crate::cli::TemplateCommand;
use crate::commands::{template_build, template_ls, template_rm};
use crate::task::{self, TemplateTasks};

/// `lathe`'s help lists `--warm`, which `sbxm`'s hides.
pub fn show_warm(command: clap::Command) -> clap::Command {
    command.mut_subcommand("template", |template| {
        template.mut_subcommand("build", |build| {
            build.mut_arg("warm", |warm| warm.hide(false))
        })
    })
}

/// Runs `command`. A build writes its outcome where a loop that started it said (issue 633).
pub fn run(
    config_dir: &Path,
    command: TemplateCommand,
    backend: &dyn SandboxBackend,
    out: &mut dyn Write,
    warn: &mut dyn Write,
) -> Result<()> {
    match command {
        TemplateCommand::Build {
            profile,
            harness,
            warm,
            ignore_disk,
            no_wait,
        } => task::outcome::recorded(out, warn, |_, out, warn| {
            template_build::run(
                config_dir,
                &template_build::Options {
                    profile,
                    harness,
                    disk: crate::disk::Guard::real(ignore_disk).no_wait(no_wait),
                    now: None,
                    warm,
                },
                backend,
                &task::record::SystemProbe,
                &TemplateTasks,
                out,
                warn,
            )
        }),
        TemplateCommand::Ls => template_ls::run(
            config_dir,
            &template_ls::Options::default(),
            backend,
            Some(&TemplateTasks),
            out,
        ),
        TemplateCommand::Rm { profile, harness } => template_rm::run(
            config_dir,
            &template_rm::Options { profile, harness },
            backend,
            &TemplateTasks,
            out,
        ),
    }
}
