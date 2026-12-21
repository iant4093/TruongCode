//! Show a single transient outline on a reviewed snapshot element.
use super::{element_script, invalid_args, permission_target, tool_error, BrowserOp, BrowserTool};
use opencode_core::{ToolContext, ToolError, ToolOutput};
use serde_json::Value;

// Web Animations can be cancelled without restoring a stale copy of the
// page's styles. Never cancel a page animation by selector or name alone.
pub(super) const RETIRE: &str = r#"
  const retire = owner => {
    if (!owner || owner.document !== document || !owner.outline) return true;
    const animation = owner.outline;
    if (typeof Animation !== 'function' || !(animation instanceof Animation) ||
        animation.id !== 'truongcode-outline' || !(owner.byElement instanceof WeakMap) ||
        !owner.byElement.has(animation.effect?.target)) return false;
    animation.cancel();
    if (owner.outline === animation) owner.outline = null;
    return true;
  };
"#;

const CLEAR: &str = r#"
  const owner = window.__truongcodeBrowser;
  const active = !!(owner && owner.document === document && owner.outline);
  if (!retire(owner)) return JSON.stringify({ ok: false });
  return JSON.stringify({ ok: true, status: active ? 'cleared' : 'absent' });
"#;

const SHOW: &str = r#"
  const visible = () => {
    if (!current() || el.getRootNode() !== document ||
        el.closest('[hidden],[aria-hidden="true" i],[data-private],[data-sensitive],[data-secret],[type="password" i]')) return false;
    let depth = 0;
    for (let node = el; node; node = node.parentElement) {
      if (++depth > 64) return false;
      const style = getComputedStyle(node);
      if (style.display === 'none' || style.visibility !== 'visible' ||
          style.contentVisibility === 'hidden' || style.opacity === '0') return false;
    }
    const r = el.getBoundingClientRect();
    const left = Math.max(0, r.left), top = Math.max(0, r.top);
    const right = Math.min(innerWidth, r.right), bottom = Math.min(innerHeight, r.bottom);
    if (right <= left || bottom <= top) return false;
    const hit = document.elementFromPoint((left + right) / 2, (top + bottom) / 2);
    return hit === el || el.contains(hit);
  };
  // A running animation can make WebKit report a previous outline for
  // a frame. Honor the page's inline override before applying ours.
  const locked = () => ['outline-style', 'outline-color', 'outline-width', 'outline-offset']
    .some(name => el.style?.getPropertyPriority(name) === 'important');
  if (!visible()) return JSON.stringify({ ok: false, error: 'hidden' });
  if (locked()) return JSON.stringify({ ok: false, error: 'locked' });
  if (typeof el.animate !== 'function' || !retire(state)) return JSON.stringify({ ok: false });
  if (!current()) return stale();

  let animation, timer, observer;
  const stop = () => {
    clearTimeout(timer);
    observer?.disconnect();
    window.removeEventListener('pagehide', stop);
    if (animation) {
      if (state.outline === animation) state.outline = null;
      animation.oncancel = animation.onfinish = null;
      animation.cancel();
    }
  };
  try {
    const color = matchMedia('(forced-colors: active)').matches ? 'Highlight' : '#3a82df';
    const frame = { outlineStyle: 'solid', outlineColor: color, outlineWidth: '3px', outlineOffset: '2px' };
    animation = el.animate([frame, frame], { duration: 6000, fill: 'backwards' });
    animation.id = 'truongcode-outline';
    const style = getComputedStyle(el);
    if (animation.effect?.target !== el || style.outlineStyle !== 'solid' ||
        parseFloat(style.outlineWidth) < 2 || !current()) {
      stop();
      return JSON.stringify({ ok: false });
    }
    state.outline = animation;
    animation.oncancel = animation.onfinish = stop;
    window.addEventListener('pagehide', stop, { once: true });
    timer = setTimeout(stop, 6000);

    // Watch the ancestry only. Moving a node, even within one mutation
    // batch, must not carry this outline into a different view.
    const chain = new Set();
    observer = new MutationObserver(records => {
      if (state.outline !== animation || !current() || records.length > 128) return stop();
      for (const record of records) {
        if (record.removedNodes.length > 128) return stop();
        for (const removed of record.removedNodes) if (chain.has(removed)) return stop();
      }
      if (records.some(r => r.type === 'attributes') && (locked() || !visible())) stop();
    });
    for (let node = el; node; node = node.parentElement) {
      if (chain.size >= 64) {
        stop();
        return stale();
      }
      chain.add(node);
      observer.observe(node, { childList: node !== el, attributes: true,
        attributeFilter: ['hidden', 'aria-hidden', 'class', 'style', 'type', 'data-private', 'data-sensitive', 'data-secret'] });
    }
    observer.observe(document, { childList: true });
    return JSON.stringify({ ok: true, status: 'highlighted', ref: refKey });
  } catch {
    stop();
    return JSON.stringify({ ok: false });
  }
"#;

