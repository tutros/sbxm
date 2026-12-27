//! Decision 267's first capture, against the real Docker Cloud Sandboxes: what `sbx` says when not
//! logged in (milestone 4 slice 9; the walk itself is `lathe`'s, in `lathe/tests/real_sbx_cloud.rs`).
//! The test is `#[ignore]`d **and** skipped (saying why) unless `SBXM_REAL_CLOUD=1`,
//! `SBXM_REAL_BASE_DIR` and `SBXM_REAL_CLOUD_LOGGED_OUT=1` are set. Run it after `sbx logout`:
//! `SBXM_REAL_CLOUD=1 SBXM_REAL_CLOUD_LOGGED_OUT=1 SBXM_REAL_BASE_DIR=<existing dir, not on C:
//! (decision 56)> cargo test -p sbxm --test real_sbx_cloud -- --ignored`
//!
//! It writes `src/backend/fixtures/sbx-cloud-not-logged-in.txt`, which replaces slice 2's made-up
//! `src/backend/fixtures/sbx-cloud-ls-not-logged-in-made-up.txt`; copy it to `lathe`'s fixtures too.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Why a test is skipped, or `None` when it may run: the cloud costs money, so the variable that
/// says so is needed besides the base dir.
fn skip_reason() -> Option<&'static str> {
    if std::env::var("SBXM_REAL_CLOUD").as_deref() != Ok("1") {
        return Some(
            "skipped: set SBXM_REAL_CLOUD=1 to run it against the real Docker Cloud Sandboxes \
             (it costs money)",
        );
    }
    if std::env::var_os("SBXM_REAL_BASE_DIR").is_none() {
        return Some("skipped: set SBXM_REAL_BASE_DIR to an existing dir, not on C: (decision 56)");
    }
    None
}

fn logged_out_capture() -> bool {
    std::env::var("SBXM_REAL_CLOUD_LOGGED_OUT").as_deref() == Ok("1")
}

/// Where a captured fixture goes, in the crate's own `src/backend/fixtures/`.
fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("backend")
        .join("fixtures")
        .join(name)
}

/// `sbx --cloud <args>`, never prompting.
fn sbx_cloud(args: &[&str]) -> std::process::Output {
    Command::new("sbx")
        .arg("--cloud")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("`sbx` runs")
}

/// Decision 267's first capture, run by hand after `sbx logout` with
/// `SBXM_REAL_CLOUD_LOGGED_OUT=1`: what `sbx --cloud ls --json`, the call sbxm's cloud preflight
/// makes, says when not logged in. Replaces slice 2's made-up
/// `sbx-cloud-ls-not-logged-in-made-up.txt`.
#[test]
#[ignore = "needs SBXM_REAL_CLOUD=1, SBXM_REAL_BASE_DIR, SBXM_REAL_CLOUD_LOGGED_OUT=1, sbx logout"]
fn capture_not_logged_in() {
    if let Some(why) = skip_reason() {
        println!("{why}");
        return;
    }
    if !logged_out_capture() {
        println!(
            "skipped: run `sbx logout`, then set SBXM_REAL_CLOUD_LOGGED_OUT=1 to capture the \
             not-logged-in message"
        );
        return;
    }
    let out = sbx_cloud(&["ls", "--json"]);
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    println!("exit {:?}: {stderr}", out.status.code());
    assert!(
        !stderr.is_empty(),
        "no message on stderr; is sbx logged out?"
    );
    std::fs::write(
        fixture_path("sbx-cloud-not-logged-in.txt"),
        format!("{stderr}\n"),
    )
    .unwrap();
}
