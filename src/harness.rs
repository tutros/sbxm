//! The harnesses sbxm can create sandboxes for (decision 68).

use std::borrow::Cow;
use std::path::PathBuf;

use anyhow::{Result, bail};

use crate::backend::{SandboxBackend, SkillsStore, Stdin, not_on_sbx_yet};
use crate::config::Profile;
use crate::headless::{self, HeadlessOpts, HeadlessResult};

/// `sbx`'s built-in agent of the same name, or Pi's kit (decision 73).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum Harness {
    #[default]
    Claude,
    Codex,
    Pi,
    Antigravity,
}

/// The Pi kit on Docker Hub, pinned to an immutable tag (decision 73). `sbx`
/// allows `docker.io/` by default, so no `kit.allowedSources` change is needed.
const PI_KIT: &str = "docker.io/sbx/pi-kit:20260924-d058fedc156325f87612d9bcd9bd313ab74ba100";

/// Removes `sbx`'s `mcp-gateway` entry from Antigravity's MCP config, then
/// `exec`s the command given as its arguments (issue 287). `agy` waits for
/// that server on every turn and never connects, and `sbx` writes the entry
/// back whenever the sandbox starts, so the removal runs in the same `sbx exec`
/// as `agy`. Every other server stays; a missing file, a file without the
/// entry, or one `jq` can't read is left as it is, and the command runs anyway.
const DROP_MCP_GATEWAY: &str = r#"f="$HOME/.gemini/config/mcp_config.json"; if [ -f "$f" ] && jq -e '.mcpServers | has("mcp-gateway")' "$f" >/dev/null 2>&1; then t="$f.sbxm-tmp.$$"; if jq 'del(.mcpServers["mcp-gateway"])' "$f" >"$t" 2>/dev/null; then mv -f "$t" "$f" 2>/dev/null || rm -f "$t"; else rm -f "$t"; fi; fi; exec "$@""#;

/// The Antigravity kit on Docker Hub, pinned to an immutable tag (decision
/// 104; the same image as `latest` on 2026-09-28, looked up 2026-09-29).
const ANTIGRAVITY_KIT: &str =
    "docker.io/sbx/antigravity-kit:20260928-7da9425e640d172e36abe6de3499a1c75d416c0f";

/// The model a headless Antigravity run uses when none is set (issue 314, the user's choice of
/// 2026-10-24): without `--model`, `agy` picks its own and its output never names it.
const ANTIGRAVITY_DEFAULT_MODEL: &str = "gemini-3.8-flash-medium";

/// The Anthropic hosts of the `claude` agent's built-in list (S17, decision 264).
const CLAUDE_PROVIDER_HOSTS: [&str; 3] =
    ["api.anthropic.com", "claude.ai", "console.anthropic.com"];

/// The OpenAI hosts the built-in `codex` kit allows (decision 221); S19 part 2 reached the
/// provider with all six under deny-all.
const CODEX_PROVIDER_HOSTS: [&str; 6] = [
    "api.openai.com",
    "openai.com",
    "auth.openai.com",
    "chatgpt.com",
    "files.openai.com",
    "releases.openai.com",
];

/// The Anthropic hosts the built-in `pi` kit allows: the provider host (decision 323; provider
/// secret `anthropic`) and the host Pi refreshes its OAuth token on (decision 324).
const PI_PROVIDER_HOSTS: [&str; 2] = ["api.anthropic.com", "platform.claude.com"];

/// `sbx` 0.55 writes a kit's `agent-context@2` body to a file nothing links into what the agent
/// reads (decision 367); every create and `doctor` say so.
pub const REFERENCE_UNDELIVERED: &str =
    "instructions.reference is set, but sbx 0.55 doesn't deliver it to the agent";

/// The follow-up issue that brings Pi and Antigravity to `sbx` 0.55.
pub const FOLLOW_UP: u32 = 753;

impl Harness {
    /// Refuses creating a sandbox for Pi or Antigravity on an `sbx` without their kits
    /// (decision 358). `at` says where the harness was chosen (`"worker: "`, or empty). The
    /// names still parse, so old state files and configs keep loading.
    pub fn check_on_sbx(self, at: &str, backend: &dyn SandboxBackend) -> Result<()> {
        let deferred = matches!(self, Harness::Pi | Harness::Antigravity);
        if deferred && !backend.runs_deferred_features() {
            let thing = format!("{at}the {} harness", self.as_str());
            bail!("{}", not_on_sbx_yet(&thing, FOLLOW_UP));
        }
        Ok(())
    }

