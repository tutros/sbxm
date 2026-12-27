//! Shared test helpers. Each test crate uses only some of them.
#![allow(dead_code)]

pub mod cloud_slot;
pub mod git_trace;
pub mod slot;

use std::path::{Path, PathBuf};

use sbxm::backend::FakeBackend;
use sbxm::commands::new;
use tempfile::TempDir;

/// A temp dir holding `config/config.toml` whose `base_dir` is `base/`.
pub struct Env {
    pub tmp: TempDir,
}

impl Env {
    pub fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let env = Env { tmp };
        std::fs::create_dir_all(env.config_dir()).unwrap();
        std::fs::create_dir_all(env.base_dir()).unwrap();
        let base = toml::Value::String(env.base_dir().to_str().unwrap().to_owned());
        let profiles = toml::Value::String(env.profiles_dir().to_str().unwrap().to_owned());
        std::fs::write(
            env.config_dir().join("config.toml"),
            format!(
                "base_dir = {base}\nprofiles_dir = {profiles}\ndefault_profile = \"default\"\n\n\
                 [resources]\ncpus = 4\nmemory = \"8g\"\n"
            ),
        )
        .unwrap();
        env.write_profile("default", "description = \"test default\"\n");
        env
    }

    pub fn profiles_dir(&self) -> PathBuf {
        self.tmp.path().join("profiles")
    }

    /// Writes `<profiles_dir>/<name>/profile.toml`.
    pub fn write_profile(&self, name: &str, contents: &str) {
        let dir = self.profiles_dir().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("profile.toml"), contents).unwrap();
    }

    /// Writes top-level `lines` into the test config, before its `[resources]` table.
    pub fn set_config(&self, lines: &str) {
        let path = self.config_dir().join("config.toml");
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("{lines}\n{text}")).unwrap();
    }

    pub fn config_dir(&self) -> PathBuf {
        self.tmp.path().join("config")
    }

    pub fn base_dir(&self) -> PathBuf {
        self.tmp.path().join("base")
    }

    pub fn run(&self, project: &str, backend: &FakeBackend) -> anyhow::Result<()> {
        self.run_with(project, &new::Options::default(), backend)
    }

    pub fn run_with(
        &self,
        project: &str,
        options: &new::Options,
        backend: &FakeBackend,
    ) -> anyhow::Result<()> {
        new::run(
            &self.config_dir(),
            project,
            options,
            backend,
            &mut std::io::sink(),
        )
    }

    /// `.sbxm/<project>/kits/<hash-prefix>/common`: the one generated kit.
    pub fn kit_dir(&self, project: &str) -> PathBuf {
        let kits = self.base_dir().join(".sbxm").join(project).join("kits");
        let dirs: Vec<PathBuf> = std::fs::read_dir(&kits)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(dirs.len(), 1, "expected one hash dir in {}", kits.display());
        dirs[0].join("common")
    }

    /// `.sbxm/<project>/kits/<hash-prefix>/harness-claude`, next to `kit_dir`.
    pub fn harness_kit_dir(&self, project: &str) -> PathBuf {
        self.kit_dir(project).with_file_name("harness-claude")
    }

    /// A seed dir with `a.txt` and `sub/b.txt`, outside the base dir.
    pub fn seed(&self) -> PathBuf {
        let seed = self.tmp.path().join("seed");
        std::fs::create_dir_all(seed.join("sub")).unwrap();
        std::fs::write(seed.join("a.txt"), "a").unwrap();
        std::fs::write(seed.join("sub").join("b.txt"), "b").unwrap();
        seed
    }
}

/// `doctor`'s `docker` with the engine up and sbxm's builder made; any other call is an error.
pub fn docker_ready(args: &[&str]) -> Result<String, String> {
    match args {
        ["version", "--format", "{{.Server.Version}}"] => Ok("29.1.2\n".into()),
        ["buildx", "inspect", "sbxm"] => {
            Ok("Name:          sbxm\nDriver:        docker-container\n".into())
        }
        _ => Err(format!("unexpected docker call {args:?}")),
    }
}

