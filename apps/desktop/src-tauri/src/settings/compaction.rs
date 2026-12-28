//! Global compaction preferences. Never serialize the raw document or
//! provider diagnostics to a view. A project can only reduce paid behavior.

use crate::dto::{CompactionOverview, CompactionSettings, NativeCompactionRoute, SummaryBuffer};
use opencode_core::agent::{AutoCompaction, CompactionBudget, CompactionBuffer};
use opencode_tui::runtime::Runtime;
use toml_edit::{DocumentMut, Item, Table, TableLike, Value};

pub(crate) const INVALID: &str = "Check the compaction settings and try again.";
pub(crate) const CHANGED: &str = "Settings changed. Reload the workspace before saving.";
pub(crate) const FAILED: &str =
    "Could not apply compaction settings. Check the global config and try again.";

fn to_wire(buffer: CompactionBuffer) -> SummaryBuffer {
    match buffer {
        CompactionBuffer::Tokens(n) => SummaryBuffer::Tokens(n),
        CompactionBuffer::Percent(n) => SummaryBuffer::Percentage(format!("{n}%")),
    }
}

fn normalized(mut input: CompactionSettings) -> Result<CompactionSettings, &'static str> {
    if input.native_models.len() > 32
        || input.native_models.iter().enumerate().any(|(i, id)| {
            id.is_empty()
                || id.len() > 200
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
                || input.native_models[..i].contains(id)
        })
    {
        return Err(INVALID);
    }
    if input.model.as_ref().is_some_and(|id| {
        id.is_empty()
            || id.len() > 200
            || id
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace() || ch == ',')
    }) {
        return Err(INVALID);
    }
    if let Some(SummaryBuffer::Percentage(raw)) = &input.buffer {
        if raw.len() > 64 {
            return Err(INVALID);
        }
        input.buffer = Some(to_wire(CompactionBuffer::percentage(raw).ok_or(INVALID)?));
    }
    Ok(input)
}

