import { useEffect, useRef, useState } from 'react';
import { openSettingsWindow, syncSettingsWindow } from '../contract';
import { parsePreferences, type UiPreferences } from './preferences';
import { DETAIL_KEYS } from './timelineDetail';
import { SETTINGS_TABS, type SettingsTabId } from './settings';

// The workbench's UiPreferences also contains auto-accept, keybindings and tabs.
// Never send that record (or a copy with selected fields removed) to a child.
const DISPLAY_FIELDS = [
  ...DETAIL_KEYS,
  'colorScheme', 'themePreset', 'uiFont', 'codeFont', 'textRendering', 'zoom', 'pinchZoom', 'reduceMotion', 'screenReader',
  'timelineWidth', 'highReadability', 'turnTokens', 'wrapCodeBlocks', 'wrapFileLines', 'wrapProseLines', 'foldUserMessages', 'scrollToBottomOnSubmit',
  'rememberTranscriptPosition', 'findPreviews', 'interfaceLayout', 'inboxNeedsAttentionOnly', 'sidebarVisible', 'rememberChatPanels',
] as const satisfies readonly (keyof UiPreferences)[];
type Field = typeof DISPLAY_FIELDS[number];
export type DisplayPrefs = Pick<UiPreferences, Field>;
export type SettingsWindowTab = 'appearance' | 'timeline' | 'layout';
export type SettingsWindowAction =
  | { type: 'change'; patch: Partial<DisplayPrefs> }
  | { type: 'open'; tab: SettingsTabId };
export interface DisplayUpdate {
  tab: SettingsWindowTab | null;
  preferences: DisplayPrefs;
}

export function displayPrefs(prefs: UiPreferences): DisplayPrefs {
  return Object.fromEntries(DISPLAY_FIELDS.map((key) => [key, prefs[key]])) as DisplayPrefs;
}

function record(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value) &&
    (Object.getPrototypeOf(value) === Object.prototype || Object.getPrototypeOf(value) === null);
}

export function validDisplayPatch(raw: unknown): raw is Partial<DisplayPrefs> {
  if (!record(raw)) return false;
  const keys = Object.keys(raw);
  if (!keys.length || keys.some((key) => !DISPLAY_FIELDS.includes(key as Field))) return false;
  const parsed = parsePreferences(raw);
  return keys.every((key) => parsed[key as Field] === raw[key]);
}

export function validSettingsWindowAction(raw: unknown): raw is SettingsWindowAction {
  if (!record(raw) || Object.keys(raw).length !== 2) return false;
  if (raw.type === 'change') return validDisplayPatch(raw.patch);
  return raw.type === 'open' && SETTINGS_TABS.some((tab) => tab.id === raw.tab);
}

export function validDisplayUpdate(raw: unknown): raw is DisplayUpdate {
  return record(raw) && Object.keys(raw).length === 2 &&
    (raw.tab === null || raw.tab === 'appearance' || raw.tab === 'timeline' || raw.tab === 'layout') &&
    validDisplayPatch(raw.preferences) && Object.keys(raw.preferences).length === DISPLAY_FIELDS.length;
}

export function matchesDisplay(value: DisplayPrefs, patch: Partial<DisplayPrefs>): boolean {
  return DISPLAY_FIELDS.every((key) => !Object.hasOwn(patch, key) || value[key] === patch[key]);
}

interface Host {
  readPreferences: () => UiPreferences;
  accept: (action: SettingsWindowAction) => boolean;
  report: (message: string) => void;
}

interface Connection {
  sent: DisplayPrefs | null;
  tail: Promise<void>;
}

/** A new native open replaces the last action channel. Old/reloaded windows
 * cannot keep applying changes, and preference syncs go out in order. */
export function useSettingsWindow(preferences: UiPreferences, host: Host) {
  const handler = useRef(host);
  handler.current = host;
  const active = useRef<Connection | null>(null);
  const opening = useRef<Connection | null>(null);
  const [pending, setPending] = useState(false);

  function sync(link: Connection, acknowledge = false) {
    const next = displayPrefs(handler.current.readPreferences());
    if (!acknowledge && link.sent && matchesDisplay(next, link.sent)) return;
    link.sent = next;
    link.tail = link.tail.then(async () => {
      if (active.current !== link) return;
      try {
        await syncSettingsWindow(next);
      } catch (reason) {
        if (active.current !== link) return;
        if ((reason instanceof Error ? reason.message : reason) === 'The settings window is closed.') {
          active.current = null;
          return;
        }
        link.sent = null;
        handler.current.report('Could not refresh the settings window. Open it again to reconnect.');
      }
    });
  }

  useEffect(() => {
    if (active.current) sync(active.current);
  }, [preferences]);

  useEffect(() => () => {
    active.current = null;
    opening.current = null;
  }, []);

  async function open(tab: SettingsWindowTab): Promise<boolean> {
    if (opening.current) return false;
    const initial = displayPrefs(handler.current.readPreferences());
    const link: Connection = { sent: initial, tail: Promise.resolve() };
    opening.current = link;
    setPending(true);
    try {
      await active.current?.tail;
      if (opening.current !== link) return false;
      await openSettingsWindow(tab, initial, (raw) => {
        if (active.current !== link || opening.current) return;
        const valid = validSettingsWindowAction(raw);
        if (!valid || !handler.current.accept(raw)) {
          handler.current.report('Could not apply that change. Check settings in the workbench.');
        }
        // Even a rejected change needs an authoritative reply to release the control.
        if (!valid || raw.type === 'change') sync(link, true);
      });
      if (opening.current !== link) return false;
      active.current = link;
      sync(link);
      return true;
    } catch {
      if (opening.current === link) handler.current.report('Could not open a separate settings window. Use Settings here or try again.');
      return false;
    } finally {
      if (opening.current === link) {
        opening.current = null;
        setPending(false);
      }
    }
  }

  return { open, pending };
}
