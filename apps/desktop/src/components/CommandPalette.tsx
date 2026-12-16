// OpenCode-style app-wide command palette (T5.2): one centered compact dialog
// (~640px) with a search field, a Commands section of everyday actions (with
// platform shortcut hints at the right, disabled context-dependent commands)
// and a Recent sessions section across every project (title, project, time).
// Focus stays in the combobox input; ArrowUp/Down wrap (skipping disabled),
// Enter runs the active row, Home/End jump, Escape/click-away dismiss. The App
// shell owns the previous-focus anchor and restores it on dismiss.
import { useEffect, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent as ReactKeyboardEvent } from 'react';
import {
  ArrowDown,
  ArrowUp,
  CornerDownLeft,
  Cpu,
  FileDiff,
  FileDown,
  FileJson,
  FileText,
  FileUp,
  FolderOpen,
  FolderTree,
  Globe2,
  Gauge,
  GitFork,
  Home,
  MessageSquare,
  Minimize2,
  Pencil,
  Plus,
  Redo2,
  Search,
  Settings as SettingsIcon,
  TextCursorInput,
  Trash2,
  Undo2,
  PanelRight,
  SquareTerminal,
  X,
} from 'lucide-react';
import type { HomeSession } from '../contract';
import {
  firstSelectableIndex,
  isPaletteEntrySelectable,
  movePaletteIndex,
  paletteEntryKey,
  paletteResults,
  type PaletteCommandId,
  type PaletteCommand,
  type PaletteEntry,
} from '../lib/palette';
import { formatRelativeTime } from '../lib/format';
import { homeSessionProject, homeSessionTitle } from '../lib/home';

const COMMAND_ICONS: Record<PaletteCommandId, typeof Plus> = {
  'new-session': Plus,
  home: Home,
  'search-sessions': Search,
  'find-in-session': Search,
  'open-file': FileText,
  'toggle-files': FolderTree,
  'previous-session': ArrowUp,
  'next-session': ArrowDown,
  'previous-unseen': ArrowUp,
  'next-unseen': ArrowDown,
  'open-project': FolderOpen,
  settings: SettingsIcon,
  'rename-session': Pencil,
  'export-session': FileJson,
  'save-session-export': FileDown,
  'import-session': FileUp,
  'fork-session': GitFork,
  'delete-session': Trash2,
  undo: Undo2,
  redo: Redo2,
  'toggle-inspector': PanelRight,
  review: FileDiff,
  browser: Globe2,
  'toggle-terminal': SquareTerminal,
  compact: Minimize2,
  'open-model': Cpu,
  'cycle-variant': Gauge,
  'focus-composer': TextCursorInput,
};

const LISTBOX_ID = 'command-palette-listbox';
const optionDomId = (key: string) => `palette-option-${key.replace(/[^a-zA-Z0-9_-]/g, '-')}`;

