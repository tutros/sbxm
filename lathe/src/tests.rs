//! What `lathe`'s own `Cli` parses (issue 802).

use std::path::PathBuf;

use clap::{CommandFactory, FromArgMatches};
use lathe::factory::cli::{RunTarget, run_target_order};

use super::Cli;

fn parse(args: &[&str]) -> Result<clap::ArgMatches, clap::Error> {
    let argv = std::iter::once("lathe").chain(args.iter().copied());
    let matches = Cli::command().try_get_matches_from(argv)?;
    Cli::from_arg_matches(&matches)?;
    Ok(matches)
}

/// The list `lathe` rewrites hints for is the list of commands it has.
#[test]
fn its_commands_are_the_factorys() {
    let mut own: Vec<String> = Cli::command()
        .get_subcommands()
        .map(|c| c.get_name().to_owned())
        // The one command with no hints (issue 812): `sbxm config init` in lathe's output means
        // sbxm's own command, and must stay as written.
        .filter(|name| name != "config")
        .collect();
    let mut listed: Vec<String> = lathe::factory::COMMANDS
        .iter()
        .map(|c| (*c).to_owned())
        .collect();
    own.sort();
    listed.sort();

    assert_eq!(own, listed);
}

#[test]
fn task_run_keeps_its_targets_in_the_written_order() {
    let matches = parse(&[
        "task", "run", "--spec", "a.md", "--issue", "5", "--spec", "b.md",
    ])
    .unwrap();

    assert_eq!(
        run_target_order(&matches),
        [
            RunTarget::Spec(PathBuf::from("a.md")),
            RunTarget::Issue(5),
            RunTarget::Spec(PathBuf::from("b.md")),
        ]
    );
}

/// `task loop` starts its children from the running executable, so under `lathe` these are
/// `lathe ...`: the arguments `src/commands/task_loop.rs` builds for a task and for a queued job
/// (a template job's are cold or warm).
#[test]
fn it_accepts_the_arguments_the_loop_gives_its_children() {
    let children: &[&str] = &[
        "task resume --issue 4",
        "task resume --issue 4 --rounds 1 --should-fix",
        "task run --issue 4",
        "task run --issue 4 --cloud --repo o/r",
        "task run --issue 4 --local --repo o/r",
        "task fix --pr 7 --repo o/r",
        "task fix --pr 7 --check-run 12 --repo o/r",
        "task review --pr 7 --force --repo o/r",
        "task run --spec a.md --repo o/r",
        "task resume --spec a.md",
        "task resume --spec a.md --rounds 1 --should-fix",
        "template build default --harness claude",
        "template build default --harness codex --warm checkout",
    ];
    for child in children {
        let args: Vec<&str> = child.split(' ').collect();
        if let Err(e) = parse(&args) {
            panic!("{child}: {e}");
        }
    }
}
