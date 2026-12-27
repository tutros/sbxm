//! Milestone 4 slice 9 (`sdlc/milestone-4.md`, work-order item 9; decisions 260, 267): the walk
//! against the real Docker Cloud Sandboxes. It costs money, so every test is `#[ignore]`d **and**
//! skipped (saying why) unless `SBXM_REAL_CLOUD=1` and `SBXM_REAL_BASE_DIR` are set. Run with:
//! `SBXM_REAL_CLOUD=1 SBXM_REAL_BASE_DIR=<existing dir, not on C: (decision 56)> cargo test --test
//! real_sbx_cloud -- --ignored`
//! Needs `sbx` 0.55.2 or later logged in to the cloud (an account in deny-all), sbxm's buildx
//! builder (`sbxm doctor` makes it), with the `anthropic` OAuth login stored
//! there (`sbx secret set anthropic --oauth --cloud`). Every sandbox is on the small shape (2 CPUs,
//! 4 GiB).
//!
//! Decision 267's captures: [`cloud_walk_against_real_sbx`] writes any removal answer that says
//! "temporarily unavailable" to `src/backend/fixtures/sbx-cloud-rm-unavailable.txt`, which replaces
//! slice 3's S14-worded text (the `unavailable()` helpers in `tests/main/task_lifetime.rs`,
//! `tests/main/task_cloud.rs` and the `UNAVAILABLE` constants of `tests/main/task_cloud_rm.rs` and
//! `tests/main/task_cloud_finish.rs`); [`capture_not_logged_in`], run by hand after `sbx logout`
//! with `SBXM_REAL_CLOUD_LOGGED_OUT=1`, writes `src/backend/fixtures/sbx-cloud-not-logged-in.txt`,
//! which replaces slice 2's made-up `src/backend/fixtures/sbx-cloud-ls-not-logged-in-made-up.txt`.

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
