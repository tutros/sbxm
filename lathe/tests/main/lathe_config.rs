//! Issue 812: `lathe`'s own `config.toml`, the choice of its folder, and `lathe config init`.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use lathe::settings::{Dirs, Placement, Settings, choose_dir};
use sbxm::slot::Provider;
use tempfile::TempDir;

use crate::common::{lathe_command, text};

fn home() -> anyhow::Result<PathBuf> {
    Ok(Path::new("the-home").to_owned())
}

fn no_home() -> anyhow::Result<PathBuf> {
    anyhow::bail!("the home folder must not be asked for")
}

fn choose(lathe: Option<&str>, sbxm: Option<&str>) -> anyhow::Result<PathBuf> {
    choose_dir(lathe.map(OsStr::new), sbxm.map(OsStr::new), no_home)
}

#[test]
fn the_folder_is_the_variable_when_set() {
    for sbxm in [None, Some("s")] {
        for value in ["/abs/lathe", "rel/lathe", "no-such-folder", ""] {
            assert_eq!(choose(Some(value), sbxm).unwrap(), Path::new(value));
        }
    }
}

#[test]
fn with_neither_variable_the_folder_is_under_the_home() {
    assert_eq!(
        choose_dir(None, None, home).unwrap(),
        Path::new("the-home").join(".config").join("lathe")
    );
}

#[test]
fn only_sbxms_variable_is_refused_naming_lathes() {
    for sbxm in ["s", ""] {
        let err = choose(None, Some(sbxm)).unwrap_err().to_string();
        assert!(err.contains("LATHE_CONFIG_DIR"), "{err}");
        assert!(err.contains("SBXM_CONFIG_DIR"), "{err}");
    }
}

fn load(contents: &str) -> anyhow::Result<Settings> {
    let tmp = TempDir::new().unwrap();
    std::fs::write(tmp.path().join("config.toml"), contents).unwrap();
    Settings::load(tmp.path())
}

fn refusal(contents: &str) -> String {
    format!("{:#}", load(contents).unwrap_err())
}

#[test]
fn a_missing_file_or_folder_names_the_path_and_config_init() {
    let tmp = TempDir::new().unwrap();
    for dir in [tmp.path().to_owned(), tmp.path().join("no-such-folder")] {
        let err = Settings::load(&dir).unwrap_err().to_string();
        let path = dir.join("config.toml");
        assert!(err.contains(&path.display().to_string()), "{err}");
        assert!(err.contains("`lathe config init`"), "{err}");
    }
}

#[test]
fn an_empty_or_comment_only_file_gives_the_defaults() {
    for contents in ["", "# nothing here\n", "\n\n"] {
        let settings = load(contents).unwrap();
        assert_eq!(settings.specs_dir, None);
        assert_eq!(settings.cloud_slots, None);
        assert_eq!(settings.placement, Placement::CloudFirst);
        assert_eq!(
            Provider::ALL.map(|p| settings.review_slots.get(p)),
            [1, 1, 3]
        );
        assert!(settings.notify.toasts);
    }
}

#[test]
fn every_key_is_read_from_the_file() {
    let settings = load(
        "specs_dir = \"specs\"\ncloud_slots = 1\nplacement = \"local-first\"\n\
         [review_slots]\nopenai = 2\ngoogle = 4294967295\nanthropic = 1\n\
         [notify]\ntoasts = false\n",
    )
    .unwrap();

    assert_eq!(settings.specs_dir.as_deref(), Some(Path::new("specs")));
    assert_eq!(settings.cloud_slots, Some(1));
    assert_eq!(settings.placement, Placement::LocalFirst);
    assert_eq!(
        Provider::ALL.map(|p| settings.review_slots.get(p)),
        [2, u32::MAX, 1]
    );
    assert!(!settings.notify.toasts);
}

#[test]
fn one_review_slot_key_leaves_the_others_at_their_defaults() {
    let settings = load("[review_slots]\nopenai = 2\n").unwrap();
    assert_eq!(
        Provider::ALL.map(|p| settings.review_slots.get(p)),
        [2, 1, 3]
    );
}

#[test]
fn each_provider_keeps_both_ends_of_the_review_slot_range() {
    for (key, provider) in [
        ("openai", Provider::OpenAi),
        ("google", Provider::Google),
        ("anthropic", Provider::Anthropic),
    ] {
        for count in [1, u32::MAX] {
            let settings = load(&format!("[review_slots]\n{key} = {count}\n")).unwrap();
            assert_eq!(settings.review_slots.get(provider), count, "{key}");
        }
    }
}

#[test]
fn an_unknown_placement_is_refused_naming_the_two_values() {
    let err = refusal("placement = \"fastest\"\n");
    for word in ["fastest", "local-first", "cloud-first", "config.toml"] {
        assert!(err.contains(word), "{word}: {err}");
    }
}

