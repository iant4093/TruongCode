//! Document-bound find for the browser dock. A new query gets a new order
//! before it can touch a page. Clear retires exactly that order, including
//! when the IPC arrives before the corresponding request.
use super::{
    frame, lock_inner, parse_eval_value, resolve_page_index, BrowserFindResult, BrowserInner,
    BrowserManager, BrowserSelectionPage, BrowserTab, MAX_FIND_MATCHES, MAX_FIND_QUERY_CHARS,
};
use serde::Deserialize;
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::Webview;

const CHANGED: &str = "The page or search changed. Try Find again.";
const FAILED: &str = "The page could not complete the search.";

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserFindRequest {
    page: BrowserSelectionPage,
    /// Sequence of the panel snapshot the command was issued from.
    sequence: u64,
    /// Monotonic within the frontend lifetime. A reload reads a new sequence.
    request: u64,
    /// Last confirmed 1-based result in this query. Zero starts a new pass.
    anchor: usize,
}

type Order = (u64, u64);

#[derive(Default)]
pub(super) struct FindCursor {
    /// Posted panel snapshots from before an intervening tab switch are
    /// no longer a valid source of new searches, even after switching back.
    pub(super) last_inactive: u64,
    order: Order,
    live: bool,
}

impl BrowserFindRequest {
    fn order(&self) -> Order {
        (self.sequence, self.request)
    }

    fn valid(&self, inner: &BrowserInner) -> bool {
        self.sequence > 0
            && self.sequence <= inner.panel_sequence
            && self.request > 0
            && self.anchor <= MAX_FIND_MATCHES
    }

    fn searchable(&self, inner: &BrowserInner) -> bool {
        self.valid(inner) && self.page.current(inner) && self.page.focusable(inner)
    }

    fn start(&self, inner: &mut BrowserInner) -> bool {
        if !self.searchable(inner) {
            return false;
        }
        let cursor = &mut inner.tabs[inner.active].find;
        if self.sequence <= cursor.last_inactive || self.order() <= cursor.order {
            return false;
        }
        cursor.order = self.order();
        cursor.live = true;
        true
    }

    fn current(&self, inner: &BrowserInner) -> bool {
        self.searchable(inner)
            && inner
                .active_tab()
                .is_some_and(|tab| tab.find.live && tab.find.order == self.order())
    }

    fn clear(&self, inner: &mut BrowserInner) -> Option<(Webview, Order)> {
        if !self.valid(inner) {
            return None;
        }
        let index = inner.tab_index(&self.page.tab_id)?;
        let tab = &mut inner.tabs[index];
        if !self.page.matches(tab) || self.order() < tab.find.order {
            return None;
        }
        let outgoing = tab.retire_find();
        tab.find.order = self.order();
        outgoing
    }
}

impl BrowserTab {
    pub(super) fn retire_find(&mut self) -> Option<(Webview, Order)> {
        if !std::mem::take(&mut self.find.live) {
            return None;
        }
        Some((self.webview.clone()?, self.find.order))
    }
}

fn ticket(order: Order) -> String {
    // Fixed width preserves ordering in the page without JS number rounding.
    format!("{:016x}{:016x}", order.0, order.1)
}

fn mark(order: Order, prepare: bool) -> String {
    MARK_FIND_SCRIPT
        .replace("__TICKET__", &ticket(order))
        .replace("__PREPARE__", if prepare { "true" } else { "false" })
}

pub(super) fn retire(task: Option<(Webview, Order)>) {
    if let Some((view, order)) = task {
        let _ = view.eval(mark(order, false));
    }
}

fn search_script(order: Order, query: &str, step: &str, anchor: usize) -> Result<String, String> {
    // Insert user text last so placeholder-like text stays literal.
    Ok(FIND_IN_PAGE_SCRIPT
        .replace("__ANCHOR__", &anchor.to_string())
        .replace("__TICKET__", &ticket(order))
        .replace(
            "__STEP__",
            &serde_json::to_string(step).map_err(|error| error.to_string())?,
        )
        .replace(
            "__QUERY__",
            &serde_json::to_string(query).map_err(|error| error.to_string())?,
        ))
}

fn read_result(value: Value, owner: &BrowserFindRequest) -> Result<BrowserFindResult, String> {
    let count = value["count"].as_u64().ok_or(FAILED)?;
    let index = value["index"].as_u64().ok_or(FAILED)?;
    if value["url"].as_str() != Some(&owner.page.url)
        || count > MAX_FIND_MATCHES as u64
        || index > count
        || (count == 0) != (index == 0)
    {
        return Err(FAILED.to_owned());
    }
    Ok(BrowserFindResult {
        count: count as usize,
        index: index as usize,
        limited: value["limited"].as_bool().unwrap_or(false),
        url: owner.page.url.clone(),
        title: value["title"]
            .as_str()
            .unwrap_or_default()
            .chars()
            .take(1024)
            .collect(),
    })
}

