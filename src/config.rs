use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::de::{IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};

use crate::backend::SkillsStore;
use crate::harness::Harness;

/// `SBXM_CONFIG_DIR` if set, otherwise `~/.config/sbxm` on every platform.
pub fn config_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("SBXM_CONFIG_DIR") {
        return Ok(PathBuf::from(dir));
    }
    Ok(home_dir()?.join(".config").join("sbxm"))
}

pub fn home_dir() -> Result<PathBuf> {
    dirs::home_dir().context("cannot determine the home directory")
}

/// The global `config.toml`. Unknown keys are errors, as in profiles, so a
/// typo never silently falls back to a default (decisions 51, 77).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GlobalConfig {
    pub base_dir: PathBuf,
    /// Defaults to `<config_dir>/profiles`; see [`GlobalConfig::profiles_dir`].
    #[serde(default)]
    profiles_dir: Option<PathBuf>,
    #[serde(default = "default_profile_name")]
    pub default_profile: String,
    /// Written by `config init` before decision 362 (6) and no longer read: the floor is
    /// [`crate::backend::SBX_MIN`]. Still parsed so an old config loads; `doctor` warns about it.
    #[serde(default)]
    pub min_sbx_version: Option<toml::Value>,
    pub resources: Resources,
    /// `min_free_disk` as written; parsed into [`GlobalConfig::min_free_disk`] by
    /// [`GlobalConfig::load`] (decision 194).
    #[serde(default, rename = "min_free_disk")]
    min_free_disk_text: Option<String>,
    /// Bytes that must stay free on the drive of `sbx`'s sandbox state before a command creates
    /// a sandbox; `0` switches the check off. 10 GiB when unset.
    #[serde(skip)]
    pub min_free_disk: u64,
    /// Where `sbx` keeps its sandboxes, overriding the platform default (decision 194).
    #[serde(default)]
    pub sandbox_state_dir: Option<PathBuf>,
    /// How an interactive Antigravity sandbox signs in (decision 281, issue 384). Account-level,
    /// so it's not in the config hash.
    #[serde(default)]
    pub antigravity_auth: AntigravityAuth,
    /// Written by `config init` before decision 76 but never read; refused
    /// by [`GlobalConfig::load`] rather than silently ignored.
    #[serde(default)]
    default_harness: Option<toml::Value>,
    /// The file this was loaded from, for messages that name it.
    #[serde(skip)]
    path: PathBuf,
}

/// `antigravity_auth`: how `agy` authenticates in an interactive sandbox (`new`/`open`). Headless
/// sandboxes (`run`, `task`) use the `google` secret in both modes (decision 281 (b)).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AntigravityAuth {
    /// The `google` secret, used as a Gemini API key (decision 137); required to create one.
    #[default]
    ApiKey,
    /// The user signs in inside the sandbox once; `agy` keeps and refreshes the token itself.
    Login,
}

