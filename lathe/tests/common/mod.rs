//! What `lathe`'s test binaries share: the launcher, a config of their own and the hint block.

use std::path::{Path, PathBuf};

use assert_cmd::Command;
use sbxm::hint::Shell;
use tempfile::TempDir;

/// `lathe` with its config in `config_dir`, never the real one.
pub fn lathe(config_dir: &Path) -> Command {
    let mut command = Command::cargo_bin("lathe").unwrap();
    command.env("SBXM_CONFIG_DIR", config_dir);
    command
}

pub fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// `path` as the process sees itself: links resolved on Unix, the platform's separators on
/// Windows (where cargo names a binary with both).
pub fn real_path(path: PathBuf) -> PathBuf {
    if cfg!(windows) {
        path.components().collect()
    } else {
        std::fs::canonicalize(path).unwrap()
    }
}

/// The program a hint printed by `lathe` names.
pub fn program() -> String {
    let exe = real_path(assert_cmd::cargo::cargo_bin("lathe"));
    Shell::HOST.program(&exe.to_string_lossy())
}

/// A config dir with a config, its base dir and a working directory, all in one temp dir.
pub struct Env {
    tmp: TempDir,
}

impl Env {
    pub fn new() -> Self {
        let env = Env {
            tmp: TempDir::new().unwrap(),
        };
        for dir in [env.config_dir(), env.base_dir(), env.work_dir()] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let base = toml::Value::String(env.base_dir().to_str().unwrap().to_owned());
        std::fs::write(
            env.config_dir().join("config.toml"),
            format!("base_dir = {base}\n\n[resources]\ncpus = 4\nmemory = \"8g\"\n"),
        )
        .unwrap();
        env
    }

    pub fn config_dir(&self) -> PathBuf {
        self.tmp.path().join("config")
    }

    pub fn base_dir(&self) -> PathBuf {
        self.tmp.path().join("base")
    }

    pub fn work_dir(&self) -> PathBuf {
        real_path(self.tmp.path().to_owned()).join("work")
    }

    /// The block that follows a hint of a command run in [`Self::work_dir`].
    pub fn block(&self) -> String {
        format!(
            "to run the commands above as this one ran, first:\n  {}\n  {}\n",
            Shell::HOST.cd(&self.work_dir().to_string_lossy()),
            Shell::HOST.set_config_dir(&self.config_dir().to_string_lossy()),
        )
    }
}
