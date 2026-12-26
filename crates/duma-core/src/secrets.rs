//! The rotating refresh token and its authenticated owner persist between launches.
use crate::paths::{Channel, Paths};
use keyring::{Entry, Error};
use std::path::Path;

fn entry() -> Result<Entry, Error> {
    Entry::new(Channel::current().display_name(), "supabase-refresh-token")
}

// The local lock survives a failed credential deletion or a crash during
// logout. It never identifies an owner or grants access without the keyring.
fn lock_path() -> std::path::PathBuf {
    Paths::for_channel(Channel::current())
        .root
        .join("session-state")
}

fn locked(path: &Path) -> std::io::Result<bool> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(bytes != b"active"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub(crate) fn load() -> anyhow::Result<Option<String>> {
    if locked(&lock_path())? {
        return Ok(None);
    }
    match entry()?.get_password() {
        Err(Error::NoEntry) => Ok(None),
        result => Ok(Some(result?)),
    }
}

pub(crate) fn save(token: Option<&str>) -> anyhow::Result<()> {
    persist(&lock_path(), token, |value| {
        let entry = entry()?;
        match value {
            Some(token) => entry.set_password(token)?,
            None => match entry.delete_credential() {
                Err(Error::NoEntry) => (),
                result => result?,
            },
        }
        Ok(())
    })
}

fn persist(
    path: &Path,
    token: Option<&str>,
    write: impl FnOnce(Option<&str>) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    if token.is_none() {
        // Always try both. Either one prevents an old login from reopening.
        let lock = std::fs::write(path, b"locked");
        write(None)?;
        lock?;
    } else {
        write(token)?;
        if locked(path)? {
            std::fs::write(path, b"active")?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_keyring_deletion_stays_locked_until_a_successful_login() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session-state");
        assert!(!locked(&path).unwrap());
        for value in [None, Some("failed")] {
            assert!(persist(&path, value, |_| anyhow::bail!("keyring unavailable")).is_err());
            assert!(locked(&path).unwrap());
        }
        persist(&path, Some("new"), |_| Ok(())).unwrap();
        assert!(!locked(&path).unwrap());
        std::fs::write(&path, b"").unwrap();
        assert!(locked(&path).unwrap());
    }
}
