//! All `sbx` interaction goes through [`SandboxBackend`] (decision 17).

mod fake;
mod sbx;

use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};

pub use fake::{ExecGate, FakeBackend, FakeCopy};

pub use sbx::{SbxBackend, set_trailer_sink};

/// The oldest `sbx` sbxm works with, and the only version floor (decisions 343, 360, 362 (6)).
pub const SBX_MIN: &str = "0.55.2";
/// The newest `sbx` sbxm was tested with; `doctor` warns, without failing, about a newer one
/// (decision 343). Raised after S19's checklist passes on a new version.
pub const SBX_TESTED: &str = "0.55.2";

/// sbxm's own buildx builder (`docker-container` driver), named on every `sbx` call with
/// `BUILDX_BUILDER`: `sbx` builds v3 kits on the host, and Docker Desktop's default `docker`
/// driver can't export them (decision 355, P4). `doctor` creates it; Docker's global default
/// builder stays untouched.
pub const BUILDER: &str = "sbxm";

/// The provider OAuth logins the cloud stores (`sbx secret set <provider> --oauth --cloud`), the
/// only secrets with a value source in the cloud (P8 (a), decision 262(f)); `google` isn't one.
pub(crate) const CLOUD_OAUTH_PROVIDERS: [&str; 2] = ["anthropic", "openai"];

/// Whether a failing `sbx` call's words say it isn't signed in to Docker (issue 445, answer 1):
/// `sbx ls --json` run with stdin closed says `Not authenticated to Docker`, and every call once
/// signed out answers `401 Unauthorized: user is not authenticated to Docker`. `sbx` 0.55.2 says
/// `not signed in to Docker` instead (`sbx-cloud-not-logged-in.txt`, milestone 6 slice 4).
pub fn says_not_signed_in(text: &str) -> bool {
    let text = text.to_lowercase();
    text.contains("not authenticated")
        || text.contains("not signed in to docker")
        || text.contains("401 unauthorized")
}

/// Where the output lines of an `sbx create` or `sbx rm` go besides the screen (issue 114): the
/// calling task's own `run.log`, one line at a time, or nowhere (`None`, for a command with no
/// task log). Each call names its own, so tasks running at once never mix their lines.
pub type SbxLog<'a> = Option<&'a dyn Fn(&str)>;

/// The refusal of something sbxm can't do on `sbx` 0.55 yet (decisions 357, 358), naming the
/// follow-up issue that brings it back.
pub fn not_on_sbx_yet(thing: &str, follow_up: u32) -> String {
    format!("{thing} is not on sbx 0.55 yet; follow-up #{follow_up}")
}

