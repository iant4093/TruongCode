//! Explicit browser quotes. A selection may describe a form control even
//! when its DOM range is collapsed into an ordinary shadow host. Never ask
//! for its string until the entire selected range has been checked.
use super::{
    cap_selection_text, BrowserSelection, BrowserSelectionPage, CHANGED_SELECTION,
    MAX_SELECTION_CHARS,
};
use serde_json::Value;
use uuid::Uuid;

const PRIVATE: &str = "Select page text outside a form, editor or private area.";
const LARGE: &str = "Select a smaller passage of page text.";
const FAILED: &str = "The selected text could not be read. Select it again.";

pub(super) fn read_script(capture: Uuid) -> String {
    READ.replace("$capture", &capture.to_string())
        .replace("$limit", &(MAX_SELECTION_CHARS + 1).to_string())
}

pub(super) fn clear_script(capture: Uuid) -> String {
    CLEAR.replace("$capture", &capture.to_string())
}

pub(super) fn parse(
    value: &Value,
    page: &BrowserSelectionPage,
    capture: Uuid,
) -> Result<BrowserSelection, String> {
    if value.get("url").and_then(Value::as_str) != Some(page.url.as_str()) {
        return Err(CHANGED_SELECTION.to_owned());
    }
    if let Some(reason) = value.get("blocked") {
        return Err(match reason.as_str() {
            Some("private") => PRIVATE,
            Some("large") => LARGE,
            _ => FAILED,
        }
        .to_owned());
    }
    let raw = value
        .get("text")
        .and_then(Value::as_str)
        .filter(|text| text.len() <= 4 * (MAX_SELECTION_CHARS + 1))
        .ok_or_else(|| FAILED.to_owned())?;
    let text = cap_selection_text(raw);
    Ok(BrowserSelection {
        capture: (!text.is_empty()).then_some(capture),
        text,
        url: page.url.clone(),
        // The composer needs only the owner URL and selected passage.
        title: String::new(),
    })
}

// No selected text is kept for cleanup. Range object identity also rejects a
// reselection of identical text at the same offsets. Edits to the underlying
// DOM, a new gesture, or another capture retire this token without clearing.
const READ: &str = r#"(() => {
  const answer = data => JSON.stringify({ url: String(location.href), ...data });
  const key = Symbol.for('truongcode.browser.selection');
  const field = 'input,textarea,select,option,optgroup,datalist,output,[contenteditable]:not([contenteditable="false" i]),[role~="textbox" i],[role~="searchbox" i],[role~="combobox" i],[role~="spinbutton" i],[role~="listbox" i],[data-private],[data-sensitive],[data-secret]';
  const blocked = el => el && (el.isContentEditable || el.matches(field) || el.assignedSlot);
  const privateNode = node => {
    if (!node || node.getRootNode() !== document) return true;
    let depth = 0;
    for (let el = node.nodeType === 1 ? node : node.parentElement; el; el = el.parentElement) {
      if (++depth > 256 || blocked(el)) return true;
    }
    return false;
  };
  function mark(sel, range) {
    const anchor = sel.anchorNode, start = sel.anchorOffset;
    const focus = sel.focusNode, end = sel.focusOffset;
    const active = document.activeElement;
    const deadline = performance.now() + 5000;
    const observer = new MutationObserver(() => retire());
    const gestures = ['pointerdown', 'keydown', 'focusin', 'pagehide', 'beforeinput'];
    let timer;
    function retire() {
      if (Object.getOwnPropertyDescriptor(globalThis, key)?.value === finish) delete globalThis[key];
      observer.disconnect();
      for (const name of gestures) window.removeEventListener(name, retire, true);
      clearTimeout(timer);
    }
    function finish(token) {
      if (token !== undefined && token !== '$capture') return;
      const dirty = observer.takeRecords().length > 0;
      const current = Object.getOwnPropertyDescriptor(globalThis, key)?.value === finish;
      retire();
      if (!current || dirty || token !== '$capture' || performance.now() > deadline ||
          document.activeElement !== active || !anchor.isConnected || !focus.isConnected ||
          sel !== window.getSelection() || sel.rangeCount !== 1 || sel.getRangeAt(0) !== range ||
          sel.anchorNode !== anchor || sel.anchorOffset !== start ||
          sel.focusNode !== focus || sel.focusOffset !== end ||
          privateNode(anchor) || privateNode(focus)) return;
      sel.removeAllRanges();
    }
    Object.defineProperty(globalThis, key, { configurable: true, value: finish });
    observer.observe(range.commonAncestorContainer, { subtree: true, childList: true, characterData: true });
    for (const name of gestures) window.addEventListener(name, retire, true);
    timer = setTimeout(retire, 5000);
  }
  try {
    const prior = Object.getOwnPropertyDescriptor(globalThis, key)?.value;
    if (typeof prior === 'function') prior();
    const sel = window.getSelection();
    if (document.designMode === 'on' || privateNode(document.activeElement)) return answer({ blocked: 'private' });
    if (!sel || !sel.rangeCount || sel.isCollapsed) return answer({ text: '' });
    const range = sel.getRangeAt(0);
    if (sel.rangeCount !== 1 || range.collapsed ||
        [sel.anchorNode, sel.focusNode, range.startContainer, range.endContainer].some(privateNode)) {
      return answer({ blocked: 'private' });
    }
    // A drag can start and end outside a field yet include its contents.
    // Walk the selected nodes only. Refuse huge or indeterminate spans before
    // materializing a string, including selections across entire documents.
    let work = 0, length = 0;
    const after = node => {
      while (node && !node.nextSibling) {
        if (++work > 8192) throw new RangeError();
        node = node.parentNode;
      }
      return node?.nextSibling;
    };
    let node = range.startContainer;
    if (node.nodeType !== 3) node = node.childNodes[range.startOffset] || after(node);
    while (node && range.intersectsNode(node)) {
      if (node.nodeType === 1 && blocked(node)) return answer({ blocked: 'private' });
      if (node.nodeType === 3) {
        const from = node === range.startContainer ? range.startOffset : 0;
        const to = node === range.endContainer ? range.endOffset : node.length;
        length += to - from;
      }
      if (++work > 8192 || length > 262144) return answer({ blocked: 'large' });
      node = node.firstChild || after(node);
    }
    if (!length) return answer({ text: '' });
    const text = Array.from(sel.toString().trim().slice(0, 2 * $limit)).slice(0, $limit).join('');
    if (text) mark(sel, range);
    return answer({ text });
  } catch (error) {
    return answer({ blocked: error instanceof RangeError ? 'large' : 'unavailable' });
  }
})()"#;

