//! Interactive backups of saved provider accounts. No API key is resolved
//! through a provider, the environment, a workspace, or the OS keychain.
//!
//! V1 has a fixed header, 128-bit random salt, independent 96-bit nonce,
//! ciphertext, and authentication tag. The entire prefix is authenticated.
//! KDF parameters are fixed by the version, never taken from the input file.

use std::{
    collections::{btree_map::Entry, BTreeMap},
    num::NonZeroU32,
};

use opencode_core::{ModelCatalog, ProviderSpec};
use ring::{
    aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN},
    pbkdf2,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::{write_auth_file, AuthProvider, AuthStore, ConfigError};

const MAGIC: &[u8] = b"TruongCode profiles\0\x01";
const SALT_END: usize = MAGIC.len() + 16;
const HEADER_LEN: usize = SALT_END + NONCE_LEN;
const INVALID: &str = "Cannot open profile backup. Check the backup file and passphrase.";
const CREATE: &str = "Could not protect the profile backup.";
const ROUTE: &str = "A saved provider is missing or its endpoint, provider type or key setting changed. Check the model catalog before transferring profiles.";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Accounts {
    route: ProviderSpec,
    profiles: AuthProvider,
}

type Backup = BTreeMap<String, Accounts>;

impl AuthStore {
    /// Maximum total size of one encrypted profile backup.
    pub const BACKUP_MAX_BYTES: usize = 1024 * 1024;

    /// Export one saved provider, or all saved providers when the caller has
    /// requested that explicitly. Only authenticated ciphertext leaves here.
    pub fn encrypted_backup(
        &self,
        catalog: &ModelCatalog,
        provider: Option<&str>,
        passphrase: &str,
    ) -> Result<Vec<u8>, ConfigError> {
        if passphrase.trim().chars().count() < 12 || passphrase.len() > 4096 {
            return Err(self.invalid(
                "Use a backup passphrase of at least 12 characters and at most 4096 bytes.",
            ));
        }
        let mut backup = Backup::new();
        for (id, profiles) in self.load()?.providers {
            if provider.is_some_and(|selected| selected != id) {
                continue;
            }
            let route = catalog
                .provider(&id)
                .ok_or_else(|| self.invalid(ROUTE))?
                .clone();
            self.check_profiles(&id, &profiles)?;
            backup.insert(id, Accounts { route, profiles });
        }
        if backup.is_empty() {
            return Err(self.invalid(
                "No saved profiles for that selection. Use auth list to see available profiles.",
            ));
        }
        let mut body =
            Zeroizing::new(serde_json::to_vec(&backup).map_err(|_| self.invalid(CREATE))?);
        if body.len() > Self::BACKUP_MAX_BYTES - HEADER_LEN - AES_256_GCM.tag_len() {
            return Err(self.invalid("Backup exceeds 1 MiB. Select a single provider."));
        }

        let mut header = [0; HEADER_LEN];
        header[..MAGIC.len()].copy_from_slice(MAGIC);
        SystemRandom::new()
            .fill(&mut header[MAGIC.len()..])
            .map_err(|_| self.invalid(CREATE))?;
        let (key, nonce) = self.backup_key(&header, passphrase)?;
        key.seal_in_place_append_tag(nonce, Aad::from(&header[..]), &mut *body)
            .map_err(|_| self.invalid(CREATE))?;
        let mut output = header.to_vec();
        output.extend_from_slice(&body);
        Ok(output)
    }

    /// Restore profiles only into matching catalog providers. The result is
    /// (added, already present). Conflicting credentials and active selections
    /// are never overwritten. No destination write occurs on a failed check.
    pub fn restore_backup(
        &self,
        catalog: &ModelCatalog,
        bytes: &[u8],
        passphrase: &str,
    ) -> Result<(usize, usize), ConfigError> {
        if bytes.len() > Self::BACKUP_MAX_BYTES
            || bytes.len() <= HEADER_LEN + AES_256_GCM.tag_len()
            || !bytes.starts_with(MAGIC)
            || passphrase.len() > 4096
        {
            return Err(self.invalid(INVALID));
        }
        let (header, ciphertext) = bytes.split_at(HEADER_LEN);
        let (key, nonce) = self.backup_key(header, passphrase)?;
        let mut body = Zeroizing::new(ciphertext.to_vec());
        let plaintext = key
            .open_in_place(nonce, Aad::from(header), &mut body)
            .map_err(|_| self.invalid(INVALID))?;
        let backup: Backup =
            serde_json::from_slice(plaintext).map_err(|_| self.invalid(INVALID))?;
        self.merge_profiles(catalog, backup)
    }

