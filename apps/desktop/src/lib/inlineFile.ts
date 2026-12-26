// Code spans are text first. Recognize a file spelling without probing the
// filesystem, expanding a home directory or treating an expression as a URL.
import { fileTargetLabel, replyFolder, replyTarget, type FileNavigation, type FileTarget } from './fileNavigation';

const filenames = new Set([
  '.editorconfig', '.gitattributes', '.gitignore', '.prettierignore', 'Brewfile', 'Dockerfile',
  'Gemfile', 'Justfile', 'LICENSE', 'Makefile', 'Podfile', 'README', 'Rakefile', 'go.mod', 'go.sum',
]);
const extensions = new Set((
  'bash bat c cc cjs cmake conf cpp cs csproj css csv dart diff elm erb ex exs fish fs go gql graphql ' +
  'gradle h hpp hs htm html ini java js json jsonc jsonl jsx kt kts less lock lua m md mdx mjs mm mts ' +
  'patch php plist proto ps1 py pyi r rb rs rst sass scala scss sh sql svelte swift toml ts tsx tsv ' +
  'txt vue xml yaml yml zig zsh jpg jpeg png svg gif webp pdf'
).split(' '));

export function inlineFile(text: string, workspace: string, context: 'reply' | 'preview' = 'reply'): FileTarget | null {
  if (!workspace || !text || text.length > 2048 || text.trim() !== text ||
      /[%@?$!"'<>;|=+*{},&\x60]/u.test(text) || /(?:^|[\\/])[- ]| [\\/]|::|:\/\//.test(text)) return null;
  // A document can also refer to another Markdown heading. Only the
  // editor's line, range and column syntax is valid in transcript code.
  const parsed = replyTarget(text, workspace);
  if (parsed?.kind !== 'file' || (parsed.heading && context === 'reply')) return null;
  const segments = parsed.path.split('/');
  const name = segments.pop()!;
  if (segments.some((part) => part.startsWith('.') && !['.github', '.devcontainer'].includes(part))) return null;
  // A shell command with a path argument, e.g. "cat src/a.rs", is not
  // itself a path. Absolute workspace prefixes can contain spaces.
  if (segments.length && segments[0]!.includes(' ') && !/^(?:[a-z]:)?[\\/]/i.test(text)) return null;
  if (segments.some((part) => /[()[\]]/.test(part) &&
      !/^(?:\([\w.-]+\)|\[[\w.-]+\])$/.test(part))) return null;
  if (filenames.has(name)) return parsed;
  if (name.startsWith('.') || (!segments.length && /[ ()\[\]]/.test(name))) return null;
  const point = name.lastIndexOf('.');
  const extension = name.slice(point + 1).toLowerCase();
  if (point < 1 || (!extensions.has(extension) && !(context === 'preview' && extension === 'markdown'))) return null;
  if (!/[\p{L}\p{N}_]/u.test(name.slice(0, point)) || /[()[\]]/.test(name)) return null;
  return parsed;
}

const guarded = new WeakSet<HTMLAnchorElement>();

export function guardedPreviewPath(anchor: HTMLAnchorElement) {
  return guarded.has(anchor);
}

/** Reuse the reader's native Tab/Enter, hints and heading behavior, but
 * never let generated links navigate the WebView, even after detachment.
 * Bind to the sanitized node once. No handler captures the viewer. */
export function guardPreviewCode(anchor: HTMLAnchorElement) {
  if (guarded.has(anchor)) return;
  guarded.add(anchor);
  anchor.draggable = false;
  const code = anchor.hasAttribute('data-inline-file');
  const href = anchor.getAttribute('href');
  const text = anchor.textContent;
  function blocked(event: KeyboardEvent | MouseEvent) {
    return event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey || event.shiftKey ||
      !anchor.isConnected || anchor.hasAttribute('data-inline-file') !== code || anchor.tabIndex !== 0 ||
      anchor.getAttribute('href') !== href ||
      anchor.textContent !== text || anchor.ownerDocument.getSelection()?.isCollapsed === false;
  }
  anchor.addEventListener('keydown', event => {
    if (event.key === 'Enter' && (blocked(event) || event.repeat || event.isComposing || event.keyCode === 229)) {
      event.preventDefault();
    }
  });
  function intercept(event: MouseEvent) {
    if (blocked(event) || event.type !== 'click' || event.button !== 0 || event.detail > 1) event.stopPropagation();
    event.preventDefault();
  }
  anchor.addEventListener('click', intercept);
  anchor.addEventListener('auxclick', intercept);
}

/** Make verified code reachable with Tab, retaining the literal text for
 * Find, selection and quote. Do not widen the HTML sanitizer's allowlist. */
export function bindInlineFiles(root: HTMLElement, navigation: FileNavigation, openFolder?: FileNavigation['openFolder']) {
  const nodes = new Map<HTMLElement, { text: string; folder?: string }>();
  for (const code of root.querySelectorAll<HTMLElement>('code[data-inline-file],button[data-inline-file][data-reply-folder]')) {
    if (code.parentElement?.closest('a, button, pre, [data-md-mermaid]')) continue;
    const text = code.textContent ?? '';
    const folder = code.dataset.replyFolder;
    if (folder !== undefined) {
      if (!openFolder || !text.trim() || replyFolder(folder + '/', navigation.workspace) !== folder ||
          (code.tagName === 'CODE' && replyFolder(text, navigation.workspace, true) !== folder)) continue;
      code.title = 'Show folder in Files · ' + folder + '/';
      code.setAttribute('aria-description', code.title);
    } else {
      const target = inlineFile(text, navigation.workspace);
      if (!target) continue;
      code.title = fileTargetLabel(target);
    }
    nodes.set(code, { text, folder });
    if (code.tagName === 'CODE') code.setAttribute('role', 'link');
    code.tabIndex = 0;
  }
  if (!nodes.size) return;
  function activate(event: MouseEvent | KeyboardEvent) {
    if (event.defaultPrevented) return;
    const code = event.target instanceof Element ? event.target.closest<HTMLElement>('[data-inline-file]') : null;
    if (!code || !code.isConnected || !root.contains(code) || code.closest('[inert],[hidden]') ||
        code.parentElement?.closest('a,button,pre')) return;
    const row = nodes.get(code);
    if (!row || code.textContent !== row.text || code.dataset.replyFolder !== row.folder) return;
    if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) {
      if (event instanceof KeyboardEvent && row.folder && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
      return;
    }
    if (event instanceof KeyboardEvent) {
      if (event.key === 'Enter' && code.tagName === 'BUTTON') event.preventDefault();
      if (event.key !== 'Enter' || event.repeat || event.isComposing || event.keyCode === 229 ||
          document.activeElement !== code) return;
    } else if (event.button !== 0 || window.getSelection()?.isCollapsed === false) return;
    event.preventDefault();
    event.stopPropagation();
    if (row.folder) openFolder?.(row.folder, code);
    else {
      const target = inlineFile(row.text, navigation.workspace);
      if (target) navigation.open(target, code);
    }
  }
  root.addEventListener('click', activate);
  root.addEventListener('keydown', activate);
  return () => {
    root.removeEventListener('click', activate);
    root.removeEventListener('keydown', activate);
    for (const node of nodes.keys()) {
      node.removeAttribute('role');
      node.removeAttribute('tabindex');
      node.removeAttribute('title');
      if (node.hasAttribute('data-reply-folder')) node.removeAttribute('aria-description');
    }
  };
}
