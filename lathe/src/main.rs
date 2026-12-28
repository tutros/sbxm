//! `lathe`, the software factory's binary (milestone 7): `task`, `run` and `status` (issue 802),
//! `template`, which checks the tasks too (issue 805), and `doctor`, which checks the repo's
//! `sbxm-task.toml` too (issue 808).

use clap::{CommandFactory, FromArgMatches};
use lathe::cli::{Cli, Command, ConfigCommand};
use lathe::{factory, settings, task};
use sbxm::backend::SbxBackend;
use sbxm::commands::doctor;
use sbxm::hint::{self, Local};
use sbxm::{config, entry, screen};

fn main() -> anyhow::Result<()> {
    hint::set_commands(factory::COMMANDS);
    hint::set_config_variable(settings::DIR_ENV);
    // SAFETY: no thread has started: setting the hint list starts none.
    unsafe { entry::main(run) }
}

fn run() -> anyhow::Result<()> {
    // The raw matches carry the order of `task run`'s targets, as in `sbxm`.
    let matches = factory::template::show_warm(Cli::command()).get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    match cli.command {
        Command::Factory(command) => factory::run::run(command, &matches),
        Command::Config {
            command: ConfigCommand::Init,
        } => {
            let path = settings::init(&settings::config_dir()?)?;
            screen::println(&format!("Wrote {}", path.display()));
            Ok(())
        }
        Command::Doctor => {
            let host = doctor::Host::real();
            let mut report = doctor::run(&config::config_dir()?, &SbxBackend::LOCAL, &host);
            task::doctor::check_settings(&mut report, settings::config_dir(), &SbxBackend::LOCAL);
            task::doctor::check_cloud_use(&mut report, host.current_dir.as_deref());
            entry::say(&report.render());
            if report.failed() {
                if let Some(block) = hint::take_block() {
                    screen::eprint(&block);
                }
                entry::exit(1);
            }
            Ok(())
        }
        Command::Template { command } => {
            factory::run::check_configs()?;
            factory::template::run(
                &config::config_dir()?,
                command,
                &SbxBackend::LOCAL,
                &mut Local::new(screen::stdout()),
                &mut Local::new(screen::stderr()),
            )
        }
    }
}

#[cfg(test)]
mod tests;
