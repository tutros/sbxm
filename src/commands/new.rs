use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};

use super::open_harness_flag;
use crate::backend::{CreateSpec, SandboxBackend};
use crate::config::{self, AntigravityAuth, GlobalConfig, Profile};
use crate::disk;
use crate::harness::Harness;
use crate::kit;
use crate::project;
use crate::seed;
use crate::state::{self, SandboxState, State};
use crate::template;

#[derive(Debug, Default)]
pub struct Options {
    /// Directory whose contents are copied into a new workspace.
    pub seed: Option<PathBuf>,
    /// Profile to apply; `default_profile` from the global config if `None`.
    pub profile: Option<String>,
    /// Remove the existing sandbox after the new kit validates and before
    /// creating (`open --rebuild`), so an invalid kit leaves it untouched.
    pub replace: bool,
    /// The project's state entry for this harness is stale: its sandbox is
    /// gone from `sbx` (`open` recreating it), so the entry doesn't block.
    pub recreate: bool,
    pub harness: Harness,
    /// The free-space check of the sandbox drive (decision 194).
    pub disk: disk::Guard,
}

pub fn run(
    config_dir: &Path,
    name: &str,
    options: &Options,
    backend: &dyn SandboxBackend,
    warn: &mut dyn Write,
) -> Result<()> {
    project::validate_name(name)?;
    project::check_not_reserved(name)?;
    options.harness.check_on_sbx("", backend)?;
    let config = GlobalConfig::load(config_dir)?;
    config.require_local()?;
    let profile_name = options
        .profile
        .as_deref()
        .unwrap_or(&config.default_profile);
    let base_profile = Profile::load(config.profiles_dir(), profile_name)?;
    let profile = base_profile
        .clone()
        .with_project(&project::metadata_dir(&config.base_dir, name))?;

    if !config.base_dir.is_dir() {
        bail!(
            "base dir {} does not exist; create it or change base_dir in {}",
            config.base_dir.display(),
            config_dir.join("config.toml").display()
        );
    }
    let harness = options.harness.as_str();
    let sandbox = project::sandbox_name(name, harness);
    let metadata_dir = project::metadata_dir(&config.base_dir, name);
    if !options.replace
        && !options.recreate
        && state::load(&metadata_dir)?.is_some_and(|s| s.sandboxes.contains_key(harness))
    {
        bail!(
            "sandbox {sandbox} already exists; open it with `sbxm open {name}{}`",
            open_harness_flag(options.harness)
        );
    }
    let workspace = config.base_dir.join(name);
    if let Some(seed_dir) = &options.seed {
        if workspace.exists() {
            bail!(
                "project {} already exists; run without --seed to reuse it",
                workspace.display()
            );
        }
        if !seed_dir.is_dir() {
            bail!(
                "seed {} is not a directory; pass a folder with --seed",
                seed_dir.display()
            );
        }
        let seed_abs = fs::canonicalize(seed_dir)
            .with_context(|| format!("cannot resolve seed {}", seed_dir.display()))?;
        let base_abs = fs::canonicalize(&config.base_dir)
            .with_context(|| format!("cannot resolve base dir {}", config.base_dir.display()))?;
        if base_abs.starts_with(&seed_abs) {
            bail!(
                "seed {} contains the base dir {}; copying it would recurse into itself",
                seed_dir.display(),
                config.base_dir.display()
            );
        }
        seed::reject_links(seed_dir)?;
    }
    disk::require(&config, config_dir, &options.disk)?;
    check_secrets(&profile.secrets.services, backend)?;
    check_antigravity_key(&config, options.harness, config_dir, backend)?;
    let request = template::Request {
        base_dir: &config.base_dir,
        profile_name,
        profile: &base_profile,
        merged: &profile,
        project_config: &metadata_dir.join("sandbox.toml"),
        harness: options.harness,
        sandbox: &sandbox,
        // A warm template's lock files are compared with the workspace's (decision 203(b)).
        locks: template::Locks::Dir(options.seed.as_deref().unwrap_or(&workspace)),
    };
    let template = template::choose(&request, backend, warn)?;
    let deny_network = template::denied_hosts(&profile, options.harness, template.as_deref());
    let config_hash = match template {
        Some(_) => config::template_config_hash,
        None => config::config_hash,
    }(profile_name, &profile, &config.resources, options.harness);
    // Named after the hash, so a changed config never overwrites the kit an
    // existing sandbox was built from (decision 55).
    let kits_dir = project::metadata_dir(&config.base_dir, name)
        .join("kits")
        .join(&config_hash[..12]);
    let kits = match (&template, &profile.template) {
        (Some(_), Some(table)) => {
            kit::all_from_template(profile_name, &profile, table, &config_hash, options.harness)
        }
        _ => kit::all(profile_name, &profile, &config_hash, options.harness),
    }
    .map(|(name, spec)| (kits_dir.join(name), spec));
    for (dir, spec) in &kits {
        kit::write(dir, spec)?;
    }
    for (dir, _) in &kits {
        let validation = backend.validate_kit(dir)?;
        for warning in &validation.warnings {
            writeln!(warn, "warning: kit {}: {warning}", dir.display())?;
        }
        if !validation.valid {
            let checked =
                super::invalid_kit_check(config.profiles_dir(), profile_name, Some(&metadata_dir));
            bail!(
                "generated kit {} is invalid: {}; check {checked}",
                dir.display(),
                validation.error.as_deref().unwrap_or("no details from sbx"),
            );
        }
    }

    match &options.seed {
        Some(seed_dir) => seed::copy(seed_dir, &workspace)?,
        None => fs::create_dir_all(&workspace)
            .with_context(|| format!("cannot create {}", workspace.display()))?,
    }

    super::write_unsupported_warnings(options.harness, &profile, &sandbox, warn)?;
    if options.replace {
        backend.remove(&sandbox, None)?;
    }
    backend.create(
        &CreateSpec {
            name: sandbox.clone(),
            agent: options.harness.agent_arg().into(),
            workspace: Some(workspace.clone()),
            cpus: config.resources.cpus,
            memory: config.resources.memory,
            skills: profile.skills_store,
            kits: kits.into_iter().map(|(dir, _)| dir).collect(),
            template: template.clone(),
            deny_network: deny_network.clone().unwrap_or_default(),
            allow_network: Vec::new(),
            ttl: None,
        },
        None,
    )?;
    template::check_kit_rules(
        profile_name,
        &profile,
        options.harness,
        &sandbox,
        backend,
        deny_network.as_deref(),
        None,
    )?;

    let created_at = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let mut state = state::load(&metadata_dir)?.unwrap_or_else(State::default);
    state.sandboxes.insert(
        harness.into(),
        SandboxState {
            sandbox,
            workspace,
            created_at,
            profile: Some(profile_name.to_owned()),
            config_hash: Some(config_hash),
            template,
        },
    );
    state.save(&metadata_dir)
}

