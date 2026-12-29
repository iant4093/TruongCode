//! Local, interactive account transfer. We never send a plaintext backup
//! to a terminal, pipeline or shell process.
use std::{
    collections::BTreeMap,
    fs,
    io::{self, IsTerminal, Read, Write},
    path::{Path, PathBuf},
};

use opencode_core::ModelCatalog;
use opencode_integrations::config::{
    catalog_for, AuthRevision, AuthStore, ConfigError, ConfigPaths,
};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

use super::{read_masked_input, CliError};
use crate::{
    local_context::file,
    runtime::{self, EXIT_SUCCESS},
};

// Match AuthStore's existing backup limit at entry, before confirmation.
const MAX_PASSPHRASE_BYTES: usize = 4096;
const PASSPHRASE_REQUIREMENTS: &str =
    "Use a backup passphrase of at least 12 characters and at most 4096 bytes.";

fn require_terminal() -> Result<(), CliError> {
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return Err(CliError::Message(
            "Open an interactive terminal to enter the profile backup passphrase.".into(),
        ));
    }
    Ok(())
}

fn passphrase(prompt: &str) -> Result<Zeroizing<String>, CliError> {
    let result = read_masked_input(Some(&format!("{prompt}: ")), MAX_PASSPHRASE_BYTES);
    eprintln!();
    match result {
        Ok(value) => Ok(Zeroizing::new(value)),
        Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
            Err(CliError::Message(PASSPHRASE_REQUIREMENTS.into()))
        }
        Err(error) => Err(error.into()),
    }
}

fn changed() -> CliError {
    CliError::Message("The backup location, account or provider changed. Review it again.".into())
}

// A new store may not have its own directory yet. Bind the nearest existing
// folder by identity and the rest of the path by name without creating it.
struct Destination {
    folder: PathBuf,
    identity: file::Stamp,
    resolved: PathBuf,
}

impl Destination {
    fn capture(path: &Path) -> Result<Self, CliError> {
        let full = std::path::absolute(path).map_err(|_| changed())?;
        let mut ancestor = full.parent().ok_or_else(changed)?;
        loop {
            match ancestor.symlink_metadata() {
                Ok(_) => break,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    ancestor = ancestor.parent().ok_or_else(changed)?;
                }
                Err(_) => return Err(changed()),
            }
        }
        let folder = ancestor.canonicalize().map_err(|_| changed())?;
        let identity = file::stamp(&folder, true).map_err(|_| changed())?;
        let resolved = folder.join(full.strip_prefix(ancestor).map_err(|_| changed())?);
        Ok(Self {
            folder,
            identity,
            resolved,
        })
    }

    fn verify(&self, path: &Path) -> Result<(), CliError> {
        let current = Self::capture(path)?;
        if current.resolved != self.resolved
            || !file::stamp(&self.folder, true).is_ok_and(|now| self.identity.same_object(now))
        {
            return Err(changed());
        }
        Ok(())
    }
}

fn revisions(paths: &ConfigPaths) -> Result<BTreeMap<String, AuthRevision>, CliError> {
    Ok(paths.auth_store().backup_revisions()?)
}

// Only the backup reader knows the IDs inside the encrypted file. Give it
// the routes that still match the original review. Its ordinary validation
// rejects the whole restore if even one requested provider is missing.
struct Review {
    catalog: ModelCatalog,
    accounts: BTreeMap<String, AuthRevision>,
}

impl Review {
    fn capture(paths: &ConfigPaths) -> Result<Self, CliError> {
        Ok(Self {
            catalog: catalog_for(paths)?,
            accounts: revisions(paths)?,
        })
    }

    fn checked(
        mut self,
        paths: &ConfigPaths,
        exporting: bool,
        selected: Option<&str>,
    ) -> Result<Self, CliError> {
        let latest = catalog_for(paths).map_err(|_| changed())?;
        let current = revisions(paths).map_err(|_| changed())?;
        let unchanged = |id: &str| self.accounts.get(id) == current.get(id);
        if exporting
            && self
                .accounts
                .keys()
                .chain(current.keys())
                .any(|id| selected.is_none_or(|name| name == id) && !unchanged(id))
        {
            return Err(changed());
        }
        self.catalog.providers.retain(|provider| {
            unchanged(&provider.id) && latest.provider(&provider.id) == Some(provider)
        });
        Ok(self)
    }
}

