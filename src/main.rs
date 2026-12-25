use std::io::Write as _;
use std::sync::Arc;

use clap::{CommandFactory, FromArgMatches};

use sbxm::backend::SbxBackend;
use sbxm::cli::{
    Cli, Command, ConfigCommand, GateTier, RunArgs, RunCommand, RunTarget, TaskCommand,
    TemplateCommand,
};
use sbxm::commands;
use sbxm::config;
use sbxm::confirm::Terminal;
use sbxm::hint::{self, Local};
use sbxm::screen::{self, Screen};
use sbxm::task;
use sbxm::task::runlog::{RunLog, Tee};

/// The task id (`issue-5`, `pr-7`) a command works on. `--spec` tasks (issue 142) don't reach
/// this: `status`/`rm`/`file-findings` don't take a spec task yet.
fn task_id(kind: task::record::Kind, number: u32) -> String {
    match kind {
        task::record::Kind::Issue => format!("issue-{number}"),
        task::record::Kind::Pr => format!("pr-{number}"),
        task::record::Kind::Spec | task::record::Kind::Fix => {
            unreachable!("the CLI never passes --spec or a fix task here")
        }
    }
}

/// A `sbxm task` command's screen writer: its hints name the commands they suggest with the
/// running executable (issue 574), on the screen and in the `run.log`.
type TaskOut = Local<Tee<Screen<std::io::Stdout>, RunLog>>;
/// A `sbxm task` command's warning writer, rewritten like [`TaskOut`].
type TaskWarn = Local<Tee<Screen<std::io::Stderr>, RunLog>>;

/// The screen and warning writers of a `sbxm task` command, each copying its lines to the
/// `run.log` of the tasks `ids` (and, with `discover`, of every task this process's own identity
/// — pid and start time — turns up in, since `task start` picks its issues itself).
fn task_writers(
    ids: Vec<String>,
    discover: Option<&dyn task::record::ProcessProbe>,
) -> anyhow::Result<(TaskOut, TaskWarn)> {
    // The explicit no-target case (`task init`, `file-findings --file`) stays inert on purpose:
    // there is nothing to log into, and that is not a failure.
    let log = if ids.is_empty() && discover.is_none() {
        commands::task_log::none()
    } else {
        let identity = discover.map(task::record::Process::current);
        config::config_dir()
            .and_then(|dir| commands::task_log::open(&dir, ids.clone(), identity))
            .unwrap_or_else(|err| {
                warn_log_open_failed(&ids, &err);
                commands::task_log::none()
            })
    };
    // The lines of a task's `sbx create` and `sbx rm` go to that task's log only (issue 114), for
    // the rest of the process.
    std::mem::forget(task::runlog::route(&log));
    // Notes about text after `sbx`'s JSON go through the same log as the other warnings.
    let mut notes = Local::new(Tee::new(screen::stderr(), Arc::clone(&log)));
    sbxm::backend::set_trailer_sink(move |note| {
        let _ = writeln!(notes, "warning: {note}");
    });
    // So are the retries of a `gh` read after a network error (issue 639).
    let mut retries = Local::new(Tee::new(std::io::stderr(), Arc::clone(&log)));
    sbxm::github::gh::set_warning_sink(move |line| {
        let _ = writeln!(retries, "warning: {line}");
    });
    Ok((
        Local::new(Tee::new(screen::stdout(), Arc::clone(&log))),
        Local::new(Tee::new(screen::stderr(), log)),
    ))
}

/// The ids of PR `pr`'s fix tasks under the configured base dir, for the run log (issue 485);
/// none when the config can't be read (the command then reports that itself).
fn fix_task_ids(pr: u32) -> Vec<String> {
    config::config_dir()
        .and_then(|dir| config::GlobalConfig::load(&dir))
        .and_then(|global| task::finish::fix_tasks_of(&global.base_dir, pr))
        .unwrap_or_default()
}

/// A targeted log construction failed (unlike the explicit no-target case above, which never
/// calls this): reports it once on the real stderr, naming the ids and, when the base dir could
/// still be resolved, each one's `run.log` path, so the command's own later, likely identical,
/// config failure doesn't leave this one looking like silently-dropped logging (issue 129 M-3,
/// decision 11).
fn warn_log_open_failed(ids: &[String], err: &anyhow::Error) {
    let paths = config::config_dir()
        .and_then(|dir| config::GlobalConfig::load(&dir))
        .ok()
        .map(|global| {
            ids.iter()
                .map(|id| {
                    task::record::task_dir(&global.base_dir, id)
                        .join("run.log")
                        .display()
                        .to_string()
                })
                .collect::<Vec<_>>()
        })
        .filter(|paths| !paths.is_empty());
    match paths {
        Some(paths) => screen::eprintln(&format!(
            "warning: cannot open the task log at {}: {err:#}",
            paths.join(", ")
        )),
        None => {
            let target = if ids.is_empty() {
                "the discovered tasks".to_owned()
            } else {
                ids.join(", ")
            };
            screen::eprintln(&format!(
                "warning: cannot open the task log for {target}: {err:#}"
            ));
        }
    }
}

