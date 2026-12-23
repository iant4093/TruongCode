import { fixedTabIndex, resolveKeymapAction, type EffectiveKeymap } from './keymap';
import { cycleTab, tabAt, type OpenTab } from './tabs';

export type TabPick = { index: number } | { step: 1 | -1 };

export interface TabDestination {
  id: string;
  sessionId: string;
  workspace: string;
  createdAt: number;
}

export function requestedTab(tabs: readonly OpenTab[], activeId: string | null, pick: TabPick) {
  return 'index' in pick ? tabAt(tabs, pick.index)?.id : cycleTab(tabs, activeId, pick.step);
}

export function sameDestination(before: TabDestination, now?: TabDestination): boolean {
  return !!now && before.id === now.id && before.sessionId === now.sessionId &&
    before.workspace === now.workspace && before.createdAt === now.createdAt;
}

interface QueuedTab {
  destination: TabDestination;
  order: readonly OpenTab[];
}

function sameOrder(tabs: readonly OpenTab[], order: readonly OpenTab[]) {
  return tabs.length === order.length && tabs.every((tab, i) =>
    tab.id === order[i]!.id && tab.sessionId === order[i]!.sessionId);
}

/** One already admitted load and at most one exact follow-up. Keep resolving
 * steps from the intended view, never from an intermediate optimistic tab.
 * No debounce, speculative loads or persisted keyboard history. */
export class KeyboardTabLoad {
  private readonly controller = new AbortController();
  private anchor = document.activeElement;
  private queued: QueuedTab | null = null;

  constructor(readonly target: TabDestination, keymap: EffectiveKeymap, mac: boolean) {
    const signal = this.controller.signal;
    const options = { capture: true, signal };
    // Observe even events consumed by an editor or a modal before they reach
    // the global handler. These listeners never consume input themselves.
    window.addEventListener('keydown', (event) => {
      if (event.defaultPrevented || event.isComposing || event.keyCode === 229 ||
          event.getModifierState?.('AltGraph') || /^(Dead|Process|Unidentified|Compose)$/.test(event.key)) {
        return this.cancel();
      }
      if (['Control', 'Meta', 'Alt', 'Shift'].includes(event.key)) return;
      const action = resolveKeymapAction(event, keymap, mac);
      if (action !== 'nextTab' && action !== 'prevTab' && fixedTabIndex(event, mac) === null) this.cancel();
    }, options);
    for (const type of ['pointerdown', 'click', 'focusin', 'contextmenu', 'compositionstart',
      'beforeinput', 'input', 'paste', 'drop', 'pagehide']) {
      window.addEventListener(type, this.cancel, options);
    }
    window.addEventListener('blur', this.cancel, { signal });
    document.addEventListener('visibilitychange', this.cancel, options);
  }

  cancel = () => {
    this.queued = null;
    this.controller.abort();
  };

  // A confirmed hop can replace the focused textarea before the next
  // keyboard destination loads. Accept only that exact detachment. Any
  // focus change, edit or pointer action still cancels through the listeners.
  releaseEditor(field: HTMLTextAreaElement) {
    if (this.anchor === field && !field.isConnected && document.activeElement === document.body) {
      this.anchor = document.body;
    }
  }

  get current() {
    return !this.controller.signal.aborted && !document.hidden && document.activeElement === this.anchor;
  }

  get hasFollowUp() {
    return this.queued !== null;
  }

  focus = () => this.current && !this.queued &&
    (this.anchor === document.body || this.anchor?.matches('.composer-input') === true);

  pick(tabs: readonly OpenTab[], pick: TabPick, resolve: (id: string) => TabDestination | undefined) {
    if (!this.current || (this.queued && !sameOrder(tabs, this.queued.order))) return this.cancel();
    const id = requestedTab(tabs, this.queued?.destination.id ?? this.target.id, pick);
    if (!id) return;
    const destination = resolve(id);
    if (!destination || destination.workspace !== this.target.workspace) return this.cancel();
    this.queued = id === this.target.id ? null : { destination, order: tabs };
  }

  followUp(tabs: readonly OpenTab[], resolve: (id: string) => TabDestination | undefined) {
    const queued = this.queued;
    if (!this.current || !queued || !sameOrder(tabs, queued.order)) return;
    const { destination } = queued;
    if (sameDestination(destination, resolve(destination.id))) return destination;
  }
}
