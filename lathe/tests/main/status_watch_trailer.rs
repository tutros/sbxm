//! Issue 427 (G73): `lathe status --watch` never returns to `main`, so the warning for text after
//! the JSON of an `sbx ... --json` output must be printed while it is still running. The `doctor`
//! half is `sbxm`'s `trailer_warning.rs`.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use crate::common;

#[test]
fn status_watch_warns_while_it_is_still_running() {
    let env = common::Env::new();
    let dir = env.tmp.path();
    // A temporary `sbx` that prints valid JSON and then a trailer, on every call.
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let sbx = bin.join("sbx");
    std::fs::write(
        &sbx,
        "#!/bin/sh\ncase \"$*\" in\n*version*) echo '{\"client\":{\"version\":\"v0.46.0\"}}';;\n*) echo '[]';;\nesac\nprintf '%s\\n' 'sbx: review427 watch'\n",
    )
    .unwrap();
    std::fs::set_permissions(&sbx, std::fs::Permissions::from_mode(0o755)).unwrap();
    // `script` gives the command a terminal; `timeout -s INT` stands for Ctrl-C.
    // Skip when `script` (util-linux) isn't installed (cloud sandboxes may lack it).
    let line = format!(
        "timeout -s INT 3 {} status --watch --interval 1 2>{}",
        common::lathe_exe().display(),
        dir.join("stderr").display()
    );
    let status = Command::new("script")
        .args(["-qec", &line, "/dev/null"])
        .env(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        )
        .env("SBXM_CONFIG_DIR", env.config_dir())
        .env(
            "LATHE_CONFIG_DIR",
            crate::common::lathe_dir(&env.config_dir()),
        )
        .stdout(std::process::Stdio::null())
        .status();
    match status {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("skipping: `script` (util-linux) not found");
            return;
        }
        other => other.unwrap(),
    };
    let stderr = std::fs::read_to_string(dir.join("stderr")).unwrap();
    assert!(stderr.contains("sbx: review427 watch"), "{stderr}");
}