fn default_profile_name() -> String {
    "default".into()
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resources {
    pub cpus: u32,
    pub memory: String,
    /// How many commands that create a local sandbox may run on this machine at once (decision
    /// 304); unset means no limit, 0 that this PC runs no local sandboxes (decision 353). Not per
    /// sandbox, so not part of any config hash.
    #[serde(default, skip_serializing)]
    pub sandbox_slots: Option<u32>,
}

impl GlobalConfig {
    pub fn load(config_dir: &Path) -> Result<Self> {
        let path = config_dir.join("config.toml");
        if !path.exists() {
            bail!(
                "no config at {}; run `sbxm config init` first",
                path.display()
            );
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        let names = toml::from_str::<Names>(&text);
        if let Ok(names) = &names {
            refuse_moved_keys(names, &path)?;
        }
        let invalid = || format!("invalid config {}", path.display());
        let mut config: Self = toml::from_str(&text).with_context(invalid)?;
        // Where the names weren't read, nothing was checked for moved settings: never loaded.
        names.with_context(invalid)?;
        if config.default_harness.is_some() {
            bail!(
                "default_harness in {} isn't an sbxm setting (use --harness; the default is \
                 claude); delete that line",
                path.display()
            );
        }
        config.min_free_disk = match &config.min_free_disk_text {
            None => crate::disk::DEFAULT_MIN_FREE,
            Some(text) => crate::disk::parse_size(text).map_err(|_| {
                anyhow::anyhow!(
                    "min_free_disk {text:?} in {} isn't a size; use a number with a unit, like \
                     \"10g\" (k, m, g or t), or \"0\" to switch the check off",
                    path.display()
                )
            })?,
        };
        config
            .profiles_dir
            .get_or_insert_with(|| config_dir.join("profiles"));
        config.path = path;
        Ok(config)
    }

    /// [`config_hash`] of `profile_name` merged with `project`'s
    /// `sandbox.toml`, as they are now on disk, or [`template_config_hash`]
    /// for a sandbox created from a template (decision 230).
    pub fn current_hash(
        &self,
        project: &str,
        profile_name: &str,
        harness: Harness,
        from_template: bool,
    ) -> Result<String> {
        let profile = Profile::load(self.profiles_dir(), profile_name)?
            .with_project(&crate::project::metadata_dir(&self.base_dir, project))?;
        let hash = if from_template {
            template_config_hash
        } else {
            config_hash
        };
        Ok(hash(profile_name, &profile, &self.resources, harness))
    }

    /// Whether this PC runs no local sandboxes: `sandbox_slots = 0` (decision 353).
    pub fn cloud_only(&self) -> bool {
        self.resources.sandbox_slots == Some(0)
    }

    /// The refusal of anything that needs a local sandbox on a [`Self::cloud_only`] PC.
    pub fn require_local(&self) -> Result<()> {
        if self.cloud_only() {
            bail!(
                "this PC runs no local sandboxes: sandbox_slots = 0 in {}",
                self.path.display()
            );
        }
        Ok(())
    }

    pub fn profiles_dir(&self) -> &Path {
        self.profiles_dir
            .as_deref()
            .expect("profiles_dir is set by GlobalConfig::load")
    }
}

/// The settings that moved to lathe's `config.toml` (issue 812, decision 378 (1)): the table
/// each was in (`None`: the top level), its key, how a message names it, and its place there.
const MOVED: [(Option<&str>, &str, &str, &str); 5] = [
    (None, "specs_dir", "specs_dir", "specs_dir"),
    (None, "notify", "[notify]", "[notify]"),
    (
        Some("resources"),
        "cloud_slots",
        "[resources] cloud_slots",
        "cloud_slots",
    ),
    (
        Some("resources"),
        "placement",
        "[resources] placement",
        "placement",
    ),
    (
        Some("resources"),
        "review_slots",
        "[resources.review_slots]",
        "[review_slots]",
    ),
];

/// The entries of a `resources` written as an array, in the order of the fields it had before
/// the moves.
const RESOURCES_ARRAY: [&str; 6] = [
    "cpus",
    "memory",
    "sandbox_slots",
    "cloud_slots",
    "placement",
    "review_slots",
];

/// What a `config.toml` names, without its values, so that a value no reader takes (an integer
/// over `i64::MAX`) can't hide a name: the top level's keys, and what `resources` holds.
struct Names {
    top: Vec<String>,
    resources: Vec<String>,
}

impl<'de> Deserialize<'de> for Names {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct Top;

        impl<'de> Visitor<'de> for Top {
            type Value = Names;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a table")
            }

            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Names, A::Error> {
                let mut names = Names {
                    top: Vec::new(),
                    resources: Vec::new(),
                };
                while let Some(key) = map.next_key::<String>()? {
                    if key == "resources" {
                        names.resources = map.next_value::<ResourceNames>()?.0;
                    } else {
                        map.next_value::<IgnoredAny>()?;
                    }
                    names.top.push(key);
                }
                Ok(names)
            }
        }

        deserializer.deserialize_map(Top)
    }
}

/// The names `resources` gives: a table's keys, or those of the [`RESOURCES_ARRAY`] entries an
/// array is long enough to reach (an array loads too, ignoring what follows the fields there are
/// now). Any other type names nothing, and is the parser's to refuse.
struct ResourceNames(Vec<String>);

impl<'de> Deserialize<'de> for ResourceNames {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct Any;