const CLEAR: &str = r#"(() => {
  try {
    const finish = Object.getOwnPropertyDescriptor(globalThis, Symbol.for('truongcode.browser.selection'))?.value;
    if (typeof finish === 'function') finish('$capture');
  } catch (_) {}
})()"#;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn page() -> BrowserSelectionPage {
        BrowserSelectionPage {
            tab_id: "tab_fixture".into(),
            navigation: 3,
            url: "https://example.test/document".into(),
        }
    }

    #[test]
    fn only_the_checked_nonempty_passage_has_a_capture() {
        let page = page();
        let ticket = Uuid::new_v4();
        let json =
            json!({"text": "🧪".repeat(MAX_SELECTION_CHARS+1), "url":page.url, "title":"private"});
        let result = parse(&json, &page, ticket).unwrap();
        assert_eq!(result.text.chars().count(), MAX_SELECTION_CHARS);
        assert!(result.text.ends_with('…'));
        assert_eq!(result.capture, Some(ticket));
        assert!(result.title.is_empty());
        let empty = parse(&json!({"text": "  ", "url":page.url}), &page, ticket).unwrap();
        assert_eq!(empty.capture, None);
        assert!(serde_json::to_value(empty)
            .unwrap()
            .get("capture")
            .is_none());
    }

    #[test]
    fn private_oversized_and_malformed_results_never_echo_page_values() {
        for value in [
            json!({"blocked":"private","text":"DEMO","url":page().url}),
            json!({"blocked":"DEMO","text":"DEMO","url":page().url}),
            json!({"blocked":"large","text":"DEMO","url":page().url}),
            json!({"text":"DEMO","url":"https://example.test/changed"}),
            json!({"text":"DEMO".repeat(MAX_SELECTION_CHARS+2),"url":page().url}),
            json!({"text":{"role":"DEMO"},"url":page().url}),
        ] {
            let reason = parse(&value, &page(), Uuid::new_v4()).unwrap_err();
            assert!(!reason.contains("DEMO"));
        }
    }

    #[test]
    fn selection_scripts_bind_the_same_host_token_and_do_not_clear_blindly() {
        let capture = Uuid::new_v4();
        let read = read_script(capture);
        let clear = clear_script(capture);
        for script in [&read, &clear] {
            assert!(script.contains(&capture.to_string()));
            assert!(!script.contains("$capture"));
            assert!(!script.contains("$limit"));
            assert!(!script.contains("document.title"));
        }
        assert!(read.contains("range.intersectsNode(node)"));
        assert!(read.contains("sel.getRangeAt(0) !== range"));
        assert!(read.contains("node.getRootNode() !== document"));
        assert!(read.contains("isContentEditable"));
        assert!(!clear.contains("removeAllRanges"));
        assert!(!clear_script(Uuid::new_v4()).contains(&capture.to_string()));
    }
}
