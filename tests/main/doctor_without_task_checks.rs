//! Issue 808: `sbxm doctor` no longer reads the repo's `sbxm-task.toml`, so a gate naming `/tmp`
//! in a cloud repo warns in `lathe doctor` only.

use assert_cmd::Command;

use crate::common::Env;

#[test]
fn doctor_says_nothing_about_a_cloud_repos_tmp_gate() {
    let env = Env::new();
    let repo = env.tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(
        repo.join("sbxm-task.toml"),
        "[sandbox]\nprofile = \"default\"\nlocation = \"cloud\"\n\n\
         [gates]\nsandbox = [\"cd /tmp\"]\n",
    )
    .unwrap();
    // No `sbx` or `docker` to find: the report has failures, and nothing outside is touched.
    let empty = env.tmp.path().join("empty-path");
    std::fs::create_dir_all(&empty).unwrap();

    let output = Command::cargo_bin("sbxm")
        .unwrap()
        .arg("doctor")
        .current_dir(&repo)
        .env("SBXM_CONFIG_DIR", env.config_dir())
        .env("PATH", &empty)
        .output()
        .unwrap();

    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("sbx"), "the report ran: {text}");
    assert!(!text.contains("uses /tmp"), "{text}");
}
