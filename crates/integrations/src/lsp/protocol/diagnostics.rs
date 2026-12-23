//! Limit each synchronized document independently. An unexpectedly noisy
//! language server should not crowd out the other files in the workspace.
use super::{convert_diagnostic, DiagnosticSeverity, LspDiagnostic, Path};

const ROWS: usize = 256;
const TEXT_BYTES: usize = 256 * 1024;
pub(super) const MESSAGE_BYTES: usize = 8192;
pub(super) const LABEL_BYTES: usize = 256;
const SUFFIX: &str = "… [truncated]";

pub(super) fn text(value: &str, limit: usize) -> String {
    if value.len() <= limit {
        return value.to_owned();
    }
    let prefix = &value[..value.floor_char_boundary(limit - SUFFIX.len())];
    format!("{prefix}{SUFFIX}")
}

pub(super) fn bounded(path: &Path, items: &[lsp_types::Diagnostic]) -> Vec<LspDiagnostic> {
    let mut remaining = TEXT_BYTES;
    let mut rows = Vec::new();
    for item in items.iter().take(ROWS) {
        let row = convert_diagnostic(path, item);
        let size = path.as_os_str().len()
            + row.message.len()
            + row.source.as_ref().map_or(0, String::len)
            + row.code.as_ref().map_or(0, String::len);
        let Some(left) = remaining.checked_sub(size) else {
            break;
        };
        remaining = left;
        rows.push(row);
    }
    if items.len() > rows.len() {
        if rows.len() == ROWS {
            rows.pop();
        }
        let dropped = &items[rows.len()..];
        let errors = dropped
            .iter()
            .filter(|row| row.severity == Some(lsp_types::DiagnosticSeverity::ERROR))
            .count();
        rows.push(LspDiagnostic {
            path: path.to_owned(),
            line: 1,
            column: 1,
            severity: DiagnosticSeverity::Information,
            message: format!(
                "{} {} omitted by the display limit, including {errors} {}.",
                dropped.len(),
                if dropped.len() == 1 {
                    "diagnostic"
                } else {
                    "diagnostics"
                },
                if errors == 1 { "error" } else { "errors" }
            ),
            source: Some("TruongCode".into()),
            code: None,
        });
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use lsp_types::{Diagnostic, NumberOrString};

    #[test]
    fn oversized_diagnostic_fields_are_clipped_at_unicode_boundaries() {
        let detail = "🦊".repeat(2500);
        let item = Diagnostic {
            message: detail.clone(),
            source: Some(detail.clone()),
            code: Some(NumberOrString::String(detail)),
            ..Diagnostic::default()
        };
        let items = vec![item; 100];
        let path = Path::new("lib.rs");
        let rows = bounded(path, &items);
        assert!(rows.len() > 1 && rows.len() < items.len());
        let first = &rows[0];
        for (field, limit) in [
            (first.message.as_str(), MESSAGE_BYTES),
            (first.source.as_deref().unwrap(), LABEL_BYTES),
            (first.code.as_deref().unwrap(), LABEL_BYTES),
        ] {
            assert!(field.starts_with('🦊') && field.ends_with(SUFFIX) && field.len() <= limit);
        }
        let notice = rows.last().unwrap();
        assert_eq!(notice.severity, DiagnosticSeverity::Information);
        assert!(notice.message.starts_with(&format!(
            "{} diagnostics omitted",
            items.len() + 1 - rows.len()
        )));
    }

    #[test]
    fn exact_boundary_keeps_all_rows_and_overflow_announces_hidden_errors() {
        let path = Path::new("main.rs");
        let mut items = vec![Diagnostic::default(); ROWS];
        let rows = bounded(path, &items);
        assert_eq!(rows.len(), ROWS);
        assert!(rows.iter().all(|row| row.source.is_none()));
        items.push(Diagnostic {
            severity: Some(lsp_types::DiagnosticSeverity::ERROR),
            ..Diagnostic::default()
        });
        let rows = bounded(path, &items);
        assert_eq!(rows.len(), ROWS);
        let notice = rows.last().unwrap();
        assert_eq!(notice.path, path);
        assert_eq!(
            notice.message,
            "2 diagnostics omitted by the display limit, including 1 error."
        );
        assert!(bounded(path, &[]).is_empty());
    }
}