fn saved(raw: &toml::Table) -> Result<CompactionSettings, &'static str> {
    let nested = raw
        .get("compaction")
        .map(|v| v.as_table().ok_or(INVALID))
        .transpose()?;
    let sub = |name: &str| nested.and_then(|t| t.get(name));
    let flag = |legacy: &str, name: &str, default: bool| -> Result<bool, &'static str> {
        let mut choice = None;
        for v in [raw.get(legacy), sub(name)].into_iter().flatten() {
            choice = Some(v.as_bool().ok_or(INVALID)? && choice.unwrap_or(true));
        }
        Ok(choice.unwrap_or(default))
    };
    let tokens = |v: &toml::Value| {
        v.as_integer()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or(INVALID)
    };
    let keep = sub("keep")
        .map(|v| v.as_table().ok_or(INVALID))
        .transpose()?;
    let keep_tokens = keep.and_then(|t| t.get("tokens")).map(tokens).transpose()?;
    let buffer = match sub("buffer") {
        Some(toml::Value::String(raw)) => {
            Some(to_wire(CompactionBuffer::percentage(raw).ok_or(INVALID)?))
        }
        Some(value) => Some(SummaryBuffer::Tokens(tokens(value)?)),
        None => None,
    };
    let model = raw
        .get("agents")
        .and_then(|v| v.get("compaction"))
        .and_then(|v| v.get("model"))
        .map(|v| v.as_str().map(|s| s.trim().to_owned()).ok_or(INVALID))
        .transpose()?;
    let native_models = sub("native_models")
        .map(|value| {
            value
                .as_array()
                .ok_or(INVALID)?
                .iter()
                .map(|id| id.as_str().map(str::to_owned).ok_or(INVALID))
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?
        .unwrap_or_default();
    normalized(CompactionSettings {
        native_models,
        automatic: flag("auto_compaction", "auto", true)?,
        background: flag("background_compaction", "background", false)?,
        model,
        buffer,
        keep_tokens,
    })
}

/// Resolve each provider's credential at most once per snapshot. Only
/// per-model availability goes to the renderer, never the credential.
fn routes(runtime: &Runtime) -> Vec<NativeCompactionRoute> {
    let mut connected = std::collections::BTreeMap::new();
    opencode_integrations::config::selectable_model_routes(&runtime.loaded.catalog)
        .map(|route| route.model)
        .filter(|model| runtime.supports_native_compaction(model))
        .map(|model| {
            let ready = *connected.entry(&model.provider).or_insert_with(|| {
                runtime
                    .loaded
                    .resolve_api_key_for_provider(&model.provider)
                    .is_ok_and(|key| !matches!(key.trim(), "" | "public"))
            });
            let active = ready
                && model.id == runtime.model.id
                && runtime
                    .loaded
                    .config
                    .native_compaction_models
                    .contains(&model.id)
                && runtime.provider.native_compactor(&model.id).is_some();
            NativeCompactionRoute {
                model: model.id.clone(),
                provider: model.provider.clone(),
                ready,
                active,
            }
        })
        .collect()
}

/// Reconstitute the full, reviewed snapshot without exposing unknown IDs to
/// the WebView or permitting a caller to add unverified routes. An older or
/// offline catalog can still edit the other fields without destroying opt-ins.
pub(crate) fn bind_native(
    runtime: &Runtime,
    expected: &mut CompactionSettings,
    next: &mut CompactionSettings,
) -> Result<(), &'static str> {
    let routes = routes(runtime);
    let available: Vec<_> = routes.iter().map(|route| route.model.clone()).collect();
    let configured = &runtime.loaded.config.native_compaction_models;
    let visible = configured
        .iter()
        .filter(|id| available.contains(id))
        .cloned()
        .collect::<Vec<_>>();
    if expected.native_models != visible {
        return Err(CHANGED);
    }
    if next.native_models.len() > available.len()
        || next
            .native_models
            .iter()
            .enumerate()
            .any(|(i, id)| !available.contains(id) || next.native_models[..i].contains(id))
    {
        return Err(INVALID);
    }
    if next
        .native_models
        .iter()
        .any(|id| !visible.contains(id) && !routes.iter().any(|r| &r.model == id && r.ready))
    {
        return Err("Connect the selected provider before enabling native compaction.");
    }
    if next.native_models != visible {
        next.native_models.extend(
            configured
                .iter()
                .filter(|id| !available.contains(id))
                .cloned(),
        );
    } else {
        next.native_models.clone_from(configured);
    }
    expected.native_models.clone_from(configured);
    Ok(())
}

pub(crate) fn overview(runtime: &Runtime, raw: &toml::Table) -> Option<CompactionOverview> {
    let mut saved = saved(raw).ok()?;
    let config = &runtime.loaded.config;
    let budget = CompactionBudget::for_model(
        &runtime.model,
        runtime.provider.as_ref(),
        config.auto_compaction,
        config.compaction_threshold,
        config.compaction_buffer,
    );
    // Do not label a route as the chat model while the previous provider is still loaded.
    if saved.model != config.compaction_model
        || saved.native_models != config.native_compaction_models
    {
        return None;
    }
    let native_routes = routes(runtime);
    let native_available: Vec<_> = native_routes.iter().map(|r| r.model.clone()).collect();
    let native_ready = native_routes.iter().any(|r| r.ready);
    saved
        .native_models
        .retain(|id| native_available.contains(id));
    let native_hidden = saved.native_models.len() != config.native_compaction_models.len();
    let native_active = native_routes.iter().any(|r| r.active);
    let model_available = runtime.compaction_model_available();
    let effective = CompactionSettings {
        native_models: saved
            .native_models
            .iter()
            .filter(|id| native_routes.iter().any(|r| &r.model == *id && r.ready))
            .cloned()
            .collect(),
        automatic: config.auto_compaction != AutoCompaction::Manual,
        background: config.background_compaction,
        model: config.compaction_model.clone().filter(|_| model_available),
        buffer: config.compaction_buffer.map(to_wire),
        keep_tokens: config.compaction_keep_tokens,
    };
    let window = budget
        .map(|b| b.window)
        .unwrap_or_else(|| runtime.model.input_window());
    Some(CompactionOverview {
        native_routes,
        native_available,
        native_ready,
        native_active,
        native_hidden,
        saved,
        effective,
        window: (window > 0).then_some(window),
        trigger_tokens: budget.map(|b| b.trigger_tokens),
        model_available,
    })
}

