// Renders one assistant Markdown block. `lib/markdown.ts` sanitizes the HTML
// (raw HTML escaped + DOMPurify allowlist); code blocks are highlighted with
// the lazy Shiki highlighter once it is ready and stay escaped plaintext before
// that. A delegated click handler powers the per-block copy buttons.
// T40: appearance changes (resolved scheme / theme preset) bump a tick so
// fenced code blocks re-highlight with the matching light/dark Shiki theme
// without a reload.
// T44: `@session:<uuid>` prose tokens render as clickable session chips (safe
// escaped text, delegated click → `onOpenSessionLink`); code spans/fences and
// link text stay untouched. Omit `onOpenSessionLink` for plain Markdown.
// T104: opt-in `mermaid` renders ```mermaid fences as live, lazy, strict-mode
// diagrams (FileViewer Markdown preview, and T112 assistant prose in the
// desktop transcript; `.mdx` and every other caller keep the unchanged
// fenced-code rendering). Non-Mermaid fences still go through Shiki; Mermaid
// source is passed to the component as a string prop, never through
// `dangerouslySetInnerHTML`, and a failed diagram shows its exact raw source
// fallback. T112: `mermaid="closed"` is the transcript mode — only fully
// closed fences become diagrams, so a partial/unfinished streaming block
// stays an ordinary code block instead of rendering or erroring early.
import { Component, memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { FC, MouseEvent, ReactElement, RefObject } from 'react';
import { enableUiPreviews } from '../lib/uiPreview';
import { observeCodeBlocks } from '../lib/codeBlocks';
import { beginSyntaxPointer, discardSyntaxPointer } from '../lib/syntaxPointer';
import { useButtonCopy } from '../lib/copyAction';
import {
  bundledLanguage, ensureHighlighter, highlightCode, isHighlighterReady, onThemeRecovery,
} from '../lib/highlight';
import { currentShikiTheme } from '../lib/themes';
import { escapeHtml, inlineFileBudget, renderMarkdown, type MarkdownOptions } from '../lib/markdown';
import { observeMarkdownTables } from '../lib/markdownTables';
import { formulaPlan } from '../lib/mathFormula';
import { observeFormulas } from '../lib/mathLoader';
import { markdownSyntaxBudget, observeReplySyntax, whenMarkdownIdle } from '../lib/markdownSyntax';
import { replyTarget, type FileNavigation } from '../lib/fileNavigation';
import { bindFindReplyLinks } from '../lib/findDom';
import { bindInlineFiles, guardPreviewCode } from '../lib/inlineFile';
import { replyImagePlan } from '../lib/replyImage';
import { splitMermaidFences } from '../lib/mermaidFences';
import { APPEARANCE_CHANGE_EVENT } from '../lib/preferences';
import {
  activatedSessionChip, bindSessionChip, focusedSessionChip, refocusSessionChip, sessionChipHint, type ChipToken,
} from '../lib/sessionChip';
import {
  MAX_SESSION_MENTIONS_PER_TEXT,
  sessionLinkLabel,
  sessionLinkPresentation,
  sessionLinkTitle,
  SESSION_MENTION_PREFIX,
  type SessionLinkLookup,
  type SiblingSource,
} from '../lib/sessionMentions';
import { MermaidDiagram } from './MermaidDiagram';
import { MarkdownImages } from './MarkdownImage';
import { markdownImagePlan, type ImageDocument } from '../lib/markdownImage';
import { clipPlan } from '../lib/replyMedia';

interface ReplyLinks {
  children: ReactElement;
  root: RefObject<HTMLDivElement | null>;
  text: string;
  message?: string;
  session: string;
  workspace: string;
  chips: ChipToken[];
  source: SiblingSource;
  links: SessionLinkLookup;
}

type LinkFocus = {
  index: number;
  button: HTMLButtonElement;
  root: HTMLDivElement;
  viewport: HTMLElement;
  top: number;
};

// React replaces the sanitized HTML on a rename. A layout effect cleanup
// would already see focus on the body. Capture only during a real commit
// with the same source and ordered token sequence, including repeated IDs.
class ReplyLinkFocus extends Component<ReplyLinks, object, LinkFocus | null> {
  getSnapshotBeforeUpdate(previous: ReplyLinks) {
    const { root, text, message, session, workspace, chips, source } = this.props;
    const button = document.activeElement;
    if (previous.chips === chips || !(button instanceof HTMLButtonElement) ||
        !root.current?.contains(button) || previous.text !== text || previous.message !== message ||
        previous.session !== session || previous.workspace !== workspace ||
        document.getSelection()?.isCollapsed === false || previous.chips.length !== chips.length ||
        chips.some((token, i) => token.id !== previous.chips[i].id || token.raw !== previous.chips[i].raw)) return null;
    const before = root.current.querySelectorAll<HTMLButtonElement>('button.md-session-link');
    const index = Array.from(before).indexOf(button);
    if (before.length !== chips.length || index < 0 || !focusedSessionChip(button, previous.chips[index])) return null;
    const id = chips[index].id;
    const created = previous.source.owner(id);
    if (created === undefined || created !== source.owner(id) || !previous.source.current(button)) return null;
    const viewport = button.closest<HTMLElement>('.workbench-scroll');
    return viewport ? { index, button, root: root.current, viewport, top: viewport.scrollTop } : null;
  }

  componentDidUpdate(_previous: ReplyLinks, _state: object, saved?: LinkFocus | null) {
    const { root, chips, source, links } = this.props;
    if (!saved || saved.button.isConnected || saved.root !== root.current ||
        document.activeElement !== document.body || document.getSelection()?.isCollapsed === false) return;
    const after = saved.root.querySelectorAll<HTMLButtonElement>('button.md-session-link');
    const button = after[saved.index];
    if (after.length !== chips.length || !saved.viewport.contains(button)) return;
    // WebKit can clamp the scroll position while the HTML is briefly empty.
    // Check visibility at the original position, before focus and before paint.
    const top = saved.viewport.scrollTop;
    if (top !== saved.top) saved.viewport.scrollTop = saved.top;
    const token = chips[saved.index];
    if (source.current(button)) {
      const { label, title } = sessionLinkPresentation(token.id, links);
      refocusSessionChip(button, token, label, title);
    }
    if (top !== saved.top && !button.matches(':focus')) saved.viewport.scrollTop = top;
  }

  render() { return this.props.children; }
}

const MarkdownViewImpl: FC<{
  text: string;
  findMessageId?: string;
  /** T44: known session titles/workspaces for `@session:` chip labels. */
  sessionLinks?: SessionLinkLookup;
  siblingSource?: SiblingSource;
  /** T44: open a session chip target (stable callback); enables session chips. */
  onOpenSessionLink?: (sessionId: string) => void;
  navigation?: FileNavigation;
  previewTab?: (href: string) => boolean;
  previewCode?: MarkdownOptions['previewCode'];
  imageDocument?: ImageDocument;
  math?: boolean;
  /** Keep inferred column alignment off incomplete replies and file previews. */
  completeTables?: boolean;
  /**
   * T104: render ```mermaid fences as live diagrams (FileViewer Markdown
   * preview passes `true` for `.md`/`.markdown`; default keeps code blocks).
   * T112: `'closed'` (assistant prose in `TurnCard`) renders only fully closed
   * Mermaid fences; an unclosed fence stays in the Markdown segment and is
   * rendered as an ordinary code block, so partial streaming text never
   * becomes a diagram.
   */
  mermaid?: boolean | 'closed';
  uiPreviews?: boolean;
}> = ({ text, findMessageId, sessionLinks, siblingSource, onOpenSessionLink, navigation, previewTab, previewCode,
  mermaid = false, uiPreviews = false, math = false, imageDocument, completeTables = true }) => {
  // Only completed replies use transcript mode. A new reply starts with
  // plain code even if a different tab has already loaded the grammar.
  // Find can toggle message IDs without replacing the actual reply.
  const defer = mermaid === 'closed' && typeof IntersectionObserver === 'function';
  const source = useMemo(() => Symbol(), [text, mermaid, uiPreviews, math, navigation?.workspace, navigation?.sessionId]);
  const scope = defer ? source : null;
  const [appearance, setAppearance] = useState<{ scope: symbol | null; visible: ReadonlySet<string> }>();
  const visible = useRef<Set<string> | undefined>(undefined);
  const [pageTick, setPageTick] = useState(0);
  const copyCode = useButtonCopy(source, findMessageId);
  const timers = useRef(new Map<HTMLButtonElement, number>());
  const root = useRef<HTMLDivElement>(null);
  const waiting = useRef<(() => void) | undefined>(undefined);
  const repaint = useCallback((languages: string[] = []) => {
    if (!root.current) return;
    if (defer) {
      visible.current ??= new Set();
      for (const language of languages) visible.current.add(language);
    }
    if (waiting.current) return;
    waiting.current = whenMarkdownIdle(root.current, () => {
      waiting.current = undefined;
      setAppearance({ scope, visible: new Set(visible.current) });
    });
  }, [scope, defer]);
  useLayoutEffect(() => () => { visible.current = undefined; }, [source]);

  // A refreshed chat can replace the link callbacks while a grammar or
  // palette repaint is waiting for selection/focus to clear. Rebuild those
  // links immediately, but keep the same inline colors until the idle tick.
  // The syntax budget limits this to 16 snippets / 4 Ki UTF-16 units.
  const inlineSyntax = useMemo(() => {
    let paints: Map<string, string | null | undefined> | undefined;
    return (code: string, language: string, bundle: string) => {
      if (defer && (appearance?.scope !== scope || !appearance.visible.has(bundle))) return;
      paints ??= new Map();
      const key = language + '\n' + code;
      if (!paints.has(key)) {
        paints.set(key, isHighlighterReady(bundle) ? highlightCode(code, language) : undefined);
      }
      return paints.get(key);
    };
  }, [source, scope, defer, appearance]);

  useLayoutEffect(() => {
    const pending = timers.current;
    return () => {
      for (const [button, timer] of pending) {
        window.clearTimeout(timer);
        if (button.isConnected) {
          button.textContent = 'Copy';
          delete button.dataset.copied;
        }
      }
      pending.clear();
    };
  }, [source, findMessageId]);

  // Renames should refresh chips without reparsing every other reply.
  const explicit = useMemo(() => text.includes(SESSION_MENTION_PREFIX), [text]);
  const mentions = (explicit || !!siblingSource) && !!onOpenSessionLink;
  const links = mentions ? sessionLinks : undefined;
  const previewLinks = !!previewTab;
  // The same completed text block owns inline files, media and folder
  // actions. Recheck its live reply identity at the time of the gesture.
  const openFolder = useMemo(() => {
    const open = navigation?.openFolder;
    if (!open || previewLinks || imageDocument?.path !== null ||
        navigation?.workspace !== imageDocument.workspace) return;
    return (path: string, anchor: HTMLElement) => {
      if (imageDocument.current(anchor)) open(path, anchor);
    };
  }, [navigation, previewLinks, imageDocument]);
  const renderOptions = useMemo<MarkdownOptions>(
    () => ({
      workspace: navigation?.workspace,
      replyFolders: !!openFolder,
      previewLinks,
      ...(mentions
        ? {
            sessionMention: {
              label: (id: string) => sessionLinkPresentation(id, links).label,
              title: (id: string) => sessionLinkPresentation(id, links).title,
            },
          }
        : {}),
    }),
    [links, mentions, navigation?.workspace, previewLinks, openFolder],
  );

  // T104: with `mermaid` enabled, split fences before rendering so only the
  // non-Mermaid Markdown goes through marked → DOMPurify. With no fences the
  // output is the exact single-container HTML as before.
  const { rendered, pending, targets, hasSyntax, paged, chips, siblingKey, formulas, pictures, imageMentions, clips } = useMemo(() => {
    // Let the Markdown renderer identify actual code. Inline examples, raw
    // HTML, diagrams and unfenced prose must not start grammar downloads.
    const missing = new Set<string>();
    let targets: Map<number, string> | undefined;
    let fences = 0;
    const budget = markdownSyntaxBudget();
    let hasSyntax = false;
    let paged = false;
    const chips: ChipToken[] = [];
    const owners: [string, number][] = [];
    const sessionMention = renderOptions.sessionMention && {
      ...renderOptions.sessionMention,
      sibling: siblingSource && !renderOptions.previewLinks ? (id: string) => {
        if (owners.length < MAX_SESSION_MENTIONS_PER_TEXT) return siblingSource.owner(id);
      } : undefined,
      rendered: (id: string, raw: string, created?: number) => {
        const token: ChipToken = { id, raw };
        if (created !== undefined) {
          owners.push([id, created]);
          const title = links?.get(id)?.title;
          token.sibling = button => !!siblingSource && !!root.current?.contains(button) && siblingSource.owner(id) === created &&
            links?.get(id)?.title === title && button.textContent === sessionLinkLabel(id, title) &&
            sessionChipHint(button) === sessionLinkTitle(id, links?.get(id)) && siblingSource.current(button);
        }
        chips.push(token);
      },
    };
    const inlineFiles = inlineFileBudget();
    const formulas = math ? formulaPlan() : undefined;
    const imageMentions = imageDocument?.imageMentions && imageDocument.path === null && !renderOptions.previewLinks &&
      navigation?.pictures && navigation.workspace === imageDocument.workspace
      ? replyImagePlan(imageDocument) : undefined;
    const clips = imageDocument?.clips && imageDocument.path === null && !renderOptions.previewLinks &&
      navigation?.pictures?.clips && navigation.workspace === imageDocument.workspace
      ? clipPlan(imageDocument.workspace) : undefined;
    const pictures = imageDocument && text.includes('![') && (imageDocument.path === null
      ? !renderOptions.previewLinks && navigation?.pictures && navigation.workspace === imageDocument.workspace
      : renderOptions.previewLinks) ? markdownImagePlan(imageDocument) : undefined;
    const render = (source: string) => renderMarkdown(source, {
      ...renderOptions,
      previewCode,
      previewImage: renderOptions.previewLinks ? pictures?.add : undefined,
      replyImage: renderOptions.previewLinks ? undefined : pictures?.add,
      replyImageMention: imageMentions?.add,
      replyClip: clips?.add,
      inlineFiles,
      formulas,
      uiPreviews,
      sessionMention,
      highlight(code, lang) {
        const language = bundledLanguage(lang);
        if (!language) return null;
        const index = fences++;
        const plan = budget(code);
        if (plan === 'plain') return null;
        if (plan !== 'inline') {
          paged = true;
          return '<pre><code>' + plan.map((part) =>
            '<span class="md-code-page">' + escapeHtml(part) + '</span>').join('\n') + '</code></pre>';
        }
        hasSyntax = true;
        const painted = inlineSyntax(code, lang, language);
        if (painted === undefined) {
          missing.add(language);
          if (defer) (targets ??= new Map()).set(index, language);
        }
        return painted ?? null;
      },
    });
    const segments = mermaid && splitMermaidFences(text, { requireClosed: mermaid === 'closed' });
    const rendered = segments && segments.some((segment) => segment.kind === 'mermaid')
      ? {
          kind: 'mixed' as const,
          segments: segments.map((segment) =>
            segment.kind === 'markdown'
              ? { kind: 'markdown' as const, html: render(segment.text) }
              : { kind: 'mermaid' as const, code: segment.code },
          ),
        }
      : { kind: 'single' as const, html: render(text) };
    // Identical HTML can describe a re-created target. Retire the old
    // button even when its id, path and visible title did not change.
    const siblingKey = owners.length ? JSON.stringify([navigation?.workspace, navigation?.sessionId, owners]) : undefined;
    return { rendered, targets, hasSyntax, paged, chips, siblingKey, formulas, pictures, imageMentions, clips, pending: [...missing].sort().join(' ') };
  }, [text, renderOptions, mermaid, uiPreviews, defer, inlineSyntax, previewCode, math, imageDocument, navigation?.pictures,
    links, siblingSource, navigation?.workspace, navigation?.sessionId]);

  useLayoutEffect(() => {
    const node = root.current;
    return () => {
      waiting.current?.();
      waiting.current = undefined;
      discardSyntaxPointer(node);
    };
  }, [source, siblingKey]);

  useLayoutEffect(() => {
    if (root.current && formulas?.entries.length) return observeFormulas(root.current, formulas.entries);
  }, [rendered, formulas]);

  // Default WebKit Tab can skip anchors and exit the dialog. Only assign
  // tab stops to sanitized links the file preview recognizes. Leave the
  // shared sanitizer and all other Markdown surfaces alone.
  useLayoutEffect(() => {
    if (!previewTab || !root.current) return;
    for (const anchor of root.current.querySelectorAll<HTMLAnchorElement>('a[href]')) {
      const shown = !anchor.closest('[hidden],[inert],[aria-hidden="true"],[data-md-mermaid]');
      const href = anchor.getAttribute('href') ?? '';
      anchor.tabIndex = shown && previewTab(href) ? 0 : -1;
      if (anchor.hasAttribute('data-inline-file') || (href.endsWith('/') && !href.includes(':'))) guardPreviewCode(anchor);
    }
  }, [rendered, previewTab]);

  useLayoutEffect(() => {
    if (!root.current || !renderOptions.workspace || previewLinks) return;
    const linked = rendered.kind === 'single' ? rendered.html.includes('md-reply-link')
      : rendered.segments.some(part => part.kind === 'markdown' && part.html.includes('md-reply-link'));
    if (linked) return bindFindReplyLinks(root.current);
  }, [rendered, renderOptions.workspace, previewLinks]);

  useLayoutEffect(() => {
    const mention = renderOptions.sessionMention;
    if (!chips.length || !root.current || !mention) return;
    const buttons = root.current.querySelectorAll<HTMLButtonElement>('button.md-session-link');
    if (buttons.length !== chips.length) return;
    const release = chips.map((token, index) => bindSessionChip(buttons[index], token, mention.label(token.id)));
    return () => { for (const unbind of release) unbind?.(); };
  }, [chips, renderOptions]);

  // Rebind deferred observers to the actual nodes after an HTML change.
  // Other surfaces retain their subscription across streaming text deltas.
  const pendingTheme = pending ? currentShikiTheme() : null;
  useEffect(() => {
    const node = root.current;
    if (!node || !pendingTheme) return;
    let cancelled = false;
    const subscriptions: (() => void)[] = [];
    const current = () => !cancelled && (!targets || root.current === node) && currentShikiTheme() === pendingTheme;
    const start = (languages: string[]) => {
      if (!current()) return;
      const refresh = () => { if (current()) repaint(languages); };
      if (languages.every((lang) => isHighlighterReady(lang, pendingTheme))) return refresh();
      void Promise.all(languages.map(language => ensureHighlighter(language))).then((loaded) => {
        if (!current()) return;
        if ((!targets && loaded.some(Boolean)) || languages.some((lang) => isHighlighterReady(lang, pendingTheme))) {
          refresh();
        } else {
          const unsubscribe = onThemeRecovery(pendingTheme, refresh);
          if (unsubscribe) subscriptions.push(unsubscribe);
        }
      });
    };
    const cleanup = targets ? observeReplySyntax(node, targets, start) : start(pending.split(' '));
    return () => {
      cancelled = true;
      cleanup?.();
      for (const unsubscribe of subscriptions) unsubscribe();
    };
  }, [pending, pendingTheme, repaint, targets]);

  useEffect(() => {
    if (!hasSyntax && !paged) return;
    const changed = () => {
      // Page colors can update even while a neighboring HTML refresh waits
      // for a selection to finish. The underlying nodes never change.
      if (paged) setPageTick((tick) => tick + 1);
      if (hasSyntax) repaint();
    };
    window.addEventListener(APPEARANCE_CHANGE_EVENT, changed);
    return () => window.removeEventListener(APPEARANCE_CHANGE_EVENT, changed);
  }, [hasSyntax, paged, repaint]);

  useLayoutEffect(() => {
    const node = root.current;
    if (!node || !paged) return;
    let cancelled = false;
    let cleanup: (() => void) | undefined;
    void import('../lib/markdownSyntaxPaint').then(({ observeMarkdownSyntax }) => {
      if (!cancelled) cleanup = observeMarkdownSyntax(node);
    }).catch(() => { /* The escaped code remains selectable without this optional overlay. */ });
    return () => { cancelled = true; cleanup?.(); };
  }, [rendered, paged, pageTick]);

  useLayoutEffect(() => {
    const registration = imageDocument?.clips;
    if (registration && imageDocument && clips?.entries.length && root.current) {
      return registration.index.bind(registration.order, imageDocument, root.current, clips.entries);
    }
  }, [clips, imageDocument]);

  useLayoutEffect(() => {
    const registration = imageDocument?.imageMentions;
    if (registration && imageDocument && imageMentions && root.current && (imageMentions.entries.length || pictures?.entries.length)) {
      return registration.index.bind(registration.order, imageDocument, root.current, imageMentions.entries, pictures?.entries ?? []);
    }
  }, [imageMentions, pictures, imageDocument]);

  // A re-highlight of the same Markdown keeps local choices. Replacing the
  // text, Markdown mode or workspace starts with the applicable defaults.
  const sourceViews = useMemo(() => new Set<number>(), [text, mermaid, uiPreviews, navigation?.workspace]);
  useLayoutEffect(() => {
    if (uiPreviews && root.current) return enableUiPreviews(root.current, sourceViews);
  }, [uiPreviews, rendered, sourceViews]);

  const overrides = useMemo(() => new Map<number, boolean>(), [text, mermaid, navigation?.workspace]);
  useLayoutEffect(() => {
    if (root.current) return observeCodeBlocks(root.current, overrides);
  }, [rendered, overrides]);

  useLayoutEffect(() => {
    const hasTables = rendered.kind === 'single' ? rendered.html.includes('<table>')
      : rendered.segments.some((part) => part.kind === 'markdown' && part.html.includes('<table>'));
    if (root.current && hasTables) return observeMarkdownTables(root.current, completeTables);
  }, [rendered, completeTables]);

  useLayoutEffect(() => {
    if (!navigation || !root.current) return;
    const marked = rendered.kind === 'single' ? rendered.html.includes('data-inline-file')
      : rendered.segments.some((part) => part.kind === 'markdown' && part.html.includes('data-inline-file'));
    if (marked) return bindInlineFiles(root.current, navigation, openFolder);
  }, [rendered, navigation, openFolder]);

  function handleClick(event: MouseEvent<HTMLDivElement>) {
    const target = event.target instanceof Element ? event.target : null;
    const link = target?.closest<HTMLElement>('[data-reply-link],a[href]');
    if (navigation && link && event.currentTarget.contains(link)) {
      event.preventDefault();
      event.stopPropagation();
      if (event.button !== 0) return;
      const destination = replyTarget(link.dataset.replyLink ?? link.getAttribute('href') ?? '', navigation.workspace);
      if (destination) navigation.open(destination, link);
      return;
    }
    if (event.type === 'auxclick') return;
    // T44: session chips are real <button>s; Enter/Space and click both land
    // here. The raw stored message text is never touched.
    const sessionChip = target?.closest<HTMLButtonElement>('button.md-session-link');
    if (sessionChip && event.currentTarget.contains(sessionChip)) {
      event.preventDefault();
      event.stopPropagation();
      const token = activatedSessionChip(sessionChip, event);
      if (token) onOpenSessionLink?.(token.id);
      return;
    }
    const button = target?.closest<HTMLButtonElement>('[data-code-copy]');
    if (!button || !event.currentTarget.contains(button)) return;
    const block = button.closest('.md-code');
    const node = block?.querySelector('code');
    if (!block || !node) return;
    const code = node.textContent ?? '';
    const current = () => !!root.current?.contains(block) && block.contains(button) &&
      block.querySelector('code') === node && node.textContent === code;
    const previous = timers.current.get(button);
    if (previous !== undefined) {
      window.clearTimeout(previous);
      timers.current.delete(button);
      button.textContent = 'Copy';
      delete button.dataset.copied;
    }
    void copyCode(button, code, current, ok => {
      button.textContent = ok ? 'Copied' : 'Copy failed';
      button.dataset.copied = ok ? 'true' : 'false';
      timers.current.set(button, window.setTimeout(() => {
        timers.current.delete(button);
        if (button.isConnected) {
          button.textContent = 'Copy';
          delete button.dataset.copied;
        }
      }, 1600));
    });
  }

  // `html` is produced by renderMarkdown: raw HTML is escaped and DOMPurify
  // applies the allowlist before it ever reaches the DOM. Mermaid renders in
  // its own component from the exact source string (its SVG is sanitized
  // separately in `lib/mermaid.ts`).
  const body = rendered.kind === 'mixed' ? (
      <div key={siblingKey} ref={root} className="md-body" data-find-message-id={findMessageId}
        onPointerDownCapture={hasSyntax ? beginSyntaxPointer : undefined}
        onClick={handleClick} onAuxClick={handleClick}>
        {rendered.segments.map((segment, index) =>
          segment.kind === 'markdown' ? (
            segment.html.length > 0 ? (
              <div
                key={`md-${index}`}
                className="md-segment"
                data-md-segment
                dangerouslySetInnerHTML={{ __html: segment.html }}
              />
            ) : null
          ) : (
            <div key={`mermaid-${index}`} className="md-mermaid" data-md-mermaid>
              <MermaidDiagram code={segment.code} expandable />
            </div>
          ),
        )}
      </div>
  ) : (
    <div
      key={siblingKey}
      ref={root}
      className="md-body"
      data-find-message-id={findMessageId}
      onPointerDownCapture={hasSyntax ? beginSyntaxPointer : undefined}
      onClick={handleClick}
      onAuxClick={handleClick}
      dangerouslySetInnerHTML={{ __html: rendered.html }}
    />
  );
  const content = chips.length && siblingSource && links && navigation?.sessionId && navigation.workspace ? (
    <ReplyLinkFocus root={root} text={text} message={findMessageId} session={navigation.sessionId}
      workspace={navigation.workspace} chips={chips} source={siblingSource} links={links}>
      {body}
    </ReplyLinkFocus>
  ) : body;
  if (!imageDocument || !pictures?.entries.length) return content;
  return <>{content}<MarkdownImages region={root} owner={imageDocument} pictures={pictures.entries} /></>;
};

export const MarkdownView = memo(MarkdownViewImpl);
MarkdownView.displayName = 'MarkdownView';