/// A `docker` in `bin` whose every call fails as if the engine were down, for a test that runs
/// the real `sbxm doctor` with `bin` first on `PATH`: `doctor` then never creates a builder on
/// the machine running the tests.
#[cfg(unix)]
pub fn fake_docker_down(bin: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let docker = bin.join("docker");
    std::fs::write(
        &docker,
        "#!/bin/sh\necho 'fake docker: engine down' >&2\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A generated kit's `kit.yaml`, parsed.
pub fn kit_yaml(dir: &Path) -> serde_norway::Value {
    let text = std::fs::read_to_string(dir.join("kit.yaml")).unwrap();
    serde_norway::from_str(&text).unwrap()
}

/// The `config` of the capability `type` (e.g. `lifecycle@1`, without the
/// `com.docker.sandbox/` prefix) in the kit at `dir`, or `Null` when the kit
/// doesn't declare it.
pub fn kit_capability(dir: &Path, kind: &str) -> serde_norway::Value {
    let full = format!("com.docker.sandbox/{kind}");
    kit_yaml(dir)["capabilities"]
        .as_sequence()
        .into_iter()
        .flatten()
        .find(|c| c["type"].as_str() == Some(full.as_str()))
        .map(|c| c["config"].clone())
        .unwrap_or(serde_norway::Value::Null)
}

/// The content of the `lifecycle@1` file the kit at `dir` writes to `path`
/// (absolute, e.g. `/home/agent/.codex/AGENTS.md`), if it writes one.
pub fn kit_file(dir: &Path, path: &str) -> Option<String> {
    let config = kit_capability(dir, "lifecycle@1");
    config["files"]
        .as_sequence()?
        .iter()
        .find(|f| f["path"].as_str() == Some(path))
        .map(|f| f["content"].as_str().unwrap().to_owned())
}

/// The last `lines` lines of `path`, for a failure message (issue 693): `no <file name>` when it
/// can't be read, so building the message never panics.
pub fn file_tail(path: &Path, lines: usize) -> String {
    let Ok(text) = std::fs::read_to_string(path) else {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        return format!("no {name}");
    };
    text_tail(&text, lines)
}

/// The last `lines` lines of `text`, for a failure message (issue 693).
pub fn text_tail(text: &str, lines: usize) -> String {
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

/// Plain `git` for building fixtures; returns trimmed stdout.
/// A [`sbxm::disk::Guard`] that finds 1 GiB free on the drive of an existing sandbox state
/// folder in `env`, under the default threshold of 10 GiB (issue 210), and never really sleeps.
pub fn low_disk(env: &Env) -> sbxm::disk::Guard {
    let state = env.tmp.path().join("sbx-state");
    std::fs::create_dir_all(&state).unwrap();
    sbxm::disk::Guard {
        free_space: |_| Ok(1024 * 1024 * 1024),
        default_state_dir: Some(state),
        ignore: false,
        // A wait for space to come back takes no real time (issue 389).
        sleep: |_| {},
        slot: Default::default(),
    }
}

/// The start of the refusal [`low_disk`] leads to.
pub const LOW_DISK: &str = "only 1.0 GiB free on ";

/// `path` as a TOML string.
pub fn toml_path(path: &Path) -> String {
    toml::Value::String(path.to_str().unwrap().to_owned()).to_string()
}

pub fn git(dir: &Path, args: &[&str]) -> String {
    // Windows can briefly refuse git a file an indexer or antivirus holds (issue #39), which
    // shows up as "Permission denied" or "failed to write object"; the production runner
    // retries that, so the fixture does too.
    let mut out = None;
    for attempt in 0..5 {
        let run = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        let failed = !run.status.success();
        if failed {
            // Fixture git commands are deterministic, so a failure is environmental (a file lock
            // under load); say what it was, so the cause can be found, and try again.
            eprintln!(
                "fixture git {args:?} failed on attempt {}: {}",
                attempt + 1,
                String::from_utf8_lossy(&run.stderr).trim()
            );
        }
        out = Some(run);
        if !failed {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100 << attempt));
    }
    let out = out.unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// A directory link that needs no admin rights: a junction on Windows.
pub fn dir_link(link: &Path, target: &Path) {
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J failed");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

/// A symlink to a file. Unlike `dir_link`'s junction, a Windows file symlink
/// needs admin rights or Developer Mode, so tests using this helper are
/// unix-only.
#[cfg(unix)]
pub fn file_link(link: &Path, target: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

/// While it lives, deleting the folder tree holding `dir` fails, modeling a folder Windows holds
/// open or locked. On unix `dir` is made read-only, so nothing directly inside it can be deleted or
/// renamed away; `None` where that doesn't take (running as root), and the calling test then
/// returns early. On Windows `dir` itself is held open without delete sharing, so `dir` can't be
/// deleted or renamed (its contents still can); a guard that doesn't lock it panics rather than
/// letting the test pass without its assertions.
pub struct Undeletable(#[cfg(unix)] PathBuf, #[cfg(windows)] std::fs::File);

impl Undeletable {
    #[cfg(unix)]
    pub fn new(dir: &Path) -> Option<Self> {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let guard = Self(dir.to_owned());
        let probe = dir.join(".probe");
        if std::fs::create_dir(&probe).is_ok() {
            let _ = std::fs::remove_dir(&probe);
            return None;
        }
        Some(guard)
    }

    #[cfg(windows)]
    pub fn new(dir: &Path) -> Option<Self> {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 0x1;
        const FILE_SHARE_WRITE: u32 = 0x2;
        // Needed to open a folder at all.
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        let handle = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(dir)
            .unwrap();
        let probe = dir.with_file_name(".undeletable-probe");
        if std::fs::rename(dir, &probe).is_ok() {
            std::fs::rename(&probe, dir).unwrap();
            panic!("{} can still be renamed while held open", dir.display());
        }
        Some(Self(handle))
    }
}

impl Drop for Undeletable {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
        }
    }
}

/// A `Write` that fails on every call, modeling a screen that has already stopped taking output
/// (decision 185(e)) before a `--restart` command's own recovery runs.
#[derive(Default)]
pub struct AlwaysFails;

impl std::io::Write for AlwaysFails {
    fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("screen output failed"))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Err(std::io::Error::other("screen output failed"))
    }
}
