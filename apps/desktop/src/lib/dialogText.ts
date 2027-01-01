import { MARKDOWN_IGNORED } from './markdownQuote';
import { watchVisibility, windowVisible } from './visibility';

const modal = 'dialog[open],[aria-modal="true"]';
const block = 'h1,h2,h3,h4,h5,h6,p,pre,li,dt,dd,blockquote,legend,label,figcaption,td,th';
const inline = 'span,strong,em,small,code,kbd,samp,bdi';
const excluded = MARKDOWN_IGNORED + ',a[href],summary,details:not([open]),[role="link"],.file-preview-table-scroll';

export interface DialogText {
  table?: HTMLElement;
  region: HTMLElement;
  current: () => boolean;
  focus: (preserve: (node: HTMLElement) => void) => void;
  watch: (expire: () => void) => () => void;
}

const reading = new WeakMap<Element, DialogText>();

export function focusedDialogText() {
  const node = document.activeElement;
  const owner = node && reading.get(node);
  return owner?.current() ? owner : undefined;
}

function visible(node: Element) {
  return !node.closest('[hidden],[inert],[aria-hidden="true"]') &&
    node.checkVisibility?.({ checkOpacity: true, checkVisibilityCSS: true }) !== false;
}

// Static labels have no tab stop. Let the menu return focus to its
// own text without putting that label in the dialog's normal Tab order.
function focusText(node: HTMLElement, focus: (node: HTMLElement) => void) {
  const temporary = !node.hasAttribute('tabindex');
  if (temporary) node.tabIndex = -1;
  focus(node);
  const reset = () => {
    reading.delete(node);
    if (temporary && node.getAttribute('tabindex') === '-1') node.removeAttribute('tabindex');
  };
  // A clipboard fallback can briefly focus a temporary textarea and
  // return here during the same task.
  const blur = () => queueMicrotask(() => {
    if (node.ownerDocument.activeElement !== node) {
      node.removeEventListener('blur', blur);
      reset();
    }
  });
  if (node.ownerDocument.activeElement === node) node.addEventListener('blur', blur);
  else reset();
}

// A WebView can retain a whole grid range after focus moves to the file
// toolbar. Keep Copy unavailable there. Only the table can review cells.
function selectedTable(button: HTMLButtonElement | null, dialog: HTMLElement) {
  if (!button || button.disabled) return;
  const selection = button.ownerDocument.getSelection();
  if (!selection || selection.isCollapsed || selection.rangeCount !== 1) return;
  const anchor = selection.anchorNode;
  const table = (anchor instanceof Element ? anchor : anchor?.parentElement)?.closest<HTMLElement>('.file-preview-table-scroll');
  if (table && table.closest(modal) === dialog && !table.contains(button) && table.contains(selection.focusNode)) return table;
}

/** The generic page menu selects the transcript. Inside a modal it can
 * only address one readable block, never an editor, control or backdrop. */
export function dialogText(target: Element): DialogText | 'page' | null {
  const doc = target.ownerDocument;
  const dialog = target.closest<HTMLElement>(modal);
  const front = () => !Array.from(doc.querySelectorAll(modal)).some(other =>
    !other.contains(dialog ?? target) && visible(other));
  if (!dialog) return front() && !target.closest('[inert],.modal-backdrop') ? 'page' : null;
  const active = () => windowVisible() && dialog.isConnected && dialog.matches(modal) && visible(dialog) && front();
  const restorePanel = () => {
    if (active()) focusText(dialog, node => node.focus({ preventScroll: true }));
  };
  const suppress = () => {
    // WebKit can move focus to BODY on a secondary click on an icon.
    if (doc.activeElement === doc.body && doc.hasFocus()) restorePanel();
    return null;
  };
  const button = target.closest('button');
  const table = selectedTable(button, dialog);
  if (!table && target.closest(excluded)) return suppress();
  const region = table ? button : target.closest<HTMLElement>(block) ?? target.closest<HTMLElement>(inline);
  if (!region || !dialog.contains(region)) return suppress();
  const text = region.textContent;
  const parent = region.parentElement;
  const children = Array.from(region.childNodes);
  const readable = () => region.childNodes.length === children.length &&
    children.every((node, index) => region.childNodes[index] === node) &&
    !region.closest(excluded) && !region.querySelector(excluded) && region.textContent === text &&
    Array.from(region.querySelectorAll('*')).every(visible);
  const current = () => active() && region.parentElement === parent && dialog.contains(region) &&
    region.contains(target) && visible(region) && (table
      ? !button?.disabled && dialog.contains(table) && visible(table)
      : readable());
  if (!(table || text?.trim()) || !current()) return suppress();

  const owner: DialogText = {
    region, table, current,
    focus(preserve) {
      if (table && current()) preserve(region);
      else if (current()) {
        focusText(region, preserve);
        if (doc.activeElement === region) reading.set(region, owner);
      } else restorePanel();
    },
    watch(expire) {
      const observer = new MutationObserver(() => { if (!current()) expire(); });
      const options = { childList: true, attributeFilter: ['hidden', 'inert', 'aria-hidden', 'aria-modal', 'open', 'class', 'style'] };
      observer.observe(region, { ...options, subtree: true, characterData: true });
      for (let node = parent; node; node = node.parentElement) observer.observe(node, options);
      if (table) {
        for (let node: HTMLElement | null = table; node && node !== dialog; node = node.parentElement) {
          observer.observe(node, options);
        }
      }
      const stop = watchVisibility(expire);
      return () => { stop(); observer.disconnect(); };
    },
  };
  return owner;
}
