//! A deserializer diagnostic can contain secrets, even in its key path.
//! Only fixed labels from the matching schema may reach an error message.

use super::Schema;
use toml_edit::{Document, TableLike};

const SETTINGS: &[&str] = &[
    "default_model",
    "compaction_threshold",
    "auto_compaction",
    "background_compaction",
    "max_steps_per_turn",
    "reasoning_effort",
    "title_model",
    "permissions",
    "compaction.auto",
    "compaction.background",
    "compaction.keep.tokens",
    "compaction.keep",
    "compaction",
    "agents.*.model",
    "agents",
];

const CATALOG: &[&str] = &[
    "providers.id",
    "providers.kind",
    "providers.base_url",
    "providers.api.protocol",
    "providers.api.path",
    "providers.api",
    "providers.api_key_env",
    "providers.env_only",
    "providers.model_aliases",
    "providers",
    "models.id",
    "models.provider",
    "models.context_window",
    "models.max_input",
    "models.max_output",
    "models.supports_thinking",
    "models.reasoning_efforts",
    "models.retired_replacement",
    "models.supports_tools",
    "models.edit_tools",
    "models.supports_caching",
    "models.input_cost_per_mtok",
    "models.output_cost_per_mtok",
    "models.release.name",
    "models.release.released",
    "models.release.family",
    "models.release",
    "models.input_media.images",
    "models.input_media.pdf",
    "models.input_media.recordings",
    "models.input_media.max_images",
    "models.input_media.max_encoded_image_bytes",
    "models.input_media",
    "models",
];

pub(super) fn name(source: &str, offset: usize, schema: Schema) -> Option<&'static str> {
    // One bounded reparse on error only. Syntax errors and documents without
    // usable spans retain their ordinary line and column diagnostic.
    if source.len() > 1024 * 1024 {
        return None;
    }
    let doc = Document::parse(source).ok()?;
    let labels = match schema {
        Schema::Settings => SETTINGS,
        Schema::Catalog => CATALOG,
    };
    labels
        .iter()
        .copied()
        .find(|label| contains(doc.as_table(), label, offset))
}

// Recursion consumes a component of a fixed label, never an arbitrary input
// path. Test children before parents so inline tables keep the specific label.
fn contains(table: &dyn TableLike, label: &str, offset: usize) -> bool {
    let Some((key, tail)) = label.split_once('.') else {
        return table
            .get(label)
            .and_then(|item| item.span())
            .is_some_and(|span| span.contains(&offset));
    };
    if key == "*" {
        return table
            .iter()
            .filter_map(|(_, item)| item.as_table_like())
            .any(|child| contains(child, tail, offset));
    }
    let Some(item) = table.get(key) else {
        return false;
    };
    if let Some(child) = item.as_table_like() {
        return contains(child, tail, offset);
    }
    if let Some(rows) = item.as_array_of_tables() {
        return rows.iter().any(|row| contains(row, tail, offset));
    }
    item.as_array().is_some_and(|rows| {
        rows.iter()
            .filter_map(|row| row.as_inline_table())
            .any(|row| contains(row, tail, offset))
    })
}
