//! Bounded, read-only page inspection shared by Snapshot, Find and Wait.
//! Use text nodes, never innerText on a container that might include an
//! editable subtree. Form controls get structural descriptions, not values.
use std::sync::atomic::{AtomicU64, Ordering};

const REF_LIMIT: u64 = 90;
// Allocate disjoint ranges in the host. A stale @e1 must not name the first
// control of every other tab, or of a new document after a reload.
static NEXT_REF: AtomicU64 = AtomicU64::new(1);

pub(super) fn snapshot_script() -> String {
    let start = NEXT_REF.fetch_add(REF_LIMIT, Ordering::Relaxed);
    let retire = super::highlight::RETIRE;
    format!(
        "(() => {{\nconst firstRef = {start}, limit = {REF_LIMIT};\n{INSPECT}\n{retire}\n{SNAPSHOT}\n}})()"
    )
}

pub(super) fn text_script(body: &str, needle: &str) -> Result<String, opencode_core::ToolError> {
    // Insert the encoded argument last. Text that looks like a template
    // marker is ordinary user input, including in selectors and queries.
    let template = body.replace("__INSPECT__", INSPECT);
    Ok(template.replace("__NEEDLE__", &super::js_string(needle)?))
}

const INSPECT: &str = r#"
  const cut = (text, max) => text.slice(0, max).replace(/[\ud800-\udbff]$/, '');
  const paint = (text, max) => cut(text, max).replace(/\s+/g, ' ').replace(/"/g, "'").trim();
  const inspect = (maxText, maxControls) => {
    const root = document.body;
    if (!root) return { controls: [], text: '', limited: false };
    const fields = new WeakSet(), privateNodes = new WeakSet(), excluded = new WeakSet();
    const names = new WeakMap(), controls = [], nodes = [root];
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT);
    let node;
    while (nodes.length < 12000 && (node = walker.nextNode())) nodes.push(node);
    let limited = !!walker.nextNode();
    // A field can refer to an accessible name or description *before* it in
    // document order. Mark those sources before collecting any text. Never
    // read the field's value, placeholder, name, title, ID or ARIA value.
    const fieldSelector = 'input,textarea,select,option,optgroup,datalist,output,[contenteditable]:not([contenteditable="false" i]),[role~="textbox" i],[role~="searchbox" i],[role~="combobox" i],[role~="spinbutton" i],[role~="listbox" i]';
    const privateSelector = '[data-private],[data-sensitive],[data-secret],[type="password" i],[type="file" i],[type="hidden" i],[autocomplete~="current-password" i],[autocomplete~="new-password" i],[autocomplete~="one-time-code" i],[autocomplete*="cc-" i]';
    let associations = 0;
    for (const el of nodes) {
      if (el.nodeType !== 1) continue;
      const field = el.matches(fieldSelector);
      const sensitive = el.matches(privateSelector);
      if (!field && !sensitive) continue;
      if (field) fields.add(el);
      if (sensitive) privateNodes.add(el);
      for (const name of ['aria-labelledby', 'aria-describedby', 'aria-details', 'aria-errormessage', 'aria-activedescendant', 'aria-controls']) {
        const ids = el.getAttribute(name);
        if (!ids) continue;
        if (ids.length > 1024) return { controls: [], text: '', limited: true };
        for (const id of ids.split(/\s+/)) {
          if (++associations > 512) return { controls: [], text: '', limited: true };
          const label = id && document.getElementById(id);
          if (label) privateNodes.add(label);
        }
      }
    }

    const selector = 'a[href],button,summary,[onclick],[role="button" i],[role="link" i],[role="checkbox" i],[role="radio" i],[role="tab" i],[role="menuitem" i]';
    const noText = new WeakSet();
    let text = '', lineBreak = false;
    for (const el of nodes) {
      const parent = el.parentElement;
      if (excluded.has(parent)) {
        if (el.nodeType === 1) excluded.add(el);
        continue;
      }
      if (el.nodeType === 3) {
        if (noText.has(parent)) continue;
        // The excerpt and controls have independent budgets. A long
        // article can still have an actionable button near the end.
        const name = names.get(parent);
        const remaining = name ? 120 - name.label.length : 0;
        const part = el.substringData(0, Math.max(remaining, maxText + 1 - text.length));
        if (!part) continue;
        if (remaining) name.label += cut(part, remaining);
        if (text.length >= maxText) {
          limited = true;
          continue;
        }
        if (lineBreak && text) text += '\n';
        text += part;
        lineBreak = false;
        if (text.length > maxText) {
          limited = true;
          if (!maxControls) break;
          text = cut(text, maxText);
        }
        continue;
      }
      if (privateNodes.has(el) || el.matches('script,style,noscript,template,svg,iframe,canvas,[hidden],[aria-hidden="true" i]')) {
        excluded.add(el);
        continue;
      }
      const style = getComputedStyle(el);
      if (style.display === 'none' || style.visibility !== 'visible' || style.contentVisibility === 'hidden' ||
          style.opacity === '0' || (style.webkitTextSecurity && style.webkitTextSecurity !== 'none')) {
        excluded.add(el);
        continue;
      }
      const field = fields.has(el);
      if (field) excluded.add(el);
      if (el.localName === 'label' || noText.has(parent)) noText.add(el);
      if (style.display !== 'inline' && style.display !== 'contents' || el.localName === 'br') lineBreak = true;
      if (!maxControls) continue;
      if (!field && !el.matches(selector)) {
        const ancestor = names.get(parent);
        if (ancestor) names.set(el, ancestor);
        continue;
      }
      if (controls.length >= maxControls) {
        limited = true;
        continue;
      }
      const rect = el.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) continue;
      let role = 'button';
      if (field) {
        role = el.localName === 'select' ? 'combobox' : 'textbox';
        if (el.localName === 'input') {
          if (el.type === 'radio' || el.type === 'checkbox') role = el.type;
          else if (el.type === 'button' || el.type === 'submit' || el.type === 'reset') role = 'button';
          else if (el.type === 'search') role = 'searchbox';
        }
      } else {
        const declared = el.getAttribute('role');
        if (['button','link','checkbox','radio','tab','menuitem'].includes(declared)) role = declared;
        else if (el.localName === 'a') role = 'link';
      }
      const entry = { el, role, label: '' };
      controls.push(entry);
      if (!field) names.set(el, entry);
    }
    return { controls, text: cut(text, maxText).replace(/\n{3,}/g, '\n\n').trim(), limited };
  };
