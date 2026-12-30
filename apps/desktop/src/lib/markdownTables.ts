interface Scrollport {
  table: HTMLTableElement;
  extent: number;
  width: number;
  rtl: boolean;
}

// Only classify short, complete cell values. In particular, version numbers,
// dates, command flags and numbered prose must stay in text columns.
const metric = /^(?:[+\-−~≈<>≤≥$€£]\s*){0,2}(?:\d{1,3}(?:,\d{3})+|\d+(?:_\d+)*)(?:\.\d+)?(?:\s*(?:%|x|×|k|K|M|G|T|s|B|KiB|MiB|GiB|TiB|KB|MB|GB|TB|ms|µs|us|ns|sec|min|hr|px|pt|fps|Hz))?$/u;
const missing = /^(?:—|–|-|n\/a|N\/A|never|none)$/;

function numeric(value: string): boolean {
  if (value.indexOf('-') !== value.lastIndexOf('-')) return false;
  // A compact second measure, such as "255 (35%)".
  if (value.endsWith(')')) {
    const at = value.lastIndexOf('(');
    if (at < 1 || !metric.test(value.slice(at + 1, -1).trim())) return false;
    value = value.slice(0, at).trimEnd();
  }
  const range = value.split(/–|→|->/);
  return range.length <= 2 && range.every(part => metric.test(part.trim()));
}

/** Keep the existing DOM and every source space intact for Find, quotes,
 * selection and clipboard. Read once on final render, never on scroll. */
function formatTables(tables: HTMLTableElement[]) {
  let remaining = 8192;
  const compact: HTMLTableCellElement[] = [];
  const right: HTMLTableCellElement[] = [];
  for (const table of tables) {
    const head = table.tHead?.rows[0];
    const width = head?.cells.length;
    if (!head || !width || width > 64 || table.rows.length * width > remaining) continue;
    const rows = Array.from(table.rows);
    remaining -= rows.length * width;
    if (rows.some(row => row.cells.length !== width)) continue;
    for (let column = 0; column < width; column++) {
      let eligible = true;
      let values = 0, measures = 0, placeholders = 0;
      for (const row of rows) {
        const cell = row.cells[column];
        if (cell.hasAttribute('align')) eligible = false;
        const raw = cell.textContent;
        if (raw.length > 96) {
          if (row !== head) eligible = false;
          continue;
        }
        const text = raw.trim();
        const length = [...text].length;
        if (row !== head && length > 24) {
          eligible = false;
          continue;
        }
        // Never use the label of a link, a formula, a code span or a
        // control as evidence for numeric alignment or forced no-wrap.
        if (cell.childElementCount && cell.querySelector(':not(strong,em,s,del)')) {
          if (row !== head) values++;
          continue;
        }
        if (!text) continue;
        if (row === head) {
          if (length <= 16 && text.includes(' ')) compact.push(cell);
          continue;
        }
        values++;
        if (missing.test(text)) placeholders++;
        else if (numeric(text)) {
          measures++;
          if (text.includes(' ') && (!text.endsWith(' s') || text.includes('.'))) compact.push(cell);
        }
      }
      if (eligible && measures && (measures + placeholders) * 100 >= values * 65) {
        for (const row of rows) right.push(row.cells[column]);
      }
    }
  }
  for (const cell of right) cell.dataset.tableNumeric = '';
  for (const cell of compact) cell.dataset.tableCompact = '';
  return () => {
    for (const cell of right) delete cell.dataset.tableNumeric;
    for (const cell of compact) delete cell.dataset.tableCompact;
  };
}

function edges({ table, extent, rtl }: Scrollport, left = table.scrollLeft) {
  if (!extent) return;
  const x = (rtl ? extent : 0) + left;
  // With fractional zoom, two rounded dimensions can put the native
  // end stop over a pixel short. Keep the two ends distinct on tiny spans.
  const tolerance = Math.min(2, extent / 2);
  const hint = x <= tolerance ? 'right' : x >= extent - tolerance ? 'left' : 'both';
  if (table.dataset.tableFade !== hint) table.dataset.tableFade = hint;
}

// WebKit can switch direction without a resize or scroll event. Keep the
// masks and keyboard range in sync without measuring during a scroll.
function refreshDirection(port: Scrollport) {
  const rtl = getComputedStyle(port.table).direction === 'rtl';
  if (port.rtl !== rtl) {
    port.rtl = rtl;
    edges(port);
  }
}

