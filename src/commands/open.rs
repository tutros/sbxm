use std::io::Write;
use std::path::Path;

use anyhow::{Result, bail};

use super::{new, open_harness_flag, rm};
use crate::backend::SandboxBackend;
use crate::config::{self, GlobalConfig, Profile};
use crate::disk;
use crate::harness::Harness;
use crate::{project, state, template};

#[derive(Debug, Default)]
pub struct Options {
    /// Recreate the sandbox from the current config.
    pub rebuild: bool,
    /// Which of the project's sandboxes to open.
    pub harness: Harness,
    /// The free-space check of the sandbox drive, when `open` creates or rebuilds (decision 194).
    pub disk: disk::Guard,
}

/// Attaches to the project's sandbox, creating it first (via `new`) if it
/// doesn't exist (decision 31). Warnings go to `warn`.
pub fn run(
    config_dir: &Path,
    name: &str,
    options: &Options,
    backend: &dyn SandboxBackend,
    warn: &mut dyn Write,
) -> Result<()> {
    project::validate_name(name)?;
    project::check_not_reserved(name)?;
    let config = GlobalConfig::load(config_dir)?;
    config.require_local()?;
    let harness = options.harness;
    let sandbox = project::sandbox_name(name, harness.as_str());
    let metadata_dir = project::metadata_dir(&config.base_dir, name);
    let mut state = state::load(&metadata_dir)?.unwrap_or_default();
    let entry = state.sandboxes.remove(harness.as_str());
    let exists = backend.list()?.iter().any(|s| s.name == sandbox);
    // Checked here too, not only by `new`, so a refused rebuild doesn't first warn about it.
    if options.rebuild || !exists {
        harness.check_on_sbx("", backend)?;
        disk::require(&config, config_dir, &options.disk)?;
    }
    // Every path, attaching to an existing sandbox too: a `google` secret stored or removed since it
    // was made would change what it gets on this restart (decision 284). Before the rebuild warning.
    new::check_antigravity_key(&config, harness, config_dir, backend)?;

    match (entry, exists) {
        (Some(entry), true) if options.rebuild => {
            // Refused by `new` too; checked here so it isn't announced first.
            let profile_name = entry.profile.as_deref().unwrap_or(&config.default_profile);
            let profile =
                Profile::load(config.profiles_dir(), profile_name)?.with_project(&metadata_dir)?;
            template::check_strict(profile_name, &profile, backend)?;
            writeln!(
                warn,
                "rebuilding {sandbox}: its session history will be lost; the workspace {} is kept",
                entry.workspace.display()
            )?;
            // `new` removes the old sandbox only once the new kit validates.
            let options = new::Options {
                profile: entry.profile,
                replace: true,
                harness,
                disk: options.disk.clone(),
                ..new::Options::default()
            };
            new::run(config_dir, name, &options, backend, warn)?;
            if let Some(old_hash) = &entry.config_hash {
                rm::delete_unused_kit(&metadata_dir, old_hash)?;
            }
        }
        (Some(entry), true) => {
            let (profile_name, base, profile) =
                check_unchanged(&config, name, harness, &sandbox, &entry, backend)?;
            super::write_unsupported_warnings(harness, &profile, &sandbox, warn)?;
            let request = template::Request {
                base_dir: &config.base_dir,
                profile_name: &profile_name,
                profile: &base,
                merged: &profile,
                project_config: &metadata_dir.join("sandbox.toml"),
                harness,
                sandbox: &sandbox,
                locks: template::Locks::Dir(&entry.workspace),
            };
            // The lookup only decides a hint (decision 208), so a failure never stops the attach,
            // and neither does failing to write its warning (issue 282).
            let ready = match entry.template {
                Some(_) => false,
                None => template::ready(&request, backend).unwrap_or_else(|error| {
                    let _ = writeln!(
                        warn,
                        "warning: cannot check whether the template of profile \
                         '{profile_name}' for {} is ready ({error:#}); attaching to {sandbox} \
                         as it is",
                        harness.as_str()
                    );
                    false
                }),
            };
            if ready {
                writeln!(
                    warn,
                    "hint: the template of profile '{profile_name}' for {} is ready; `sbxm open \
                     {name}{} --rebuild` recreates {sandbox} from it (its session history is lost; \
                     the workspace is kept)",
                    harness.as_str(),
                    open_harness_flag(harness)
                )?;
            }
        }
        (None, true) => {
            let remedy = match cannot_recreate(&config, name, harness, None, backend) {
                Some(why) => kept(&why),
                None => format!(
                    "so remove it with `sbx rm {sandbox}` (this deletes its session history) \
                     and run `sbxm open {name}{}` again",
                    open_harness_flag(harness)
                ),
            };
            bail!(
                "sandbox {sandbox} exists but sbxm has no state for it; it may lack sbxm's \
                 config, {remedy}"
            )
        }
        // Recreate with the profile it was built from; state from before
        // slice 11 has none, so the default applies.
        (entry, false) => {
            let options = new::Options {
                recreate: entry.is_some(),
                profile: entry.and_then(|e| e.profile),
                harness,
                disk: options.disk.clone(),
                ..new::Options::default()
            };
            new::run(config_dir, name, &options, backend, warn)?
        }
    }
    backend.attach(&sandbox)
}