// Work on individual scalar values. Existing keys and their annotations
// survive a value change, including inline tables and dotted assignments.
pub(super) fn put(
    table: &mut dyn TableLike,
    parents: &[&str],
    key: &str,
    replacement: Option<Value>,
) -> Result<(), &'static str> {
    if let Some((parent, tail)) = parents.split_first() {
        if !table.contains_key(parent) {
            if replacement.is_none() {
                return Ok(());
            }
            let mut child = Table::new();
            child.set_implicit(true);
            table.insert(parent, Item::Table(child));
        }
        let child = table
            .get_mut(parent)
            .and_then(Item::as_table_like_mut)
            .ok_or(INVALID)?;
        return put(child, tail, key, replacement);
    }
    match replacement {
        Some(mut next) => {
            if let Some(item) = table.get_mut(key) {
                let value = item.as_value_mut().ok_or(INVALID)?;
                *next.decor_mut() = value.decor().clone();
                *value = next;
            } else {
                table.insert(key, Item::Value(next));
            }
        }
        None => {
            table.remove(key);
        }
    }
    Ok(())
}

fn set_flag(
    doc: &mut DocumentMut,
    legacy: &str,
    key: &str,
    enabled: bool,
) -> Result<(), &'static str> {
    let t = doc.as_table_mut();
    let has_legacy = t.contains_key(legacy);
    if has_legacy {
        put(t, &[], legacy, Some(enabled.into()))?;
    }
    if !has_legacy || t.get("compaction").and_then(|item| item.get(key)).is_some() {
        put(t, &["compaction"], key, Some(enabled.into()))?;
    }
    Ok(())
}

pub(crate) fn edit(
    source: &str,
    expected: CompactionSettings,
    settings: CompactionSettings,
) -> Result<Option<String>, &'static str> {
    let body = source.strip_prefix('\u{feff}').unwrap_or(source);
    let old = saved(&body.parse::<toml::Table>().map_err(|_| FAILED)?)?;
    if old != normalized(expected)? {
        return Err(CHANGED);
    }
    let next = normalized(settings)?;
    if old == next {
        return Ok(None);
    }
    let mut doc = body.parse::<DocumentMut>().map_err(|_| FAILED)?;
    if old.automatic != next.automatic {
        set_flag(&mut doc, "auto_compaction", "auto", next.automatic)?;
    }
    if old.background != next.background {
        set_flag(
            &mut doc,
            "background_compaction",
            "background",
            next.background,
        )?;
    }
    if old.keep_tokens != next.keep_tokens {
        put(
            doc.as_table_mut(),
            &["compaction", "keep"],
            "tokens",
            next.keep_tokens.map(|n| i64::from(n).into()),
        )?;
    }
    if old.buffer != next.buffer {
        let val = next.buffer.as_ref().map(|b| match b {
            SummaryBuffer::Tokens(n) => Value::from(i64::from(*n)),
            SummaryBuffer::Percentage(s) => Value::from(s.as_str()),
        });
        put(doc.as_table_mut(), &["compaction"], "buffer", val)?;
    }
    if old.native_models != next.native_models {
        // Preserve surrounding comments even when all choices are cleared.
        let mut models = toml_edit::Array::new();
        for model in &next.native_models {
            models.push(model.as_str());
        }
        put(
            doc.as_table_mut(),
            &["compaction"],
            "native_models",
            Some(Value::Array(models)),
        )?;
    }
    if old.model != next.model {
        put(
            doc.as_table_mut(),
            &["agents", "compaction"],
            "model",
            next.model.as_deref().map(Value::from),
        )?;
    }
    let mut output = doc.to_string();
    if body.contains("\r\n") && !body.replace("\r\n", "").contains('\n') {
        output = output.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    if saved(&output.parse::<toml::Table>().map_err(|_| FAILED)?)? != next {
        return Err(FAILED);
    }
    if source.len() != body.len() {
        output.insert(0, '\u{feff}');
    }
    Ok(Some(output))
}