export function CommandPalette({
  commands,
  sessions,
  pinnedIds = [],
  onDismiss,
  onCommand,
  onOpenSession,
}: {
  commands: readonly PaletteCommand[];
  sessions: readonly HomeSession[];
  /** Pinned session ids (T20): pinned recent sessions sort first. */
  pinnedIds?: readonly string[];
  /** Escape / click-away / close button: App restores the previous focus. */
  onDismiss: () => void;
  onCommand: (id: PaletteCommandId) => void;
  onOpenSession: (sessionId: string) => void;
}) {
  const [query, setQuery] = useState('');
  const [activeKey, setActiveKey] = useState<string | null>(null);
  const [now] = useState(() => Date.now());
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    inputRef.current?.focus();
    inputRef.current?.select();
    const previousOverflow = document.body.style.overflow;
    document.body.style.overflow = 'hidden';
    return () => {
      document.body.style.overflow = previousOverflow;
    };
  }, []);

  const results = useMemo(
    () => paletteResults(commands, sessions, query, pinnedIds),
    [commands, sessions, query, pinnedIds],
  );
  const entries = results.entries;

  // Resolve the active entry from its stable key; fall back to the first
  // selectable row (new session) whenever the query changes or a row disappears.
  const activeIndex = useMemo(() => {
    if (entries.length === 0) return -1;
    if (activeKey !== null) {
      const found = entries.findIndex((entry) => paletteEntryKey(entry) === activeKey);
      if (found >= 0) return found;
    }
    return firstSelectableIndex(entries);
  }, [entries, activeKey]);
  const activeEntry = activeIndex >= 0 ? entries[activeIndex] : undefined;
  const activeOptionId = activeEntry ? optionDomId(paletteEntryKey(activeEntry)) : undefined;

  // A new query starts from the top match again.
  useEffect(() => {
    setActiveKey(null);
  }, [query]);

  useEffect(() => {
    if (!activeOptionId) return;
    document.getElementById(activeOptionId)?.scrollIntoView({ block: 'nearest' });
  }, [activeOptionId]);

  function activate(index: number) {
    const entry = entries[index];
    if (entry && isPaletteEntrySelectable(entry)) {
      setActiveKey(paletteEntryKey(entry));
    }
  }

  function activateKey(key: string, selectable: boolean) {
    if (selectable) setActiveKey(key);
  }

  function execute(entry: PaletteEntry | undefined) {
    if (!entry || !isPaletteEntrySelectable(entry)) return;
    if (entry.kind === 'command') {
      onCommand(entry.command.id);
    } else {
      onOpenSession(entry.session.id);
    }
  }

  function handleInputKeydown(event: ReactKeyboardEvent<HTMLInputElement>) {
    switch (event.key) {
      case 'ArrowDown': {
        event.preventDefault();
        const next = movePaletteIndex(entries, activeIndex, 1);
        if (next >= 0) activate(next);
        return;
      }
      case 'ArrowUp': {
        event.preventDefault();
        const next = movePaletteIndex(entries, activeIndex, -1);
        if (next >= 0) activate(next);
        return;
      }
      case 'Home': {
        if (event.metaKey || event.ctrlKey) return;
        event.preventDefault();
        const first = firstSelectableIndex(entries);
        if (first >= 0) activate(first);
        return;
      }
      case 'End': {
        if (event.metaKey || event.ctrlKey) return;
        event.preventDefault();
        for (let index = entries.length - 1; index >= 0; index -= 1) {
          if (isPaletteEntrySelectable(entries[index] as PaletteEntry)) {
            activate(index);
            break;
          }
        }
        return;
      }
      case 'Enter': {
        event.preventDefault();
        execute(activeEntry);
        return;
      }
      case 'Escape': {
        event.preventDefault();
        event.stopPropagation();
        onDismiss();
        return;
      }
      case 'Tab': {
        // Focus trap: the search input is the only tabbable element in the dialog.
        event.preventDefault();
        inputRef.current?.focus();
        return;
      }
      default:
        return;
    }
  }

  const filtered = query.trim().length > 0;
  const nothing = entries.length === 0;
  const commandHeadingId = 'command-palette-commands-heading';
  const sessionsHeadingId = 'command-palette-sessions-heading';

  return (
    <div
      className="palette-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onDismiss();
      }}
    >
      <div
        className="palette-panel"
        role="dialog"
        aria-modal="true"
        aria-label="Command palette"
        onMouseDown={(event) => event.stopPropagation()}
      >
        <div className="palette-search">
          <Search size={16} className="palette-search-icon" aria-hidden="true" />
          <input
            ref={inputRef}
            type="text"
            className="palette-search-input"
            role="combobox"
            aria-label="Search commands and sessions"
            aria-expanded="true"
            aria-autocomplete="list"
            aria-controls={LISTBOX_ID}
            aria-activedescendant={activeOptionId}
            placeholder="Search…"
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            onKeyDown={handleInputKeydown}
            autoComplete="off"
            autoCorrect="off"
            autoCapitalize="off"
            spellCheck={false}
          />
          {filtered ? (
            <button
              type="button"
              className="palette-clear"
              aria-label="Clear palette search"
              title="Clear search"
              onMouseDown={(event) => event.preventDefault()}
              onClick={() => {
                setQuery('');
                inputRef.current?.focus();
              }}
            >
              <X size={14} aria-hidden="true" />
            </button>
          ) : (
            <kbd className="palette-kbd" aria-hidden="true">
              esc
            </kbd>
          )}
        </div>

        <div
          className="palette-list"
          id={LISTBOX_ID}
          role="listbox"
          aria-label="Commands and recent sessions"
        >
          {nothing ? (
            <div className="palette-empty" role="status">
              <p className="palette-empty-title">No matches</p>
              <p className="palette-empty-hint">Try a command or session title.</p>
              <button
                type="button"
                className="button palette-empty-clear"
                onClick={() => {
                  setQuery('');
                  inputRef.current?.focus();
                }}
              >
                Clear search
              </button>
            </div>
          ) : (
            <>
              {results.commands.length > 0 && (
                <div
                  className="palette-section"
                  role="group"
                  aria-labelledby={commandHeadingId}
                >
                  <div className="palette-section-heading" id={commandHeadingId}>
                    Commands
                  </div>
                  {results.commands.map((command) => {
                    const entry = { kind: 'command' as const, command };
                    const key = paletteEntryKey(entry);
                    const optionId = optionDomId(key);
                    const active = activeEntry !== undefined && paletteEntryKey(activeEntry) === key;
                    const disabled = command.disabled === true;
                    const Icon = COMMAND_ICONS[command.id] ?? Plus;
                    return (
                      <div
                        key={key}
                        id={optionId}
                        role="option"
                        aria-selected={active}
                        aria-disabled={disabled || undefined}
                        aria-label={command.label}
                        aria-description={
                          disabled ? command.disabledReason : command.description
                        }
                        className={`palette-row palette-command-row${active ? ' is-active' : ''}${
                          disabled ? ' is-disabled' : ''
                        }`}
                        title={
                          disabled && command.disabledReason
                            ? `${command.description} — ${command.disabledReason}`
                            : command.description
                        }
                        onMouseMove={() => activateKey(key, !disabled)}
                        onClick={() => execute(entry)}
                      >
                        <span className="palette-row-icon" aria-hidden="true">
                          <Icon size={15} strokeWidth={1.7} />
                        </span>
                        <span className="palette-row-label">{command.label}</span>
                        <span className="palette-row-description">{command.description}</span>
                        {disabled ? (
                          <span className="palette-row-reason">{command.disabledReason}</span>
                        ) : command.shortcut ? (
                          <kbd className="palette-row-shortcut">{command.shortcut}</kbd>
                        ) : null}
                      </div>
                    );
                  })}
                </div>
              )}

              {results.sessions.length > 0 && (
                <div
                  className="palette-section palette-sessions"
                  role="group"
                  aria-labelledby={sessionsHeadingId}
                >
                  <div className="palette-section-heading" id={sessionsHeadingId}>
                    Recent sessions
                  </div>
                  {results.sessions.map((session) => {
                    const entry = { kind: 'session' as const, session };
                    const key = paletteEntryKey(entry);
                    const optionId = optionDomId(key);
                    const active = activeEntry !== undefined && paletteEntryKey(activeEntry) === key;
                    const title = homeSessionTitle(session);
                    const project = homeSessionProject(session);
                    const relative = formatRelativeTime(session.updated_at, now);
                    return (
                      <div
                        key={key}
                        id={optionId}
                        role="option"
                        aria-selected={active}
                        className={`palette-row palette-session-row${active ? ' is-active' : ''}`}
                        title={`${title} — ${session.workspace_path} · ${relative}`}
                        onMouseMove={() => activateKey(key, true)}
                        onClick={() => execute(entry)}
                      >
                        <span className="palette-row-icon" aria-hidden="true">
                          <MessageSquare size={15} strokeWidth={1.7} />
                        </span>
                        <span className="palette-row-label">{title}</span>
                        <span className="palette-row-meta">
                          {project} · {relative}
                        </span>
                      </div>
                    );
                  })}
                </div>
              )}
            </>
          )}
        </div>

        <div className="palette-footer" aria-hidden="true">
          <span className="palette-footer-keys">
            <kbd>↑</kbd>
            <kbd>↓</kbd>
            navigate
          </span>
          <span className="palette-footer-keys">
            <kbd>↵</kbd>
            open
          </span>
          <span className="palette-footer-keys">
            <kbd>esc</kbd>
            close
          </span>
          <span className="palette-footer-brand">
            <CornerDownLeft size={11} aria-hidden="true" /> TruongCode
          </span>
        </div>
      </div>
    </div>
  );
}