fn reference(args: Value) -> Result<Option<String>, ToolError> {
    let args: serde_json::Map<String, Value> =
        serde_json::from_value(args).map_err(invalid_args)?;
    if args
        .keys()
        .any(|key| !matches!(key.as_str(), "ref" | "tab_id"))
    {
        return Err(ToolError::InvalidInput(
            "Pass only a snapshot ref and optional tab_id.".into(),
        ));
    }
    let Some(value) = args.get("ref") else {
        return Ok(None);
    };
    let invalid =
        || ToolError::InvalidInput("Use an element ref such as @e3 from browser_snapshot.".into());
    let raw = value
        .as_str()
        .filter(|raw| raw.len() <= 24)
        .ok_or_else(invalid)?
        .trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let key = raw.strip_prefix('@').unwrap_or(raw);
    let digits = key.strip_prefix('e').ok_or_else(invalid)?;
    if digits.starts_with('0')
        || !digits.bytes().all(|d| d.is_ascii_digit())
        || digits.parse::<u64>().is_err()
    {
        return Err(invalid());
    }
    Ok(Some(format!("@{key}")))
}

fn reply(tab: &str, reference: Option<&str>, value: &Value) -> Result<ToolOutput, ToolError> {
    let status = value.get("status").and_then(Value::as_str);
    if value["ok"] == true {
        match (reference, status) {
            (Some(key), Some("highlighted"))
                if value["ref"]
                    .as_str()
                    .is_some_and(|value| Some(value) == key.strip_prefix('@')) =>
            {
                return Ok(ToolOutput::text(format!(
                    "Highlighted {key} in tab {tab} for up to six seconds."
                )));
            }
            (None, Some("cleared")) => {
                return Ok(ToolOutput::text(format!(
                    "Cleared the highlight in tab {tab}."
                )))
            }
            (None, Some("absent")) => {
                return Ok(ToolOutput::text(format!(
                    "No active highlight in tab {tab}."
                )))
            }
            _ => {}
        }
    }
    // Do not quote arbitrary page-provided error text.
    Err(ToolError::Other(
        match value["error"].as_str() {
            Some("stale-ref") => {
                "The element changed. Run browser_snapshot again for current refs."
            }
            Some("hidden") => "The element is hidden or outside the viewport. Show it first.",
            Some("locked") => "The page's outline styles prevent highlighting this element.",
            _ => "The page did not confirm the highlight action.",
        }
        .to_owned(),
    ))
}

impl BrowserTool {
    pub(super) async fn highlight(
        &self,
        args: Value,
        tab_id: Option<&str>,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        ctx.ensure_writable()?;
        let reference = reference(args)?;
        let action = permission_target(BrowserOp::Highlight, reference.as_deref().unwrap_or(""));
        let target = self.authorize(ctx, action, tab_id, true).await?;
        let tab = target
            .id()
            .ok_or_else(|| ToolError::Other("No browser tab is open.".to_owned()))?;
        let script = match &reference {
            Some(key) => element_script(None, Some(key), &format!("{RETIRE}\n{SHOW}"))?,
            None => format!("(() => {{\n{RETIRE}\n{CLEAR}\n}})()"),
        };
        let value = self.run_action(ctx, &target, &script).await?;
        self.bridge.confirm_document(&target).map_err(tool_error)?;
        reply(tab, reference.as_deref(), &value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn highlighting_requires_matching_acknowledgement_and_ignores_page_messages() {
        let shown = json!({"ok":true,"status":"highlighted","ref":"e4","message":"private-stub"});
        let cleared = json!({"ok":true,"status":"cleared"});
        let absent = json!({"ok":true,"status":"absent"});
        let answer = reply("tab_test", Some("@e4"), &shown)
            .expect("shown")
            .content;
        assert!(answer.contains("@e4") && answer.contains("tab_test"));
        assert!(!answer.contains("private-stub"));
        assert!(reply("tab_test", None, &cleared)
            .expect("cleared")
            .content
            .contains("Cleared"));
        assert!(reply("tab_test", None, &absent)
            .expect("absent")
            .content
            .contains("No active"));
        for bad in [
            json!(null),
            json!({"ok":true}),
            json!({"ok":true,"status":"highlighted"}),
            shown,
            cleared,
            absent,
            json!({"ok":false,"status":"highlighted","ref":"e1","error":"stale-ref","message":"private-stub"}),
        ] {
            let error = reply("tab_test", Some("@e1"), &bad).expect_err("unverified");
            assert!(!error.to_string().contains("private-stub"));
        }
    }

    #[test]
    fn outline_scripts_do_not_read_text_or_move_the_page() {
        let script =
            element_script(None, Some("@e8"), &format!("{RETIRE}\n{SHOW}")).expect("script");
        assert!(script.contains("const refKey = \"e8\""));
        for guard in [
            "el.ownerDocument !== document",
            "current()",
            "elementFromPoint",
            "pagehide",
            "animation.cancel()",
            "setTimeout(stop, 6000)",
            "removedNodes",
            "observer?.disconnect()",
        ] {
            assert!(script.contains(guard), "{guard}");
        }
        for unexpected in [
            "scrollIntoView",
            "scrollTo(",
            ".focus(",
            ".click(",
            "innerHTML",
            "innerText",
            "textContent",
            ".value",
            ".selection",
            "getSelection",
            "appendChild",
            "createElement",
            "setAttribute",
            "style.cssText",
        ] {
            assert!(
                !script.contains(unexpected) && !CLEAR.contains(unexpected),
                "{unexpected}"
            );
        }
        assert!(crate::browser_tools::dom::snapshot_script().contains("retire(previous)"));
    }
}