function measure(table: HTMLTableElement): Scrollport {
  const width = table.clientWidth;
  const overflow = table.scrollWidth - width;
  // At fractional zoom the rounded scroll and client boxes can disagree.
  const extent = width && overflow > 1 ? overflow : 0;
  return { table, width, extent, rtl: !!extent && getComputedStyle(table).direction === 'rtl' };
}

function apply(port: Scrollport, left: number) {
  const { table, extent } = port;
  if (extent) {
    if (table.tabIndex !== 0) {
      table.tabIndex = 0;
      table.setAttribute('aria-keyshortcuts', 'ArrowLeft ArrowRight Home End');
      table.setAttribute('aria-description', 'Scroll with Left and Right. Home and End jump to the first and last columns.');
    }
    edges(port, left);
  } else if (table.hasAttribute('tabindex')) {
    // Removing focusability under a reader can drop focus back to the body.
    if (table === table.ownerDocument.activeElement) table.tabIndex = -1;
    else table.removeAttribute('tabindex');
    table.removeAttribute('aria-keyshortcuts');
    table.removeAttribute('aria-description');
    delete table.dataset.tableFade;
  }
}

type ReadTables = (entries: readonly ResizeObserverEntry[]) => (() => void) | undefined;
type Readers = Map<Element, Set<ReadTables>>;
const tableObservers = new WeakMap<Document, { observer: ResizeObserver; readers: Readers }>();

// Widths, fades and keyboard stops all invalidate layout. Collect reads for
// every affected Markdown root before the first write, including when a shell
// is shared by hundreds of replies.
function measureTables(readers: Readers, entries: ResizeObserverEntry[] = []) {
  const work = new Map<ReadTables, ResizeObserverEntry[]>();
  if (!entries.length) readers.forEach(group => group.forEach(read => work.set(read, [])));
  for (const entry of entries) {
    readers.get(entry.target)?.forEach(read => {
      const changes = work.get(read);
      if (changes) changes.push(entry);
      else work.set(read, [entry]);
    });
  }
  const writes: (() => void)[] = [];
  for (const [read, changes] of work) {
    const write = read(changes);
    if (write) writes.push(write);
  }
  for (const write of writes) write();
}

function watchTables(doc: Document, targets: Element[], read: ReadTables) {
  let shared = tableObservers.get(doc);
  if (!shared) {
    const readers: Readers = new Map();
    const observer = new ResizeObserver(entries => measureTables(readers, entries));
    shared = { observer, readers };
    tableObservers.set(doc, shared);
  }
  const { observer, readers } = shared;
  for (const target of targets) {
    const group = readers.get(target);
    if (group) group.add(read);
    else {
      readers.set(target, new Set([read]));
      observer.observe(target);
    }
  }
  return () => {
    for (const target of targets) {
      const group = readers.get(target);
      if (!group?.delete(read) || group.size) continue;
      readers.delete(target);
      observer.unobserve?.(target);
    }
    if (!readers.size) {
      observer.disconnect();
      tableObservers.delete(doc);
    }
  };
}

/** The native table stays the scrollport used by Find and text selection.
 * Observe the header too, since its intrinsic width can change with fonts. */