impl BrowserManager {
    // Resolve the exact webview at dispatch on the UI thread. Check again
    // after each callback. The marker also guards the gap between the native
    // generation check and script execution in a replaced document.
    async fn run_find_script(
        &self,
        owner: &BrowserFindRequest,
        script: String,
        prepare: bool,
    ) -> Result<Value, String> {
        let app = self.app.as_ref().ok_or(CHANGED)?;
        let shared = Arc::clone(&self.inner);
        let request = owner.clone();
        let receiver = frame::on_main(app, move || {
            let view = {
                let mut inner = lock_inner(&shared);
                let valid = if prepare {
                    request.start(&mut inner)
                } else {
                    request.current(&inner)
                };
                if !valid {
                    return Err(CHANGED.to_owned());
                }
                inner
                    .active_tab()
                    .and_then(|tab| tab.webview.clone())
                    .ok_or(CHANGED)?
            };
            let (send, receive) = tokio::sync::oneshot::channel();
            let sender = Mutex::new(Some(send));
            view.eval_with_callback(script, move |value| {
                if let Ok(mut sender) = sender.lock() {
                    if let Some(send) = sender.take() {
                        let _ = send.send(value);
                    }
                }
            })
            .map_err(|_| FAILED.to_owned())?;
            Ok(receive)
        })
        .await?;
        let raw = receiver.await.map_err(|_| FAILED.to_owned())?;
        if !owner.current(&lock_inner(&self.inner)) {
            return Err(CHANGED.to_owned());
        }
        parse_eval_value(&raw).ok_or_else(|| FAILED.to_owned())
    }

    pub(super) async fn find_in_page(
        &self,
        query: &str,
        step: Option<&str>,
        owner: Option<BrowserFindRequest>,
    ) -> Result<BrowserFindResult, String> {
        let query = query.trim();
        if query.is_empty() {
            return Err("Enter text to find.".to_owned());
        }
        if query.chars().count() > MAX_FIND_QUERY_CHARS {
            return Err(format!(
                "Search text is too long (max {MAX_FIND_QUERY_CHARS} characters)."
            ));
        }
        let step = match step.map(str::trim).filter(|value| !value.is_empty()) {
            None => "new",
            Some(value) if matches!(value, "new" | "next" | "prev") => value,
            Some(other) => {
                return Err(format!(
                    "Unknown find step `{other}`. Use new, next or prev."
                ))
            }
        };
        resolve_page_index(&lock_inner(&self.inner), None)?;
        let owner = owner.ok_or(CHANGED)?;
        let run = async {
            let ready = self
                .run_find_script(&owner, mark(owner.order(), true), true)
                .await?;
            if ready != Value::Bool(true) {
                return Err(CHANGED.to_owned());
            }
            let script = search_script(owner.order(), query, step, owner.anchor)?;
            let value = self.run_find_script(&owner, script, false).await?;
            read_result(value, &owner)
        };
        let result = tokio::time::timeout(Duration::from_secs(3), run)
            .await
            .unwrap_or_else(|_| Err("The page did not respond to Find in time.".to_owned()));
        if result.is_err() {
            self.clear_find(Some(owner))?;
        }
        result
    }

    pub(super) fn clear_find(&self, owner: Option<BrowserFindRequest>) -> Result<(), String> {
        if let Some(owner) = owner {
            let task = owner.clear(&mut lock_inner(&self.inner));
            retire(task);
        }
        Ok(())
    }
}

// Only remove a Highlight, stylesheet or fallback Range that we still own.
// A selection made before or after a search belongs to the reader.
const MARK_FIND_SCRIPT: &str = r#"(() => {
  const key = Symbol.for('truongcode.browser.find');
  const ticket = '__TICKET__';
  const prepare = __PREPARE__;
  const old = globalThis[key];
  if (old?.ticket > ticket || (prepare && old?.ticket === ticket)) return false;
  if (old) {
    try {
      if (old.highlight && CSS.highlights.get(old.name) === old.highlight) CSS.highlights.delete(old.name);
      if (old.sheet) document.adoptedStyleSheets = document.adoptedStyleSheets.filter(item => item !== old.sheet);
    } catch (_) {}
    try {
      const selection = window.getSelection();
      if (old.range && selection?.rangeCount === 1 && selection.getRangeAt(0) === old.range &&
          selection.anchorNode === old.start && selection.anchorOffset === old.offset &&
          selection.focusNode === old.end && selection.focusOffset === old.limit) {
        selection.removeRange(old.range);
      }
    } catch (_) {}
    delete globalThis[key];
  }
  if (prepare) {
    const value = { ticket };
    Object.defineProperty(globalThis, key, { configurable: true, value });
  }
  return true;
})()"#;

