//! Compatibility for the keybinds section of a user-owned terminal profile.
//! Parse only shortcuts, never arbitrary CLI configuration. Keep the original
//! shape of unrelated entries when the in-app editor changes one binding.
use super::{store, Action, Stroke, MAX_BYTES};
use serde::Deserialize;
use serde_json::value::{to_raw_value, RawValue};
use std::{collections::BTreeMap, fmt};

#[derive(Default, Clone, PartialEq, Eq)]
pub(super) struct Profile(BTreeMap<String, String>);

impl fmt::Debug for Profile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Profile")
            .field("count", &self.0.len())
            .finish()
    }
}

impl Profile {
    pub(super) fn decode(
        &mut self,
        name: String,
        action: Action,
        raw: &str,
    ) -> Option<Vec<Stroke>> {
        if raw.len() > MAX_BYTES as usize {
            return None;
        }
        // Parsing into a Value first would silently discard duplicate fields.
        let spec: Spec = serde_json::from_str(raw).ok()?;
        let keys = action.parse(&spec.shortcut()?)?;
        self.0.insert(name, raw.to_owned());
        Some(keys)
    }

    pub(super) fn encoded(&self, update: Option<(Action, Option<&[Stroke]>)>) -> Option<Vec<u8>> {
        let mut fields = BTreeMap::new();
        let mut updated = None;
        for (name, value) in &self.0 {
            if update.is_some_and(|(action, _)| Action::from_id(name) == Some(action)) {
                updated = Some(name.as_str());
            } else {
                fields.insert(name.as_str(), RawValue::from_string(value.clone()).ok()?);
            }
        }
        if let Some((action, Some(keys))) = update {
            let name = updated.unwrap_or(match action {
                Action::Settings => "opencode.settings",
                Action::Thinking => "session.toggle.thinking",
                _ => action.id(),
            });
            fields.insert(name, to_raw_value(&store::serialize(keys)?).ok()?);
        }
        let mut bytes = serde_json::to_vec_pretty(&BTreeMap::from([("keybinds", fields)])).ok()?;
        bytes.push(b'\n');
        (bytes.len() <= MAX_BYTES as usize).then_some(bytes)
    }
}

// Serde also accepts positional arrays for derived structs. A list here
// always means alternatives, never an implicit key or a press object.
fn object<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<T, D::Error> {
    use serde::de::{value::MapAccessDeserializer, MapAccess, Visitor};
    use std::marker::PhantomData;
    struct Object<T>(PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Visitor<'de> for Object<T> {
        type Value = T;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a shortcut object")
        }
        fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
            T::deserialize(MapAccessDeserializer::new(map))
        }
    }
    deserializer.deserialize_map(Object(PhantomData))
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Spec {
    Disabled(bool),
    Single(Item),
    Multiple(Vec<Item>),
}

impl Spec {
    fn shortcut(self) -> Option<String> {
        match self {
            Self::Disabled(false) => Some("none".into()),
            Self::Disabled(true) => None,
            Self::Single(item) => item.shortcut(),
            Self::Multiple(items) => {
                let mut keys = Vec::new();
                for item in items {
                    if matches!(&item, Item::Key(Key::Text(text)) if text == "none") {
                        continue;
                    }
                    let key = item.shortcut()?;
                    if keys.len() >= 4 || key.eq_ignore_ascii_case("none") {
                        return None;
                    }
                    keys.push(key);
                }
                Some(if keys.is_empty() {
                    "none".into()
                } else {
                    keys.join(",")
                })
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Item {
    Key(Key),
    Binding(#[serde(deserialize_with = "object")] Press),
}

impl Item {
    fn shortcut(self) -> Option<String> {
        match self {
            Self::Key(key) => key.shortcut(),
            Self::Binding(binding) if binding.prevent_default && !binding.fallthrough => {
                binding.key.shortcut()
            }
            _ => None,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Event {
    #[default]
    Press,
}

fn enabled() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Press {
    key: Key,
    #[serde(default, rename = "event")]
    _event: Event,
    #[serde(default = "enabled", rename = "preventDefault")]
    prevent_default: bool,
    #[serde(default)]
    fallthrough: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Key {
    Text(String),
    Stroke(#[serde(deserialize_with = "object")] Modifiers),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Modifiers {
    name: String,
    #[serde(default)]
    ctrl: bool,
    #[serde(default)]
    shift: bool,
    #[serde(default)]
    meta: bool,
    #[serde(default, rename = "super")]
    super_key: bool,
    #[serde(default)]
    hyper: bool,
}

impl Key {
    fn shortcut(self) -> Option<String> {
        let mods = match self {
            Self::Text(text) => return Some(text),
            Self::Stroke(mods) => mods,
        };
        // A stroke's name is one physical key. Only a text binding may
        // contain a chord, a comma-separated list or a modifier prefix.
        let name = if mods.name == "," {
            "comma"
        } else {
            &mods.name
        };
        if mods.hyper
            || mods.super_key
            || name.is_empty()
            || name
                .bytes()
                .any(|b| !b.is_ascii_graphic() || matches!(b, b'+' | b',' | b'<' | b'>'))
            || name.eq_ignore_ascii_case("none")
        {
            return None;
        }
        let mut token = String::new();
        for (on, prefix) in [
            (mods.ctrl, "ctrl+"),
            (mods.meta, "alt+"),
            (mods.shift, "shift+"),
        ] {
            if on {
                token.push_str(prefix);
            }
        }
        token.push_str(name);
        Some(token)
    }
}
