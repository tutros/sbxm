use anyhow::bail;
use clap::Parser;

use sbxm::backend::SbxBackend;
use sbxm::cli::{Cli, Command, ConfigCommand, TemplateCommand};
use sbxm::commands;
use sbxm::config;
use sbxm::confirm::Terminal;
use sbxm::entry::{self, exit, say};
use sbxm::harness::Harness;
use sbxm::hint::{self, Local};
use sbxm::screen;
use sbxm::shared::process::SystemProbe;
use sbxm::template::UnreadTasks;

fn main() -> anyhow::Result<()> {
    // Answered before `entry::main`, which opens the log a `task loop` child is named: a moved
    // command writes nothing (issue 808). The command is the first argument, `sbxm` having no
    // option that goes before it.
    let first = std::env::args_os().nth(1);
    if let Some(command) = ["task", "run", "status"]
        .into_iter()
        .find(|command| first.as_deref() == Some(command.as_ref()))
    {
        moved(command)
    }
    // SAFETY: nothing above started a thread.
    unsafe { entry::main(run) }
}

fn run() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::New {
            project,
            seed,
            profile,
            harness,
            ignore_disk,
        } => commands::new::run(
            &config::config_dir()?,
            &project,
            &commands::new::Options {
                seed,
                profile,
                harness,
                disk: sbxm::disk::Guard::real(ignore_disk),
                ..Default::default()
            },
            &SbxBackend::LOCAL,
            &mut Local::new(screen::stderr()),
        ),
        Command::List { json } => {
            let entries = commands::list::entries(&config::config_dir()?, &SbxBackend::LOCAL)?;
            if json {
                screen::print(&commands::list::render_json(&entries));
            } else {
                say(&commands::list::render_table(&entries));
            }
            Ok(())
        }
        Command::Open {
            project,
            rebuild,
            harness,
            ignore_disk,
        } => commands::open::run(
            &config::config_dir()?,
            &project,
            &commands::open::Options {
                rebuild,
                harness,
                disk: sbxm::disk::Guard::real(ignore_disk),
            },
            &SbxBackend::LOCAL,
            &mut Local::new(screen::stderr()),
        ),
        Command::Stop { project, harness } => commands::stop::run(
            &config::config_dir()?,
            &project,
            harness,
            &SbxBackend::LOCAL,
        ),
        Command::Rm {
            project,
            purge,
            yes,
            harness,
        } => commands::rm::run(
            &config::config_dir()?,
            &project,
            &commands::rm::Options {
                purge,
                yes,
                harness: harness.unwrap_or_default(),
            },
            &SbxBackend::LOCAL,
            &Terminal,
        ),
        Command::Doctor => {
            let host = commands::doctor::Host::real();
            let report = commands::doctor::run(&config::config_dir()?, &SbxBackend::LOCAL, &host);
            say(&report.render());
            if report.failed() {
                if let Some(block) = hint::take_block() {
                    screen::eprint(&block);
                }
                exit(1);
            }
            Ok(())
        }
        Command::Task(_) => moved("task"),
        Command::Run(_) => moved("run"),
        Command::Status(_) => moved("status"),
        Command::Template {
            command:
                TemplateCommand::Build {
                    profile,
                    harness,
                    warm,
                    ignore_disk,
                    no_wait,
                },
        } => {
            // Refused first: only `lathe` reads a repo's `sbxm-task.toml` (issue 805).
            if warm.is_some() {
                let flag = match harness {
                    Harness::Claude => String::new(),
                    other => format!(" --harness {}", other.as_str()),
                };
                bail!(
                    "`--warm` moved to lathe: run `lathe template build {profile}{flag} --warm \
                     <repo>`"
                );
            }
            commands::template_build::run(
                &config::config_dir()?,
                &commands::template_build::Options {
                    profile,
                    harness,
                    disk: sbxm::disk::Guard::real(ignore_disk).no_wait(no_wait),
                    now: None,
                    warm: None,
                },
                &SbxBackend::LOCAL,
                &SystemProbe,
                &UnreadTasks,
                &mut Local::new(screen::stdout()),
                &mut Local::new(screen::stderr()),
            )
        }
        Command::Template {
            command: TemplateCommand::Ls,
        } => commands::template_ls::run(
            &config::config_dir()?,
            &commands::template_ls::Options::default(),
            &SbxBackend::LOCAL,
            None,
            &mut Local::new(screen::stdout()),
        ),
        Command::Template {
            command: TemplateCommand::Rm { profile, harness },
        } => commands::template_rm::run(
            &config::config_dir()?,
            &commands::template_rm::Options { profile, harness },
            &SbxBackend::LOCAL,
            &UnreadTasks,
            &mut Local::new(screen::stdout()),
        ),
        Command::Config {
            command: ConfigCommand::Init,
        } => commands::config_init::run(),
        Command::Config {
            command: ConfigCommand::ProfilesDir,
        } => {
            screen::print(&commands::config_profiles_dir::render(
                &config::config_dir()?,
            )?);
            Ok(())
        }
        Command::Config {
            command:
                ConfigCommand::Show {
                    project,
                    profile,
                    kits,
                    harness,
                },
        } => {
            let options = commands::config_show::Options {
                profile,
                kits,
                harness,
            };
            let output = commands::config_show::render(
                &config::config_dir()?,
                project.as_deref(),
                &options,
            )?;
            screen::print(&output);
            Ok(())
        }
    }
}

/// `sbxm <command>` moved to `lathe` (issue 808, decision 371): say so and exit 1, before
/// anything is read or written. Printed as written: `hint` would name `sbxm` by its path.
fn moved(command: &str) -> ! {
    screen::eprint(&format!(
        "`sbxm {command}` moved to lathe: run `lathe {command}` with the same arguments\n"
    ));
    exit(1)
}
