//! Issue 575: the built-in warm-up and this repo's gates build under `$HOME/target`, never
//! `/tmp`, which is a small tmpfs in a cloud sandbox (decision 257).

use sbxm::commands::template_build::warm_steps;

const HOME_ENV: &str = "CARGO_PROFILE_DEV_DEBUG=0 CARGO_TARGET_DIR=$HOME/target";

#[test]
fn the_built_in_warm_up_names_home_target_unexpanded_and_never_tmp() {
    let steps = warm_steps(None);

    assert_eq!(steps.len(), 3);
    for step in steps {
        assert_eq!(step.command, format!("{HOME_ENV} {}", step.name));
        assert!(!step.command.contains("/tmp"), "{}", step.command);
    }
}

#[test]
fn a_repos_own_warm_commands_run_as_written_with_no_env_added() {
    let commands = vec!["make warm".to_owned(), "cargo fetch".to_owned()];

    let steps = warm_steps(Some(&commands));

    let run: Vec<_> = steps.iter().map(|s| s.command.as_str()).collect();
    assert_eq!(run, ["make warm", "cargo fetch"]);
}
