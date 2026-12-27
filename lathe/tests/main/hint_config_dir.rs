//! Issue 589: the context block's `SBXM_CONFIG_DIR` line selects the same config as the failed
//! command. A relative value is printed as the effective absolute dir when the block's `cd` goes
//! elsewhere, and as given when it resolves to the same directory either way.

#[cfg(unix)]
use crate::common;
#[cfg(unix)]
use std::process::Command;

#[cfg(unix)]
use common::Env;

#[cfg(unix)]
use sbxm::hint::Shell;

#[cfg(unix)]
const HEADER: &str = "to run the commands above as this one ran, first:\n";

/// The review's reproduction (PR #588, Q-1) through the binary: a task command run with a relative
/// `SBXM_CONFIG_DIR` away from the task's checkout prints a block whose lines, run as printed,
/// load the same config (here `task status --issue 41` reads it), not `no config at ../config`.
#[cfg(unix)]
#[test]
fn the_binarys_block_loads_the_same_config_after_its_cd() {
    use lathe::task::record::{self, Kind, NewTask, Process};
    let env = Env::new();
    let root = std::fs::canonicalize(env.tmp.path()).unwrap();
    let checkout = root.join("the repo");
    let here = root.join("elsewhere");
    std::fs::create_dir_all(&checkout).unwrap();
    std::fs::create_dir_all(&here).unwrap();
    let mut task = record::Record::new(
        &NewTask {
            kind: Kind::Issue,
            number: 41,
            repo: "o/r",
            title: "t",
            base: "main",
            branch: "b",
            config_hash: "h",
            id: None,
        },
        1_790_000_000,
        Process::new(777_777, 1_790_000_000),
    );
    task.checkout = Some(checkout.to_string_lossy().into_owned());
    record::write(&record::task_dir(&env.base_dir(), &task.id), &task).unwrap();

    let exe = common::lathe_exe();
    let output = Command::new(&exe)
        .current_dir(&here)
        .env("SBXM_CONFIG_DIR", "../config")
        .env("LATHE_CONFIG_DIR", "../config/lathe")
        .args(["task", "gates", "--issue", "41"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    let block = &stderr[stderr.find(HEADER).expect(&stderr)..];
    assert!(
        block.contains(&Shell::Sh.cd(&checkout.to_string_lossy())),
        "{block}"
    );
    assert!(
        block.contains(&Shell::Sh.set_config_dir(&here.join("../config").to_string_lossy())),
        "{block}"
    );
    // Lathe's relative folder is printed the same way (issue 812).
    assert!(
        block.contains(&Shell::Sh.set_variable(
            "LATHE_CONFIG_DIR",
            &here.join("../config/lathe").to_string_lossy()
        )),
        "{block}"
    );

    let mut script: String = block
        .lines()
        .skip(1)
        .map(|l| format!("{}\n", l.trim_start()))
        .collect();
    // `lathe` has no `config` command: it lists the task only with the same config's base dir.
    script.push_str(&format!(
        "{} task status --issue 41\n",
        Shell::Sh.quote(&exe.to_string_lossy())
    ));
    let output = Command::new("sh")
        .arg("-c")
        .arg(&script)
        .current_dir(&here)
        .env_remove("SBXM_CONFIG_DIR")
        .env_remove("LATHE_CONFIG_DIR")
        .output()
        .unwrap();
    assert!(output.status.success(), "{script}\n{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("issue-41"), "{stdout}");
}
