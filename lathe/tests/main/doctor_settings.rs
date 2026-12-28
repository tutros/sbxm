//! Issue 812: what `lathe doctor` adds after sbxm's checks: lathe's config, then the cloud
//! account's network mode, which `cloud_slots` decides.

use anyhow::{Result, anyhow};
use lathe::task::doctor::check_settings;
use sbxm::backend::FakeBackend;
use sbxm::commands::doctor;
use std::path::PathBuf;

use crate::common::{self, Env};

/// The report after sbxm's checks and lathe's settings check, with lathe's folder `dir`.
fn report_with(env: &Env, dir: Result<PathBuf>, backend: &FakeBackend) -> doctor::Report {
    let host = doctor::Host {
        free_space: |_| Ok(20 * 1024 * 1024 * 1024),
        writable: |_| Ok(()),
        temp_dirs: Vec::new(),
        sandbox_state_dir: None,
        now: || 1_800_000_000,
        current_dir: None,
        docker: common::docker_ready,
    };
    let mut report = doctor::run(&env.config_dir(), backend, &host);
    check_settings(&mut report, dir, backend);
    report
}

fn report(env: &Env, backend: &FakeBackend) -> doctor::Report {
    report_with(env, Ok(env.dirs().lathe.clone()), backend)
}

fn lines<'a>(text: &'a str, containing: &str) -> Vec<&'a str> {
    text.lines().filter(|l| l.contains(containing)).collect()
}

fn ok_line(env: &Env) -> String {
    format!(
        "ok   config {}",
        env.dirs().lathe.join("config.toml").display()
    )
}

#[test]
fn a_config_that_loads_is_an_ok_line_and_no_cloud_slots_skips_the_account_check() {
    let env = Env::new();
    let backend = FakeBackend::default().with_cloud_mode(Err("never asked"));

    let report = report(&env, &backend);

    let text = report.render();
    assert!(!report.failed(), "{text}");
    assert!(text.lines().any(|l| l == ok_line(&env)), "{text}");
    assert_eq!(
        lines(&text, "network policy"),
        [format!(
            "skip cloud account network policy: cloud_slots isn't set in {}, so the loop runs no \
             cloud tasks; set it to check that the account is deny-all, or check by hand with \
             `sbx --cloud policy ls --json`",
            env.dirs().lathe.join("config.toml").display()
        )]
    );
}

#[test]
fn a_deny_all_account_passes_and_is_the_line_after_the_config() {
    let env = Env::new();
    env.set_lathe_config("cloud_slots = 2");

    let report = report(&env, &FakeBackend::default());

    let text = report.render();
    assert!(!report.failed(), "{text}");
    let all: Vec<&str> = text.lines().collect();
    assert_eq!(
        all[all.len() - 2..],
        [
            ok_line(&env).as_str(),
            "ok   cloud account network policy is deny-all"
        ],
        "{text}"
    );
}

#[test]
fn another_mode_fails_naming_the_command() {
    let env = Env::new();
    env.set_lathe_config("cloud_slots = 1");
    let backend = FakeBackend::default().with_cloud_mode(Ok("allow-all"));

    let report = report(&env, &backend);

    assert!(report.failed(), "{}", report.render());
    assert_eq!(
        lines(&report.render(), "network policy"),
        [
            "FAIL cloud account network policy is allow-all, not deny-all, so cloud sandboxes \
             reach hosts sbxm never allowed; set it with `sbx --cloud policy init deny-all` \
             (it applies to every cloud sandbox of the account)"
        ]
    );
}

#[test]
fn a_mode_that_cannot_be_read_fails() {
    let env = Env::new();
    env.set_lathe_config("cloud_slots = 1");
    let backend = FakeBackend::default().with_cloud_mode(Err("sbxcloud: unauthorized (401)"));

    let report = report(&env, &backend);

    assert!(report.failed(), "{}", report.render());
    assert_eq!(
        lines(&report.render(), "network policy"),
        [
            "FAIL cloud account network policy can't be read (sbxcloud: unauthorized (401)); \
             check `sbx --cloud policy ls --json`, or log in with `sbx login`"
        ]
    );
}

#[test]
fn a_missing_or_broken_config_is_one_fail_line_and_leaves_the_account_check_out() {
    const EDIT: &str = "fix that setting, or move the file aside and run `lathe config init`";
    for (contents, reasons, remedy) in [
        (
            None,
            &["no config at"] as &[&str],
            "run `lathe config init` first",
        ),
        (
            Some("cloud_slots = 0"),
            &["cloud_slots = 0"],
            "set 1 or more",
        ),
        (Some("cloud_slots ="), &["line 1, column 14"], EDIT),
        (
            Some("cloud_slots = \"two\""),
            &["in `cloud_slots = \"two\"`", "expected u32"],
            EDIT,
        ),
        (
            Some("placement = \"fastest\""),
            &["in `placement = \"fastest\"`", "unknown variant"],
            EDIT,
        ),
        (
            Some("cloud_slots = 1\n[review_slots]\nopenai = \"x\""),
            &["in `openai = \"x\"`"],
            EDIT,
        ),
        (
            Some("[resources]\ncloud_slots = 1"),
            &["unknown field `resources`"],
            EDIT,
        ),
    ] {
        let env = Env::new();
        let path = env.dirs().lathe.join("config.toml");
        match contents {
            Some(contents) => std::fs::write(&path, contents).unwrap(),
            None => std::fs::remove_file(&path).unwrap(),
        }
        // What sbxm's checks print, before lathe adds its own.
        let before = report_with(&env, Err(anyhow!("x")), &FakeBackend::default()).render();
        let before: Vec<&str> = before.lines().filter(|l| *l != "FAIL config: x").collect();

        let report = report(&env, &FakeBackend::default());

        let text = report.render();
        assert!(report.failed(), "{text}");
        let all: Vec<&str> = text.lines().collect();
        assert_eq!(all[..before.len()], before, "{text}");
        let [line] = all[before.len()..] else {
            panic!("one added line: {text}");
        };
        assert!(line.starts_with("FAIL config: "), "{line}");
        assert!(line.contains(&path.display().to_string()), "{line}");
        for reason in reasons {
            assert!(line.contains(reason), "{reason}: {line}");
        }
        assert!(line.contains(remedy), "{remedy}: {line}");
    }
}

