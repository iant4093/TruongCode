import { searchFile } from './fileSearch';
import { findScale } from './findDom';
import { isTimelineHiddenTool, type ToolStepView } from './ledger';
import { sanitizeNotificationText } from './notifications';
import { recallableCommand } from './shellHistory';
import { needsTerminalPaste } from './terminalPaste';
import { visibleWorkspacePath } from './visiblePath';

export type InspectorPane = 'diff' | 'output' | 'arguments';

const MAX_COPY = 32 * 1024;
const MAX_FIND = 512 * 1024;
const hidden = '[inert], [hidden], [aria-hidden="true"]';

// Limit copying to ordinary local development results. The host's reviewed
// jobs have a separate copy path.
function copyable(tool: ToolStepView, workspace: string) {
  const text = tool.output;
  if (!tool.messageId || !tool.resultId || tool.resultId === tool.messageId ||
      tool.truncated !== false || tool.images.length || text.length > MAX_COPY ||
      new TextEncoder().encode(text).length > MAX_COPY || !text.trim()) return false;
  if (typeof tool.arguments !== 'object' || !tool.arguments || Array.isArray(tool.arguments)) return false;
  const args = tool.arguments as Record<string, unknown>;
  if (tool.name === 'bash') {
    // Inspect the original arguments, including the model's alternate
    // spelling. Ambiguous or malformed history has no bulk copy action.
    if ('cwd' in args && ('workdir' in args || typeof args.cwd !== 'string' || !args.cwd.trim())) return false;
    const directory = args.cwd ?? args.workdir;
    if (typeof args.command !== 'string' || !recallableCommand(args.command) ||
        (args.background !== undefined && args.background !== false) || args.yield_ms != null ||
        (directory != null && directory !== '.' &&
          (typeof directory !== 'string' || !visibleWorkspacePath(workspace, directory)))) return false;
  } else if (tool.name === 'read') {
    if (typeof args.path !== 'string' || !visibleWorkspacePath(workspace, args.path)) return false;
  } else return false;

  // Apply the terminal's control check and the notification key filter.
  // These exclusions can only catch known shapes. Keep copying explicit.
  const plain = text.replace(/\r?\n|\t/g, ' ');
  return !needsTerminalPaste(' ' + plain) && !(plain.includes('://') && /[@?#]/.test(plain)) &&
    !sanitizeNotificationText(plain, '', MAX_COPY).includes('[redacted]') &&
    !/secret|token|authorization|auth\s*[:=]|bearer |cookie|credential|password|passwd|passphrase|private.key|api[ _-]?key|access[ _-]?key|session[ _-]?id|\[(?:redacted|masked|hidden)\]/i.test(plain) &&
    !/(?:gh[pousr]_|github_pat_|xox[baprs]-|AKIA|ASIA)[\w-]+|[a-z0-9+/]{32}|\boutput truncated\b|\ufffd/i.test(plain);
}

export function inspectorSource(tool: ToolStepView, pane: InspectorPane, workspace: string) {
  if (!tool.callId || isTimelineHiddenTool(tool.name) || pane === 'arguments' ||
      (tool.status !== 'completed' && tool.status !== 'error')) return null;
  const text = pane === 'diff' ? tool.diff : tool.output;
  if (typeof text !== 'string' || !text.length) return null;
  return { pane, text, copy: pane === 'output' && copyable(tool, workspace) };
}

type Source = NonNullable<ReturnType<typeof inspectorSource>>;

function shown(node: HTMLElement) {
  if (!node.isConnected || node.closest(hidden) || node.ownerDocument.hidden) return false;
  if (node.checkVisibility) return node.checkVisibility({
    opacityProperty: true, visibilityProperty: true, checkOpacity: true, checkVisibilityCSS: true,
  });
  for (let element: HTMLElement | null = node; element; element = element.parentElement) {
    const style = getComputedStyle(element);
    if (style.display === 'none' || style.visibility === 'hidden' || style.visibility === 'collapse' ||
        style.contentVisibility === 'hidden' || style.opacity === '0') return false;
  }
  return true;
}

/** Require the original text node. Never derive the clipboard value from
 * DOM labels, arguments, live progress, hidden content, or files on disk. */
export function visibleInspectorOutput(body: HTMLElement, text: string, button?: HTMLElement) {
  if (button && (!shown(button) || !body.parentElement?.contains(button) || !body.ownerDocument.hasFocus())) return false;
  const node = body.querySelector<HTMLElement>(':scope > pre[data-inspector-output]');
  return !!node && node.firstChild instanceof Text && node.firstChild === node.lastChild &&
    node.firstChild.data === text && shown(node);
}

/** Search rendered code lines, skipping labels, gutters, buttons, arguments,
 * and image metadata. One source node per line, or one pre for plain output. */
export function indexInspector(body: HTMLElement, source: Source) {
  const nodes: Text[] = [];
  const lines: string[] = [];
  const output = source.pane === 'output';
  if (output && !visibleInspectorOutput(body, source.text)) return null;
  const fields = body.querySelectorAll(output ? ':scope > pre[data-inspector-output]' : '.diff-text, .diff-raw');
  let budget = MAX_FIND;
  let partial = false;
  for (const field of fields) {
    const node = field.firstChild;
    if (!(node instanceof Text) || node !== field.lastChild || field.closest(hidden) ||
        (field.classList.contains('diff-text') && node.data === ' ')) continue;
    if (lines.length === 20_000 || node.length > budget) {
      partial = true;
      break;
    }
    budget -= node.length;
    nodes.push(node);
    lines.push(node.data);
  }
  return {
    partial,
    empty: !lines.length,
    search(query: string) {
      const hits = searchFile(lines, query);
      return {
        count: hits.count,
        range(ordinal: number) {
          const hit = hits.at(ordinal);
          if (!hit) return;
          const node = nodes[hit.line - 1];
          if (!node?.isConnected || !body.contains(node) || node.data !== lines[hit.line - 1] ||
              !node.parentElement || !shown(node.parentElement)) return;
          const range = document.createRange();
          range.setStart(node, hit.start);
          range.setEnd(node, hit.end);
          return range;
        },
      };
    },
  };
}

// Only the nested code port and Inspector move. Never use scrollIntoView
// on a result, which can also move the transcript or the workbench window.
export function revealInspectorHit(range: Range, bar: HTMLElement) {
  const port = range.startContainer.parentElement?.closest<HTMLElement>('.inspector-code, .diff-lines, .diff-raw');
  const dock = port?.closest<HTMLElement>('[data-dock-panel="inspector"]');
  if (!port || !dock || !range.getClientRects) return;
  const box = port.getBoundingClientRect();
  const zoom = findScale(port, box);
  let hit = range.getClientRects()[0];
  if (!hit) return;
  if (port.scrollWidth > port.clientWidth && (hit.left < box.left + 3 || hit.right > box.right - 3)) {
    port.scrollLeft += (hit.left - box.left - Math.max(3, (box.width - hit.width) / 2)) / zoom;
  }
  if (port.scrollHeight > port.clientHeight && (hit.top < box.top + 3 || hit.bottom > box.bottom - 3)) {
    port.scrollTop += (hit.top - box.top - Math.max(3, (box.height - hit.height) / 2)) / zoom;
  }
  hit = range.getClientRects()[0];
  const panel = dock.getBoundingClientRect();
  const top = panel.top + bar.getBoundingClientRect().height + 6;
  if (hit && (hit.top < top || hit.bottom > panel.bottom - 6)) {
    dock.scrollTop += (hit.top - top - Math.max(0, (panel.bottom - top - hit.height) / 2)) / zoom;
  }

  // A painted range keeps the original code node and native selection
  // intact. Older WebViews can still mark the start of a wrapped match.
  if (typeof Highlight !== 'undefined' && globalThis.CSS?.highlights) {
    const mark = new Highlight(range);
    const id = 'tc-inspector-hit';
    CSS.highlights.set(id, mark);
    return () => { if (CSS.highlights.get(id) === mark) CSS.highlights.delete(id); };
  }
  const paint = () => {
    const rect = range.getClientRects()[0];
    if (!rect) return;
    const origin = port.getBoundingClientRect();
    const scale = findScale(port, origin);
    const positions = [(rect.left - origin.left) / scale + port.scrollLeft,
      (rect.top - origin.top) / scale + port.scrollTop, rect.width / scale, rect.height / scale];
    positions.forEach((value, i) => port.style.setProperty('--hit-' + i, value + 'px'));
    port.classList.add('inspector-hit');
  };
  paint();
  const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(paint);
  observer?.observe(port);
  return () => {
    observer?.disconnect();
    port.classList.remove('inspector-hit');
    for (let i = 0; i < 4; i++) port.style.removeProperty('--hit-' + i);
  };
}
