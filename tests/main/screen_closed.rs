//! Issue 667, answer 2: screen output is best-effort in every sbxm command. A failed write to
//! stdout or stderr (a broken pipe, a closed console) is ignored and never fails the command,
//! while writes to records (`task.json`, `outcome.json`, `run.log`) stay strict.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output};

use sbxm::screen::Screen;

/// A screen whose reader is gone: every write and flush fails as a closed pipe's does.
struct Closed;

impl Write for Closed {
    fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
        Err(std::io::ErrorKind::BrokenPipe.into())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Err(std::io::ErrorKind::BrokenPipe.into())
    }
}

#[test]
fn screen_a_write_to_a_closed_screen_is_dropped_without_an_error() {
    let mut screen = Screen::new(Closed);

    writeln!(screen, "progress").unwrap();
    screen.write_all(b"more").unwrap();
    screen.flush().unwrap();
}

/// `sbxm` with `args` in `dir`, its stdout and stderr a pipe whose reader closed before it
/// started (`closed`), or kept as usual.
fn sbxm(
    config_dir: &Path,
    dir: &Path,
    args: &[&str],
    env: &[(&str, &Path)],
    closed: bool,
) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sbxm"));
    cmd.args(args)
        .current_dir(dir)
        .env("SBXM_CONFIG_DIR", config_dir)
        .envs(env.iter().map(|(k, v)| (k, v)));
    if closed {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        cmd.stdout(writer.try_clone().unwrap()).stderr(writer);
        let status = cmd.status().unwrap();
        return Output {
            status,
            stdout: Vec::new(),
            stderr: Vec::new(),
        };
    }
    cmd.output().unwrap()
}

#[test]
fn screen_config_init_with_its_screen_closed_completes_and_writes_its_files() {
    let tmp = tempfile::tempdir().unwrap();
    let config_dir = tmp.path().join("sbxm");

    let out = sbxm(&config_dir, tmp.path(), &["config", "init"], &[], true);

    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(config_dir.join("config.toml").is_file());
    assert!(
        config_dir
            .join("profiles")
            .join("default")
            .join("profile.toml")
            .is_file()
    );
}
