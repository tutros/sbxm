//! `lathe`'s own `config.toml` (issue 812, decision 387): the settings only the factory uses, and
//! the folder they are in. sbxm's `config.toml` keeps the rest and refuses these by name.
//!
//! The library never looks the folder up by itself: the binary's entry points do, with
//! [`config_dir`], and pass it down, as [`Dirs`].

use std::ffi::OsStr;
use std::io::Write as _;
use std::ops::Deref;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::config;
use crate::slot::Provider;

/// The variable naming lathe's config folder.
pub const DIR_ENV: &str = "LATHE_CONFIG_DIR";

/// Lathe's folder: `LATHE_CONFIG_DIR` if set, else `~/.config/lathe`, from the two variables'
/// values. `SBXM_CONFIG_DIR` set without it is refused, so a test setup never mixes with the real
/// settings.
pub fn choose_dir(
    lathe: Option<&OsStr>,
    sbxm: Option<&OsStr>,
    home: impl FnOnce() -> Result<PathBuf>,
) -> Result<PathBuf> {
    match (lathe, sbxm) {
        (Some(dir), _) => Ok(PathBuf::from(dir)),
        (None, Some(_)) => bail!(
            "SBXM_CONFIG_DIR is set but {DIR_ENV} isn't; set {DIR_ENV} to the folder of lathe's \
             config.toml"
        ),
        (None, None) => Ok(home()?.join(".config").join("lathe")),
    }
}

/// [`choose_dir`] of this process's environment. For the binary's entry points only.
pub fn config_dir() -> Result<PathBuf> {
    choose_dir(
        std::env::var_os(DIR_ENV).as_deref(),
        std::env::var_os("SBXM_CONFIG_DIR").as_deref(),
        config::home_dir,
    )
}

/// The two config folders a `lathe` command works with. It reads as sbxm's folder (`&Path`), which
/// is what almost everything below needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dirs {
    /// The folder of sbxm's `config.toml`.
    pub sbxm: PathBuf,
    /// The folder of lathe's `config.toml`.
    pub lathe: PathBuf,
}

impl Dirs {
    /// Lathe's settings as they are on disk now.
    pub fn settings(&self) -> Result<Settings> {
        Settings::load(&self.lathe)
    }
}

impl Deref for Dirs {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.sbxm
    }
}

/// Which free slot the loop fills first with the next issue (issue 648); only read while
/// `cloud_slots` is set.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Placement {
    /// The first free slot, local first, takes the first issue in the queue's order (decision
    /// 317(4)).
    LocalFirst,
    /// A free cloud slot takes the largest issue that may run there, a free local slot the
    /// first in the queue's order (decision 326).
    #[default]
    CloudFirst,
}

impl Placement {
    pub fn as_str(self) -> &'static str {
        match self {
            Placement::LocalFirst => "local-first",
            Placement::CloudFirst => "cloud-first",
        }
    }
}

/// `[review_slots]` (issue 757): one count per provider, read as given so a 0 or a negative
/// number can be refused naming its key ([`Settings::load`]).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ReviewSlots {
    pub openai: i64,
    pub google: i64,
    pub anthropic: i64,
}

impl ReviewSlots {
    /// The count for `provider`; at least 1, as [`Settings::load`] refuses less.
    pub fn get(&self, provider: Provider) -> u32 {
        let count = match provider {
            Provider::OpenAi => self.openai,
            Provider::Google => self.google,
            Provider::Anthropic => self.anthropic,
        };
        // Only a value built by hand can be out of range, and gets one.
        u32::try_from(count).ok().filter(|&n| n > 0).unwrap_or(1)
    }
}

impl Default for ReviewSlots {
    fn default() -> Self {
        ReviewSlots {
            openai: 1,
            google: 1,
            anthropic: 3,
        }
    }
}

/// `[notify]`: the loop's toasts (issue 530, decision 311).
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Notify {
    /// `toasts = false` turns the loop's toasts off on this machine; on when unset.
    pub toasts: bool,
}

impl Default for Notify {
    fn default() -> Self {
        Self { toasts: true }
    }
}

/// Lathe's `config.toml`. Every key is optional; unknown keys are errors.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Settings {
    /// The folder of the spec files a queued `spec` job names by file name (issue 524); unset
    /// refuses every spec job.
    pub specs_dir: Option<PathBuf>,
    /// How many commands that create a cloud sandbox may run on this machine at once (decisions
    /// 304 and 317); unset means no limit.
    pub cloud_slots: Option<u32>,
    /// Where the loop starts its next issue while `cloud_slots` is set (issue 648).
    pub placement: Placement,
    /// How many reviews per provider may run on this machine at once (issue 757).
    pub review_slots: ReviewSlots,
    pub notify: Notify,
    /// The file this was loaded from, for messages that name it.
    #[serde(skip)]
    pub path: PathBuf,
}

impl Settings {
    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join("config.toml");
        if !path.exists() {
            bail!(
                "no config at {}; run `lathe config init` first",
                path.display()
            );
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        let mut settings: Self =
            toml::from_str(&text).with_context(|| format!("invalid config {}", path.display()))?;
        if settings.cloud_slots == Some(0) {
            bail!(
                "cloud_slots = 0 in {} leaves no command a cloud sandbox; set 1 or more, or \
                 delete the line for no limit",
                path.display()
            );
        }
        let review = &settings.review_slots;
        for (key, count) in [
            ("openai", review.openai),
            ("google", review.google),
            ("anthropic", review.anthropic),
        ] {
            if !(1..=i64::from(u32::MAX)).contains(&count) {
                bail!(
                    "{key} = {count} in [review_slots] of {} is out of range; set a number from 1 \
                     to {}, or delete the line for the default",
                    path.display(),
                    u32::MAX
                );
            }
        }
        settings.path = path;
        Ok(settings)
    }
}

/// What `lathe config init` writes: every key, commented out, with its default and one line of
/// explanation.
const STARTER: &str = r#"# lathe's settings. Every key is optional; sbxm's own settings are in its config.toml.

# The folder of the spec files a queued spec job names; unset (the default) refuses every spec job.
#specs_dir = "/path/to/specs"

# How many commands that create a cloud sandbox run at once; unset (the default) means no limit, and the loop runs no issue in the cloud by its label.
#cloud_slots = 2

# Which free slot the loop fills first while cloud_slots is set: "cloud-first" (the default) or "local-first".
#placement = "cloud-first"

# How many reviews per provider run at once, 1 or more (defaults: openai 1, google 1, anthropic 3).
#[review_slots]
#openai = 1
#google = 1
#anthropic = 3

# The loop's toasts; true is the default.
#[notify]
#toasts = true
"#;

/// Writes the starter file in `dir`, creating the folder, and returns its path. Never overwrites.
pub fn init(dir: &Path) -> Result<PathBuf> {
    let path = dir.join("config.toml");
    std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let mut file = match std::fs::File::create_new(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            bail!("{} already exists; not overwriting it", path.display())
        }
        Err(e) => return Err(e).with_context(|| format!("cannot write {}", path.display())),
    };
    file.write_all(STARTER.as_bytes())
        .with_context(|| format!("cannot write {}", path.display()))?;
    Ok(path)
}
