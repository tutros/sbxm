//! `lathe`, the software factory's binary (milestone 7): `task`, `run` and `status`, with the
//! arguments and behavior `sbxm` gives them, from the code in sbxm's library (issue 802), and
//! `template`, which checks the tasks too (issue 805).

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use sbxm::backend::SbxBackend;
use sbxm::cli::TemplateCommand;
use sbxm::factory::{self, cli::FactoryCommand};
use sbxm::hint::{self, Local};
use sbxm::{config, entry, screen};

/// The software factory: carry GitHub issues and PRs through agents in sbxm's sandboxes.
#[derive(Debug, Parser)]
#[command(name = "lathe", bin_name = "lathe", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    #[command(flatten)]
    Factory(FactoryCommand),
    /// Build and manage prebuilt sandbox templates of a profile.
    Template {
        #[command(subcommand)]
        command: TemplateCommand,
    },
}

fn main() -> anyhow::Result<()> {
    hint::set_commands(factory::COMMANDS);
    // SAFETY: no thread has started: setting the hint list starts none.
    unsafe { entry::main(run) }
}

fn run() -> anyhow::Result<()> {
    // The raw matches carry the order of `task run`'s targets, as in `sbxm`.
    let matches = factory::template::show_warm(Cli::command()).get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    match cli.command {
        Command::Factory(command) => factory::run::run(command, &matches),
        Command::Template { command } => factory::template::run(
            &config::config_dir()?,
            command,
            &SbxBackend::LOCAL,
            &mut Local::new(screen::stdout()),
            &mut Local::new(screen::stderr()),
        ),
    }
}

#[cfg(test)]
mod tests;