    fn backup_key(
        &self,
        header: &[u8],
        passphrase: &str,
    ) -> Result<(LessSafeKey, Nonce), ConfigError> {
        let mut raw = Zeroizing::new([0; 32]);
        let rounds = NonZeroU32::new(600_000).ok_or_else(|| self.invalid(CREATE))?;
        pbkdf2::derive(
            pbkdf2::PBKDF2_HMAC_SHA256,
            rounds,
            &header[MAGIC.len()..SALT_END],
            passphrase.as_bytes(),
            raw.as_mut_slice(),
        );
        let key =
            UnboundKey::new(&AES_256_GCM, raw.as_slice()).map_err(|_| self.invalid(CREATE))?;
        let nonce = Nonce::try_assume_unique_for_key(&header[SALT_END..])
            .map_err(|_| self.invalid(INVALID))?;
        Ok((LessSafeKey::new(key), nonce))
    }

    fn check_profiles(&self, id: &str, profiles: &AuthProvider) -> Result<(), ConfigError> {
        if profiles
            .inactive_profiles
            .contains_key(profiles.active_profile())
        {
            return Err(self.invalid(INVALID));
        }
        for (name, key) in std::iter::once((profiles.active_profile(), &profiles.api_key)).chain(
            profiles
                .inactive_profiles
                .iter()
                .map(|(name, key)| (name.as_str(), key)),
        ) {
            self.validate_profile(id, name)?;
            if key.trim().is_empty() || key.chars().any(char::is_control) {
                return Err(self.invalid("A saved profile contains an invalid API key."));
            }
        }
        Ok(())
    }