/// The line quoted from the file: whole, `|` characters included, and left out when it is empty
/// (a string still open at the end of the file).
#[test]
fn a_parse_error_quotes_the_whole_source_line_and_none_when_it_is_empty() {
    let env = Env::new();
    let failure = |contents: &str| {
        std::fs::write(env.dirs().lathe.join("config.toml"), contents).unwrap();
        let text = report(&env, &FakeBackend::default()).render();
        lines(&text, "FAIL config: ").join("\n")
    };

    let line = failure("placement = \"a|b\" # c|d");
    assert!(
        line.contains(", in `placement = \"a|b\" # c|d`: unknown variant"),
        "{line}"
    );

    let line = failure("placement = \"\"\"\n\n");
    assert!(line.contains("TOML parse error at line "), "{line}");
    assert!(!line.contains(", in `"), "{line}");
}

#[test]
fn a_folder_that_cannot_be_chosen_is_a_fail_line() {
    let env = Env::new();

    let report = report_with(
        &env,
        Err(anyhow!("set LATHE_CONFIG_DIR")),
        &FakeBackend::default(),
    );

    let text = report.render();
    assert!(report.failed(), "{text}");
    assert_eq!(
        lines(&text, "FAIL "),
        ["FAIL config: set LATHE_CONFIG_DIR"],
        "{text}"
    );
}

#[test]
fn a_sbxm_config_that_does_not_load_stops_the_report_after_its_line() {
    let env = Env::new();
    std::fs::write(env.config_dir().join("config.toml"), "base_dir = [").unwrap();
    std::fs::remove_file(env.dirs().lathe.join("config.toml")).unwrap();

    let text = report(&env, &FakeBackend::default()).render();

    assert!(!text.contains("lathe config init"), "{text}");
    assert!(!text.contains("network policy"), "{text}");
}

/// The binary doesn't stop at the start check: a missing lathe config is one `FAIL` line after
/// sbxm's checks. With an empty `PATH` neither `sbx` nor `docker` is found.
#[test]
fn the_binary_reports_a_missing_lathe_config_among_its_checks() {
    let env = Env::new();
    std::fs::remove_file(env.dirs().lathe.join("config.toml")).unwrap();
    let empty = env.tmp.path().join("empty-path");
    std::fs::create_dir_all(&empty).unwrap();

    let output = common::lathe(&env.config_dir())
        .arg("doctor")
        .current_dir(env.tmp.path())
        .env("PATH", &empty)
        .output()
        .unwrap();

    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.starts_with("ok   config "), "{text}");
    assert_eq!(lines(&text, "`lathe config init`").len(), 1, "{text}");
    assert!(!lines(&text, "sbx version").is_empty(), "{text}");
}

// --- PR 814 review of cb92117c, S-1: a file that can't be read has a remedy too ---

/// Bytes that aren't UTF-8, and a folder where the file should be: each one `FAIL config:` line,
/// naming the file and what to do about it.
#[test]
fn a_config_that_cannot_be_read_names_the_remedy() {
    const REMEDY: &str = "make that path a readable UTF-8 file, or move it aside and run \
                          `lathe config init`";
    for folder in [false, true] {
        let env = Env::new();
        let path = env.dirs().lathe.join("config.toml");
        std::fs::remove_file(&path).unwrap();
        if folder {
            std::fs::create_dir(&path).unwrap();
        } else {
            std::fs::write(&path, [0xff, 0xfe]).unwrap();
        }
        // What sbxm's checks print, before lathe adds its own.
        let before = report_with(&env, Err(anyhow!("x")), &FakeBackend::default()).render();
        let before: Vec<&str> = before.lines().filter(|l| *l != "FAIL config: x").collect();

        let report = report(&env, &FakeBackend::default());

        let text = report.render();
        assert!(report.failed(), "{text}");
        let all: Vec<&str> = text.lines().collect();
        assert_eq!(all[..before.len()], before, "{text}");
        let [line] = all[before.len()..] else {
            panic!("one added line: {text}");
        };
        assert!(line.starts_with("FAIL config: "), "{line}");
        assert!(line.contains(&path.display().to_string()), "{line}");
        assert!(line.ends_with(&format!("; {REMEDY}")), "{line}");
        if !folder {
            assert!(line.contains("valid UTF-8"), "{line}");
        }
        assert!(!text.contains("network policy"), "{text}");
    }
}