fn redirected_stdout() -> Result<(), CliError> {
    if io::stdout().is_terminal() {
        return Err(CliError::Message(
            "Redirect stdout to receive an encrypted backup or choose a new file with --output."
                .into(),
        ));
    }
    Ok(())
}

pub(super) fn export(
    provider: Option<&str>,
    all: bool,
    output: Option<&Path>,
    stdout: bool,
) -> Result<i32, CliError> {
    require_terminal()?;
    if all == provider.is_some() {
        return Err(CliError::Message("Choose a provider or --all.".into()));
    }
    let destination = match (output, stdout) {
        (Some(path), false) => {
            if path.try_exists()? {
                return Err(CliError::Message(
                    "Choose a new backup file. The destination already exists.".into(),
                ));
            }
            Some((path, Destination::capture(path)?))
        }
        (None, true) => {
            redirected_stdout()?;
            None
        }
        _ => {
            return Err(CliError::Message(
                "Choose either --output or --stdout.".into(),
            ))
        }
    };
    let paths = runtime::config_paths(&runtime::current_workspace_root()?)?;
    let review = Review::capture(&paths)?;
    // Only prompt for a selection that existed at review time. The store and
    // catalog are still checked again after confirmation.
    if review.accounts.is_empty() || provider.is_some_and(|id| !review.accounts.contains_key(id)) {
        return Err(ConfigError::Invalid {
            path: paths.auth_file,
            message:
                "No saved profiles for that selection. Use auth list to see available profiles."
                    .into(),
        }
        .into());
    }
    let password = passphrase("New backup passphrase (at least 12 characters)")?;
    if password.trim().chars().count() < 12 {
        return Err(CliError::Message(PASSPHRASE_REQUIREMENTS.into()));
    }
    if password.as_str() != passphrase("Repeat passphrase")?.as_str() {
        return Err(CliError::Message("Passphrases did not match.".into()));
    }
    let review = review.checked(&paths, true, provider)?;
    let bytes = paths.auth_store().encrypted_backup_if_current(
        &review.catalog,
        provider,
        &password,
        &review.accounts,
    )?;
    drop(password);
    if let Some((path, destination)) = destination {
        destination.verify(path)?;
        write_new(path, &bytes)?;
        eprintln!("Encrypted backup saved. Keep the passphrase separately.");
    } else {
        // Do not leak status text into a pipeline. Only the fully encoded,
        // revalidated backup is written, after both private prompts.
        redirected_stdout()?;
        let mut out = io::stdout().lock();
        out.write_all(&bytes)?;
        out.flush()?;
        eprintln!("Encrypted backup written to stdout. Keep the passphrase separately.");
    }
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

struct BackupFile {
    bytes: Zeroizing<Vec<u8>>,
    stamp: file::Stamp,
}

fn read_backup(path: &Path) -> Result<BackupFile, CliError> {
    let metadata = fs::symlink_metadata(path)?;
    let limit = AuthStore::BACKUP_MAX_BYTES;
    if !metadata.is_file() || metadata.len() > limit as u64 {
        return Err(CliError::Message(
            "Select a regular profile backup file of at most 1 MiB.".into(),
        ));
    }
    // Resolve a user-selected relative name, then verify the open object
    // against the original name on both sides of the bounded read.
    let stamp = file::stamp(path, false).map_err(|_| changed())?;
    let resolved = path.canonicalize().map_err(|_| changed())?;
    let input = file::open(&resolved, false).map_err(|_| changed())?;
    file::verify(path, &input, stamp).map_err(|_| changed())?;
    let mut bytes = Zeroizing::new(Vec::new());
    (&input).take(limit as u64 + 1).read_to_end(&mut bytes)?;
    file::verify(path, &input, stamp).map_err(|_| changed())?;
    if bytes.len() > limit {
        return Err(CliError::Message("Backup exceeds 1 MiB.".into()));
    }
    if bytes.len() as u64 != stamp.length {
        return Err(changed());
    }
    Ok(BackupFile { bytes, stamp })
}

pub(super) fn import(
    path: Option<&Path>,
    dry_run: bool,
    opencode: Option<&str>,
) -> Result<i32, CliError> {
    let review = |bytes: &[u8], source| match opencode {
        Some(provider) => migrate(bytes, source, dry_run, provider),
        None => restore(bytes, source, dry_run),
    };
    let Some(path) = path else {
        return super::interactive::with_backup_input(
            AuthStore::BACKUP_MAX_BYTES,
            opencode.is_some(),
            |bytes| review(bytes, None),
        );
    };
    if opencode.is_some() {
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() || !io::stderr().is_terminal()
        {
            return Err(CliError::Message(
                "Open an interactive terminal to review the OpenCode import.".into(),
            ));
        }
    } else {
        require_terminal()?;
    }
    let input = read_backup(path)?;
    review(&input.bytes, Some((path, input.stamp)))
}

fn verify_source(bytes: &[u8], source: Option<(&Path, file::Stamp)>) -> Result<(), CliError> {
    if let Some((path, stamp)) = source {
        if file::stamp(path, false).ok() != Some(stamp) {
            return Err(changed());
        }
        let checked = read_backup(path).map_err(|_| changed())?;
        if checked.stamp != stamp || checked.bytes.as_slice() != bytes {
            return Err(changed());
        }
    }
    Ok(())
}

fn migrate(
    bytes: &[u8],
    source: Option<(&Path, file::Stamp)>,
    dry_run: bool,
    provider: &str,
) -> Result<i32, CliError> {
    let paths = runtime::config_paths(&runtime::current_workspace_root()?)?;
    let destination = Destination::capture(&paths.auth_file)?;
    let review = Review::capture(&paths)?;
    let store = paths.auth_store();
    let (added, kept, ignored) =
        store.preview_opencode_if_current(&review.catalog, provider, bytes, &review.accounts)?;
    // The preview matches the exact bundled route before displaying it.
    // No labels, provider names or endpoint text come from the JSON.
    let route = review.catalog.provider(provider).ok_or_else(changed)?;
    eprintln!("OpenCode API keys for {provider} at {}", route.base_url);
    let profiles = |n| if n == 1 { "profile" } else { "profiles" };
    let entries = if ignored == 1 { "entry" } else { "entries" };
    eprintln!(
        "Would add {added} {}, keep {kept} existing and ignore {ignored} other {entries}.",
        profiles(added)
    );
    if review.accounts.contains_key(provider) {
        eprintln!("Your current profile stays selected.");
    } else {
        eprintln!("The active API key in the export becomes the selected profile.");
    }
    eprintln!("Profile names use opencode- and a stable ID. Labels and metadata are omitted.");
    if dry_run || added == 0 {
        eprintln!("No profiles changed.");
        return Ok(EXIT_SUCCESS);
    }
    if !super::confirm::ask("Save these API keys locally?")? {
        return Err(CliError::Message("Cancelled. No profiles changed.".into()));
    }
    verify_source(bytes, source)?;
    destination.verify(&paths.auth_file)?;
    let review = review.checked(&paths, false, None)?;
    let (added, kept, _) =
        store.restore_opencode_if_current(&review.catalog, provider, bytes, &review.accounts)?;
    eprintln!(
        "Imported {added} {}. Kept {kept} existing {}.",
        profiles(added),
        profiles(kept)
    );
    Ok(EXIT_SUCCESS)
}

fn restore(
    bytes: &[u8],
    source: Option<(&Path, file::Stamp)>,
    dry_run: bool,
) -> Result<i32, CliError> {
    let paths = runtime::config_paths(&runtime::current_workspace_root()?)?;
    let destination = Destination::capture(&paths.auth_file)?;
    let review = Review::capture(&paths)?;
    let password = passphrase("Backup passphrase")?;
    let review = review.checked(&paths, false, None)?;
    verify_source(bytes, source)?;
    destination.verify(&paths.auth_file)?;
    if dry_run {
        let (added, skipped) = paths.auth_store().preview_backup_if_current(
            &review.catalog,
            bytes,
            &password,
            &review.accounts,
        )?;
        let noun = |count| if count == 1 { "profile" } else { "profiles" };
        eprintln!("Import preview. Would add {added} saved {} and keep {skipped} matching {}. No profiles changed.",noun(added),noun(skipped));
        return Ok(EXIT_SUCCESS);
    }
    let (added, skipped) = paths.auth_store().restore_backup_if_current(
        &review.catalog,
        bytes,
        &password,
        &review.accounts,
    )?;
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
        assert_eq!(read_backup(&path).unwrap().bytes.as_slice(), b"first");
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
            assert_eq!(read_backup(&path).unwrap().bytes.as_slice(), b"first");
        }
        fs::File::create(&path)
            .unwrap()
            .set_len(AuthStore::BACKUP_MAX_BYTES as u64 + 1)
            .unwrap();
        assert!(read_backup(&path).is_err());
    }
}