pub trait SandboxBackend: Send + Sync {
    /// Whether what was deferred on `sbx` 0.55 runs: templates, strict profiles, Pi, Antigravity
    /// and Jev (decisions 357, 358, 362 (7)). Never on the real `sbx`; a [`FakeBackend`] can be
    /// told to, so the code the follow-ups bring back stays tested.
    fn runs_deferred_features(&self) -> bool {
        false
    }
    /// The backend for sandboxes at `location` (P3 (a), decision 262(c)): a task gets the
    /// instance for the location it runs in, and passes only that one on.
    fn located(&self, location: Location) -> &dyn SandboxBackend;
    /// Creates a sandbox (`sbx create`); its output lines go to the screen and to `log`.
    fn create(&self, spec: &CreateSpec, log: SbxLog) -> Result<()>;
    /// Copies a host file into a running sandbox (`sbx cp <host> <sandbox>:<path>`), for a sandbox
    /// with no mounted workspace (decision 257).
    fn copy_in(&self, sandbox: &str, host: &Path, path: &str) -> Result<()>;
    /// Copies `<sandbox>:<path>` to `host` (`sbx cp`). The sandbox decides what is at `path`: a
    /// folder comes out whole (P2), so the caller checks what landed before reading it.
    fn copy_out(&self, sandbox: &str, path: &str, host: &Path) -> Result<CopyOut>;
    fn list(&self) -> Result<Vec<SandboxInfo>>;
    /// The same `sbx ls --json`, with each sandbox's shape and expiry where `sbx` reports them
    /// (the cloud's does; decision 259), for `status` and `doctor` to show. By default, `list`
    /// with no shape or expiry.
    fn list_detailed(&self) -> Result<Vec<SandboxDetail>> {
        Ok(self
            .list()?
            .into_iter()
            .map(|info| SandboxDetail {
                name: info.name,
                status: info.status,
                cpus: None,
                memory_mib: None,
                expires_at: None,
                ttl_paused: false,
                created_at: None,
            })
            .collect())
    }
    /// The same `sbx ls --json` as `list`, with each sandbox's `created_at` where `sbx` reports
    /// it, for `status`'s Sandboxes section (issue 92). By default, `list` with no `created_at`.
    fn list_with_created_at(&self) -> Result<Vec<SandboxDetail>> {
        Ok(self
            .list()?
            .into_iter()
            .map(|info| SandboxDetail {
                name: info.name,
                status: info.status,
                cpus: None,
                memory_mib: None,
                expires_at: None,
                ttl_paused: false,
                created_at: None,
            })
            .collect())
    }
    fn stop(&self, name: &str) -> Result<()>;
    /// Removes the sandbox without prompting (`sbx rm -f`); its output lines go to the screen and
    /// to `log`.
    fn remove(&self, name: &str, log: SbxLog) -> Result<()>;
    /// Attaches the terminal to the sandbox's agent, starting it if stopped.
    fn attach(&self, name: &str) -> Result<()>;
    /// Checks a kit directory (`sbx kit validate --json`).
    fn validate_kit(&self, dir: &Path) -> Result<KitValidation>;
    /// Names of the service secrets a new sandbox gets (`sbx secret ls
    /// --json`, global service entries only; decision 58).
    fn secret_services(&self) -> Result<Vec<String>>;
    /// The `sbx` client version without the leading `v`, e.g. `0.43.0`
    /// (`sbx version --json`).
    fn version(&self) -> Result<String>;
    /// Runs a command inside a running sandbox (`sbx exec`). A non-zero exit
    /// code is reported in [`ExecOutput`], not as an error; `Err` means `sbx`
    /// itself couldn't run.
    fn exec(&self, sandbox: &str, spec: &ExecSpec) -> Result<ExecOutput>;
    /// The skills store listing (`sbx skills ls --json`), shape undocumented.
    fn skills(&self) -> Result<serde_json::Value>;
    /// Saves a stopped sandbox as a template under `tag` (`sbx template save`). Saving onto an
    /// existing tag replaces it silently (S11, question 8), so callers pass a fresh one.
    fn template_save(&self, sandbox: &str, tag: &str) -> Result<()>;
    /// Every local template, built-in agent images included (`sbx template ls --json`).
    fn template_ls(&self) -> Result<Vec<TemplateImage>>;
    /// Removes a template sbxm saved (`sbx template rm --force`), even while a sandbox created
    /// from it exists (S11, question 8): callers check that it is unused first (decision 205).
    fn template_rm(&self, tag: &str) -> Result<()>;
    /// The network rules that apply to a sandbox (`sbx policy ls <sandbox> --json`), for the check
    /// of a strict `codex` or `pi` sandbox after its creation (decisions 221, 323).
    fn network_rules(&self, sandbox: &str) -> Result<Vec<NetworkRule>>;
    /// The hosts a cloud sandbox's policy allows (`sbx --cloud policy ls <sandbox> --json`, its
    /// `allowNetworks`), for the check of a strict cloud sandbox (decision 255). A list that
    /// can't be read or parsed is an error, never an empty list. The local instance refuses it.
    fn cloud_allowed_hosts(&self, sandbox: &str) -> Result<Vec<String>>;
    /// Denies `host` in the cloud sandbox `sandbox` only (`sbx --cloud policy deny network
    /// --sandbox <sandbox> <host>`), which replaces an allow rule for it and wins over one added
    /// later (S17, P9 (i)). The local instance refuses it.
    fn cloud_deny_host(&self, sandbox: &str, host: &str) -> Result<()>;
    /// The account's cloud network mode (`sbx --cloud policy ls --json`, its `mode`), for
    /// `doctor`'s deny-all check (milestone 6, P8). A list without one is an error. The local
    /// instance refuses it.
    fn cloud_policy_mode(&self) -> Result<String>;
    /// Every custom secret `sbx` holds (`sbx secret ls --json`, its `custom_secrets` array), for
    /// the check that no global one clashes with a scoped one sbxm is about to create (S9).
    fn custom_secrets(&self) -> Result<Vec<CustomSecret>>;
    /// Stores a custom secret scoped to one sandbox (`sbx secret set-custom --sandbox ...`), from
    /// a helper command or a reference, never a value (S9, decision 241). It can be created
    /// before its sandbox exists.
    fn set_custom_secret(&self, spec: &CustomSecretSpec) -> Result<()>;
    /// Removes one sandbox's custom secret by its placeholder (`sbx secret rm --placeholder P
    /// --sandbox N -f`). One that is already gone (removing the sandbox may remove it, S12) is
    /// not an error.
    fn remove_custom_secret(&self, placeholder: &str, sandbox: &str) -> Result<()>;
    /// Stores a secret scoped to the cloud sandbox `sandbox`, by its literal value, before that
    /// sandbox is created (`sbx --cloud secret set-custom --host H --env E --value V --sandbox
    /// N`; secrets attach at create, S14 Q2). `sbx` makes the placeholder and the service name.
    /// The local instance refuses it: there a value comes from `--command` or `--ref`
    /// ([`SandboxBackend::set_custom_secret`]). Decision 256, milestone 4 slice 4.
    fn set_scoped_secret(&self, sandbox: &str, secret: &ScopedSecret) -> Result<()>;
    /// The service names of every secret scoped to `sandbox` (`sbx secret ls --json`, the entries
    /// of `secrets` whose `scope` is that name). The cloud's `rm` of a sandbox leaves its scoped
    /// secrets behind (P2 point 6), so this list, not sbxm's records, says what to remove.
    fn scoped_secrets(&self, sandbox: &str) -> Result<Vec<String>>;
    /// Removes the secret `service` scoped to `sandbox` (`sbx secret rm <service> --sandbox N
    /// -f`). One that is already gone (`sbxcloud: not found`) is not an error.
    fn remove_secret(&self, service: &str, sandbox: &str) -> Result<()>;
}