/// Refuses when the config hash differs from the one the sandbox was built
/// with, or when none was recorded (decisions 31, 55); a sandbox from a
/// template is compared with that variant's hash (decision 208). Otherwise
/// returns the profile's name and the profile it was built from, without and
/// with the project's `sandbox.toml`, so the caller can warn about anything
/// this harness can't apply before attaching (decisions 11, 78).
fn check_unchanged(
    config: &GlobalConfig,
    name: &str,
    harness: Harness,
    sandbox: &str,
    entry: &state::SandboxState,
    backend: &dyn SandboxBackend,
) -> Result<(String, Profile, Profile)> {
    let recorded = entry.profile.as_deref();
    let fix = match cannot_recreate(config, name, harness, recorded, backend) {
        Some(why) => kept(&why),
        None => format!(
            "run `sbxm open {name}{} --rebuild` to recreate it (its session history is lost; \
             the workspace is kept)",
            open_harness_flag(harness)
        ),
    };
    let Some(stored) = &entry.config_hash else {
        bail!("{sandbox} was created before sbxm recorded config hashes; {fix}");
    };
    let profile_name = entry.profile.as_deref().unwrap_or(&config.default_profile);
    let base = Profile::load(config.profiles_dir(), profile_name)?;
    let profile = base
        .clone()
        .with_project(&project::metadata_dir(&config.base_dir, name))?;
    let hash = match entry.template {
        Some(_) => config::template_config_hash,
        None => config::config_hash,
    };
    if *stored != hash(profile_name, &profile, &config.resources, harness) {
        bail!(
            "the config of {sandbox} (profile '{profile_name}') changed since it was created; {fix}"
        );
    }
    Ok((profile_name.to_owned(), base, profile))
}

/// Why this sandbox can't be made again from `profile` (else the default one) with the project's
/// `sandbox.toml`, if it can't: this PC runs no local sandboxes, or `sbx` can't. A profile that
/// doesn't load is left to the command that reads it; the harness is checked either way.
pub(super) fn cannot_recreate(
    config: &GlobalConfig,
    name: &str,
    harness: Harness,
    profile: Option<&str>,
    backend: &dyn SandboxBackend,
) -> Option<String> {
    let profile_name = profile.unwrap_or(&config.default_profile);
    let merged = Profile::load(config.profiles_dir(), profile_name)
        .and_then(|p| p.with_project(&project::metadata_dir(&config.base_dir, name)))
        .ok();
    let merged = merged.as_ref().map(|p| (profile_name, p));
    config
        .require_local()
        .and_then(|()| template::check_creatable("", harness, merged, backend))
        .err()
        .map(|why| why.to_string())
}

/// What to say instead of advice to remove or rebuild a sandbox that can't be made again.
fn kept(why: &str) -> String {
    format!("and sbxm can't recreate it: {why}; keep it, deleting it now won't restore access")
}
