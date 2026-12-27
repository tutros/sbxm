//! The CLI runs within a 1 MiB main-thread stack, the size Windows gives every process (PR 515's
//! failed check: clap's derive builds every `sbxm task` argument in one stack frame, which a debug
//! build no longer fit there). A Unix shell's `ulimit -s` sets the same limit here.

#[cfg(unix)]
use crate::common;

#[cfg(unix)]
#[test]
fn every_command_parses_within_a_one_mib_main_thread_stack() {
    let tmp = tempfile::TempDir::new().unwrap();
    for args in ["--help", "task --help"] {
        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("ulimit -s 1024 && exec \"$0\" {args}"))
            .arg(common::lathe_exe())
            .env("SBXM_CONFIG_DIR", tmp.path())
            .env("LATHE_CONFIG_DIR", crate::common::lathe_dir(tmp.path()))
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.contains("overflowed its stack"), "{args}: {stderr}");
        assert!(
            output.status.success(),
            "{args}: {:?}\n{stderr}",
            output.status
        );
    }
}