/// A secret scoped to one cloud sandbox, by its value (decision 256): what the proxy sets for
/// `host`, named `env` inside the sandbox. In this milestone no production path fills one in
/// (P8 (a) refuses every profile secret but the provider logins); tests use a fake value. Its
/// `Debug` never shows the value, so no message or record of sbxm can carry it.
#[derive(Clone, PartialEq, Eq)]
pub struct ScopedSecret {
    /// The exact DNS name the proxy sets the header for.
    pub host: String,
    /// The environment variable holding the placeholder inside the sandbox.
    pub env: String,
    pub value: String,
}

impl std::fmt::Debug for ScopedSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScopedSecret")
            .field("host", &self.host)
            .field("env", &self.env)
            .field("value", &"<redacted>")
            .finish()
    }
}

/// One entry of `sbx secret ls --json`'s `custom_secrets` (S9); the masked `secret` is never read.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CustomSecret {
    /// `global`, or the sandbox the secret is scoped to.
    pub scope: String,
    /// The hosts the proxy swaps the placeholder for.
    #[serde(default)]
    pub targets: Vec<String>,
    pub env: String,
    pub placeholder: String,
}

impl CustomSecret {
    /// Applies to every sandbox: `sbx` prints the scope as `(global)` and stores `global`.
    pub fn is_global(&self) -> bool {
        matches!(self.scope.as_str(), "global" | "(global)")
    }
}

