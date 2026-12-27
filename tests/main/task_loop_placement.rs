//! Issue 648: `[resources] placement = "cloud-first"` sends the largest queued
//! issue to a free cloud slot and the first in the queue's order to a free local slot.

use crate::common;

// --- the setting ---

mod setting {
    use sbxm::config::{GlobalConfig, Placement};

    use super::common::Env;
    use super::set_placement;

    #[test]
    fn both_values_are_read() {
        for (text, placement) in [
            ("local-first", Placement::LocalFirst),
            ("cloud-first", Placement::CloudFirst),
        ] {
            let env = Env::new();
            set_placement(&env, text);
            let config = GlobalConfig::load(&env.config_dir()).unwrap();
            assert_eq!(config.resources.placement, placement);
        }
    }

    #[test]
    fn an_unknown_value_is_refused_naming_the_two_values() {
        let env = Env::new();
        set_placement(&env, "fastest");
        let err = format!("{:#}", GlobalConfig::load(&env.config_dir()).unwrap_err());
        assert!(err.contains("fastest"), "{err}");
        assert!(err.contains("local-first"), "{err}");
        assert!(err.contains("cloud-first"), "{err}");
        assert!(err.contains("config.toml"), "{err}");
    }

    #[test]
    fn the_setting_is_not_part_of_a_sandbox_config_hash() {
        let env = Env::new();
        let before = GlobalConfig::load(&env.config_dir()).unwrap();
        set_placement(&env, "local-first");
        let after = GlobalConfig::load(&env.config_dir()).unwrap();
        assert_ne!(before.resources.placement, after.resources.placement);
        for harness in [
            sbxm::harness::Harness::Claude,
            sbxm::harness::Harness::Codex,
        ] {
            assert_eq!(
                before
                    .current_hash("demo", "default", harness, false)
                    .unwrap(),
                after
                    .current_hash("demo", "default", harness, false)
                    .unwrap()
            );
        }
    }
}

use common::cloud_slot::set_placement;