/// An interactive Antigravity sandbox in `api-key` mode needs the `google` secret, used as its
/// Gemini API key; in `login` mode the user signs in inside the sandbox and none is needed
/// (decision 281 (a), issue 384). In `login` mode a stored global `google` secret is refused
/// instead: the pinned Antigravity kit makes `sbx` inject it into every sandbox, so the sandbox
/// would get the key anyway (decision 284, issue 384 review M-1). `open` also calls this
/// before attaching to an existing sandbox. Headless sandboxes check it in their own preflights.
pub(crate) fn check_antigravity_key(
    config: &GlobalConfig,
    harness: Harness,
    config_dir: &Path,
    backend: &dyn SandboxBackend,
) -> Result<()> {
    if harness != Harness::Antigravity {
        return Ok(());
    }
    let secret = harness.provider_secret();
    let stored = backend.secret_services()?.iter().any(|s| s == secret);
    if config.antigravity_auth == AntigravityAuth::Login {
        if stored {
            bail!(
                "secret '{secret}' is stored globally in sbx, and sbx injects it into every \
                 antigravity sandbox, so this one would get the key although antigravity_auth is \
                 \"login\". Remove it with `sbx secret rm {secret}` (headless antigravity runs \
                 need it again later), or set antigravity_auth = \"api-key\" in {} to use it",
                config_dir.join("config.toml").display()
            );
        }
        return Ok(());
    }
    if !stored {
        bail!(
            "secret '{secret}' is not stored in sbx; antigravity uses it as its Gemini API key \
             (antigravity_auth is \"api-key\"). Add it with `sbx secret set -g {secret}`, or set \
             antigravity_auth = \"login\" in {} to sign in inside the sandbox instead",
            config_dir.join("config.toml").display()
        );
    }
    Ok(())
}

/// Every named service must be a stored `sbx` secret, or the sandbox would
/// start without it (decisions 30, 58). sbxm never sets secrets itself.
fn check_secrets(services: &[String], backend: &dyn SandboxBackend) -> Result<()> {
    if services.is_empty() {
        return Ok(());
    }
    require_secrets(services, &backend.secret_services()?)
}

/// Fails naming the first of `services` that isn't in `stored`.
pub(crate) fn require_secrets(services: &[String], stored: &[String]) -> Result<()> {
    if let Some(missing) = services.iter().find(|s| !stored.contains(s)) {
        bail!(
            "secret '{missing}' (secrets.services) is not stored in sbx; add it with \
             `sbx secret set {missing}` or import it with `sbx setup`"
        );
    }
    Ok(())
}