        impl<'de> Visitor<'de> for Any {
            type Value = ResourceNames;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("any value")
            }

            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<ResourceNames, A::Error> {
                let mut keys = Vec::new();
                while let Some(key) = map.next_key::<String>()? {
                    map.next_value::<IgnoredAny>()?;
                    keys.push(key);
                }
                Ok(ResourceNames(keys))
            }

            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> std::result::Result<ResourceNames, A::Error> {
                let mut length = 0;
                while seq.next_element::<IgnoredAny>()?.is_some() {
                    length += 1;
                }
                let reached = RESOURCES_ARRAY.iter().take(length);
                Ok(ResourceNames(
                    reached.map(|name| (*name).to_owned()).collect(),
                ))
            }

            fn visit_bool<E>(self, _: bool) -> std::result::Result<ResourceNames, E> {
                Ok(ResourceNames(Vec::new()))
            }

            fn visit_i64<E>(self, _: i64) -> std::result::Result<ResourceNames, E> {
                Ok(ResourceNames(Vec::new()))
            }

            fn visit_u64<E>(self, _: u64) -> std::result::Result<ResourceNames, E> {
                Ok(ResourceNames(Vec::new()))
            }

            fn visit_f64<E>(self, _: f64) -> std::result::Result<ResourceNames, E> {
                Ok(ResourceNames(Vec::new()))
            }

            fn visit_str<E>(self, _: &str) -> std::result::Result<ResourceNames, E> {
                Ok(ResourceNames(Vec::new()))
            }
        }

        deserializer.deserialize_any(Any)
    }
}

/// Refuses every moved setting in one message, whatever its value, so the user edits once.
fn refuse_moved_keys(names: &Names, path: &Path) -> Result<()> {
    let found: Vec<String> = MOVED
        .iter()
        .filter(|(section, key, ..)| {
            // The only table a moved key was in is `resources`.
            let held = match section {
                Some(_) => &names.resources,
                None => &names.top,
            };
            held.iter().any(|name| name == key)
        })
        .map(|(_, _, old, new)| format!("{old} -> {new}"))
        .collect();
    if found.is_empty() {
        return Ok(());
    }
    bail!(
        "{} has settings that moved to lathe's config, ~/.config/lathe/config.toml (or \
         config.toml in LATHE_CONFIG_DIR): {}; move each there and delete it here",
        path.display(),
        found.join(", ")
    );
}

/// `<profiles_dir>/<name>/profile.toml`. Unknown keys are errors, so a typo
/// (or a section a later slice will support) is never silently ignored
/// (decision 11).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    /// Left out of the hash: it never reaches the sandbox (decision 55).
    #[serde(default, skip_serializing)]
    pub description: String,
    #[serde(default)]
    pub network: Network,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub secrets: Secrets,
    #[serde(default)]
    pub setup: Setup,
    #[serde(default, skip_serializing)]
    skills: Skills,
    /// `skills.store`, checked by [`Profile::load`]. Hashed instead of the raw
    /// value, so an unset store and `"readonly"` hash the same.
    #[serde(skip_deserializing)]
    pub skills_store: SkillsStore,
    #[serde(default, skip_serializing)]
    instructions: InstructionPaths,
    /// Contents of the `instructions.mandatory` file, read by
    /// [`Profile::load`]. Hashed instead of the path (decision 62).
    #[serde(skip_deserializing)]
    pub mandatory_instructions: Option<String>,
    /// Contents of the `instructions.reference` file, like
    /// `mandatory_instructions`.
    #[serde(skip_deserializing)]
    pub reference_instructions: Option<String>,
    #[serde(default, skip_serializing)]
    harness: HarnessPaths,
    /// Files under `harness.claude.home_files`, read by [`Profile::load`] and
    /// keyed by `/`-separated relative path. Hashed as path → SHA-256 of the
    /// contents (decision 63).
    #[serde(skip_deserializing, serialize_with = "serialize_file_hashes")]
    pub claude_home_files: BTreeMap<String, Vec<u8>>,
    /// The folder `claude_home_files` came from, for error messages.
    #[serde(skip)]
    claude_home_dir: Option<PathBuf>,
    /// The `harness.claude.managed_settings` JSON object, read by
    /// [`Profile::load`] and re-serialized compactly, so reformatting the file
    /// doesn't change the hash (decision 64).
    #[serde(skip_deserializing)]
    pub claude_managed_settings: Option<String>,
    #[serde(default, rename = "template", skip_serializing)]
    template_table: Option<TemplateTable>,
    /// `[template]`, checked by [`Profile::load`]: its presence opts the
    /// profile in to prebuilt templates (decision 202). Hashed by hand by
    /// [`HashInput`], per variant (decision 230).
    #[serde(skip)]
    pub template: Option<Template>,
}

