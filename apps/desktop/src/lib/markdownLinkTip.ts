import { previewLinkCurrent, publicTerminalAddress, terminalBrowserDestination } from './browserTerminalLink';
import { previewDestination } from './previewLink';
import { inlineFile } from './inlineFile';
import { replyFolder } from './fileNavigation';
import { sanitizeNotificationText } from './notifications';
import { visibleWorkspacePath } from './visiblePath';

const sensitive = /(?:^|[ /._-])(?:secret|private|credential|cookie|password|passwd|bearer|token|authorization|auth|api[_-]?key|access[_-]?key|session[_-]?id|sk[_-]|gh[pousr]_|github_pat_|xox[baprs]-|AIza|AKIA|ASIA)|[a-z0-9]{24}|[0-9a-f]{16}/i;

function ordinary(text: string) {
  return text.length <= 160 && /^[\p{L}\p{N}\p{M}._/ +\-]+$/u.test(text) &&
    !sensitive.test(text) && sanitizeNotificationText(text, '', text.length) === text;
}

/** Describe the click handler's interpretation, without probing for files.
 * Never shorten a host, resolve a name, or carry a web path into the UI. */
function describe(href: string, path: string, workspace?: string): { label: string; tab?: boolean } {
  if (!href || href.length > 4096) return { label: 'Destination unavailable' };
  const target = previewDestination(href, path);
  if (target.kind === 'blocked' || target.kind === 'anchor') return { label: 'Link unavailable' };
  if (target.kind === 'external') {
    const site = publicTerminalAddress(target.url);
    if (!site || !ordinary(site.hostname)) return { label: 'External link' };
    return {
      label: 'Website · ' + site.hostname,
      tab: !!terminalBrowserDestination(target.url) && ordinary(site.pathname) && !site.pathname.includes('/.'),
    };
  }
  if (!workspace || !visibleWorkspacePath(workspace, target.path) || !ordinary(target.path)) {
    return { label: 'Workspace link' };
  }
  const tab = !href.includes('?');
  if (target.kind === 'folder') {
    return visibleWorkspacePath(workspace, path) && replyFolder(target.path + '/', workspace) === target.path
      ? { label: 'Folder · ' + target.path + '/', tab }
      : { label: 'Link unavailable' };
  }
  if (target.kind === 'heading') {
    const local = target.path === path;
    if (target.heading.length > 80 || target.heading.includes('/') || !ordinary(target.heading)) {
      return { label: local ? 'Section in this document' : 'File · ' + target.path };
    }
    return { label: (local ? 'Section · ' : 'File · ' + target.path) + '#' + target.heading, tab };
  }
  if (target.kind === 'file') return { label: 'File · ' + target.path, tab };
  const suffix = target.column ? ':' + target.column : target.endLine ? '–' + target.endLine : '';
  return { label: 'File · ' + target.path + ':' + target.line + suffix, tab };
}

export function markdownLinkTip(href: string, path: string, workspace?: string): string {
  return describe(href, path, workspace).label;
}

export function markdownLinkTab(href: string, path: string, workspace?: string): boolean {
  return describe(href, path, workspace).tab === true;
}

/** Keep the spelling in the code span, but hand the reader its usual
 * document-relative link syntax. Parse only a leading ./ or ../ chain
 * here. The reader owns resolution and rejection at the workspace edge. */
export function markdownCodeHref(text: string, path: string, workspace: string): string | null {
  if (!text || text.length > 2048) return null;
  const value = text.replaceAll('\\', '/');
  const prefix = /^(?:\.\.?\/)+/.exec(value)?.[0] ?? '';
  const local = value.slice(prefix.length);
  if (/^(?:[a-z]:|\/|~)/i.test(local)) return null;
  if (text.endsWith('/')) {
    if (text !== value || !local || !replyFolder(local, workspace, true)) return null;
    return markdownLinkTab(value, path, workspace) ? value : null;
  }
  const target = inlineFile(local, workspace, 'preview');
  if (!target || !visibleWorkspacePath(workspace, path)) return null;
  const end = target.column ? 'C' + target.column : target.endLine ? '-L' + target.endLine : '';
  const fragment = target.line ? '#L' + target.line + end : target.heading ? '#' + target.heading : '';
  const href = prefix + target.path + fragment;
  return markdownLinkTab(href, path, workspace) ? href : null;
}

function anchorAt(target: EventTarget | null) {
  return target instanceof Element ? target.closest<HTMLAnchorElement>('a[href]') : null;
}

