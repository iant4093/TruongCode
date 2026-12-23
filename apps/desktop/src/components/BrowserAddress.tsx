import { useEffect, useLayoutEffect, useRef, useState, type FocusEvent, type KeyboardEvent, type MouseEvent, type RefObject } from 'react';
import { AlertTriangle, ArrowRight, Copy, Globe2, Info } from 'lucide-react';
import type { BrowserState } from '../contract';
import { browserSite, domOverlayOpen, externalBrowserUrl } from '../lib/browser';
import { windowVisible } from '../lib/visibility';
import { copyToClipboard } from '../lib/clipboard';
import { bindFieldPaste } from '../lib/fieldEdit';
import { isMacPlatform } from '../lib/contextMenu';
import { useBrowserSuggestions } from './BrowserSuggestions';
import { getContextMenuRequest, hideContextMenu, showContextMenu } from './ContextMenu';

interface BrowserAddressProps {
  input: RefObject<HTMLInputElement | null>;
  current: RefObject<BrowserState>;
  page: BrowserState;
  documentSequence: number;
  addressRevision: RefObject<number>;
  hasDraft: boolean;
  enabled: boolean;
  scope?: string;
  shortcut?: string;
  value: string;
  invalid: boolean;
  editing: boolean;
  review: 'changed' | 'retry' | null;
  keep: () => void;
  blocked: boolean;
  choose: (tabId: string, sequence: number) => void;
  edit: (value?: string) => void;
  revert: () => void;
  notice: (message: string) => void;
}