/// The profile's opt-in to prebuilt templates (decision 202).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Template {
    /// Refuse a sandbox without a matching template instead of installing
    /// (decision 200).
    pub strict: bool,
    /// The runtime allow list of sandboxes created from the template.
    pub allow: Vec<String>,
}

/// `allow` is required, but checked by hand so the error says how to fix it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct TemplateTable {
    #[serde(default)]
    strict: bool,
    #[serde(default)]
    allow: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct HarnessPaths {
    #[serde(default)]
    claude: ClaudePaths,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClaudePaths {
    #[serde(default)]
    home_files: Option<PathBuf>,
    #[serde(default)]
    managed_settings: Option<PathBuf>,
}

fn serialize_file_hashes<S: serde::Serializer>(
    files: &BTreeMap<String, Vec<u8>>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    serializer.collect_map(files.iter().map(|(path, bytes)| (path, sha256_hex(bytes))))
}

/// Paths relative to the file that names them (decision 62).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct InstructionPaths {
    #[serde(default)]
    mandatory: Option<PathBuf>,
    #[serde(default)]
    reference: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Skills {
    #[serde(default)]
    store: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Network {
    #[serde(default)]
    pub allow: Vec<String>,
    #[serde(default)]
    pub deny: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Secrets {
    #[serde(default)]
    pub services: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setup {
    #[serde(default)]
    pub install: Vec<InstallStep>,
}

/// One `[[setup.install]]` step, run once at create (kit SPEC-v2).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallStep {
    pub command: String,
    /// `sbx` runs the step as root (`"0"`) when unset.
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
}

impl Profile {
    /// Merges `<metadata_dir>/sandbox.toml` over this profile, if the project
    /// has one (decision 57).
    pub fn with_project(mut self, metadata_dir: &Path) -> Result<Self> {
        let path = metadata_dir.join("sandbox.toml");
        if !path.is_file() {
            return Ok(self);
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        let project: Self = toml::from_str(&text)
            .with_context(|| format!("invalid project config {}", path.display()))?;
        project.check_env("project config", &path)?;
        if project.template_table.is_some() {
            bail!(
                "[template] in project config {} is not allowed: templates belong to the profile; \
                 move it to the profile or remove it",
                path.display()
            );
        }
        self.network.allow.extend(project.network.allow);
        self.network.deny.extend(project.network.deny);
        self.env.extend(project.env);
        self.secrets.services.extend(project.secrets.services);
        self.setup.install.extend(project.setup.install);
        if project.skills.store.is_some() {
            self.skills_store =
                parse_skills_store(project.skills.store.as_deref(), "project config", &path)?;
        }
        // Paths resolve in the project's own folder (decision 62).
        let mandatory = project.instructions.mandatory.as_deref();
        let reference = project.instructions.reference.as_deref();
        let read =
            |key, relative| read_instructions(key, relative, metadata_dir, "project config", &path);
        if let Some(text) = read("mandatory", mandatory)? {
            self.mandatory_instructions = Some(text);
        }
        if let Some(text) = read("reference", reference)? {
            self.reference_instructions = Some(text);
        }
        if let Some(relative) = project.harness.claude.home_files.as_deref() {
            let (dir, files) = read_home_files(relative, metadata_dir, "project config", &path)?;
            self.claude_home_dir = Some(dir);
            self.claude_home_files = files;
        }
        if let Some(relative) = project.harness.claude.managed_settings.as_deref() {
            self.claude_managed_settings = Some(read_managed_settings(
                relative,
                metadata_dir,
                "project config",
                &path,
            )?);
        }
        self.check_home_files()?;
        Ok(self)
    }

    pub fn load(profiles_dir: &Path, name: &str) -> Result<Self> {
        validate_profile_name(name)?;
        let path = profiles_dir.join(name).join("profile.toml");
        if !path.is_file() {
            bail!(
                "profile '{name}' not found at {}; create it or pick another with --profile",
                path.display()
            );
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        let mut profile: Self =
            toml::from_str(&text).with_context(|| format!("invalid profile {}", path.display()))?;
        let source = format!("profile '{name}'");
        profile.check_env(&source, &path)?;
        profile.skills_store = parse_skills_store(profile.skills.store.as_deref(), &source, &path)?;
        if let Some(table) = profile.template_table.take() {
            let Some(allow) = table.allow else {
                bail!(
                    "template.allow is missing in {source} ({}); list the hosts sandboxes from \
                     the template may reach, or set allow = [] for none",
                    path.display()
                );
            };
            profile.template = Some(Template {
                strict: table.strict,
                allow,
            });
        }
        let dir = profiles_dir.join(name);
        profile.mandatory_instructions = read_instructions(
            "mandatory",
            profile.instructions.mandatory.as_deref(),
            &dir,
            &source,
            &path,
        )?;
        profile.reference_instructions = read_instructions(
            "reference",
            profile.instructions.reference.as_deref(),
            &dir,
            &source,
            &path,
        )?;
        if let Some(relative) = profile.harness.claude.home_files.clone() {
            let (home, files) = read_home_files(&relative, &dir, &source, &path)?;
            profile.claude_home_dir = Some(home);
            profile.claude_home_files = files;
        }
        if let Some(relative) = profile.harness.claude.managed_settings.clone() {
            profile.claude_managed_settings =
                Some(read_managed_settings(&relative, &dir, &source, &path)?);
        }
        profile.check_home_files()?;
        Ok(profile)
    }

    /// Home files the Claude kit would replace, or that would replace the
    /// mandatory instructions, are errors: either way something is silently
    /// dropped (decisions 11, 61, 63).
    fn check_home_files(&self) -> Result<()> {
        let Some(dir) = &self.claude_home_dir else {
            return Ok(());
        };
        if self.claude_home_files.contains_key(".claude/settings.json") {
            bail!(
                ".claude/settings.json in harness.claude.home_files ({}) would be replaced by \
                 the Claude kit; remove it, and configure hooks through \
                 harness.claude.managed_settings instead",
                dir.display()
            );
        }
        if self.claude_home_files.contains_key(".claude/CLAUDE.md")
            && self.mandatory_instructions.is_some()
        {
            bail!(
                ".claude/CLAUDE.md in harness.claude.home_files ({}) would replace the \
                 instructions.mandatory file; remove one of them",
                dir.display()
            );
        }
        Ok(())
    }

    /// `sbx` rejects these too, but with messages that blame "the kit's author";
    /// sbxm points at the profile instead.
    fn check_env(&self, source: &str, path: &Path) -> Result<()> {
        for (key, value) in &self.env {
            let mut chars = key.chars();
            let valid = chars
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
            if !valid {
                bail!(
                    "invalid env name '{key}' in {source} ({}); use letters, digits and '_', \
                     not starting with a digit",
                    path.display()
                );
            }
            if key.starts_with("SBXM_") {
                bail!(
                    "env name '{key}' in {source} uses the reserved prefix SBXM_ \
                     (sbxm sets its own SBXM_ variables); rename it in {}",
                    path.display()
                );
            }
            if value.contains("${{") {
                bail!(
                    "env value for '{key}' in {source} contains '${{{{', which sbx reads as a \
                     kit expression; remove it from {}",
                    path.display()
                );
            }
        }
        for step in &self.setup.install {
            check_no_kit_expression("setup.install command", &step.command, source, path)?;
            for (key, value) in [
                ("setup.install description", &step.description),
                ("setup.install user", &step.user),
            ] {
                if let Some(value) = value {
                    check_no_kit_expression(key, value, source, path)?;
                }
            }
        }
        for (key, hosts) in [
            ("network.allow entry", &self.network.allow),
            ("network.deny entry", &self.network.deny),
        ] {
            for host in hosts {
                check_no_kit_expression(key, host, source, path)?;
            }
        }
        if let Some(hosts) = self.template_table.as_ref().and_then(|t| t.allow.as_ref()) {
            for host in hosts {
                check_no_kit_expression("template.allow entry", host, source, path)?;
            }
        }
        Ok(())
    }
}

/// SHA-256 (lowercase hex) over canonical JSON of everything that shapes the
/// sandbox: harness, profile name and the settings that reach that harness,
/// resources and sbxm's version (decisions 55, 69). Maps are `BTreeMap`s, so
/// the JSON is deterministic.
pub fn config_hash(
    profile_name: &str,
    profile: &Profile,
    resources: &Resources,
    harness: Harness,
) -> String {
    config_hash_with_kit(
        profile_name,
        profile,
        resources,
        harness,
        harness.agent_kit(),
    )
}

/// [`config_hash`] of a sandbox created from the profile's template: it also
/// covers `[template].allow`, the runtime allow list that replaces
/// `network.allow` in its kit (decisions 208, 230).
pub fn template_config_hash(
    profile_name: &str,
    profile: &Profile,
    resources: &Resources,
    harness: Harness,
) -> String {
    let mut input = HashInput::new(
        profile_name,
        profile,
        resources,
        harness,
        harness.agent_kit(),
    );
    with_template_allow(&mut input, profile);
    sha256_hex(&serde_json::to_vec(&input).expect("config serializes"))
}

fn with_template_allow<'a>(input: &mut HashInput<'a>, profile: &'a Profile) {
    if let Some(template) = input.template.as_mut() {
        template.allow = profile.template.as_ref().map(|t| t.allow.as_slice());
    }
}

/// [`config_hash`] with the pinned agent-kit ref given, so a test can show
/// that re-pinning changes the hash (decisions 55, 104).
fn config_hash_with_kit(
    profile_name: &str,
    profile: &Profile,
    resources: &Resources,
    harness: Harness,
    agent_kit: Option<&str>,
) -> String {
    let input = HashInput::new(profile_name, profile, resources, harness, agent_kit);
    sha256_hex(&serde_json::to_vec(&input).expect("config serializes"))
}

/// What [`config_hash`] hashes, or [`template_config_hash`] when
/// `from_template`, as TOML, so `config show` explains drift (decision 65).
pub fn hash_input_toml(
    profile_name: &str,
    profile: &Profile,
    resources: &Resources,
    harness: Harness,
    from_template: bool,
) -> Result<String> {
    let mut input = HashInput::new(
        profile_name,
        profile,
        resources,
        harness,
        harness.agent_kit(),
    );
    if from_template {
        with_template_allow(&mut input, profile);
    }
    toml::to_string(&input).context("cannot render the config as TOML")
}

#[derive(Serialize)]
struct HashInput<'a> {
    sbxm_version: &'a str,
    harness: &'a str,
    profile_name: &'a str,
    profile: Cow<'a, Profile>,
    resources: &'a Resources,
    /// The pinned kit a Pi or Antigravity sandbox is created from.
    #[serde(skip_serializing_if = "Option::is_none")]
    agent_kit: Option<&'a str>,
    /// Absent for a profile without `[template]`, so older hashes still match.
    #[serde(skip_serializing_if = "Option::is_none")]
    template: Option<TemplateInput<'a>>,
    /// [`Harness::kit_env`]; absent when empty, so other harnesses' hashes
    /// still match (issue 381).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    harness_env: BTreeMap<&'static str, &'static str>,
}

/// The part of `[template]` a sandbox's hash covers (decision 230): `strict`
/// in both variants, since it decides whether an install sandbox may exist,
/// and `allow` only in a template sandbox's.
#[derive(Serialize)]
struct TemplateInput<'a> {
    strict: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    allow: Option<&'a [String]>,
}

impl<'a> HashInput<'a> {
    fn new(
        profile_name: &'a str,
        profile: &'a Profile,
        resources: &'a Resources,
        harness: Harness,
        agent_kit: Option<&'a str>,
    ) -> Self {
        let profile_template = profile.template.as_ref();
        // Settings that don't reach the harness mustn't show as drift there.
        let profile = harness.applied(profile);
        HashInput {
            sbxm_version: env!("CARGO_PKG_VERSION"),
            harness: harness.as_str(),
            profile_name,
            profile,
            resources,
            agent_kit,
            template: profile_template.map(|t| TemplateInput {
                strict: t.strict,
                allow: None,
            }),
            harness_env: harness.kit_env().iter().copied().collect(),
        }
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The contents of `instructions.<key>`, `None` when unset. The path is
/// relative to `dir` (the folder of `file`, which names it) and must stay
/// inside it, so a profile is self-contained (decision 62).
fn read_instructions(
    key: &str,
    relative: Option<&Path>,
    dir: &Path,
    source: &str,
    file: &Path,
) -> Result<Option<String>> {
    let Some(relative) = relative else {
        return Ok(None);
    };
    let path = resolve_inside(&format!("instructions.{key}"), relative, dir, source, file)?;
    if !path.is_file() {
        bail!(
            "instructions.{key} file {} ({source}) is missing or not a file; create it or fix {}",
            path.display(),
            file.display()
        );
    }
    let bytes = std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
    let label = format!("instructions.{key} file {} ({source})", path.display());
    Ok(Some(kit_text(&label, bytes, "save it as UTF-8")?))
}

/// v3 expands `${{ ... }}` in every string of `kit.yaml`, with no escape
/// (decision 365), so a profile string sbxm copies there must not hold one.
fn check_no_kit_expression(key: &str, value: &str, source: &str, path: &Path) -> Result<()> {
    if value.contains("${{") {
        bail!(
            "{key} in {source} contains '${{{{', which sbx reads as a kit expression; remove it \
             from {}",
            path.display()
        );
    }
    Ok(())
}

/// `bytes` as the text a v3 kit carries the file as (decision 365): UTF-8,
/// without `${{`, which `sbx` would expand as a kit expression. `label` names
/// the file; `utf8_fix` says how to fix a file that isn't UTF-8.
fn kit_text(label: &str, bytes: Vec<u8>, utf8_fix: &str) -> Result<String> {
    let Ok(text) = String::from_utf8(bytes) else {
        bail!("{label} is not UTF-8 text, which kits carry files as; {utf8_fix}");
    };
    if text.contains("${{") {
        bail!(
            "{label} contains '${{{{', which sbx reads as a kit expression; remove it from the \
             file"
        );
    }
    Ok(text)
}

/// `dir.join(relative)`, where `relative` must stay inside `dir`, so a
/// profile is self-contained (decisions 62, 63). No component on the way
/// (a folder or the file itself) may be a symlink or junction, since
/// following one could read or write outside the profile folder.
pub fn resolve_inside(
    key: &str,
    relative: &Path,
    dir: &Path,
    source: &str,
    file: &Path,
) -> Result<PathBuf> {
    use std::path::Component;
    let inside = relative
        .components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
    if !inside {
        bail!(
            "{key} = \"{}\" in {source} must be a relative path inside {}; fix it in {}",
            relative.display(),
            dir.display(),
            file.display()
        );
    }
    let mut walked = dir.to_path_buf();
    for component in relative.components() {
        if matches!(component, Component::CurDir) {
            continue;
        }
        walked.push(component);
        let path = &walked;
        let is_link = path
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.file_type().is_symlink());
        if is_link {
            bail!(
                "{key} = \"{}\" in {source} passes through the symlink or junction {}; \
                 replace it with a regular file or folder in {}",
                relative.display(),
                path.display(),
                file.display()
            );
        }
    }
    Ok(dir.join(relative))
}

/// The folder named by `harness.claude.home_files` and every file in it,
/// keyed by `/`-separated relative path. Links are refused, since following
/// one could copy files from outside the profile into the sandbox.
fn read_home_files(
    relative: &Path,
    dir: &Path,
    source: &str,
    file: &Path,
) -> Result<(PathBuf, BTreeMap<String, Vec<u8>>)> {
    let root = resolve_inside("harness.claude.home_files", relative, dir, source, file)?;
    if root == dir {
        bail!(
            "harness.claude.home_files = \"{}\" in {source} resolves to the folder of {} \
             itself; use a subfolder instead",
            relative.display(),
            file.display()
        );
    }
    if !root.is_dir() {
        bail!(
            "harness.claude.home_files folder {} ({source}) is missing or not a folder; \
             create it or fix {}",
            root.display(),
            file.display()
        );
    }
    let mut files = BTreeMap::new();
    collect_files(&root, "", &mut files)?;
    for name in files.keys() {
        check_no_kit_expression(&format!("home file name {name}"), name, source, file)?;
    }
    Ok((root, files))
}

fn collect_files(dir: &Path, prefix: &str, files: &mut BTreeMap<String, Vec<u8>>) -> Result<()> {
    for entry in std::fs::read_dir(dir).with_context(|| format!("cannot read {}", dir.display()))? {
        let entry = entry?;
        let path = entry.path();
        let file_type = entry.file_type()?;
        let key = format!("{prefix}{}", entry.file_name().to_string_lossy());
        if file_type.is_symlink() {
            bail!(
                "home file {} is a symlink or junction; replace it with a regular file or folder",
                path.display()
            );
        }
        if file_type.is_dir() {
            collect_files(&path, &format!("{key}/"), files)?;
        } else {
            let bytes =
                std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
            let label = format!("home file {}", path.display());
            let text = kit_text(&label, bytes, "save it as UTF-8 or remove it")?;
            files.insert(key, text.into_bytes());
        }
    }
    Ok(())
}

/// The JSON object in the file named by `harness.claude.managed_settings`,
/// as compact JSON (decision 64).
fn read_managed_settings(relative: &Path, dir: &Path, source: &str, file: &Path) -> Result<String> {
    let key = "harness.claude.managed_settings";
    let path = resolve_inside(key, relative, dir, source, file)?;
    if !path.is_file() {
        bail!(
            "{key} file {} ({source}) is missing or not a file; create it or fix {}",
            path.display(),
            file.display()
        );
    }
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    match serde_json::from_str::<serde_json::Value>(&text) {
        Ok(value @ serde_json::Value::Object(_)) => Ok(value.to_string()),
        _ => bail!(
            "{key} file {} ({source}) is not a JSON object; fix it to hold Claude \
             managed settings, e.g. {{\"hooks\": {{…}}}}",
            path.display()
        ),
    }
}

/// `readonly` when unset (decision 46).
fn parse_skills_store(value: Option<&str>, source: &str, path: &Path) -> Result<SkillsStore> {
    match value {
        None | Some("readonly") => Ok(SkillsStore::ReadOnly),
        Some("off") => Ok(SkillsStore::Off),
        Some("readwrite") => bail!(
            "skills.store = \"readwrite\" in {source} is not allowed: an agent could plant \
             skills that every other sandbox loads (decision 46); use \"readonly\" or \"off\" in {}",
            path.display()
        ),
        Some(other) => bail!(
            "skills.store = \"{other}\" in {source} is not valid; use \"readonly\" or \"off\" in {}",
            path.display()
        ),
    }
}

/// Profile names become directory names, so they use the project-name
/// characters (`default` is allowed here).
pub fn validate_profile_name(name: &str) -> Result<()> {
    let allowed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    if name.is_empty() || name.len() > 40 || name.starts_with('-') || !name.chars().all(allowed) {
        bail!(
            "invalid profile name '{name}': use 1-40 lowercase letters, digits and '-', \
             starting with a letter or digit"
        );
    }
    Ok(())
}

#[cfg(test)]
mod agent_kit_tests {
    use super::*;

    #[test]
    fn a_different_agent_kit_ref_changes_the_hash() {
        let profile = Profile::default();
        let resources = Resources {
            cpus: 4,
            memory: "8g".into(),
            sandbox_slots: None,
        };
        let hash = |kit| config_hash_with_kit("default", &profile, &resources, Harness::Pi, kit);

        assert_ne!(hash(Some("kit:1")), hash(Some("kit:2")));
        assert_ne!(hash(Some("kit:1")), hash(None));
        assert_eq!(hash(Some("kit:1")), hash(Some("kit:1")));
    }

    #[test]
    fn pi_and_antigravity_hashes_cover_their_pinned_kit_ref() {
        let profile = Profile::default();
        let resources = Resources {
            cpus: 4,
            memory: "8g".into(),
            sandbox_slots: None,
        };
        for harness in [Harness::Pi, Harness::Antigravity] {
            let toml = hash_input_toml("default", &profile, &resources, harness, false).unwrap();
            let kit = harness.agent_kit().unwrap();
            assert!(toml.contains(&format!("agent_kit = \"{kit}\"")), "{toml}");
        }
    }

    #[test]
    fn built_in_agents_have_no_kit_ref_in_their_hash_input() {
        let profile = Profile::default();
        let resources = Resources {
            cpus: 4,
            memory: "8g".into(),
            sandbox_slots: None,
        };
        for harness in [Harness::Claude, Harness::Codex] {
            let toml = hash_input_toml("default", &profile, &resources, harness, false).unwrap();
            assert!(!toml.contains("agent_kit"), "{toml}");
        }
    }
}
