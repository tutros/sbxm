//! Issue 808: `lathe doctor` does what `sbxm doctor` did, the `/tmp` gate warning included.
//! These run it on a config that isn't there, so it never reaches `sbx`; what it reports with one
//! is tested on the library's functions (`doctor_task`, `doctor`).

use tempfile::TempDir;

use crate::common::{lathe, program, text};

#[test]
fn doctor_reports_a_missing_config_and_exits_1() {
    let config = TempDir::new().unwrap();
    let work = TempDir::new().unwrap();

    let output = lathe(config.path())
        .current_dir(work.path())
        .arg("doctor")
        .assert()
        .code(1)
        .get_output()
        .clone();

    let stdout = text(&output.stdout);
    assert!(stdout.starts_with("FAIL "), "{stdout}");
    assert!(
        stdout.contains("`sbxm config init`"),
        "a command `lathe` lacks stays as written: {stdout}"
    );
}

#[test]
fn doctor_is_listed_in_the_help() {
    let config = TempDir::new().unwrap();

    let output = lathe(config.path())
        .arg("--help")
        .assert()
        .success()
        .get_output()
        .clone();

    let help = text(&output.stdout);
    assert!(help.contains("\n  doctor"), "{help}");
}

/// A hint that names `sbxm doctor` names `lathe`'s: the list of commands `lathe` has, which its
/// `main` hands to `hint`, holds it.
#[test]
fn lathe_has_doctor_for_its_hints() {
    assert!(lathe::factory::COMMANDS.contains(&"doctor"));
    let rewritten = sbxm::hint::rewrite("run `sbxm doctor`", &program()).unwrap();
    assert_eq!(rewritten, format!("run `{} doctor`", program()));
}

#[test]
fn doctor_takes_no_argument() {
    let config = TempDir::new().unwrap();

    lathe(config.path())
        .args(["doctor", "--json"])
        .assert()
        .code(2);
}