export function observeMarkdownTables(root: HTMLElement, complete = true) {
  const tables = [...root.querySelectorAll('table')];
  if (!tables.length) return;
  const clearFormat = complete ? formatTables(tables) : undefined;
  // The native scrollport also tells CSS how much space this table
  // actually needs. Never remeasure cells or move nested cards on scroll.
  const shell = root.closest('.workbench-shell');
  const replies = shell && root.matches('.turn-feed > .md-body')
    ? new Set(root.querySelectorAll<HTMLTableElement>(':scope > table, :scope > .md-segment > table'))
    : undefined;
  const ports = new Map<HTMLTableElement, Scrollport>();
  const controller = new AbortController();
  const { signal } = controller;
  let lastFrame = 0;
  const pending = new Set<HTMLTableElement>();
  let expansion: number | undefined;
  function widen() {
    expansion = undefined;
    if (signal.aborted) return;
    pending.forEach(table => { table.dataset.tableWide = ''; });
    pending.clear();
  }

  function affected(entries: readonly ResizeObserverEntry[]) {
    if (!ports.size || !entries.length) return tables;
    // A shell resize may leave most tables at their intrinsic width. Wait
    // for each changed box. A table and its header can arrive together.
    const changed = new Set<HTMLTableElement>();
    for (const { target } of entries) {
      if (target === shell) continue;
      const table = target instanceof HTMLTableElement ? target : target.parentElement;
      if (table instanceof HTMLTableElement && ports.has(table)) changed.add(table);
    }
    return [...changed];
  }
  const observable = typeof ResizeObserver !== 'undefined';
  function read(entries: readonly ResizeObserverEntry[] = []) {
    if (signal.aborted) return;
    // Container units include app zoom in WebKit but not Chromium. The
    // observer reports the same logical width in both engines.
    const frame = shell && entries.find(entry => entry.target === shell)?.contentRect.width;
    // Collect layout reads before changing a single width, fade or tab stop.
    const measured = affected(entries).map(table => {
      const port = measure(table);
      return { port, left: port.extent ? table.scrollLeft : 0 };
    });
    return () => {
      if (signal.aborted) return;
      if (frame && frame !== lastFrame) {
        lastFrame = frame;
        replies?.forEach(table => table.style.setProperty('--table-frame', frame + 'px'));
      }
      for (const { port, left } of measured) {
        const { table, width } = port;
        if (replies?.has(table)) {
          if (ports.get(table)?.width !== width) table.style.setProperty('--table-width', width + 'px');
          // A few long unbreakable metrics can need the same space as many
          // columns. Promote once per render using the existing overflow read.
          // Dropping the allowance when the table fits would cause a loop.
          pending.delete(table);
          if (port.extent && width + port.extent > 1120 + 1 && !table.hasAttribute('data-table-wide')) {
            // A header-only notification cannot resize its own observer target.
            if (frame || !observable) table.dataset.tableWide = '';
            else {
              pending.add(table);
              expansion ??= requestAnimationFrame(widen);
            }
          }
        }
        ports.set(table, port);
        apply(port, left);
      }
    };
  }
  let unwatch: (() => void) | undefined;
  if (observable) {
    const targets: Element[] = shell && replies?.size ? [shell] : [];
    for (const table of tables) {
      targets.push(table);
      if (table.tHead) targets.push(table.tHead);
    }
    unwatch = watchTables(root.ownerDocument, targets, read);
  } else {
    const resize = () => read()?.();
    window.addEventListener('resize', resize, { signal });
    resize();
  }
  root.addEventListener('scroll', (event) => {
    const port = event.target instanceof HTMLTableElement && ports.get(event.target);
    if (port) edges(port);
  }, { capture: true, passive: true, signal });
  root.addEventListener('focusin', (event) => {
    const port = event.target instanceof HTMLTableElement && ports.get(event.target);
    if (port && port.extent) refreshDirection(port);
  }, { signal });
  root.addEventListener('focusout', (event) => {
    const table = event.target;
    if (table instanceof HTMLTableElement && table.getAttribute('tabindex') === '-1') {
      table.removeAttribute('tabindex');
    }
  }, { signal });
  root.addEventListener('keydown', (event) => {
    const table = event.target;
    if (!(table instanceof HTMLTableElement) || table !== table.ownerDocument.activeElement ||
        event.defaultPrevented || event.isComposing || event.keyCode === 229 ||
        event.altKey || event.ctrlKey || event.metaKey || event.shiftKey ||
        table.ownerDocument.getSelection()?.isCollapsed === false) return;
    const port = ports.get(table);
    if (!port?.extent || !['Home', 'End', 'ArrowLeft', 'ArrowRight'].includes(event.key)) return;
    refreshDirection(port);
    const { width, extent, rtl } = port;
    const step = Math.ceil(width * 0.75);
    let next: number;
    switch (event.key) {
      case 'Home': next = 0; break;
      case 'End': next = rtl ? -extent : extent; break;
      case 'ArrowLeft': next = table.scrollLeft - step; break;
      case 'ArrowRight': next = table.scrollLeft + step; break;
      default: return;
    }
    event.preventDefault();
    event.stopPropagation();
    table.scrollLeft = Math.max(rtl ? -extent : 0, Math.min(rtl ? 0 : extent, next));
  }, { signal });
  return () => {
    if (signal.aborted) return;
    controller.abort();
    unwatch?.();
    if (expansion !== undefined) cancelAnimationFrame(expansion);
    pending.clear();
    replies?.forEach(table => {
      table.style.removeProperty('--table-width');
      table.style.removeProperty('--table-frame');
      delete table.dataset.tableWide;
    });
    clearFormat?.();
  };
}
