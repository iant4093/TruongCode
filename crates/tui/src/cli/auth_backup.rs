//! Local, interactive account transfer. We never send a plaintext backup
//! to a terminal, pipeline or shell process.
use std::{
    fs::{self, File},
    io::{self, IsTerminal, Read, Write},
    path::Path,
};

use opencode_integrations::config::{catalog_for, AuthStore};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

use super::{read_secret_line, CliError};
use crate::runtime::{self, EXIT_SUCCESS};

fn require_terminal() -> Result<(), CliError> {
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return Err(CliError::Message(
            "Open an interactive terminal to enter the profile backup passphrase.".into(),
        ));
    }
    Ok(())
}

fn passphrase(prompt: &str) -> Result<Zeroizing<String>, CliError> {
    eprint!("{prompt}: ");
    io::stderr().flush()?;
    let result = read_secret_line().map(Zeroizing::new);
    eprintln!();
    Ok(result?)
}

pub(super) fn export(provider: Option<&str>, all: bool, output: &Path) -> Result<i32, CliError> {
    require_terminal()?;
    if all == provider.is_some() {
        return Err(CliError::Message("Choose a provider or --all.".into()));
    }
    if output.try_exists()? {
        return Err(CliError::Message(
            "Choose a new backup file. The destination already exists.".into(),
        ));
    }
    let paths = runtime::config_paths(&runtime::current_workspace_root()?)?;
    let catalog = catalog_for(&paths)?;
    let password = passphrase("New backup passphrase (at least 12 characters)")?;
    if password.as_str() != passphrase("Repeat passphrase")?.as_str() {
        return Err(CliError::Message("Passphrases did not match.".into()));
    }
    let bytes = paths
        .auth_store()
        .encrypted_backup(&catalog, provider, &password)?;
    drop(password);
    write_new(output, &bytes)?;
    eprintln!("Encrypted backup saved. Keep the passphrase separately.");
    Ok(EXIT_SUCCESS)
}

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut out = NamedTempFile::new_in(parent)?;
    out.write_all(bytes)?;
    out.as_file().sync_all()?;
    out.persist_noclobber(path).map_err(|error| error.error)?;
    Ok(())
}

fn read_backup(path: &Path) -> Result<Vec<u8>, CliError> {
    let metadata = fs::symlink_metadata(path)?;
    let limit = AuthStore::BACKUP_MAX_BYTES;
    if !metadata.is_file() || metadata.len() > limit as u64 {
        return Err(CliError::Message(
            "Select a regular profile backup file of at most 1 MiB.".into(),
        ));
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(CliError::Message("Backup exceeds 1 MiB.".into()));
    }
    Ok(bytes)
}

pub(super) fn import(path: &Path) -> Result<i32, CliError> {
    require_terminal()?;
    let bytes = read_backup(path)?;
    let paths = runtime::config_paths(&runtime::current_workspace_root()?)?;
    let catalog = catalog_for(&paths)?;
    let password = passphrase("Backup passphrase")?;
    let (added, skipped) = paths
        .auth_store()
        .restore_backup(&catalog, &bytes, &password)?;
    eprintln!("Restored {added} profiles. Kept {skipped} existing profiles.");
    Ok(EXIT_SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_is_private_regular_and_never_clobbered() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("profiles with spaces");
        write_new(&path, b"first").unwrap();
        assert!(write_new(&path, b"second").is_err());
        assert_eq!(read_backup(&path).unwrap(), b"first");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        assert!(read_backup(root.path()).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::{symlink, PermissionsExt};
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
            let link = root.path().join("link");
            symlink(&path, &link).unwrap();
            assert!(read_backup(&link).is_err());
            assert!(write_new(&link, b"other").is_err());
            assert_eq!(read_backup(&path).unwrap(), b"first");
        }
        File::create(&path)
            .unwrap()
            .set_len(AuthStore::BACKUP_MAX_BYTES as u64 + 1)
            .unwrap();
        assert!(read_backup(&path).is_err());
    }
}
