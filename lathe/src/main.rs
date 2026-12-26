//! `lathe`, the software factory's binary (milestone 7): `task`, `run` and `status`, with the
//! arguments and behavior `sbxm` gives them, from the code in sbxm's library (issue 802).

use clap::{CommandFactory, FromArgMatches, Parser};
use sbxm::factory::{self, cli::FactoryCommand};
use sbxm::{entry, hint};

/// The software factory: carry GitHub issues and PRs through agents in sbxm's sandboxes.
#[derive(Debug, Parser)]
#[command(name = "lathe", bin_name = "lathe", version)]
struct Cli {
    #[command(subcommand)]
    command: FactoryCommand,
}

fn main() -> anyhow::Result<()> {
    hint::set_commands(factory::COMMANDS);
    // SAFETY: no thread has started: setting the hint list starts none.
    unsafe { entry::main(run) }
}

fn run() -> anyhow::Result<()> {
    // The raw matches carry the order of `task run`'s targets, as in `sbxm`.
    let matches = Cli::command().get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    factory::run::run(cli.command, &matches)
}

#[cfg(test)]
mod tests;
