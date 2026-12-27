// The command: `sbxm task ready-check --issue N --judge [--write-files [--yes]]`.

use sbxm::config::Profile;
use std::path::Path;

#[test]
fn ready_judge_the_repos_ready_check_profile_reaches_only_the_model_provider() {
    let profiles = Path::new(env!("CARGO_MANIFEST_DIR")).join("profiles");
    let profile = Profile::load(&profiles, "ready-check").unwrap();

    assert!(
        profile.network.allow.is_empty(),
        "{:?}",
        profile.network.allow
    );
    assert_eq!(profile.secrets.services, ["anthropic"]);
    assert!(profile.setup.install.is_empty());
    assert!(profile.template.is_none());
}
