//! A failed match on the exact version last read or written cannot become a valid
//! edit. If it changed on disk, the tracker would require a reread anyway.
//! Never open a file here and never use a previous result to write a file.
use super::{
    DenyFilter, GuardedPath, PermissionAction, ReadPages, Receipt, ToolContext, ToolError,
};
use crate::edit::{matching, EditArgs};
use crate::file_tracker::blake3_hex;
use opencode_core::{agent::MAX_TOOL_OUTPUT_BYTES, normalize_path};

// The reader prints "N: text\n" for each line. It may add instructions
// before the first line and normalizes CRLF and the trailing newline.
// Reconstruct only if the hash of the original bytes proves every row.
fn verified_source(output: &str, count: usize, hash: &str) -> Option<String> {
    if output.len() > MAX_TOOL_OUTPUT_BYTES || count == 0 {
        return None;
    }
    let mut rows: Vec<_> = output
        .strip_suffix('\n')?
        .rsplit('\n')
        .take(count)
        .collect();
    if rows.len() != count {
        return None;
    }
    rows.reverse();
    for (index, row) in rows.iter_mut().enumerate() {
        *row = row.strip_prefix(&format!("{}: ", index + 1))?;
    }
    for ending in ["\n", "\r\n"] {
        let mut source = rows.join(ending);
        if blake3_hex(source.as_bytes()) == hash {
            return Some(source);
        }
        source.push_str(ending);
        if blake3_hex(source.as_bytes()) == hash {
            return Some(source);
        }
    }
    None
}

impl ReadPages {
    pub(in crate::edit) async fn preflight(
        &self,
        ctx: &ToolContext,
        target: &GuardedPath,
        args: &EditArgs,
        display: &str,
    ) -> Result<(), ToolError> {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let Some(record) = ctx.file_tracker.get(&target.logical) else {
            return Ok(());
        };
        let Some(receipt) = self.pages.lock().ok().and_then(|pages| {
            pages
                .iter()
                .rev()
                .find(|p| p.owner == ctx.session_id && p.target == *target && p.hash == record.hash)
                .and_then(|p| p.receipt.clone())
        }) else {
            return Ok(());
        };
        // The normal check reports policy denials, including ancestor and
        // alias rules. Never return a content-dependent error in their place.
        let policy = DenyFilter::new(ctx, PermissionAction::Edit)?;
        if policy.blocked(target) {
            return Ok(());
        }
        let Some(mut hints) = self.for_edit(ctx, target, &record.hash) else {
            return Ok(());
        };
        if args.old_string.len() > MAX_TOOL_OUTPUT_BYTES
            || args.new_string.len() > MAX_TOOL_OUTPUT_BYTES
        {
            return Ok(());
        }
        let workspace = normalize_path(&ctx.workspace_root);
        let owner = ctx.session_id;
        let hash = record.hash.clone();
        let cancel = ctx.cancel.child_token();
        let _stop = cancel.clone().drop_guard();
        let old = args.old_string.clone();
        let new = args.new_string.clone();
        let all = args.replace_all.unwrap_or(false);
        let shown = display.to_owned();
        let canonical = target.canonical.clone();
        let (checked, version) = match &receipt {
            Receipt::Read(_, _, version) => ("last complete read", *version),
            Receipt::Write(_, _, _, version) => ("last successful write", *version),
        };
        let read = self.lookup.clone();
        let written = self.written.clone();
        let failed = tokio::task::spawn_blocking(move || {
            let source = match receipt {
                Receipt::Read(request, call, _) => {
                    let output = read?(&workspace, owner, request, &call)?;
                    verified_source(&output, hints.page.len(), &hash)?
                }
                Receipt::Write(request, call, path, _) => {
                    let source = written?(&workspace, owner, request, &call, &path)?;
                    if source.len() > MAX_TOOL_OUTPUT_BYTES || blake3_hex(source.as_bytes()) != hash
                    {
                        return None;
                    }
                    source
                }
            };
            let error =
                matching::replace_in_source(&source, &old, &new, all, &shown, &cancel, &mut hints)
                    .err()?;
            // A worker may have changed the file while the parent still
            // has its own valid receipt. Fall back to the approved stale
            // check instead of reporting a mismatch against older text.
            version
                .matches_hint_metadata(&canonical)
                .then(|| hints.explain(error, &cancel))
        })
        .await
        .map_err(|_| ToolError::Other("Could not check the last file version.".into()))?;
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        if let Some(ToolError::InvalidInput(message)) = failed {
            if !policy.blocked(target)
                && self.for_edit(ctx, target, &record.hash).is_some()
                && ctx
                    .file_tracker
                    .get(&target.logical)
                    .is_some_and(|now| now.hash == record.hash)
            {
                return Err(ToolError::InvalidInput(format!(
                    "{message} Checked the {checked}. Re-read the file if it has changed."
                )));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbered_read_pages_require_the_exact_source_and_line_endings() {
        let output = "[earlier guidance]\n1: apple\n2: 2: 🐚\n3: \n";
        for lf in ["\n", "\r\n"] {
            for suffix in ["", lf] {
                let text = format!("apple{lf}2: 🐚{lf}{suffix}");
                assert_eq!(
                    verified_source(output, 3, &blake3_hex(text.as_bytes())),
                    Some(text)
                );
            }
        }
        let hash = blake3_hex("apple\n2: 🐚\n\n".as_bytes());
        assert!(verified_source(output, 2, &hash).is_none());
        for alteration in [
            "1: changed\n2: 2: 🐚\n3: \n",
            "1: apple\n1: 2: 🐚\n3: \n",
            "1: apple\n2: 2: 🐚\n",
        ] {
            assert!(verified_source(alteration, 3, &hash).is_none());
        }
    }
}
