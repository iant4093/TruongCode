//! Canonical output always round-trips through the strict startup parser.
//! Preserve every unrelated override and refuse stale or untrusted data.
use super::{preference_store, Action, Keymap, Stroke, FILE, MAX_BYTES};
use std::{collections::BTreeMap, path::Path};

pub(super) fn serialize(keys: &[Stroke]) -> Option<String> {
    if keys.is_empty() {
        return Some("none".to_owned());
    }
    Some(
        keys.iter()
            .copied()
            .map(Stroke::config_token)
            .collect::<Option<Vec<_>>>()?
            .join(","),
    )
}

impl Keymap {
    fn encoded(&self, update: Option<(Action, Option<&[Stroke]>)>) -> Option<Vec<u8>> {
        if let Some(profile) = &self.1 {
            return profile.encoded(update);
        }
        let mut fields = BTreeMap::new();
        for binding in &self.0 {
            fields.insert(binding.action.id(), serialize(&binding.keys)?);
        }
        if let Some((action, value)) = update {
            if let Some(keys) = value {
                fields.insert(action.id(), serialize(keys)?);
            } else {
                fields.remove(action.id());
            }
        }
        let mut bytes = serde_json::to_vec_pretty(&fields).ok()?;
        bytes.push(b'\n');
        Some(bytes)
    }

    pub(super) fn revised(&self, action: Action, keys: Option<&[Stroke]>) -> Option<Self> {
        serde_json::from_slice(&self.encoded(Some((action, keys)))?).ok()
    }

    pub(super) fn save_if_current(
        &self,
        previous: &Self,
        configured: &Path,
        root: &Path,
    ) -> Option<()> {
        let directory = preference_store::trusted_directory(configured, root)?;
        let _guard =
            preference_store::StoreLock::acquire(&directory.join(".tui-keys.lock")).ok()?;
        let read = || preference_store::read_owned(&directory.join(FILE), MAX_BYTES).ok();
        let original = read()?;
        let before: Self = match &original {
            None => Self::default(),
            Some(bytes) => serde_json::from_slice(bytes).ok()?,
        };
        let bytes = self.encoded(None)?;
        if before != *previous || serde_json::from_slice::<Self>(&bytes).ok()?.ne(self) {
            return None;
        }
        preference_store::replace_checked(&directory, FILE, &bytes, MAX_BYTES, || {
            preference_store::trusted_directory(configured, root).as_ref() == Some(&directory)
                && read().as_ref() == Some(&original)
        })
        .ok()
    }
}