pub(super) const FIND_IN_PAGE_SCRIPT: &str = r#"(() => {
  const state = globalThis[Symbol.for('truongcode.browser.find')];
  if (state?.ticket !== '__TICKET__') return null;
  const query = __QUERY__;
  const step = __STEP__;
  const MAX_MATCHES = 500;
  // Unicode literal matching retains original UTF-16 offsets, including
  // where lowercasing would change the string length.
  const pattern = new RegExp(query.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'), 'giu');
  const root = document.body || document.documentElement;
  const matches = [];
  let limited = false;
  if (root && query) {
    // Adjacent inline spans (for example a syntax-highlighted identifier)
    // form one searchable run. Keep original text offsets for the Range.
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT | NodeFilter.SHOW_ELEMENT);
    const blocks = 'p,div,section,pre,li,td,th,blockquote,header,footer,article,h1,h2,h3,h4,h5,h6';
    const skip = 'script,style,noscript,template,textarea,select,[hidden],[aria-hidden="true"]';
    const parts = [];
    let block, run = '', length = 0, nodes = 0, node, probes = 0;
    function flush() {
      let part = 0;
      function at(offset) {
        while (parts[part + 1]?.start <= offset) part++;
        return parts[part];
      }
      pattern.lastIndex = 0;
      let match;
      while ((match = pattern.exec(run))) {
        if (matches.length >= MAX_MATCHES || ++probes > 2000) { limited = true; break; }
        const first = at(match.index);
        const last = at(pattern.lastIndex - 1);
        const range = document.createRange();
        range.setStart(first.node, match.index - first.start);
        range.setEnd(last.node, pattern.lastIndex - last.start);
        if (range.getClientRects().length) matches.push(range);
      }
      run = '';
      parts.length = 0;
    }
    while (!limited && (node = walker.nextNode())) {
      if (++nodes > 50000 || matches.length >= MAX_MATCHES) { limited = true; break; }
      if (node.nodeType === Node.ELEMENT_NODE) {
        if (run && node.matches('br,hr,' + blocks)) flush();
        continue;
      }
      const text = node.nodeValue || '';
      if (!text) continue;
      length += text.length;
      if (length > 4000000) { limited = true; break; }
      const parent = node.parentElement;
      if (!parent || parent.closest(skip)) { flush(); continue; }
      const style = getComputedStyle(parent);
      if (style.visibility !== 'visible' || (style.display !== 'contents' && !parent.getClientRects().length)) {
        flush();
        continue;
      }
      const next = parent.closest(blocks);
      if (next !== block && run) flush();
      block = next;
      parts.push({ node, start: run.length });
      run += text;
    }
    if (run) flush();
  }
  const count = matches.length;
  const previous = __ANCHOR__ - 1;
  let index = count ? 0 : -1;
  if (count && step === 'prev') index = previous > 0 && previous < count ? previous - 1 : count - 1;
  if (count && step === 'next' && previous >= 0 && previous < count) index = (previous + 1) % count;
  if (index >= 0) {
    const range = matches[index];
    try {
      state.name = 'tc-find-' + state.ticket;
      state.highlight = new Highlight(range);
      state.sheet = new CSSStyleSheet();
      state.sheet.replaceSync('::highlight(' + state.name + ') { background-color: Highlight; color: HighlightText; }');
      document.adoptedStyleSheets = [...document.adoptedStyleSheets, state.sheet];
      CSS.highlights.set(state.name, state.highlight);
    } catch (_) {
      // Older engines can highlight with a native Range when no ordinary
      // selection or insertion caret would be displaced.
      const selection = window.getSelection();
      if (selection?.rangeCount === 0) {
        selection.addRange(range);
        Object.assign(state, { range, start: range.startContainer, offset: range.startOffset,
                               end: range.endContainer, limit: range.endOffset });
      }
    }
    const parent = range.startContainer.parentElement;
    parent?.scrollIntoView({ block: 'center', inline: 'nearest', behavior: 'instant' });
    const rect = range.getBoundingClientRect();
    if (rect.top < 0 || rect.bottom > window.innerHeight) {
      window.scrollBy({ top: rect.top - window.innerHeight / 2, behavior: 'instant' });
    }
  }
  return JSON.stringify({ count, index: index + 1, limited, url: String(location.href), title: String(document.title || '').slice(0, 1024) });
})()"#;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture() -> (BrowserInner, BrowserFindRequest) {
        let mut inner = BrowserInner::new();
        inner.new_tab();
        inner.new_tab();
        for tab in &mut inner.tabs {
            tab.state.page_open = true;
            tab.state.url = "https://example.invalid/".to_owned();
        }
        inner.visible = true;
        inner.panel_sequence = 10;
        let owner = BrowserFindRequest {
            page: BrowserSelectionPage::from_tab(&inner.tabs[0]),
            sequence: 9,
            request: 1,
            anchor: 0,
        };
        (inner, owner)
    }

    #[test]
    fn find_requires_the_exact_visible_document_before_and_after_dispatch() {
        let (mut inner, owner) = fixture();
        inner.active = 1;
        assert!(!owner.start(&mut inner));
        inner.active = 0;
        inner.visible = false;
        assert!(!owner.start(&mut inner));
        inner.visible = true;
        inner.tabs[0].state.loading = true;
        assert!(!owner.start(&mut inner));
        inner.tabs[0].state.loading = false;
        assert!(owner.start(&mut inner));
        assert!(owner.current(&inner));
        inner.tabs[0].state.url.push_str("#different");
        assert!(!owner.current(&inner));
        inner.tabs[0].state.url.clone_from(&owner.page.url);
        inner.tabs[0].nav_generation += 1;
        assert!(!owner.current(&inner));
        let mut next = owner.clone();
        next.page.navigation += 1;
        next.request += 1;
        assert!(next.start(&mut inner));
        owner.clear(&mut inner);
        assert!(next.current(&inner));
        inner.tabs.remove(0);
        assert!(!next.current(&inner));
        assert!(!next.start(&mut inner));
    }

    #[test]
    fn delayed_command_from_before_a_tab_round_trip_cannot_start() {
        let (mut inner, mut owner) = fixture();
        inner.active = 1;
        inner.ordered(inner.snapshot());
        inner.active = 0;
        let fresh = inner.ordered(inner.snapshot());
        assert!(!owner.start(&mut inner));
        owner.sequence = fresh.sequence;
        assert!(owner.start(&mut inner));
        let invalid = BrowserFindRequest {
            anchor: MAX_FIND_MATCHES + 1,
            ..owner.clone()
        };
        assert!(!invalid.valid(&inner));
    }

    #[test]
    fn reordered_find_clear_and_reply_never_reclaim_another_request_or_tab() {
        let (mut inner, old) = fixture();
        assert!(old.start(&mut inner));
        let mut next = old.clone();
        next.request += 1;
        assert!(next.start(&mut inner));
        old.clear(&mut inner);
        assert!(next.current(&inner));
        assert!(!old.current(&inner));
        assert!(!old.start(&mut inner));
        inner.active = 1;
        let mut other = old.clone();
        other.page = BrowserSelectionPage::from_tab(&inner.tabs[1]);
        assert!(other.start(&mut inner));
        next.clear(&mut inner);
        assert!(other.current(&inner));
        inner.active = 0;
        assert!(!next.current(&inner));
        next.request += 1;
        next.clear(&mut inner);
        assert!(!next.start(&mut inner), "a clear arrived before this find");
        next.sequence += 1;
        next.request = 1;
        assert!(next.start(&mut inner));
        let invalid = BrowserFindRequest {
            sequence: 11,
            ..next.clone()
        };
        assert!(!invalid.start(&mut inner));
        invalid.clear(&mut inner);
        assert!(next.current(&inner));
        assert!(ticket((9, 100)) < ticket((10, 1)));
    }

    #[test]
    fn rejects_malformed_results_and_preserves_placeholder_like_queries_as_literal_json() {
        let (_, owner) = fixture();
        let url = &owner.page.url;
        let found = read_result(
            json!({"url":url,"count":500,"index":2,"limited":true}),
            &owner,
        )
        .unwrap();
        assert!(found.limited);
        for value in [
            json!({"url":url,"count":1,"index":2}),
            json!({"url":url,"count":501,"index":1}),
            json!({"url":url,"count":1,"index":0}),
            json!({"url":url,"count":0,"index":1}),
            json!({"url":url,"count":1}),
            json!({"url":"https://other.invalid/","count":1,"index":1}),
        ] {
            assert!(read_result(value, &owner).is_err());
        }
        let query = r#"__TICKET__ __STEP__ __ANCHOR__ $& ' \" [abc]"#;
        let script = search_script((10, 12), query, "new", 0).unwrap();
        assert!(script.contains(&serde_json::to_string(query).unwrap()));
        assert!(script.contains(&ticket((10, 12))));
        assert!(script.contains("const step = \"new\";"));
        assert!(!MARK_FIND_SCRIPT.contains("removeAllRanges"));
        assert!(!FIND_IN_PAGE_SCRIPT.contains("removeAllRanges"));
    }
}
