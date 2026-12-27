//! Issue 812 (decision 378 (1)): the settings only the factory uses moved to lathe's
//! `config.toml`, and sbxm refuses each of them by name, saying where it goes now.

use sbxm::config::GlobalConfig;
use tempfile::TempDir;

/// The refusal of a `config.toml` of `top` lines and `resources` lines in `[resources]`, with the
/// path of that file.
fn refusal(top: &str, resources: &str) -> (String, String) {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("config.toml");
    std::fs::write(
        &path,
        format!(
            "base_dir = \"base\"\n{top}\n[resources]\ncpus = 4\nmemory = \"8g\"\n{resources}\n"
        ),
    )
    .unwrap();
    let err = format!("{:#}", GlobalConfig::load(tmp.path()).unwrap_err());
    (err, path.display().to_string())
}

/// `err` names sbxm's file, lathe's file both ways, and `old -> new` for each of `keys`.
fn assert_moved(err: &str, path: &str, keys: &[(&str, &str)]) {
    assert!(err.contains(path), "{err}");
    assert!(err.contains("~/.config/lathe/config.toml"), "{err}");
    assert!(err.contains("config.toml in LATHE_CONFIG_DIR"), "{err}");
    for (old, new) in keys {
        assert!(err.contains(&format!("{old} -> {new}")), "{old}: {err}");
    }
}

#[test]
fn specs_dir_is_refused() {
    for value in ["\"specs\"", "7", "\"\""] {
        let (err, path) = refusal(&format!("specs_dir = {value}"), "");
        assert_moved(&err, &path, &[("specs_dir", "specs_dir")]);
    }
}

#[test]
fn notify_is_refused() {
    for top in [
        "[notify]\ntoasts = false",
        "[notify]",
        "notify = true",
        "[notify]\nsound = 1",
    ] {
        let (err, path) = refusal(top, "");
        assert_moved(&err, &path, &[("[notify]", "[notify]")]);
    }
}

#[test]
fn cloud_slots_is_refused_whatever_its_value() {
    for value in ["2", "1", "0", "-1", "\"many\""] {
        let (err, path) = refusal("", &format!("cloud_slots = {value}"));
        assert_moved(&err, &path, &[("[resources] cloud_slots", "cloud_slots")]);
    }
}

#[test]
fn placement_is_refused_whatever_its_value() {
    for value in ["\"cloud-first\"", "\"local-first\"", "\"elsewhere\"", "1"] {
        let (err, path) = refusal("", &format!("placement = {value}"));
        assert_moved(&err, &path, &[("[resources] placement", "placement")]);
    }
}

#[test]
fn review_slots_is_refused_whatever_its_value() {
    for resources in [
        "[resources.review_slots]\nopenai = 2",
        "[resources.review_slots]\nopenai = 0",
        "[resources.review_slots]\nmistral = 1",
        "review_slots = 3",
    ] {
        let (err, path) = refusal("", resources);
        assert_moved(
            &err,
            &path,
            &[("[resources.review_slots]", "[review_slots]")],
        );
    }
}

/// The user edits once: every moved key is in the one message.
#[test]
fn all_five_are_found_in_one_message() {
    let (err, path) = refusal(
        "specs_dir = \"specs\"\n[notify]\ntoasts = false",
        "cloud_slots = 2\nplacement = \"local-first\"\n[resources.review_slots]\nopenai = 2",
    );

    assert_moved(
        &err,
        &path,
        &[
            ("specs_dir", "specs_dir"),
            ("[notify]", "[notify]"),
            ("[resources] cloud_slots", "cloud_slots"),
            ("[resources] placement", "placement"),
            ("[resources.review_slots]", "[review_slots]"),
        ],
    );
}

#[test]
fn any_other_unknown_key_gives_the_unknown_key_error() {
    for (top, resources) in [("colud_slots = 1", ""), ("", "slots = 1")] {
        let (err, _) = refusal(top, resources);
        assert!(err.contains("unknown field"), "{err}");
        assert!(!err.contains("lathe"), "{err}");
    }
}

/// `sandbox_slots` did not move.
#[test]
fn sandbox_slots_stays() {
    let tmp = TempDir::new().unwrap();
    std::fs::write(
        tmp.path().join("config.toml"),
        "base_dir = \"base\"\n[resources]\ncpus = 4\nmemory = \"8g\"\nsandbox_slots = 2\n",
    )
    .unwrap();

    let config = GlobalConfig::load(tmp.path()).unwrap();

    assert_eq!(config.resources.sandbox_slots, Some(2));
}

/// `[resources]` could be written as an array, in the order of the fields it had: cpus, memory,
/// sandbox_slots, cloud_slots, placement, review_slots. The last three moved, so an array that
/// reaches them is refused like the keys are, never loaded without them.
#[test]
fn a_resources_array_that_reaches_the_moved_entries_is_refused() {
    let moved = [
        ("[resources] cloud_slots", "cloud_slots"),
        ("[resources] placement", "placement"),
        ("[resources.review_slots]", "[review_slots]"),
    ];
    let entries = [
        "4",
        "\"8g\"",
        "1",
        "2",
        "\"local-first\"",
        "{ openai = 4, google = 5, anthropic = 6 }",
    ];
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("config.toml");
    for length in 3..=6 {
        let array = entries[..length].join(", ");
        std::fs::write(
            &path,
            format!("base_dir = \"base\"\nresources = [{array}]\n"),
        )
        .unwrap();

        let loaded = GlobalConfig::load(tmp.path());

        if length == 3 {
            assert_eq!(loaded.unwrap().resources.sandbox_slots, Some(1));
            continue;
        }
        let err = format!("{:#}", loaded.unwrap_err());
        let (present, absent) = moved.split_at(length - 3);
        assert_moved(&err, &path.display().to_string(), present);
        for (old, _) in absent {
            assert!(!err.contains(old), "{length}: {err}");
        }
    }
}