/// Where `sbx` reads a custom secret's value from: never a value on the command line (S9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretSource {
    /// An absolute path to a helper that prints the value (`--command`).
    Command(PathBuf),
    /// A secret manager reference, `op://...` or an ARN (`--ref`).
    Ref(String),
}

/// `sbx secret set-custom --sandbox <sandbox> --host <host> --env <env> --placeholder <p>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomSecretSpec {
    pub sandbox: String,
    pub host: String,
    pub env: String,
    pub placeholder: String,
    pub source: SecretSource,
}

/// One network rule of `sbx policy ls --json`: the `codex` kit's is named `kit:<sandbox>`, and
/// each `--deny-network` of `sbx create` is one deny rule (decision 221).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkRule {
    pub name: String,
    /// `sandbox:<name>` for a rule of one sandbox, `global` for one of every sandbox.
    pub scope: String,
    /// `decision` is `allow`; `false` for `deny`.
    pub allow: bool,
    /// Hosts, the kit's with a port (`github.com:443`).
    pub resources: Vec<String>,
}

/// One entry of `sbx template ls --json`; other fields (`digest`, and `flavor`, which a kit source
/// image lacks on 0.55.2) are ignored.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TemplateImage {
    pub id: String,
    /// `docker.io/library/<name>` for a saved template (S11).
    pub repository: String,
    pub tag: String,
    pub created_at: String,
    /// Bytes, as `sbx` reports them.
    pub size: u64,
}

/// `sbx template rm --force` deletes any image, built-in agent images included, so every backend
/// removes only a tag sbxm itself saves: `sbxm-<name>:<tag>`, in the characters sbxm's tags use
/// (decision 211).
pub fn check_template_tag(tag: &str) -> Result<()> {
    let allowed = |s: &str, extra: &[char]| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || extra.contains(&c))
    };
    let ours = tag.split_once(':').is_some_and(|(name, version)| {
        name.strip_prefix("sbxm-")
            .is_some_and(|rest| allowed(rest, &['-']))
            && allowed(version, &['-', '.', '_'])
    });
    if !ours {
        anyhow::bail!(
            "refusing to remove template '{tag}': sbxm only removes the templates it saves \
             (sbxm-<name>:<tag>); remove others with `sbx template rm` yourself"
        );
    }
    Ok(())
}

impl TemplateImage {
    /// The name the template was saved under, as `sbx create -t` takes it: `<name>:<tag>` for a
    /// saved template, the full repository otherwise.
    pub fn reference(&self) -> String {
        let repository = self
            .repository
            .strip_prefix("docker.io/library/")
            .unwrap_or(&self.repository);
        format!("{repository}:{}", self.tag)
    }
}

/// How stdin is wired for [`SandboxBackend::exec`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stdin {
    /// Closed (null device).
    Closed,
    /// A pipe that receives this text and is then closed; an empty string
    /// gives EOF straight away, which `codex exec` needs.
    Piped(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecSpec {
    /// `sbx exec -w`; the sandbox's default when `None`.
    pub workdir: Option<PathBuf>,
    pub argv: Vec<String>,
    pub stdin: Stdin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecOutput {
    pub stdout: String,
    pub stderr: String,
    /// `None` when the process was killed by a signal.
    pub exit_code: Option<i32>,
}

/// Result of `sbx kit validate --json`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct KitValidation {
    pub valid: bool,
    #[serde(default)]
    pub error: Option<String>,
    /// Shown to the user as-is; the shape isn't documented.
    #[serde(default)]
    pub warnings: Vec<serde_json::Value>,
}

/// One entry of `sbx ls --json`; other fields are ignored.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SandboxInfo {
    pub name: String,
    pub agent: String,
    pub status: String,
}