"#;

const SNAPSHOT: &str = r#"
  const previous = window.__truongcodeBrowser;
  retire(previous);
  const prior = previous && previous.document === document && previous.byElement instanceof WeakMap
    ? previous.byElement : null;
  const state = { document, refs: new Map(), byElement: new WeakMap() };
  const { controls, text, limited } = inspect(14000, limit);
  const lines = [];
  for (const { el, role, label } of controls) {
    if (!el.isConnected || el.ownerDocument !== document) continue;
    const old = prior && prior.get(el);
    const key = typeof old === 'string' && /^e[0-9]{1,20}$/.test(old) && !state.refs.has(old)
      ? old : 'e' + (firstRef + lines.length);
    state.byElement.set(el, key);
    state.refs.set(key, typeof WeakRef === 'function' ? new WeakRef(el) : el);
    let line = '@' + key + ' ' + role;
    const name = paint(label, 100);
    if (name) line += ' "' + name + '"';
    if (el.localName === 'a') {
      try {
        const link = new URL(el.getAttribute('href'), document.baseURI);
        if (link.protocol === 'https:' || link.protocol === 'http:') {
          const path = /%(?:25|3f|23|3a|40|3d|26)/i.test(link.pathname) ? '/[omitted]' : link.pathname;
          line += ' -> ' + paint(link.origin + path, 160);
        }
      } catch {}
    }
    if (el.disabled || el.getAttribute('aria-disabled') === 'true') line += ' [disabled]';
    lines.push(line);
  }
  // Only the latest bounded set can be resolved. Dropped or replaced
  // controls cannot silently come back under an earlier snapshot's ref.
  window.__truongcodeBrowser = state;
  return JSON.stringify({ url: cut(location.href, 8192), title: cut(document.title || '', 512),
    elements: lines.join('\n'), text, limited, scroll_y: Math.round(window.scrollY || 0) });
"#;