/// Ends a `sbxm task` command's invocation. On success this changes nothing; on failure it writes
/// through `warn` the exact text `main`'s own `anyhow::Result<()>` return would otherwise print to
/// the real, un-teed stderr (`Error: {err:?}`), so the task's `run.log` gets the header (written as
/// a side effect of this being the first line, if nothing else was) and the error exactly once,
/// then exits with the status that printing would have produced. After an error or a hint that
/// named a command, the block saying where to run it follows, once (issue 574). `out` and `warn`
/// are dropped (flushing any partial line) before the process exits, since `std::process::exit`
/// skips `Drop`.
fn finish_task(result: anyhow::Result<()>, out: TaskOut, warn: TaskWarn) -> ! {
    let code = if result.is_err() { 1 } else { 0 };
    finish_task_with(result, code, out, warn)
}

/// [`finish_task`] with the exit code given, for `task loop`'s 3 (decision 310).
fn finish_task_with(
    result: anyhow::Result<()>,
    code: i32,
    mut out: TaskOut,
    mut warn: TaskWarn,
) -> ! {
    if let Err(err) = result {
        // One write, so the block (owed by a command it names) follows the whole error.
        let _ = warn.write_all(format!("Error: {err:?}\n").as_bytes());
    }
    // The screen's last partial line goes out before the block asks whether anything was named.
    let _ = out.flush();
    let _ = warn.flush();
    if let Some(block) = hint::take_block() {
        let _ = write!(warn, "{block}");
    }
    drop(out);
    drop(warn);
    exit(code);
}

/// Ends the process with `code`, the screen's log (a child of `task loop`'s) written out first:
/// `std::process::exit` skips every `Drop`.
fn exit(code: i32) -> ! {
    screen::finish();
    std::process::exit(code)
}

/// A child of `task loop` prints to the log the loop named, masked (issue 667); with none that
/// opens, its screen stays the null one the loop gave it. The setting is this process's alone
/// (review M-2): it is taken out of the environment, so a command this one runs (a host gate,
/// `sbx`, a nested `sbxm`) keeps its own stdout and stderr.
fn take_screen_log() {
    let Some(log) = std::env::var_os(screen::LOG_ENV) else {
        return;
    };
    // SAFETY: called first in `main`, before this process starts any thread, so nothing else
    // reads or writes the environment at the same time.
    unsafe { std::env::remove_var(screen::LOG_ENV) };
    if !log.is_empty() {
        let _ = screen::log_to(std::path::Path::new(&log));
    }
}

/// The stack the CLI runs on. clap's derive builds every argument of `sbxm task` in one stack
/// frame, which in a debug build outgrew the 1 MiB main-thread stack Windows gives (PR 515), so
/// the CLI runs on a thread of its own with a stack that doesn't depend on the platform.
const CLI_STACK_SIZE: usize = 8 * 1024 * 1024;

fn main() -> anyhow::Result<()> {
    take_screen_log();
    let cli = std::thread::Builder::new()
        .name("main".into())
        .stack_size(CLI_STACK_SIZE)
        .spawn(run)?;
    // A panic has already printed its message on the thread; exit as a panicking main would.
    let result = cli.join().unwrap_or_else(|_| exit(101));
    // The error as `main`'s own return would print it, with its commands named by the running
    // executable, then the block saying where to run them (issue 574).
    let _ = screen::stdout().flush();
    if let Err(err) = &result {
        screen::eprint(&hint::local(&format!("Error: {err:?}\n")));
    }
    if let Some(block) = hint::take_block() {
        screen::eprint(&block);
    }
    if result.is_err() {
        exit(1);
    }
    screen::finish();
    Ok(())
}

/// `text` on stdout, its commands named by the running executable (issue 574), then the block
/// that says where to run them, the first time one is named.
fn say(text: &str) {
    screen::print(&hint::local(text));
    if let Some(block) = hint::take_block() {
        screen::print(&block);
    }
}

