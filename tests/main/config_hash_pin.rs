//! Issue 812: moving lathe's settings out of sbxm's config must not change any sandbox's config
//! hash, since a changed hash asks for `--rebuild`. The literals were taken before that change.
//! The hash covers sbxm's version, so a version bump is expected to change them.

use sbxm::config::{Profile, Resources, config_hash, template_config_hash};
use sbxm::harness::Harness;
use tempfile::TempDir;

/// A fixed profile and `[resources]`, both read from TOML so this test builds whatever fields the
/// types have.
fn fixed() -> (Profile, Resources) {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join("pinned");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("profile.toml"),
        "description = \"pinned\"\n\
         [network]\nallow = [\"github.com\"]\ndeny = [\"example.com\"]\n\
         [env]\nA = \"1\"\n\
         [secrets]\nservices = [\"github\"]\n\
         [[setup.install]]\ncommand = \"echo hi\"\n\
         [template]\nallow = [\"crates.io\"]\n",
    )
    .unwrap();
    let profile = Profile::load(tmp.path(), "pinned").unwrap();
    let resources: Resources = toml::from_str("cpus = 4\nmemory = \"8g\"\n").unwrap();
    (profile, resources)
}

#[test]
fn config_hash_of_a_fixed_config_is_pinned() {
    let (profile, resources) = fixed();

    assert_eq!(
        config_hash("pinned", &profile, &resources, Harness::Claude),
        "f31d2e8a754076f82fa79a65df2556efab58721c52ba38694be048ab3ec56ad6"
    );
}

#[test]
fn template_config_hash_of_a_fixed_config_is_pinned() {
    let (profile, resources) = fixed();

    assert_eq!(
        template_config_hash("pinned", &profile, &resources, Harness::Claude),
        "45f61154135ad456542932077f8e18ca011388a97379145a32658d7e3669c307"
    );
}