export function BrowserAddress({
  input, current, page, documentSequence, addressRevision, hasDraft, enabled, scope, shortcut, value, invalid, editing,
  review, keep, edit, revert, notice, blocked, choose,
}: BrowserAddressProps) {
  const suggestions = useBrowserSuggestions({
    input, current, page, scope, value, choose, notice, enabled: enabled && !blocked && editing && !review,
  });
  const go = useRef<HTMLButtonElement>(null);
  const keepButton = useRef<HTMLButtonElement>(null);
  const lease = useRef(0);
  const editingInMenu = useRef(false);
  const siteButton = useRef<HTMLButtonElement>(null);
  const siteDetails = useRef<HTMLElement>(null);
  const [expanded, setExpanded] = useState<{ sequence: number; scope?: string } | null>(null);
  const site = enabled && !blocked && !hasDraft && !review && !invalid && value === page.url && documentSequence > 0
    ? browserSite(page) : null;
  const siteOpen = !!site && !editing && expanded?.sequence === documentSequence && expanded.scope === scope;
  const url = enabled && !editing && page.page_open && page.active_tab_id && page.navigation != null
    ? externalBrowserUrl(page.url) : null;

  useLayoutEffect(() => {
    const field = input.current;
    // The address input survives tab changes and can retain a draft across
    // navigation. Retire pending clipboard work even when its text matches.
    const release = field && bindFieldPaste(field, {
      owner: {},
      revision: () => addressRevision.current,
      current: () => current.current.active_tab_id === page.active_tab_id &&
        current.current.navigation === page.navigation && current.current.url === page.url &&
        current.current.page_open === page.page_open,
    });
    return () => {
      release?.();
      lease.current++;
      const menu = getContextMenuRequest();
      if (menu?.anchor === field) hideContextMenu();
    };
  }, [input, current, addressRevision, page.active_tab_id, page.navigation, page.url, page.page_open, enabled, scope]);

  useLayoutEffect(() => {
    if (!expanded) return;
    if (siteOpen && windowVisible() && !domOverlayOpen(document)) {
      siteDetails.current?.focus({ preventScroll: true });
    } else {
      setExpanded(null);
    }
  }, [siteOpen, expanded]);

  function dismissSite(event: KeyboardEvent) {
    if (!siteOpen || event.key !== 'Escape' || event.nativeEvent.isComposing || event.keyCode === 229) return;
    event.preventDefault();
    event.stopPropagation();
    setExpanded(null);
    siteButton.current?.focus({ preventScroll: true });
  }

  function addressMenu(event: MouseEvent) {
    // During edits, leave selection, Cut/Copy/Paste and keyboard invocation
    // to the shared text-field menu. A resting address copies the whole URL.
    if (!url || !input.current) return;
    event.preventDefault();
    event.stopPropagation();
    const ticket = ++lease.current;
    const valid = () => ticket === lease.current && input.current?.isConnected &&
      current.current.active_tab_id === page.active_tab_id && current.current.page_open &&
      current.current.navigation === page.navigation && current.current.url === page.url;
    showContextMenu({
      label: 'Browser address', x: event.clientX, y: event.clientY,
      anchor: input.current, testId: 'browser-address-menu',
      sections: [{ id: 'address', items: [{
        id: 'copy-url', label: 'Copy URL', icon: Copy,
        onSelect: async () => {
          if (!valid()) return;
          const copied = await copyToClipboard(url);
          if (valid()) notice(copied ? 'URL copied.' : 'Could not copy the URL.');
        },
      }] }],
    });
  }

  function blur(event: FocusEvent) {
    if (event.relatedTarget === input.current || event.relatedTarget === go.current ||
        (keepButton.current && event.relatedTarget === keepButton.current)) return;
    const request = getContextMenuRequest();
    if (request?.anchor === input.current && request.testId === 'context-menu-edit') {
      editingInMenu.current = true;
      return;
    }
    revert();
  }

  // The shared edit menu is a portal. If dismissed by clicking elsewhere
  // the field will not receive a second blur, so retire the edit here.
  useEffect(() => {
    if (!editing) return;
    function leaveMenu(event: Event) {
      if (!editingInMenu.current) return;
      const target = event.target;
      if (target instanceof Element && target.closest('#edit-context-menu')) return;
      if (target === input.current || target === go.current || target === keepButton.current) {
        editingInMenu.current = false;
        return;
      }
      const finish = () => {
        if (!editingInMenu.current) return;
        editingInMenu.current = false;
        revert();
      };
      // A rejected Clipboard API write uses a temporary textarea to copy
      // the selection. It is gone by the end of this task. Do not revert
      // the draft under Cut while that fallback briefly holds focus.
      if (event.type === 'focusin') {
        queueMicrotask(() => {
          if (target instanceof Element && target.isConnected && document.activeElement === target) finish();
        });
      } else finish();
    }
    document.addEventListener('pointerdown', leaveMenu, true);
    document.addEventListener('focusin', leaveMenu, true);
    return () => {
      editingInMenu.current = false;
      document.removeEventListener('pointerdown', leaveMenu, true);
      document.removeEventListener('focusin', leaveMenu, true);
    };
  }, [editing, input, revert]);

  return (
    <>
      <div
        className={'browser-url-field' + (editing ? ' is-editing' : '') + (invalid ? ' has-error' : '')}
        onMouseDown={(event) => {
          if (url && (event.button === 2 || (event.ctrlKey && isMacPlatform()))) event.preventDefault();
        }}
        onContextMenu={addressMenu}
      >
        {site ? (
          <button
            key={documentSequence}
            ref={siteButton}
            type="button"
            className={'icon-button browser-site-toggle' + (siteOpen ? ' is-active' : '')}
            aria-label={'Site information, ' + site.label}
            aria-expanded={siteOpen}
            aria-controls={siteOpen ? 'browser-site-details' : undefined}
            title={'Site information · ' + site.label}
            onKeyDown={dismissSite}
            onClick={() => {
              if (current.current !== page || site.sequence < documentSequence || !windowVisible() || domOverlayOpen(document)) return;
              setExpanded(siteOpen ? null : { sequence: documentSequence, scope });
            }}
            data-browser-site-toggle
          >
            {site.https ? (
              <Info size={14} aria-hidden="true" className="browser-url-icon" />
            ) : (
              <AlertTriangle size={14} aria-hidden="true" className="browser-url-icon is-local" />
            )}
          </button>
        ) : (
          <Globe2 size={12} aria-hidden="true" className="browser-url-icon" />
        )}
        <input
          ref={input}
          className="browser-url-input"
          value={value}
          {...suggestions.attributes}
          onChange={(event) => { edit(event.target.value); suggestions.changed(); }}
          onFocus={() => edit()}
          onBlur={(event) => { suggestions.dismiss(); blur(event); }}
          onKeyDown={(event) => {
            if (suggestions.handleKey(event)) return;
            // With macOS keyboard navigation off, WebKit skips buttons on
            // Tab. Reach site details from an unchanged address and the
            // review control from an edited one without losing the draft.
            if (event.key === 'Tab' && event.shiftKey && !event.ctrlKey && !event.altKey && !event.metaKey &&
                siteButton.current) {
              event.preventDefault();
              event.stopPropagation();
              siteButton.current.focus();
              return;
            }
            if (event.key === 'Tab' && !event.shiftKey && !event.ctrlKey && !event.altKey && !event.metaKey &&
                keepButton.current && !keepButton.current.disabled) {
              event.preventDefault();
              event.stopPropagation();
              keepButton.current.focus();
              return;
            }
            if (event.key !== 'Escape') return;
            event.preventDefault();
            event.stopPropagation();
            revert();
            input.current?.blur();
          }}
          placeholder="https://example.com or :3000"
          aria-label="Browser URL"
          aria-keyshortcuts={shortcut}
          aria-invalid={invalid}
          aria-describedby={review ? 'browser-address-review' : undefined}
          spellCheck={false}
          autoComplete="off"
          autoCapitalize="off"
          autoCorrect="off"
          data-browser-url
        />
      </div>
      <button
        ref={go}
        type="submit"
        className="icon-button browser-action"
        aria-label="Go to URL"
        title={review ? 'Review the address first' : 'Go to URL (Enter)'}
        aria-disabled={review ? true : undefined}
        tabIndex={review ? -1 : undefined}
        onBlur={blur}
        onMouseDown={(event) => {
          // WebKit does not focus buttons on click. Keep the input focused
          // through form submission instead of discarding the draft on blur.
          if (event.button === 0) event.preventDefault();
        }}
        data-browser-go
      >
        <ArrowRight size={14} aria-hidden="true" />
      </button>
      {siteOpen && (
        <section
          ref={siteDetails}
          className="browser-site-details"
          id="browser-site-details"
          aria-label="Site information"
          aria-describedby="browser-site-summary"
          tabIndex={-1}
          onKeyDown={dismissSite}
          data-browser-site-details
        >
          <div id="browser-site-summary">
            <strong>{site.label}</strong>
            <bdi dir="ltr">{site.origin}</bdi>
            <p>{site.https
              ? 'Check the address before sharing data.'
              : 'HTTP is unencrypted. Avoid entering passwords or private information.'}</p>
            <p>With browser permission, agents can read this page, take screenshots and run JavaScript.
              The page has no direct access to app commands.</p>
          </div>
        </section>
      )}
      {suggestions.options}
      {review && (
        <div className="browser-notice browser-address-review" data-browser-address-review>
          <span id="browser-address-review" role="status">
            {review === 'changed' ? 'The page changed while you typed.' : 'Review the address before retrying.'}
          </span>
          <button
            ref={keepButton}
            type="button"
            className="browser-tool-button"
            aria-describedby="browser-address-review"
            title="Keep this address for the current tab without navigating"
            disabled={!enabled || !page.active_tab_id || page.navigation == null}
            onMouseDown={(event) => { if (event.button === 0) event.preventDefault(); }}
            onClick={keep}
            onBlur={blur}
            onKeyDown={(event) => {
              if (event.key !== 'Escape' || event.nativeEvent.isComposing || event.keyCode === 229) return;
              event.preventDefault();
              event.stopPropagation();
              revert();
              input.current?.focus();
              input.current?.select();
            }}
            data-browser-keep-address
          >
            Keep address
          </button>
        </div>
      )}
    </>
  );
}