/// One entry of `sbx ls --json` with its shape and lifetime (`cpus`, `memory_mib`, `expires_at`,
/// which a cloud sandbox has, S14, and `created_at`); a field `sbx` leaves out is `None`, other
/// fields are ignored.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SandboxDetail {
    pub name: String,
    pub status: String,
    #[serde(default)]
    pub cpus: Option<u32>,
    #[serde(default)]
    pub memory_mib: Option<u64>,
    #[serde(default)]
    pub expires_at: Option<String>,
    /// When `sbx` created it, as `sbx` writes it (`2026-10-24T08:02:25.656712Z`): what `status`
    /// shows a local sandbox's age from (issue 92).
    #[serde(default)]
    pub created_at: Option<String>,
    /// A stopped cloud sandbox's TTL is paused (`sbx` 0.55.2, S19 part 2): it has no
    /// `expires_at` and never expires (milestone 6, P3). `false` when `sbx` leaves it out.
    #[serde(default)]
    pub ttl_paused: bool,
}

/// What [`SandboxBackend::copy_out`] found at the sandbox's path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyOut {
    Copied,
    /// Nothing there; nothing was written on the host.
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateSpec {
    pub name: String,
    pub agent: String,
    /// The folder mounted as the sandbox's workspace; `None` for a cloud sandbox, which has none
    /// (S14 Q1).
    pub workspace: Option<PathBuf>,
    pub cpus: u32,
    pub memory: String,
    /// Always passed explicitly: without `--skills`, `sbx` falls back to its
    /// own `skills.defaultMode` setting, which could be `readwrite`.
    pub skills: SkillsStore,
    /// Mixin kit directories, passed as `--kit` in this order.
    pub kits: Vec<PathBuf>,
    /// A saved template's tag, passed as `-t TAG --pull never` (S11); the agent's own image when
    /// `None`.
    pub template: Option<String>,
    /// Hosts passed as `--deny-network`, which win over the agent kit's own allow rule (decision
    /// 221).
    pub deny_network: Vec<String>,
    /// Hosts passed as `--allow-network` to a cloud create, `:443` added to a host without a
    /// port: under the account's deny-all a cloud sandbox reaches nothing else, its kits' allow
    /// lists included (decision 361). Empty for a local create.
    pub allow_network: Vec<String>,
    /// `--ttl` with `--on-timeout delete` (decisions 259, 263): every cloud sandbox has one, a
    /// local sandbox none.
    pub ttl: Option<std::time::Duration>,
}

/// Where a sandbox runs (milestone 4, decisions 253, 262): on this machine, or in Docker Cloud
/// Sandboxes, where every `sbx` call takes `--cloud`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Location {
    #[default]
    Local,
    Cloud,
}

impl Location {
    pub fn as_str(self) -> &'static str {
        match self {
            Location::Local => "local",
            Location::Cloud => "cloud",
        }
    }
}

/// A TTL as `sbx create --ttl` takes it (decision 263): whole minutes, part of a minute rounded
/// up, written `<h>h<m>m`, `<h>h` when the minutes are 0, or `<m>m` under an hour.
pub fn ttl_arg(ttl: std::time::Duration) -> String {
    let minutes = whole_minutes(ttl);
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m}m"),
        (h, 0) => format!("{h}h"),
        (h, m) => format!("{h}h{m}m"),
    }
}

/// `ttl` in minutes, part of a minute counting as a whole one.
pub fn whole_minutes(ttl: std::time::Duration) -> u64 {
    ttl.as_secs()
        .saturating_add(u64::from(ttl.subsec_nanos() > 0))
        .div_ceil(60)
}

/// How `sbx`'s shared skills store is mounted (decision 46). sbxm never uses
/// `readwrite`: an agent could plant skills that every other sandbox loads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SkillsStore {
    #[default]
    ReadOnly,
    Off,
}

impl SkillsStore {
    pub fn as_arg(self) -> &'static str {
        match self {
            SkillsStore::ReadOnly => "readonly",
            SkillsStore::Off => "off",
        }
    }
}
