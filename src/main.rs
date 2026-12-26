use anyhow::bail;
use clap::{CommandFactory, FromArgMatches};

use sbxm::backend::SbxBackend;
use sbxm::cli::{Cli, Command, ConfigCommand, TemplateCommand};
use sbxm::commands;
use sbxm::config;
use sbxm::confirm::Terminal;
use sbxm::entry::{self, exit, say};
use sbxm::factory;
use sbxm::harness::Harness;
use sbxm::hint::{self, Local};
use sbxm::screen;
use sbxm::task;
use sbxm::template::UnreadTasks;

fn main() -> anyhow::Result<()> {
    // SAFETY: the first thing `main` does, so no other thread is running.
    unsafe { entry::main(run) }
}

fn run() -> anyhow::Result<()> {
    // `Cli::parse()` sugars over this, but `task run`'s list needs the raw matches too: clap's
    // derive API has no field that carries the relative order of two different repeated flags
    // (`--issue`/`--spec`), so it's read back from them directly (`cli::run_target_order`).
    let matches = Cli::command().get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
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
            let mut report =
                commands::doctor::run(&config::config_dir()?, &SbxBackend::LOCAL, &host);
            task::doctor::check_cloud_use(&mut report, host.current_dir.as_deref());
            say(&report.render());
            if report.failed() {
                if let Some(block) = hint::take_block() {
                    screen::eprint(&block);
                }
                exit(1);
            }
            Ok(())
        }
        Command::Factory(command) => factory::run::run(command, &matches),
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
            let config_dir = config::config_dir()?;
            // A loop's child writes how it ended where the loop named (issue 633).
            task::outcome::recorded(
                &mut Local::new(screen::stdout()),
                &mut Local::new(screen::stderr()),
                |_, out, warn| {
                    commands::template_build::run(
                        &config_dir,
                        &commands::template_build::Options {
                            profile,
                            harness,
                            disk: sbxm::disk::Guard::real(ignore_disk).no_wait(no_wait),
                            now: None,
                            warm: None,
                        },
                        &SbxBackend::LOCAL,
                        &sbxm::task::record::SystemProbe,
                        &UnreadTasks,
                        out,
                        warn,
                    )
                },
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