fn run() -> anyhow::Result<()> {
    hint::enable();
    // A child of `task loop` records the loop in the tasks it takes (decision 322).
    if let Some(owner) = std::env::var(task::record::LOOP_ENV)
        .ok()
        .and_then(|value| task::record::parse_loop(&value))
    {
        task::record::started_by_loop(owner);
    }
    sbxm::backend::set_trailer_sink(|note| {
        screen::eprint(&hint::local(&format!("warning: {note}\n")))
    });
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
        Command::Run(RunArgs {
            command: Some(RunCommand::Init { path }),
            ..
        }) => {
            let written = commands::run_init::run(path.as_deref())?;
            screen::println(&format!("Wrote {}", written.display()));
            screen::println(&format!(
                "Edit the task and contestants, then run: sbxm run {}",
                written.display()
            ));
            Ok(())
        }
        Command::Run(RunArgs {
            command: None,
            config: Some(config_path),
            ignore_disk,
            no_wait,
        }) => {
            commands::run::run(
                &config::config_dir()?,
                &config_path,
                &sbxm::disk::Guard::real(ignore_disk).no_wait(no_wait),
                &SbxBackend::LOCAL,
                // The rankings and Jev's answers, shown as saved, like `run show`.
                &mut screen::stdout(),
                &mut Local::new(screen::stderr()),
            )?;
            Ok(())
        }
        Command::Run(RunArgs {
            command: Some(RunCommand::Show { run_id, diff }),
            ..
        }) => {
            let text = commands::run_show::render(
                &config::config_dir()?,
                &run_id,
                &commands::run_show::Options { full_diff: diff },
            )?;
            // The saved run as it is: its answers and patches are the contestants' (review M-2).
            screen::print(&text);
            Ok(())
        }
        Command::Run(RunArgs {
            command:
                Some(RunCommand::Review {
                    run_id,
                    submit: true,
                    ..
                }),
            ..
        }) => {
            screen::print(&commands::run_review::submit(
                &config::config_dir()?,
                &run_id,
            )?);
            Ok(())
        }
        Command::Run(RunArgs {
            command: Some(RunCommand::Review {
                run_id, restart, ..
            }),
            ..
        }) => {
            let dir =
                commands::run_review::prepare(&config::config_dir()?, &run_id, restart, &Terminal)?;
            screen::println(&format!(
                "Wrote the review of run {run_id} to {}",
                dir.display()
            ));
            screen::println(&format!(
                "Fill in each repeat-<n>/scores.toml, then run: sbxm run review {run_id} --submit"
            ));
            Ok(())
        }
        Command::Task {
            command: TaskCommand::Init { path },
        } => {
            let written = commands::task_init::run(path.as_deref())?;
            screen::println(&format!("Wrote {}", written.display()));
            screen::println(
                "Check the profile and gates, then run: sbxm task gates --issue N --dry-run",
            );
            Ok(())
        }
        Command::Task {
            command: TaskCommand::States,
        } => {
            say(&commands::task_states::render());
            Ok(())
        }
        Command::Task {
            command: TaskCommand::Status { issue, pr, json },
        } => {
            let which = match (issue, pr) {
                (Some(n), _) => Some((task::record::Kind::Issue, n)),
                (None, Some(n)) => Some((task::record::Kind::Pr, n)),
                (None, None) => None,
            };
            // Read-only, like `task logs` (decision 189 (c)): it writes to no task's `run.log`,
            // so the dashboard's LOG column keeps each task's own last line (issue 576).
            let global = config::GlobalConfig::load(&config::config_dir()?)?;
            let (text, _ids) = commands::task_status::render(
                &global.base_dir,
                which,
                json,
                &task::record::SystemProbe,
            )?;
            // Printed as it is: its own hint is already named (`hint::named`), and titles stay.
            screen::print(&text);
            Ok(())
        }
        Command::Task {
            command:
                TaskCommand::Start {
                    issues: _,
                    workers: _,
                    worker_harness,
                    worker_model,
                    time_limit,
                    profile,
                    base,
                    repo,
                    restart: _,
                    yes: _,
                    spec: Some(spec),
                    ignore_disk,
                    no_wait,
                    cloud,
                    local,
                },
        } => {
            let ids = task::record::spec_id(&spec)
                .map(|(id, _)| vec![id])
                .unwrap_or_default();
            let (mut out, mut warn) = task_writers(ids, Some(&task::record::SystemProbe))?;
            let result = (|| -> anyhow::Result<()> {
                commands::task_start::run_spec(
                    &config::config_dir()?,
                    &commands::task_start::SpecOptions {
                        repo_root: std::env::current_dir()?,
                        spec,
                        worker_harness,
                        worker_model,
                        time_limit,
                        reviewer_harness: None,
                        reviewer_time_limit: None,
                        profile,
                        base,
                        repo,
                        clone_source: None,
                        identity: None,
                        disk: sbxm::disk::Guard::real(ignore_disk).no_wait(no_wait),
                        location: sbxm::cli::location_flag(cloud, local),
                    },
                    &SbxBackend::LOCAL,
                    &sbxm::github::gh::GhBackend::default(),
                    &task::record::SystemProbe,
                    &mut out,
                    &mut warn,
                )
            })();
            finish_task(result, out, warn)
        }
        Command::Task {
            command:
                TaskCommand::Start {
                    issues,
                    workers,
                    worker_harness,
                    worker_model,
                    time_limit,
                    profile,
                    base,
                    repo,
                    restart,
                    yes,
                    spec: None,
                    ignore_disk,
                    no_wait,
                    cloud,
                    local,
                },
        } => {
            let ids = issues.iter().map(|n| format!("issue-{n}")).collect();
            let (mut out, mut warn) = task_writers(ids, Some(&task::record::SystemProbe))?;
            let result = (|| -> anyhow::Result<()> {
                commands::task_start::run_with(
                    &config::config_dir()?,
                    &commands::task_start::Options {
                        repo_root: std::env::current_dir()?,
                        issues,
                        workers,
                        worker_harness,
                        worker_model,
                        time_limit,
                        reviewer_harness: None,
                        reviewer_time_limit: None,
                        profile,
                        base,
                        repo,
                        clone_source: None,
                        identity: None,
                        disk: sbxm::disk::Guard::real(ignore_disk).no_wait(no_wait),
                        location: sbxm::cli::location_flag(cloud, local),
                    },
                    restart.then_some(&commands::task_start::Restart {
                        confirm: &Terminal,
                        yes,
                    }),
                    &SbxBackend::LOCAL,
                    &sbxm::github::gh::GhBackend::default(),
                    &task::record::SystemProbe,
                    &mut out,
                    &mut warn,
                )
            })();
            finish_task(result, out, warn)
        }
        Command::Task {
            command:
                TaskCommand::Gates {
                    issue,
                    tier,
                    dry_run,
                    ignore_disk,
                    no_wait,
                },
        } => {
            // A dry run changes nothing, its task's `run.log` included (issue 576).
            let ids = if dry_run {
                Vec::new()
            } else {
                vec![format!("issue-{issue}")]
            };
            let (mut out, warn) = task_writers(ids, None)?;
            let result = (|| -> anyhow::Result<()> {
                commands::task_gates::run(
                    &config::config_dir()?,
                    &commands::task_gates::Options {
                        repo_root: std::env::current_dir()?,
                        issue,
                        tiers: match tier {
                            GateTier::Sandbox => task::pipeline::Tiers::SANDBOX,
                            GateTier::Host => task::pipeline::Tiers::HOST,
                            GateTier::All => task::pipeline::Tiers::ALL,
                        },
                        dry_run,
                        identity: None,
                        disk: sbxm::disk::Guard::real(ignore_disk).no_wait(no_wait),
                    },
                    &SbxBackend::LOCAL,
                    &task::record::SystemProbe,
                    &task::gates::ShellHostRunner,
                    &mut out,
                )
            })();
            finish_task(result, out, warn)
        }
        Command::Task {
            command:
                TaskCommand::FileFindings {
                    issue,
                    pr,
                    file,
                    create,
                    only,
                    standard_criteria,
                    keep_paths,
                    repo,
                },
        } => {
            use commands::task_file_findings::Source;
            // The target (if any) is known from the CLI alone, so the writer can be opened
            // before the fallible config load that resolves `base_dir` (issue 129 M-2).
            let ids = match (issue, pr, &file) {
                (Some(number), ..) => vec![task_id(task::record::Kind::Issue, number)],
                (None, Some(number), _) => vec![task_id(task::record::Kind::Pr, number)],
                (None, None, Some(_)) => Vec::new(),
                (None, None, None) => unreachable!("clap requires one of --issue, --pr, --file"),
            };
            let (mut out, mut warn) = task_writers(ids, None)?;
            let result = (|| -> anyhow::Result<()> {
                let source = match (issue, pr, file) {
                    (Some(number), ..) => Source::Task {
                        base_dir: config::GlobalConfig::load(&config::config_dir()?)?.base_dir,
                        kind: task::record::Kind::Issue,
                        number,
                    },
                    (None, Some(number), _) => Source::Task {
                        base_dir: config::GlobalConfig::load(&config::config_dir()?)?.base_dir,
                        kind: task::record::Kind::Pr,
                        number,
                    },
                    (None, None, Some(file)) => Source::File(file),
                    (None, None, None) => {
                        unreachable!("clap requires one of --issue, --pr, --file")
                    }
                };
                commands::task_file_findings::run(
                    &commands::task_file_findings::Options {
                        source,
                        repo_root: std::env::current_dir()?,
                        repo,
                        create,
                        pr,
                        standard_criteria,
                        keep_paths,
                        only,
                    },
                    &sbxm::github::gh::GhBackend::default(),
                    &mut out,
                    &mut warn,
                )
            })();
            finish_task(result, out, warn)
        }
        Command::Task {
            command:
                TaskCommand::Fix {
                    pr,
                    repo,
                    base,
                    ignore_disk,
                    no_wait,
                    check_run,
                    cloud,
                    local,
                },
        } => {
            // The task's id names the head its review covered, known only once GitHub answered:
            // its run.log is found by this process's identity, as `task start`'s are.
            let (mut out, mut warn) = task_writers(Vec::new(), Some(&task::record::SystemProbe))?;
            let result = (|| -> anyhow::Result<()> {
                commands::task_fix::run(
                    &config::config_dir()?,
                    &commands::task_fix::Options {
                        repo_root: std::env::current_dir()?,
                        pr,
                        repo,
                        base,
                        clone_source: None,
                        identity: None,
                        disk: sbxm::disk::Guard::real(ignore_disk).no_wait(no_wait),
                        check_run,
                        location: sbxm::cli::location_flag(cloud, local),
                    },
                    &SbxBackend::LOCAL,
                    &sbxm::github::gh::GhBackend::default(),
                    &task::record::SystemProbe,
                    &task::gates::ShellHostRunner,
                    &mut out,
                    &mut warn,
                )
            })();
            finish_task(result, out, warn)
        }
        Command::Task {
            command:
                TaskCommand::Review {
                    issue,
                    pr,
                    spec,
                    repo,
                    base,
                    reviewer_harness,
                    reviewer_model,
                    reviewer_time_limit,
                    time_limit,
                    profile,
                    force,
                    ignore_disk,
                    no_wait,
                    cloud,
                    local,
                },
        } => {
            let target = match (issue, pr, spec) {
                (Some(n), _, _) => commands::task_review::Target::Issue(n),
                (None, Some(n), _) => commands::task_review::Target::Pr(n),
                (None, None, Some(path)) => commands::task_review::Target::Spec(path),
                (None, None, None) => unreachable!("clap requires --issue, --pr or --spec"),
            };
            // A spec path that gives no id has no task to log into; the command reports why.
            let ids = match &target {
                commands::task_review::Target::Issue(n) => vec![format!("issue-{n}")],
                commands::task_review::Target::Pr(n) => vec![format!("pr-{n}")],
                commands::task_review::Target::Spec(path) => task::record::spec_id(path)
                    .map(|(id, _)| vec![id])
                    .unwrap_or_default(),
            };
            let (mut out, mut warn) = task_writers(ids, None)?;
            let result = (|| -> anyhow::Result<()> {
                commands::task_review::run(
                    &config::config_dir()?,
                    &commands::task_review::Options {
                        repo_root: std::env::current_dir()?,
                        target,
                        repo,
                        base,
                        clone_source: None,
                        reviewer_harness,
                        reviewer_model,
                        reviewer_time_limit,
                        time_limit,
                        profile,
                        resolved_spec_id: None,
                        force,
                        disk: sbxm::disk::Guard::real(ignore_disk).no_wait(no_wait),
                        location: sbxm::cli::location_flag(cloud, local),
                        identity: None,
                    },
                    &SbxBackend::LOCAL,
                    &sbxm::github::gh::GhBackend::default(),
                    &task::record::SystemProbe,
                    &task::gates::ShellHostRunner,
                    &mut out,
                    &mut warn,
                )
            })();
            finish_task(result, out, warn)
        }
        Command::Task {
            command:
                TaskCommand::Resume {
                    issue,
                    spec,
                    pr,
                    rounds,
                    should_fix,
                    ignore_disk,
                    no_wait,
                    forget_ambiguous,
                },
        } => {
            let target = match (issue, spec, pr) {
                (Some(n), _, _) => commands::task_resume::Target::Issue(n),
                (None, Some(path), _) => commands::task_resume::Target::Spec(path),
                (None, None, Some(n)) => commands::task_resume::Target::Pr(n),
                (None, None, None) => unreachable!("clap requires --issue, --spec or --pr"),
            };
            let ids = match &target {
                commands::task_resume::Target::Issue(n) => vec![format!("issue-{n}")],
                commands::task_resume::Target::Spec(path) => task::record::spec_id(path)
                    .map(|(id, _)| vec![id])
                    .unwrap_or_default(),
                // Which fix task is resumed is known only once GitHub names the PR's head: the
                // log goes into each fix task of the PR (issue 485).
                commands::task_resume::Target::Pr(n) => fix_task_ids(*n),
            };
            let (mut out, mut warn) = task_writers(ids, None)?;
            let result = (|| -> anyhow::Result<()> {
                commands::task_resume::run(
                    &config::config_dir()?,
                    &commands::task_resume::Options {
                        repo_root: std::env::current_dir()?,
                        target,
                        rounds,
                        should_fix,
                        // Started by a loop, its slot wait obeys the loop's stop (issue 612).
                        disk: commands::task_loop::child::obeying_loop_stop(
                            sbxm::disk::Guard::real(ignore_disk).no_wait(no_wait),
                            commands::task_loop::child::loop_stop_file(),
                        ),
                        identity: None,
                        forget_ambiguous,
                    },
                    &SbxBackend::LOCAL,
                    &sbxm::github::gh::GhBackend::default(),
                    &task::record::SystemProbe,
                    &task::gates::ShellHostRunner,
                    &mut out,
                    &mut warn,
                )
            })();
            finish_task(result, out, warn)
        }
        Command::Task {
            command:
                TaskCommand::Run {
                    issues: _,
                    specs: _,
                    worker_harness,
                    worker_model,
                    reviewer_harness,
                    reviewer_model,
                    time_limit,
                    reviewer_time_limit,
                    profile,
                    base,
                    repo,
                    restart,
                    yes,
                    ignore_disk,
                    no_wait,
                    cloud,
                    local,
                },
        } => {
            let targets: Vec<commands::task_run::Target> = sbxm::cli::run_target_order(&matches)
                .into_iter()
                .map(|target| match target {
                    RunTarget::Issue(n) => commands::task_run::Target::Issue(n),
                    RunTarget::Spec(path) => commands::task_run::Target::Spec(path),
                })
                .collect();
            let ids: Vec<String> = targets
                .iter()
                .filter_map(|target| match target {
                    commands::task_run::Target::Issue(n) => Some(format!("issue-{n}")),
                    commands::task_run::Target::Spec(path) => {
                        task::record::spec_id(path).map(|(id, _)| id).ok()
                    }
                })
                .collect();
            let (mut out, mut warn) = task_writers(ids, None)?;
            let result = (|| -> anyhow::Result<()> {
                commands::task_run::run_list(
                    &config::config_dir()?,
                    &commands::task_run::ListOptions {
                        repo_root: std::env::current_dir()?,
                        worker_harness,
                        worker_model,
                        reviewer_harness,
                        reviewer_model,
                        time_limit,
                        reviewer_time_limit,
                        profile,
                        base,
                        repo,
                        clone_source: None,
                        identity: None,
                        // Started by a loop, its slot wait obeys the loop's stop (issue 612).
                        disk: commands::task_loop::child::obeying_loop_stop(
                            sbxm::disk::Guard::real(ignore_disk).no_wait(no_wait),
                            commands::task_loop::child::loop_stop_file(),
                        ),
                        location: sbxm::cli::location_flag(cloud, local),
                    },
                    &targets,
                    restart.then_some(&commands::task_start::Restart {
                        confirm: &Terminal,
                        yes,
                    }),
                    &SbxBackend::LOCAL,
                    &sbxm::github::gh::GhBackend::default(),
                    &task::record::SystemProbe,
                    &task::gates::ShellHostRunner,
                    &mut out,
                    &mut warn,
                )
            })();
            finish_task(result, out, warn)
        }
        Command::Task {
            command:
                TaskCommand::Finish {
                    issue,
                    spec,
                    push_unresolved,
                },
        } => {
            let target = match (issue, spec) {
                (Some(n), _) => commands::task_finish::Target::Issue(n),
                (None, Some(path)) => commands::task_finish::Target::Spec(path),
                (None, None) => unreachable!("clap requires --issue or --spec"),
            };
            let ids = match &target {
                commands::task_finish::Target::Issue(n) => vec![format!("issue-{n}")],
                commands::task_finish::Target::Spec(path) => task::record::spec_id(path)
                    .map(|(id, _)| vec![id])
                    .unwrap_or_default(),
            };
            let (mut out, warn) = task_writers(ids, None)?;
            let result = (|| -> anyhow::Result<()> {
                commands::task_finish::run(
                    &config::config_dir()?,
                    &commands::task_finish::Options {
                        target,
                        repo_root: std::env::current_dir()?,
                        push_unresolved,
                    },
                    &SbxBackend::LOCAL,
                    &sbxm::github::gh::GhBackend::default(),
                    &task::record::SystemProbe,
                    &mut out,
                )
            })();
            finish_task(result, out, warn)
        }
        Command::Task {
            command:
                TaskCommand::Rm {
                    issue,
                    pr,
                    spec,
                    merged,
                    yes,
                    force,
                    dry_run,
                    forget_ambiguous,
                },
        } => {
            let target = match (issue, pr, spec, merged) {
                (Some(n), _, _, _) => commands::task_rm::Target::Issue(n),
                (None, Some(n), _, _) => commands::task_rm::Target::Pr(n),
                (None, None, Some(path), _) => commands::task_rm::Target::Spec(path),
                (None, None, None, true) => commands::task_rm::Target::Merged,
                (None, None, None, false) => {
                    unreachable!("clap requires --issue, --pr, --spec or --merged")
                }
            };
            let ids = match &target {
                commands::task_rm::Target::Issue(n) => vec![format!("issue-{n}")],
                commands::task_rm::Target::Pr(n) => std::iter::once(format!("pr-{n}"))
                    .chain(fix_task_ids(*n))
                    .collect(),
                commands::task_rm::Target::Spec(path) => task::record::spec_id(path)
                    .map(|(id, _)| vec![id])
                    .unwrap_or_default(),
                // No single task to log into: it scans every task first (issue 202).
                commands::task_rm::Target::Merged => Vec::new(),
            };
            let (mut out, warn) = task_writers(ids, None)?;
            let result = (|| -> anyhow::Result<()> {
                commands::task_rm::run(
                    &config::config_dir()?,
                    &commands::task_rm::Options {
                        target,
                        yes,
                        force,
                        repo_root: std::env::current_dir()?,
                        dry_run,
                        forget_ambiguous,
                    },
                    &SbxBackend::LOCAL,
                    &sbxm::github::gh::GhBackend::default(),
                    &task::record::SystemProbe,
                    &Terminal,
                    &mut out,
                )
            })();
            finish_task(result, out, warn)
        }
        Command::Task {
            command: TaskCommand::Loop {
                clear_pause: true, ..
            },
        } => {
            let (mut out, warn) = task_writers(Vec::new(), None)?;
            let result = (|| -> anyhow::Result<()> {
                commands::task_loop::clear_pause(&config::config_dir()?, &mut out)
            })();
            finish_task(result, out, warn)
        }
        Command::Task {
            command:
                TaskCommand::Loop {
                    pause_medium: Some(why),
                    ..
                },
        } => {
            let (mut out, mut warn) = task_writers(Vec::new(), None)?;
            let result = (|| -> anyhow::Result<()> {
                commands::task_loop::pause_medium(
                    &config::config_dir()?,
                    &std::env::current_dir()?,
                    None,
                    &why,
                    &sbxm::github::gh::GhBackend::default(),
                    &sbxm::run::results::now,
                    &mut out,
                    &mut warn,
                )
            })();
            finish_task(result, out, warn)
        }
        Command::Task {
            command: TaskCommand::Loop { stop: true, .. },
        } => {
            let (mut out, warn) = task_writers(Vec::new(), None)?;
            let result = (|| -> anyhow::Result<()> {
                commands::task_loop::stop(
                    &config::config_dir()?,
                    &task::record::SystemProbe,
                    &mut out,
                )
            })();
            finish_task(result, out, warn)
        }
        Command::Task {
            command: TaskCommand::RealCheck { pr, pass, note, .. },
        } => {
            let (mut out, warn) = task_writers(Vec::new(), None)?;
            let result = (|| -> anyhow::Result<()> {
                commands::task_real_check::run(
                    &commands::task_real_check::Options {
                        repo_root: std::env::current_dir()?,
                        repo: None,
                        pr,
                        pass,
                        note,
                    },
                    &sbxm::github::gh::GhBackend::default(),
                    &mut out,
                )
            })();
            finish_task(result, out, warn)
        }
        Command::Task {
            command: TaskCommand::Queue { job },
        } => {
            let (mut out, warn) = task_writers(Vec::new(), None)?;
            let result = (|| -> anyhow::Result<()> {
                commands::task_queue::add(
                    &config::config_dir()?,
                    &commands::task_queue::Options {
                        repo_root: std::env::current_dir()?,
                        repo: None,
                    },
                    &job.job(),
                    &sbxm::github::gh::GhBackend::default(),
                    &task::record::SystemProbe,
                    &sbxm::run::results::now,
                    &std::thread::sleep,
                    &mut out,
                )
                .map(drop)
            })();
            finish_task(result, out, warn)
        }
        Command::Task {
            command:
                TaskCommand::Loop {
                    check: true,
                    issues,
                    ..
                },
        } => {
            let (mut out, warn) = task_writers(Vec::new(), None)?;
            let result = (|| -> anyhow::Result<bool> {
                commands::task_loop::check(
                    &config::config_dir()?,
                    &commands::task_loop::Options {
                        repo_root: std::env::current_dir()?,
                        issues,
                        cap: None,
                        repo: None,
                        wait: false,
                    },
                    &sbxm::github::gh::GhBackend::default(),
                    &task::record::SystemProbe,
                    &mut out,
                )
            })();
            // A skipped issue is exit 1 with no error of its own: its line said why.
            if let Ok(false) = result {
                drop(out);
                drop(warn);
                exit(1);
            }
            finish_task(result.map(drop), out, warn)
        }
        Command::Task {
            command: TaskCommand::Loop {
                cap, issues, wait, ..
            },
        } => {
            // Each task's own phases log into its `run.log` (`TaskSteps`); the loop's lines
            // between tasks belong to none.
            let (mut out, mut warn) = task_writers(Vec::new(), None)?;
            let result = (|| -> anyhow::Result<()> {
                let config_dir = config::config_dir()?;
                let repo_root = std::env::current_dir()?;
                let github = sbxm::github::gh::GhBackend::default();
                // Ctrl-C (the user's answer, 2026-11-02): the first press stops the loop after the
                // running tasks, a second stops it now. Each task's child runs in a process group
                // of its own, so a first press doesn't reach it (issues 612, 615).
                let stop = std::sync::Arc::new(commands::task_loop::StopFlag::default());
                // Each issue task's `task run` and `task resume` runs as a child (issue 612).
                let spawner =
                    std::sync::Arc::new(commands::task_loop::child::ChildSpawner::current()?);
                let steps = commands::task_loop::TaskSteps {
                    config_dir: &config_dir,
                    repo_root: repo_root.clone(),
                    repo: None,
                    backend: &SbxBackend::LOCAL,
                    github: &github,
                    probe: &task::record::SystemProbe,
                    host: &task::gates::ShellHostRunner,
                    disk: sbxm::disk::Guard::real(false),
                    stop: Some(std::sync::Arc::clone(&stop)),
                    spawner: spawner.as_ref(),
                };
                let pressed = std::sync::Arc::clone(&stop);
                let child = std::sync::Arc::clone(&spawner);
                if let Err(e) = ctrlc::set_handler(move || match pressed.press() {
                    commands::task_loop::Press::First => screen::eprintln(
                        "stopping after the running tasks; press Ctrl-C again to stop now",
                    ),
                    commands::task_loop::Press::Again => {
                        // Every running task's child goes with the loop (issues 612, 615).
                        use commands::task_loop::child::Spawner;
                        child.stop();
                        // The task's sandbox slot (or its place in line) goes with it (decision 304).
                        sbxm::slot::release_all();
                        exit(130)
                    }
                }) {
                    writeln!(
                        warn,
                        "warning: Ctrl-C can't be caught ({e}); it stops the loop at once"
                    )?;
                }
                commands::task_loop::run_notifying(
                    &config_dir,
                    &commands::task_loop::Options {
                        repo_root,
                        issues,
                        cap,
                        repo: None,
                        wait,
                    },
                    &steps,
                    &github,
                    &task::record::SystemProbe,
                    &commands::task_loop::Env {
                        now: &sbxm::run::results::now,
                        sleep: &std::thread::sleep,
                        stop_requested: &|| stop.requested(),
                    },
                    // The loop's toasts (issue 530): only here is the real notifier wired.
                    &sbxm::notify::Toast::real(),
                    &mut out,
                    &mut warn,
                )
            })();
            // A stop that needs the user exits 3, so the scheduled start doesn't restart it.
            let code = commands::task_loop::exit_code(&result);
            finish_task_with(result, code, out, warn)
        }
        Command::Task {
            command:
                TaskCommand::Logs {
                    issue,
                    pr,
                    spec,
                    follow,
                },
        } => {
            let target = match (issue, pr, spec) {
                (Some(n), _, _) => commands::task_logs::Target::Issue(n),
                (None, Some(n), _) => commands::task_logs::Target::Pr(n),
                (None, None, Some(path)) => commands::task_logs::Target::Spec(path),
                (None, None, None) => unreachable!("clap requires --issue, --pr or --spec"),
            };
            // Read-only (decided point 3): unlike every other `sbxm task` command, this one
            // never goes through `task_writers`/`RunLog`, so it never writes to the log it prints.
            commands::task_logs::run(
                &config::config_dir()?,
                &commands::task_logs::Options { target, follow },
                &commands::task_logs::Env::real(),
                // The log as it was written, by whichever command and executable wrote it.
                &mut screen::stdout(),
            )
        }
        Command::Task {
            command:
                TaskCommand::ReadyCheck {
                    issue,
                    json,
                    judge,
                    write_files,
                    yes,
                },
        } => {
            let opts = commands::task_ready_check::Options {
                repo_root: std::env::current_dir()?,
                repo: None,
                issue,
                json,
            };
            if judge {
                // One sandbox, made and removed here (issue 726): no task record, no lock.
                let code = commands::task_ready_check::run_judged(
                    &opts,
                    &commands::task_ready_check::Judge {
                        config_dir: config::config_dir()?,
                        guard: sbxm::disk::Guard::real(false),
                        time_limit: sbxm::task::ready_judge::TIME_LIMIT,
                        write_files,
                        yes,
                    },
                    &SbxBackend::LOCAL,
                    &sbxm::github::gh::GhBackend::default(),
                    &mut screen::stdout(),
                    &mut screen::stderr(),
                )?;
                if code != 0 {
                    let _ = screen::stdout().flush();
                    exit(code);
                }
                return Ok(());
            }
            // Read-only (issue 725), like `task facts`: no `task_writers`/`RunLog`, no lock.
            let ready = commands::task_ready_check::run(
                &opts,
                &sbxm::github::gh::GhBackend::default(),
                &mut screen::stdout(),
            )?;
            // A failed rule is exit 1 with no error of its own: its line said why.
            if !ready {
                let _ = screen::stdout().flush();
                exit(1);
            }
            Ok(())
        }
        Command::Task {
            command: TaskCommand::Facts { since, until, json },
        } => {
            // Read-only (issue 593), like `task logs`: no `task_writers`/`RunLog`, no lock.
            commands::task_facts::run(
                &config::config_dir()?,
                &commands::task_facts::Options { since, until, json },
                sbxm::run::results::now(),
                &mut screen::stdout(),
                &mut std::io::stderr(),
            )
        }
        Command::Run(_) => unreachable!("clap requires a config or a subcommand"),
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
                            warm,
                        },
                        &SbxBackend::LOCAL,
                        &sbxm::task::record::SystemProbe,
                        &sbxm::task::TemplateTasks,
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
            &sbxm::task::TemplateTasks,
            &mut Local::new(screen::stdout()),
        ),
        Command::Template {
            command: TemplateCommand::Rm { profile, harness },
        } => commands::template_rm::run(
            &config::config_dir()?,
            &commands::template_rm::Options { profile, harness },
            &SbxBackend::LOCAL,
            &sbxm::task::TemplateTasks,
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
        Command::Status { watch, interval } => {
            let global = config::GlobalConfig::load(&config::config_dir()?)?;
            let env = commands::status::Env::real(&global);
            let watch = watch.then(|| std::time::Duration::from_secs(interval.unwrap_or(2)));
            // The Loop section reads the queue of this checkout's repo (decision 294).
            let github = sbxm::github::gh::GhBackend::default();
            let source = commands::status::LoopSource {
                github: &github,
                repo: commands::status::checkout_repo(),
            };
            commands::status::run_with(
                &global.base_dir,
                &SbxBackend::LOCAL,
                &task::record::SystemProbe,
                &env,
                watch,
                Some(&source),
                // Its LOG column and titles are stored text; its own hints use `hint::named`.
                &mut screen::stdout(),
            )
        }
    }
}
