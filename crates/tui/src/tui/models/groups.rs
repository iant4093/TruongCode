//! Collapse only clear versions of the same provider's named series.
//! A disclosure row is never a selectable route, even for a provider
//! whose real IDs happen to resemble a label.
use super::{efforts::PickerOwner, AppState, ModelSpec, Overlay};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, PartialEq)]
pub(in crate::tui) enum PickerRow<T, G = Group> {
    Model(T),
    More(G),
}

#[derive(Debug, Clone, PartialEq)]
pub(in crate::tui) struct Group {
    pub(in crate::tui) provider: String,
    hidden: Vec<String>,
}

impl Group {
    pub(in crate::tui) fn label(&self) -> String {
        format!("+{} more · {}", self.hidden.len(), self.provider)
    }
}

impl<'a> PickerRow<&'a ModelSpec> {
    pub(in crate::tui) fn model(&self) -> Option<&'a ModelSpec> {
        match self {
            Self::Model(model) => Some(model),
            Self::More(_) => None,
        }
    }

    pub(in crate::tui) fn snapshot(&self) -> PickerRow<Box<ModelSpec>> {
        match self {
            Self::Model(model) => PickerRow::Model(Box::new((*model).clone())),
            Self::More(group) => PickerRow::More(group.clone()),
        }
    }
}

// Require a single isolated version token, preserving its position,
// punctuation and all variant names. In particular, 20B and 120B are
// sizes, 1214 may be a date, and two distinct numbers are ambiguous.
fn series(name: &str) -> Option<(String, [u16; 3])> {
    let mut found = None;
    let mut start = 0;
    for token in name.split([' ', '-', '_']) {
        let end = start + token.len();
        let number = token.strip_prefix(['v', 'V']).unwrap_or(token);
        if number.as_bytes().first().is_some_and(u8::is_ascii_digit)
            && number.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        {
            let unit = name[end..]
                .split([' ', '-', '_'])
                .find(|part| !part.is_empty());
            if found.is_some()
                || unit.is_some_and(|unit| {
                    matches!(
                        unit.to_ascii_lowercase().as_str(),
                        "b" | "k" | "m" | "t" | "billion" | "million" | "tokens"
                    )
                })
            {
                return None;
            }
            let mut version = [0; 3];
            for (i, part) in number.split('.').enumerate() {
                if part.len() > 2 || part.len() > 1 && part.starts_with('0') {
                    return None;
                }
                *version.get_mut(i)? = part.parse().ok()?;
            }
            let label = format!("{}#{}", &name[..end - number.len()], &name[end..]);
            if !label.chars().any(char::is_alphabetic) {
                return None;
            }
            found = Some((label.to_lowercase(), version));
        }
        start = end + 1;
    }
    found
}

#[derive(Debug, PartialEq)]
pub(in crate::tui) struct Expansion {
    owner: PickerOwner,
    index: usize,
    mini: Option<usize>,
    group: Group,
}

