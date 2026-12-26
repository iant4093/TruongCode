//! Short aliases are for discovery and display. Consent and reads use
//! the full identity (connection, server, URI, manifest), never an alias.

use super::{Digest, McpSkill, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

fn label(server: &str) -> String {
    let mut result = String::new();
    for b in server.bytes() {
        if b.is_ascii_alphanumeric() || b"._-".contains(&b) {
            result.push(b as char);
        } else {
            let _ = write!(&mut result, "%{b:02X}");
        }
    }
    result
}

fn path(skill: &McpSkill) -> &str {
    // McpSkill::parse requires a literal hierarchical URI and manifest.
    skill
        .uri()
        .split_once("://")
        .and_then(|(_, path)| path.strip_suffix("/SKILL.md"))
        .unwrap_or(skill.name())
}

fn hashed(skill: &McpSkill, prefix: &str) -> String {
    let tag = format!("{:x}", Sha256::digest(skill.uri().as_bytes()));
    format!("{prefix}.{}", &tag[..8])
}

fn bounded(skill: &McpSkill, id: String) -> String {
    if id.len() <= 192 {
        id
    } else {
        hashed(
            skill,
            &format!("{}:{}", label(skill.server()), skill.name()),
        )
    }
}

pub(super) fn full(skill: &McpSkill) -> String {
    bounded(
        skill,
        format!(
            "{}:{}",
            label(skill.server()),
            path(skill).replace('/', ".")
        ),
    )
}

/// Derive short, server-qualified aliases for an entire listing. Each key
/// is the literal (server, URI), in deterministic order. Duplicate identities
/// or aliases are omitted, so no winner depends on network arrival order.
pub fn listed_ids<'a>(
    skills: impl IntoIterator<Item = &'a McpSkill>,
) -> BTreeMap<(&'a str, &'a str), String> {
    let mut groups: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for skill in skills {
        groups
            .entry((skill.server(), skill.name()))
            .or_default()
            .push((path(skill).rsplit('/').collect::<Vec<_>>(), skill));
    }
    let mut result = BTreeMap::new();
    let mut used = BTreeSet::new();
    let mut ambiguous = BTreeSet::new();
    for ((server, _), mut group) in groups {
        let prefix = label(server);
        group.sort_by(|a, b| a.0.cmp(&b.0));
        // The longest shared suffix belongs to adjacent reverse-sorted
        // paths. Avoid repeatedly joining ever longer names on deep trees.
        let depth = 1 + group
            .windows(2)
            .map(|pair| {
                pair[0]
                    .0
                    .iter()
                    .zip(&pair[1].0)
                    .take_while(|(a, b)| a == b)
                    .count()
            })
            .max()
            .unwrap_or_default();
        let suffixes = group
            .iter()
            .map(|(segments, _)| {
                segments
                    .iter()
                    .take(depth)
                    .rev()
                    .copied()
                    .collect::<Vec<_>>()
                    .join(".")
            })
            .collect::<Vec<_>>();
        let collide = suffixes.iter().collect::<BTreeSet<_>>().len() != suffixes.len();
        for ((_, skill), suffix) in group.into_iter().zip(suffixes) {
            let id = if collide {
                bounded(skill, hashed(skill, &full(skill)))
            } else {
                bounded(skill, format!("{prefix}:{suffix}"))
            };
            if !used.insert(id.clone()) {
                ambiguous.insert(id.clone());
            }
            result.insert((server, skill.uri()), id);
        }
    }
    result.retain(|_, id| !ambiguous.contains(id));
    result
}