/** Own one short-lived description for this exact preview. Link titles,
 * attributes and pointer events never grant navigation or file access. */
export function watchMarkdownLinks(
  region: HTMLElement, tip: HTMLElement, path: string, workspace: string | undefined, ready: () => boolean,
) {
  const doc = region.ownerDocument;
  let frame = 0;
  let dismiss: (() => void) | undefined;
  const hide = () => {
    if (frame) cancelAnimationFrame(frame);
    frame = 0;
    dismiss?.();
    dismiss = undefined;
  };

  function show(anchor: HTMLAnchorElement, keyboard: boolean) {
    hide();
    const panel = tip.parentElement;
    const viewport = region.parentElement;
    if (!panel || !viewport || !ready() || !previewLinkCurrent(region, anchor)()) return;
    let depth = 0;
    for (let node: HTMLElement | null = anchor; node; node = node.parentElement) {
      if (++depth > 64) return;
      const style = getComputedStyle(node);
      if (style.opacity === '0' || style.contentVisibility === 'hidden' ||
          style.display === 'none' || style.visibility !== 'visible') return;
    }
    const bounds = panel.getBoundingClientRect();
    const box = anchor.getBoundingClientRect();
    const above = box.top - bounds.top;
    const below = bounds.bottom - box.bottom;
    tip.toggleAttribute('data-top', above > below);
    tip.textContent = markdownLinkTip(anchor.getAttribute('href') ?? '', path, workspace);
    tip.hidden = false;
    if (tip.getBoundingClientRect().height + 12 > Math.max(above, below)) {
      tip.textContent = 'Destination too long to display';
    }
    const described = anchor.getAttribute('aria-describedby');
    if (keyboard && !described) anchor.setAttribute('aria-describedby', tip.id);

    const active = new AbortController();
    const signal = active.signal;
    const observer = new MutationObserver(hide);
    observer.observe(anchor, { subtree: true, attributes: true, childList: true, characterData: true });
    for (let node = anchor.parentElement; node; node = node.parentElement) {
      observer.observe(node, { attributes: true, childList: true,
        attributeFilter: ['class', 'style', 'hidden', 'inert', 'aria-hidden', 'open'] });
    }
    const { scrollTop, scrollLeft } = viewport;
    viewport.addEventListener('scroll', event => {
      if (event.target !== viewport || scrollTop !== viewport.scrollTop || scrollLeft !== viewport.scrollLeft) hide();
    }, { signal, capture: true });
    doc.addEventListener('selectionchange', () => {
      if (doc.getSelection()?.isCollapsed === false) hide();
    }, { signal });
    doc.addEventListener('visibilitychange', hide, { signal });
    window.addEventListener('blur', hide, { signal });
    window.addEventListener('resize', hide, { signal });
    dismiss = () => {
      active.abort();
      observer.disconnect();
      if (keyboard && !described && anchor.getAttribute('aria-describedby') === tip.id) {
        anchor.removeAttribute('aria-describedby');
      }
      tip.hidden = true;
      tip.textContent = '';
    };
  }

  const lifetime = new AbortController();
  const signal = lifetime.signal;
  region.addEventListener('pointerover', event => {
    const anchor = anchorAt(event.target);
    if (anchor && anchor !== anchorAt(event.relatedTarget) && event.pointerType !== 'touch' && !event.buttons) {
      show(anchor, false);
    }
  }, { signal });
  region.addEventListener('pointerout', event => {
    if (anchorAt(event.target) !== anchorAt(event.relatedTarget)) hide();
  }, { signal });
  region.addEventListener('focusin', event => {
    hide();
    const anchor = anchorAt(event.target);
    // Keyboard focus can scroll a link into the viewport after focusin.
    if (anchor) frame = requestAnimationFrame(() => {
      frame = 0;
      if (doc.activeElement === anchor) show(anchor, true);
    });
  }, { signal });
  region.addEventListener('focusout', hide, { signal });
  doc.addEventListener('pointerdown', hide, { signal, capture: true });
  doc.addEventListener('click', hide, { signal, capture: true });
  doc.addEventListener('keydown', event => {
    // The viewer's window capture handler can wrap Shift+Tab back onto a
    // link before this same keystroke reaches the document.
    if (event.key !== 'Tab' || !frame) hide();
  }, { signal, capture: true });
  return { hide, dispose() { lifetime.abort(); hide(); } };
}
