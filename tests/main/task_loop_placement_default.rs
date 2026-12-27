//! Issue 735: `[resources] placement` defaults to `cloud-first` (decision 326, adopted at the
//! 2026-11-21 retro); `local-first` stays as the off switch, and with `cloud_slots` unset the
//! setting isn't read.

use sbxm::config::{GlobalConfig, Placement};

use crate::common::Env;

#[test]
fn task_loop_placement_default_unset_reads_as_cloud_first() {
    let env = Env::new();
    let config = GlobalConfig::load(&env.config_dir()).unwrap();
    assert_eq!(config.resources.placement, Placement::CloudFirst);
}
