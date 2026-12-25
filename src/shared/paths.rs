//! Where a host path is inside a sandbox.

use std::path::{Path, PathBuf};

/// Where `sbx` mounts a host workspace inside the sandbox: at its own path in
/// forward-slash form with a lowercase drive letter, so `E:\x\y` is `/e/x/y`.
pub fn in_sandbox_path(host: &Path) -> PathBuf {
    let text = host.to_string_lossy().replace(char::from(92), "/");
    let bytes = text.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        PathBuf::from(format!("/{}{}", text[..1].to_lowercase(), &text[2..]))
    } else {
        PathBuf::from(text)
    }
}
