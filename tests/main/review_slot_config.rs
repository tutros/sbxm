//! `[resources.review_slots]` in `config.toml` (issue 757): how many reviews per provider may run
//! on this machine at once. Unset keys keep the defaults 1 / 1 / 3.

use crate::common;

use common::Env;
use sbxm::config::GlobalConfig;
use sbxm::slot::Provider;

fn with_text(env: &Env, text: &str) {
    let path = env.config_dir().join("config.toml");
    let before = std::fs::read_to_string(&path).unwrap();
    // `Env` writes `[resources]` last, so a sub-table lands under it.
    std::fs::write(&path, format!("{before}{text}\n")).unwrap();
}

fn counts(config: &GlobalConfig) -> [u32; 3] {
    [Provider::OpenAi, Provider::Google, Provider::Anthropic].map(|p| config.review_slots(p))
}

fn error_of(env: &Env) -> String {
    format!("{:#}", GlobalConfig::load(&env.config_dir()).unwrap_err())
}

#[test]
fn an_unset_table_means_one_one_and_three() {
    let env = Env::new();
    let config = GlobalConfig::load(&env.config_dir()).unwrap();
    assert_eq!(counts(&config), [1, 1, 3]);
}

#[test]
fn one_key_set_leaves_the_other_two_at_their_defaults() {
    let env = Env::new();
    with_text(&env, "[resources.review_slots]\nopenai = 2");
    let config = GlobalConfig::load(&env.config_dir()).unwrap();
    assert_eq!(counts(&config), [2, 1, 3]);
}

#[test]
fn all_three_keys_are_read() {
    let env = Env::new();
    with_text(
        &env,
        "[resources.review_slots]\nopenai = 4\ngoogle = 5\nanthropic = 6",
    );
    let config = GlobalConfig::load(&env.config_dir()).unwrap();
    assert_eq!(counts(&config), [4, 5, 6]);
}

#[test]
fn zero_is_refused_naming_the_key() {
    let env = Env::new();
    with_text(&env, "[resources.review_slots]\nopenai = 0");
    let err = error_of(&env);
    assert!(err.contains("openai = 0"), "{err}");
    assert!(err.contains("review_slots"), "{err}");
    assert!(err.contains("config.toml"), "{err}");
}

#[test]
fn a_negative_number_is_refused_naming_the_key() {
    let env = Env::new();
    with_text(&env, "[resources.review_slots]\ngoogle = -1");
    let err = error_of(&env);
    assert!(err.contains("google = -1"), "{err}");
}

#[test]
fn an_unknown_provider_is_refused_naming_the_key() {
    let env = Env::new();
    with_text(&env, "[resources.review_slots]\nmistral = 2");
    let err = error_of(&env);
    assert!(err.contains("mistral"), "{err}");
}

#[test]
fn the_setting_is_not_part_of_a_sandbox_config_hash() {
    let env = Env::new();
    let before = GlobalConfig::load(&env.config_dir()).unwrap();
    with_text(&env, "[resources.review_slots]\nopenai = 2");
    let after = GlobalConfig::load(&env.config_dir()).unwrap();
    let hash = |c: &GlobalConfig| {
        c.current_hash("demo", "default", sbxm::harness::Harness::Codex, false)
            .unwrap()
    };
    assert_eq!(hash(&before), hash(&after));
}

#[test]
fn the_largest_count_is_read_and_one_over_is_refused_naming_the_key() {
    let env = Env::new();
    let max = sbxm::config::MAX_REVIEW_SLOTS;
    with_text(&env, &format!("[resources.review_slots]\nopenai = {max}"));
    let config = GlobalConfig::load(&env.config_dir()).unwrap();
    assert_eq!(
        config.review_slots(Provider::OpenAi),
        u32::try_from(max).unwrap()
    );

    let env = Env::new();
    with_text(
        &env,
        &format!("[resources.review_slots]\nanthropic = {}", max + 1),
    );
    let err = error_of(&env);
    assert!(err.contains(&format!("anthropic = {}", max + 1)), "{err}");
    assert!(err.contains(&format!("1 to {max}")), "{err}");
}

#[test]
fn a_count_beyond_u32_is_refused_not_saturated() {
    let env = Env::new();
    with_text(&env, "[resources.review_slots]\nopenai = 4294967296");
    let err = error_of(&env);
    assert!(err.contains("openai = 4294967296"), "{err}");
}