impl AppState {
    pub(in crate::tui) fn model_picker_entries(&self) -> Vec<PickerRow<&ModelSpec>> {
        let rows = self.model_picker_rows();
        if !self.model_menu.query.trim().is_empty() {
            return rows.into_iter().map(PickerRow::Model).collect();
        }
        let mut versions = HashMap::new();
        let mut last = HashMap::new();
        for (i, model) in rows.iter().enumerate() {
            let provider = model.provider.as_str();
            if self.model_menu.expanded.contains(provider)
                || !provider.chars().all(crate::tui::find::safe_character)
            {
                continue;
            }
            last.insert(provider, i);
            let Some(release) = model.release.as_ref() else {
                continue;
            };
            let Some(family) = release.family.as_deref() else {
                continue;
            };
            let Some((label, version)) = series(&release.name) else {
                continue;
            };
            versions
                .entry((provider, family, label))
                .or_insert_with(Vec::new)
                .push((release.released.as_str(), version, i));
        }
        let mut hidden = HashSet::new();
        let current = self.displayed_model();
        for group in versions.values_mut().filter(|g| g.len() > 1) {
            group.sort_unstable();
            // Ties, reissues and out-of-order backports have no clear
            // replacement. Keep all choices visible for that series.
            if group
                .windows(2)
                .any(|w| w[0].0 >= w[1].0 || w[0].1 >= w[1].1)
            {
                continue;
            }
            for &(_, _, i) in &group[..group.len() - 1] {
                let model = rows[i];
                if model.id != current
                    && model.id != self.model_id
                    && model.id != self.model_menu.stored_model
                    && self.favorites.position(model).is_none()
                    && !self.recent_models.contains(&model.id)
                {
                    hidden.insert(i);
                }
            }
        }
        if hidden.is_empty() {
            return rows.into_iter().map(PickerRow::Model).collect();
        }
        let mut earlier = HashMap::new();
        let mut entries = Vec::with_capacity(rows.len());
        for (i, model) in rows.into_iter().enumerate() {
            let provider = model.provider.as_str();
            if hidden.contains(&i) {
                earlier
                    .entry(provider)
                    .or_insert_with(Vec::new)
                    .push(model.id.clone());
            } else {
                entries.push(PickerRow::Model(model));
            }
            if last.get(provider) == Some(&i) {
                if let Some(hidden) = earlier.remove(provider) {
                    entries.push(PickerRow::More(Group {
                        provider: provider.to_owned(),
                        hidden,
                    }));
                }
            }
        }
        entries
    }

    pub(in crate::tui) fn selected_group(&self) -> Option<Group> {
        let Overlay::Model { selected } = self.overlay else {
            return None;
        };
        match self.model_picker_entries().into_iter().nth(selected)? {
            PickerRow::More(group) => Some(group),
            PickerRow::Model(_) => None,
        }
    }

    pub(in crate::tui) fn expansion_offer(&self) -> Option<Box<Expansion>> {
        let Overlay::Model { selected } = self.overlay else {
            return None;
        };
        Some(Box::new(Expansion {
            group: self.selected_group()?,
            owner: self.picker_owner()?,
            index: selected,
            mini: self.mini_replay,
        }))
    }

    pub(in crate::tui) fn model_input_pending(&self) -> bool {
        self.model_menu.revealing
            || self.model_menu.more.is_some() && self.expansion_offer() != self.model_menu.more
    }

    fn route_position(&self, provider: &str, id: &str) -> Option<usize> {
        self.model_picker_entries().iter().position(|row| {
            row.model()
                .is_some_and(|model| model.provider == provider && model.id == id)
        })
    }

    pub(in crate::tui) fn restore_model_focus(
        &mut self,
        focus: Option<(String, String)>,
        group: Option<Group>,
    ) {
        let index = if let Some((provider, id)) = focus {
            self.route_position(&provider, &id).or_else(|| {
                // Removing a star can fold an older model into its group.
                self.model_menu.expanded.insert(provider.clone());
                self.route_position(&provider, &id)
            })
        } else if let Some(group) = group {
            // Refreshing favorites may promote every remaining hidden
            // model. In that case follow the first newly visible route.
            self.model_menu.revealing = true;
            let rows = self.model_picker_entries();
            let marker = rows.iter().position(
                |row| matches!(row, PickerRow::More(item) if item.provider == group.provider),
            );
            marker.or_else(|| self.route_position(&group.provider, group.hidden.first()?))
        } else {
            None
        };
        self.overlay = Overlay::Model {
            selected: index.unwrap_or_default(),
        };
    }

    pub(super) fn expand_models(&mut self) {
        let Some(offer) = self.model_menu.more.as_ref() else {
            return;
        };
        if !self.model_menu.visible
            || self.model_menu.screen.is_none()
            || self.expansion_offer().as_ref() != Some(offer)
        {
            return;
        }
        let Some(first) = offer.group.hidden.first().cloned() else {
            return;
        };
        let provider = offer.group.provider.clone();
        self.model_menu.expanded.insert(provider.clone());
        self.model_menu.invalidate();
        self.model_menu.revealing = true;
        let selected = self.route_position(&provider, &first).unwrap_or_default();
        self.overlay = Overlay::Model { selected };
        self.suppress_repeat = true;
    }
}