    /// The `sbx` agent name, also used in sandbox names and state keys.
    pub fn as_str(self) -> &'static str {
        match self {
            Harness::Claude => "claude",
            Harness::Codex => "codex",
            Harness::Pi => "pi",
            Harness::Antigravity => "antigravity",
        }
    }

    /// The agent argument of `sbx create`: the kit ref for Pi, which isn't
    /// built into `sbx`.
    pub fn agent_arg(self) -> &'static str {
        self.agent_kit().unwrap_or_else(|| self.as_str())
    }

    /// The `sbx` service secret this harness's provider calls need (decision
    /// 98). Antigravity uses it as a Gemini API key (the kit sets
    /// `modelProvider: gemini`; decision 137).
    pub fn provider_secret(self) -> &'static str {
        match self {
            Harness::Claude | Harness::Pi => "anthropic",
            Harness::Codex => "openai",
            Harness::Antigravity => "google",
        }
    }

    /// The hosts this harness's provider calls reach, without a port (P1 of milestone 6): a cloud
    /// sandbox under deny-all reaches them only through its create's allows (decision 361). None
    /// for Antigravity, which sbxm knows no list for.
    pub fn provider_hosts(self) -> &'static [&'static str] {
        match self {
            Harness::Claude => &CLAUDE_PROVIDER_HOSTS,
            Harness::Codex => &CODEX_PROVIDER_HOSTS,
            Harness::Pi => &PI_PROVIDER_HOSTS,
            Harness::Antigravity => &[],
        }
    }

    /// The pinned external kit this harness's sandbox is created from, if it
    /// isn't an `sbx` built-in. Part of the config hash, so a re-pin shows as
    /// drift (decisions 73, 104).
    pub fn agent_kit(self) -> Option<&'static str> {
        match self {
            Harness::Pi => Some(PI_KIT),
            Harness::Antigravity => Some(ANTIGRAVITY_KIT),
            _ => None,
        }
    }

    /// The model sbxm passes to a headless run of this harness when none is set (issue 314).
    /// `None` leaves the choice to the harness itself.
    pub fn default_model(self) -> Option<&'static str> {
        match self {
            Harness::Antigravity => Some(ANTIGRAVITY_DEFAULT_MODEL),
            _ => None,
        }
    }

    /// `model`, else [`Self::default_model`]: the model a headless run uses and its record names.
    pub fn model_or_default(self, model: Option<&str>) -> Option<String> {
        model.or(self.default_model()).map(str::to_owned)
    }

    /// The always-loaded user-level instructions file, relative to home
    /// (decisions 37, 49).
    pub fn instructions_file(self) -> PathBuf {
        match self {
            Harness::Claude => PathBuf::from(".claude").join("CLAUDE.md"),
            Harness::Codex => PathBuf::from(".codex").join("AGENTS.md"),
            Harness::Pi => PathBuf::from(".pi").join("agent").join("AGENTS.md"),
            // Verified on real sbx (M2a P5): `agy -p` loads `~/.gemini/AGENTS.md`
            // (and GEMINI.md), but not the same names in `~/.gemini/antigravity-cli/`.
            Harness::Antigravity => PathBuf::from(".gemini").join("AGENTS.md"),
        }
    }

    /// The headless command `headless::run` executes in the sandbox (S5).
    pub fn headless_argv(self, prompt: &str, opts: &HeadlessOpts) -> Result<Vec<String>> {
        self.require_headless()?;
        let model = self.model_or_default(opts.model.as_deref());
        let model_flag = |flag: &str| -> Vec<String> {
            model
                .iter()
                .flat_map(|m| [flag.to_owned(), m.clone()])
                .collect()
        };
        let mut argv: Vec<String> = match self {
            Harness::Codex => {
                let mut argv: Vec<String> = ["codex", "exec"].map(str::to_owned).into();
                argv.extend(model_flag("-m"));
                if opts.high_effort {
                    argv.extend(["-c", "model_reasoning_effort=high"].map(str::to_owned));
                }
                argv.push("--json".to_owned());
                argv
            }
            Harness::Antigravity => {
                let mut argv: Vec<String> =
                    ["sh", "-c", DROP_MCP_GATEWAY, "sh", "agy", "-p", prompt]
                        .map(str::to_owned)
                        .into();
                argv.extend(model_flag("--model"));
                argv.extend(
                    [
                        "--output-format",
                        "stream-json",
                        "--dangerously-skip-permissions",
                    ]
                    .map(str::to_owned),
                );
                argv
            }
            _ => {
                let mut argv: Vec<String> = ["claude", "-p", prompt].map(str::to_owned).into();
                if let Some(session) = &opts.resume {
                    argv.extend(["--resume".to_owned(), session.clone()]);
                }
                argv.extend(model_flag("--model"));
                argv.extend(["--output-format", "stream-json", "--verbose"].map(str::to_owned));
                argv
            }
        };
        argv.extend(
            self.git_repo_workaround(opts.is_git_repo)
                .map(str::to_owned),
        );
        argv.extend(self.budget_flag(opts.budget_usd).unwrap_or_default());
        if self == Harness::Codex {
            argv.push(prompt.to_owned());
        }
        Ok(argv)
    }

    /// How stdin is wired for the headless command. `codex exec` blocks on a
    /// stdin that is attached but never closed, so it gets an empty pipe (S5).
    pub fn stdin(self) -> Stdin {
        match self {
            Harness::Codex => Stdin::Piped(String::new()),
            _ => Stdin::Closed,
        }
    }

    /// The flag that lets the command run outside a git repository, needed
    /// for an unseeded workspace (decision 113).
    pub fn git_repo_workaround(self, is_git_repo: bool) -> Option<&'static str> {
        match (self, is_git_repo) {
            (Harness::Codex, false) => Some("--skip-git-repo-check"),
            _ => None,
        }
    }

    /// The flag that caps a run's cost, if the harness has one (S5).
    pub fn budget_flag(self, budget_usd: Option<f64>) -> Option<Vec<String>> {
        match (self, budget_usd) {
            (Harness::Claude, Some(usd)) => {
                Some(vec!["--max-budget-usd".to_owned(), usd.to_string()])
            }
            _ => None,
        }
    }

    /// Parses the headless command's stdout, best-effort on truncated output.
    pub fn parse_headless_output(self, raw: &str) -> Result<HeadlessResult> {
        self.require_headless()?;
        Ok(match self {
            Harness::Codex => headless::parse_codex(raw),
            Harness::Antigravity => headless::parse_antigravity(raw),
            _ => headless::parse_claude(raw),
        })
    }

    fn require_headless(self) -> Result<()> {
        if !matches!(
            self,
            Harness::Claude | Harness::Codex | Harness::Antigravity
        ) {
            bail!(
                "{} has no headless adapter; use claude, codex or antigravity",
                self.as_str()
            );
        }
        Ok(())
    }

    /// A warning for each configured setting this harness can't apply in
    /// `sandbox`, so nothing is dropped silently (decision 11).
    pub fn unsupported(self, profile: &Profile, sandbox: &str) -> Vec<String> {
        let name = self.as_str();
        let mut warnings = Vec::new();
        if self != Harness::Claude {
            if !profile.claude_home_files.is_empty() {
                warnings.push(format!(
                    "harness.claude.home_files is set, but {name} sandboxes don't support it: \
                     none of its files reach {sandbox}"
                ));
            }
            if profile.claude_managed_settings.is_some() {
                warnings.push(format!(
                    "harness.claude.managed_settings is set, but {name} sandboxes don't support \
                     it: its settings (hooks included) don't reach {sandbox}"
                ));
            }
        }
        // The sbx skills store doesn't serve Pi (decisions 46, 72, 78),
        // and isn't known to serve Antigravity (not on decision 46's list; an empty
        // store can't be observed without changing it).
        if matches!(self, Harness::Pi | Harness::Antigravity)
            && profile.skills_store != SkillsStore::Off
        {
            warnings.push(format!(
                "skills.store is \"{}\", but {name} sandboxes don't support it: the sbx skills \
                 store's skills don't reach {sandbox}; set skills.store = \"off\" to silence this",
                profile.skills_store.as_arg()
            ));
        }
        if profile.reference_instructions.is_some() {
            warnings.push(format!(
                "{REFERENCE_UNDELIVERED}: it doesn't reach {sandbox} (issue #748); remove it to \
                 silence this"
            ));
        }
        warnings
    }

    /// Environment variables sbxm sets in every sandbox of this harness, in
    /// its own mixin and its config hash. Claude's turn off the signed-in
    /// account's claude.ai connectors, which reach its connected services
    /// through Anthropic's MCP proxy past the egress allow list; MCP servers
    /// registered in `sbx` are unaffected (issue 381, spike S18).
    pub fn kit_env(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Harness::Claude => &[("ENABLE_CLAUDEAI_MCP_SERVERS", "false")],
            _ => &[],
        }
    }

    /// `profile` without the Claude-only settings: what reaches this
    /// harness's sandbox, and so what its kit and hash cover (decision 69).
    /// `skills.store` stays, since it's still passed to `sbx create`.
    pub fn applied(self, profile: &Profile) -> Cow<'_, Profile> {
        if self == Harness::Claude {
            return Cow::Borrowed(profile);
        }
        let mut applied = profile.clone();
        applied.claude_home_files.clear();
        applied.claude_managed_settings = None;
        Cow::Owned(applied)
    }
}
