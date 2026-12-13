//! Small file helpers for the per-user TOML stores.

use std::io::Write;
use std::path::Path;
use std::time::Duration;

use anyhow::Context;

/// Atomically replace `path` with `bytes`.
///
/// The content is written to a **uniquely named** sibling temp file (so two saves
/// can never collide on one fixed `*.toml.tmp` name) and fsynced, then renamed over
/// the destination. On Windows both the create and the rename are retried a few
/// times: a freshly written temp file can be held for a moment by real-time
/// antivirus or the search indexer, which surfaces as a spurious
/// "Failed to write …tmp" even though the folder and permissions are fine.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let dir = path
        .parent()
        .with_context(|| format!("{} has no parent directory", path.display()))?;
    std::fs::create_dir_all(dir)
        .with_context(|| format!("Failed to create directory {}", dir.display()))?;

    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "store".to_string());
    let tmp = dir.join(format!(".{file_name}.{}.tmp", std::process::id()));
    // A previous crash could have left our named temp behind; start clean.
    let _ = std::fs::remove_file(&tmp);

    write_with_retry(&tmp, bytes).with_context(|| format!("Failed to write {}", tmp.display()))?;

    rename_with_retry(&tmp, path)
        .with_context(|| format!("Failed to rename {} to {}", tmp.display(), path.display()))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }

    Ok(())
}

fn write_with_retry(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut attempt = 0u32;
    loop {
        match write_once(path, bytes) {
            Ok(()) => return Ok(()),
            Err(_) if attempt < 6 => {
                let _ = std::fs::remove_file(path);
                backoff(attempt);
                attempt += 1;
            }
            Err(e) => return Err(e),
        }
    }
}

fn write_once(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = std::fs::File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn rename_with_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut attempt = 0u32;
    loop {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(_) if attempt < 6 => {
                backoff(attempt);
                attempt += 1;
            }
            Err(e) => {
                let _ = std::fs::remove_file(from);
                return Err(e);
            }
        }
    }
}

fn backoff(attempt: u32) {
    // 10, 20, 40, 80, 160, 320 ms — short enough to stay imperceptible.
    let ms = 10u64 * (1u64 << attempt.min(6));
    std::thread::sleep(Duration::from_millis(ms));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("omnyssh-fsx-{tag}-{}", std::process::id()))
    }

    #[test]
    fn writes_then_replaces_without_leaving_a_temp() {
        let dir = scratch("replace");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("store.toml");

        atomic_write(&path, b"a = 1\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "a = 1\n");

        atomic_write(&path, b"b = 2\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "b = 2\n");

        let tmp = dir.join(format!(".store.toml.{}.tmp", std::process::id()));
        assert!(!tmp.exists(), "temp file must not survive a successful write");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn creates_missing_parent_directories() {
        let dir = scratch("mkdir").join("nested").join("deep");
        let path = dir.join("store.toml");
        atomic_write(&path, b"x = 1\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "x = 1\n");
        std::fs::remove_dir_all(scratch("mkdir")).ok();
    }
}
