// Renders one assistant Markdown block. `lib/markdown.ts` sanitizes the HTML
// (raw HTML escaped + DOMPurify allowlist); code blocks are highlighted with
// the lazy Shiki highlighter once it is ready and stay escaped plaintext before
// that. A delegated click handler powers the per-block copy buttons.
// T40: appearance changes (resolved scheme / theme preset) bump a tick so
// fenced code blocks re-highlight with the matching light/dark Shiki theme
// without a reload.
import { memo, useEffect, useMemo, useRef, useState } from 'react';
import type { FC, MouseEvent } from 'react';
import { copyToClipboard } from '../lib/clipboard';
import { ensureHighlighter, highlightCode, isHighlighterReady } from '../lib/highlight';
import { renderMarkdown } from '../lib/markdown';
import { APPEARANCE_CHANGE_EVENT } from '../lib/preferences';

const MarkdownViewImpl: FC<{ text: string }> = ({ text }) => {
  const [ready, setReady] = useState<boolean>(() => isHighlighterReady());
  const [appearanceTick, setAppearanceTick] = useState(0);
  const timers = useRef<Set<number>>(new Set());

  useEffect(() => {
    if (ready) return;
    let cancelled = false;
    void ensureHighlighter().then((ok) => {
      if (!cancelled && ok) {
        setReady(true);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [ready]);

  useEffect(() => {
    if (typeof window === 'undefined') return undefined;
    const onAppearanceChange = () => setAppearanceTick((tick) => tick + 1);
    window.addEventListener(APPEARANCE_CHANGE_EVENT, onAppearanceChange);
    return () => window.removeEventListener(APPEARANCE_CHANGE_EVENT, onAppearanceChange);
  }, []);

  useEffect(() => {
    const pending = timers.current;
    return () => {
      for (const timer of pending) {
        window.clearTimeout(timer);
      }
      pending.clear();
    };
  }, []);

  const html = useMemo(
    () => renderMarkdown(text, ready ? { highlight: highlightCode } : {}),
    [text, ready, appearanceTick],
  );

  async function handleClick(event: MouseEvent<HTMLDivElement>) {
    const target = event.target instanceof Element ? event.target : null;
    const button = target?.closest<HTMLButtonElement>('[data-code-copy]');
    if (!button || !event.currentTarget.contains(button)) return;
    const block = button.closest('.md-code');
    const code = block?.querySelector('code')?.textContent ?? '';
    const ok = await copyToClipboard(code);
    if (button.isConnected) {
      button.textContent = ok ? 'Copied' : 'Copy failed';
      button.dataset.copied = ok ? 'true' : 'false';
    }
    const timer = window.setTimeout(() => {
      timers.current.delete(timer);
      if (button.isConnected) {
        button.textContent = 'Copy';
        delete button.dataset.copied;
      }
    }, 1600);
    timers.current.add(timer);
  }

  // `html` is produced by renderMarkdown: raw HTML is escaped and DOMPurify
  // applies the allowlist before it ever reaches the DOM.
  return <div className="md-body" onClick={(event) => void handleClick(event)} dangerouslySetInnerHTML={{ __html: html }} />;
};

export const MarkdownView = memo(MarkdownViewImpl);
MarkdownView.displayName = 'MarkdownView';