#[test]
fn zero_cloud_slots_is_refused_naming_the_file_and_the_flat_key() {
    let err = refusal("cloud_slots = 0\n");
    assert!(err.contains("cloud_slots = 0 in "), "{err}");
    assert!(err.contains("config.toml"), "{err}");
    assert!(!err.contains("[resources]"), "{err}");
}

#[test]
fn a_review_slot_out_of_range_is_refused_naming_it() {
    for key in ["openai", "google", "anthropic"] {
        for count in ["0", "4294967296", "-1"] {
            let err = refusal(&format!("[review_slots]\n{key} = {count}\n"));
            assert!(
                err.contains(&format!("{key} = {count} in [review_slots] of ")),
                "{err}"
            );
        }
    }
}

#[test]
fn invalid_toml_unknown_keys_and_old_sections_are_errors() {
    for (contents, word) in [
        ("cloud_slots = ", "invalid config"),
        ("colud_slots = 1\n", "colud_slots"),
        ("base_dir = \"x\"\n", "base_dir"),
        ("[resources]\ncloud_slots = 1\n", "resources"),
        ("[review_slots]\nmistral = 1\n", "mistral"),
        ("[notify]\nsound = true\n", "sound"),
        ("cloud_slots = -1\n", "cloud_slots"),
    ] {
        let err = refusal(contents);
        assert!(err.contains(word), "{contents:?}: {err}");
        assert!(err.contains("config.toml"), "{contents:?}: {err}");
    }
}

#[test]
fn dirs_read_the_settings_from_lathes_folder_not_sbxms() {
    let tmp = TempDir::new().unwrap();
    let dirs = Dirs {
        sbxm: tmp.path().join("sbxm"),
        lathe: tmp.path().join("lathe"),
    };
    std::fs::create_dir_all(&dirs.lathe).unwrap();
    std::fs::write(dirs.lathe.join("config.toml"), "cloud_slots = 7\n").unwrap();

    assert_eq!(dirs.settings().unwrap().cloud_slots, Some(7));
    assert_eq!(&*dirs, dirs.sbxm.as_path());
}

/// `lathe config init` with lathe's folder at `dir`, and no sbxm config anywhere.
fn config_init(dir: &Path) -> assert_cmd::Command {
    let mut command = lathe_command();
    command
        .env("LATHE_CONFIG_DIR", dir)
        .env_remove("SBXM_CONFIG_DIR")
        .args(["config", "init"]);
    command
}

#[test]
fn config_init_writes_a_file_that_loads_as_written_and_with_every_key() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join("new").join("lathe");
    let path = dir.join("config.toml");

    let output = config_init(&dir).assert().success().get_output().clone();

    assert_eq!(text(&output.stdout), format!("Wrote {}\n", path.display()));
    let written = std::fs::read_to_string(&path).unwrap();
    let as_written = load(&written).unwrap();
    assert_eq!(as_written.cloud_slots, None);
    assert_eq!(as_written.specs_dir, None);
    // A setting is commented out as `#key`, an explanation as `# text`.
    let all: String = written
        .lines()
        .map(|line| match line.strip_prefix('#') {
            Some(rest) if !rest.is_empty() && !rest.starts_with(' ') => rest,
            _ => line,
        })
        .map(|line| format!("{line}\n"))
        .collect();
    for line in [
        "specs_dir = ",
        "cloud_slots = ",
        "placement = ",
        "[review_slots]",
        "openai = ",
        "google = ",
        "anthropic = ",
        "[notify]",
        "toasts = ",
    ] {
        assert!(all.lines().any(|l| l.starts_with(line)), "{line}: {all}");
    }
    let every = load(&all).unwrap();
    assert!(every.specs_dir.is_some());
    assert!(every.cloud_slots.is_some());
}

#[test]
fn config_init_refuses_to_overwrite() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("config.toml");
    std::fs::write(&path, "cloud_slots = 3\n").unwrap();

    let output = config_init(tmp.path())
        .assert()
        .failure()
        .get_output()
        .clone();

    let err = text(&output.stderr);
    assert!(err.contains("already exists"), "{err}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "cloud_slots = 3\n");
}

#[test]
fn config_init_with_only_sbxms_variable_is_refused_and_writes_nothing() {
    let tmp = TempDir::new().unwrap();

    let output = lathe_command()
        .env("SBXM_CONFIG_DIR", tmp.path())
        .env_remove("LATHE_CONFIG_DIR")
        .args(["config", "init"])
        .assert()
        .failure()
        .get_output()
        .clone();

    let err = text(&output.stderr);
    assert!(err.contains("LATHE_CONFIG_DIR"), "{err}");
    assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
}
