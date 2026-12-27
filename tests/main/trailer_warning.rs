//! Issue 427 (G73): text after the JSON of an `sbx ... --json` output is ignored with one warning,
//! also on a path that never returns to `main` (a failing `doctor`; `status --watch` is tested
//! in lathe's `status_watch_trailer.rs`).
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

/// A temporary `sbx` that prints valid JSON and then `trailer`, on every call, and whose version,
/// 0.46.0, is under sbxm's floor, so `doctor` fails on its own.
fn setup(dir: &Path, trailer: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let bin = dir.join("bin");
    let config = dir.join("config");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&config).unwrap();
    let script = format!(
        "#!/bin/sh\ncase \"$*\" in\n*version*) echo '{{\"client\":{{\"version\":\"v0.46.0\"}}}}';;\n*) echo '[]';;\nesac\nprintf '%s\\n' '{trailer}'\n"
    );
    let sbx = bin.join("sbx");
    std::fs::write(&sbx, script).unwrap();
    std::fs::set_permissions(&sbx, std::fs::Permissions::from_mode(0o755)).unwrap();
    crate::common::fake_docker_down(&bin);
    std::fs::write(
        config.join("config.toml"),
        format!(
            "base_dir = \"{}\"\nprofiles_dir = \"{}\"\ndefault_profile = \"default\"\n\n[resources]\ncpus = 4\nmemory = \"8g\"\n",
            dir.join("base").display(),
            dir.join("profiles").display()
        ),
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("base")).unwrap();
    std::fs::create_dir_all(dir.join("profiles/default")).unwrap();
    std::fs::write(
        dir.join("profiles/default/profile.toml"),
        "description = \"d\"\n",
    )
    .unwrap();
    (bin, config)
}

fn sbxm(dir: &Path, trailer: &str) -> Command {
    let (bin, config) = setup(dir, trailer);
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sbxm"));
    cmd.env("SBXM_CONFIG_DIR", config).env(
        "PATH",
        format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
    );
    cmd
}

#[test]
fn a_failing_doctor_warns_about_the_trailer_before_exiting() {
    let dir = tempfile::tempdir().unwrap();
    let out = sbxm(dir.path(), "sbx: review427 trailer")
        .arg("doctor")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("sbx: review427 trailer"), "{stderr}");
    assert!(stderr.contains("warning:"), "{stderr}");
}

#[test]
fn a_secret_shaped_or_blank_trailer_shows_no_text_in_doctor() {
    let dir = tempfile::tempdir().unwrap();
    let out = sbxm(dir.path(), "sk-abcdefghijklmnopqrstuvwx")
        .arg("doctor")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("sk-abc"), "{stderr}");
    assert!(stderr.contains("warning:"), "{stderr}");
    let dir = tempfile::tempdir().unwrap();
    let out = sbxm(dir.path(), "  ").arg("doctor").output().unwrap();
    assert!(!String::from_utf8_lossy(&out.stderr).contains("warning:"));
}