    fn merge_profiles(
        &self,
        catalog: &ModelCatalog,
        backup: Backup,
    ) -> Result<(usize, usize), ConfigError> {
        if backup.is_empty() {
            return Err(self.invalid(INVALID));
        }
        for (id, accounts) in &backup {
            if catalog.provider(id) != Some(&accounts.route) {
                return Err(self.invalid(ROUTE));
            }
            self.check_profiles(id, &accounts.profiles)?;
        }

        let (writer, mut auth) = super::Writer::open(&self.path)?;
        let mut added = 0;
        let mut skipped = 0;
        for (id, accounts) in backup {
            let profiles = accounts.profiles;
            if let Some(local) = auth.providers.get_mut(&id) {
                self.check_profiles(&id, local)?;
                let active = profiles.active_profile().to_owned();
                for (name, key) in
                    std::iter::once((active, profiles.api_key)).chain(profiles.inactive_profiles)
                {
                    if local.active_profile() == name {
                        skipped += 1;
                    } else if let Entry::Vacant(slot) = local.inactive_profiles.entry(name) {
                        slot.insert(key);
                        added += 1;
                    } else {
                        skipped += 1;
                    }
                }
            } else {
                added += 1 + profiles.inactive_profiles.len();
                auth.providers.insert(id, profiles);
            }
        }
        if added != 0 {
            write_auth_file(&writer, &auth)?;
        }
        Ok((added, skipped))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_core::ProviderKind;
    use std::fs;
    use tempfile::tempdir;

    const PASS: &str = "test passphrase with spaces";

    fn catalog() -> ModelCatalog {
        ModelCatalog {
            providers: ["one", "two"]
                .into_iter()
                .map(|id| ProviderSpec {
                    id: id.to_owned(),
                    kind: ProviderKind::OpenAiCompat,
                    base_url: format!("https://{id}.invalid/v1"),
                    api_key_env: "TEST_PROVIDER_API_KEY".to_owned(),
                    model_aliases: Default::default(),
                })
                .collect(),
            models: vec![],
        }
    }

    #[test]
    fn saved_key_guard_covers_active_and_inactive_profiles_but_skips_blanks() {
        let mut profile = AuthProvider::new("first-test-only");
        profile.activate("active", "second-test-only");
        profile
            .inactive_profiles
            .insert("empty".into(), "   ".into());
        let mut auth = super::super::AuthFile::default();
        auth.providers.insert("example".into(), profile);
        assert!(auth.contains_saved_key("header: first-test-only\n"));
        assert!(auth.contains_saved_key("notes\nsecond-test-only"));
        assert!(!auth.contains_saved_key("draft with no saved credential"));
        assert!(!auth.contains_saved_key(""));
    }

    #[test]
    fn selected_backup_restores_profiles_and_preserves_existing_choices() {
        let root = tempdir().unwrap();
        let source = AuthStore::new(root.path().join("source.toml"));
        let dest = AuthStore::new(root.path().join("destination.toml"));
        let catalog = catalog();
        source.save_api_key("one", "first-original").unwrap();
        source
            .save_profile("one", "personal", "test-personal")
            .unwrap();
        source.save_profile("one", "work", "test-business").unwrap();
        source.save_api_key("two", "not-selected").unwrap();
        let bytes = source
            .encrypted_backup(&catalog, Some("one"), PASS)
            .unwrap();
        let text = String::from_utf8_lossy(&bytes);
        for hidden in [
            "first-original",
            "test-personal",
            "test-business",
            "not-selected",
            "personal",
            PASS,
        ] {
            assert!(!text.contains(hidden));
        }

        let fresh = AuthStore::new(root.path().join("new.toml"));
        assert_eq!(
            fresh.restore_backup(&catalog, &bytes, PASS).unwrap(),
            (3, 0)
        );
        let restored = fresh.load().unwrap();
        assert_eq!(restored.providers.len(), 1);
        assert_eq!(restored.providers["one"].active_profile(), "work");
        assert_eq!(
            restored.providers["one"],
            source.load().unwrap().providers["one"]
        );

        dest.save_api_key("one", "local-default").unwrap();
        dest.save_profile("one", "work", "local-key").unwrap();
        dest.save_profile("one", "preferred", "local-preferred")
            .unwrap();
        assert_eq!(dest.restore_backup(&catalog, &bytes, PASS).unwrap(), (1, 2));
        let before = fs::read(dest.path()).unwrap();
        assert_eq!(dest.restore_backup(&catalog, &bytes, PASS).unwrap(), (0, 3));
        assert_eq!(fs::read(dest.path()).unwrap(), before);
        assert_eq!(
            dest.stored_api_key("one").unwrap().as_deref(),
            Some("local-preferred")
        );
        for (profile, key) in [
            ("default", "local-default"),
            ("work", "local-key"),
            ("personal", "test-personal"),
        ] {
            dest.switch_profile("one", profile).unwrap();
            assert_eq!(dest.stored_api_key("one").unwrap().as_deref(), Some(key));
        }
    }

    #[test]
    fn incompatible_routes_and_authentication_fail_before_any_restore() {
        let root = tempdir().unwrap();
        let source = AuthStore::new(root.path().join("source.toml"));
        let dest = AuthStore::new(root.path().join("destination.toml"));
        let mut catalog = catalog();
        source.save_api_key("one", "first-fixture").unwrap();
        source.save_api_key("two", "other-fixture").unwrap();
        let bytes = source.encrypted_backup(&catalog, None, PASS).unwrap();
        let other = source.encrypted_backup(&catalog, None, PASS).unwrap();
        assert_ne!(&bytes[MAGIC.len()..SALT_END], &other[MAGIC.len()..SALT_END]);
        assert_ne!(&bytes[SALT_END..HEADER_LEN], &other[SALT_END..HEADER_LEN]);

        let mut changed = bytes.clone();
        changed[HEADER_LEN] ^= 1;
        for (input, password) in [
            (&bytes[..], "incorrect passphrase"),
            (&changed[..], PASS),
            (&bytes[..HEADER_LEN], PASS),
            (&bytes[1..], PASS),
        ] {
            let error = dest.restore_backup(&catalog, input, password).unwrap_err();
            assert!(error.to_string().contains(INVALID));
            assert!(!error.to_string().contains(password));
            assert!(!dest.path().exists());
        }
        catalog.providers[1].base_url = "https://changed.invalid".into();
        let error = dest.restore_backup(&catalog, &bytes, PASS).unwrap_err();
        assert!(error.to_string().contains(ROUTE));
        assert!(!dest.path().exists());
    }

    #[test]
    fn empty_invalid_and_overlong_inputs_are_rejected_without_accessing_environment_keys() {
        let root = tempdir().unwrap();
        let store = AuthStore::new(root.path().join("none.toml")).with_keychain(true);
        let mut catalog = catalog();
        catalog.providers[0].api_key_env = "PATH".to_owned();
        assert!(store.encrypted_backup(&catalog, None, PASS).is_err());
        assert!(store.encrypted_backup(&catalog, None, "too short").is_err());
        assert!(store
            .encrypted_backup(&catalog, None, &"a".repeat(4097))
            .is_err());
        assert!(store
            .restore_backup(&catalog, &vec![0; AuthStore::BACKUP_MAX_BYTES + 1], PASS)
            .is_err());
        assert!(!store.path().exists());
        let mut profiles = AuthProvider::new("valid-test-key");
        profiles
            .inactive_profiles
            .insert("default".into(), "other".into());
        assert!(store.check_profiles("one", &profiles).is_err());
        profiles.inactive_profiles.clear();
        profiles
            .inactive_profiles
            .insert("not a profile".into(), "key".into());
        assert!(store.check_profiles("one", &profiles).is_err());
        assert!(store
            .check_profiles("one", &AuthProvider::new("embedded\ncontrol"))
            .is_err());
    }
}
