// Composer docked at the bottom of the workbench column: auto-growing textarea,
// Send / Stop button, keyboard conventions (Enter sends, Shift+Enter newline,
// Cmd/Ctrl+Enter sends), opencode-style `/` command and `@` workspace-file
// popups, and focus handling driven by `focusSignal`.
import {
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import type { FormEvent, KeyboardEvent } from 'react';
import { FileText, Send, Square, Terminal } from 'lucide-react';
import type { ComposerCommand } from '../contract';
import {
  COMPOSER_PLACEHOLDER,
  MAX_COMPOSER_ITEMS,
  applyMention,
  detectComposerTrigger,
  filterCommands,
  filterWorkspaceFiles,
} from '../lib/composer';
import { Spinner } from './ui';

const MIN_HEIGHT = 46;
const MAX_HEIGHT = 192;

type PopupItem =
  | { kind: 'command'; command: ComposerCommand }
  | { kind: 'file'; path: string };

export function Composer({
  value,
  onChange,
  busy,
  cancelling,
  statusText,
  canSend,
  locked,
  focusSignal,
  commands,
  files,
  onCommand,
  onMenuOpen,
  onSend,
  onCancel,
}: {
  value: string;
  onChange: (next: string) => void;
  busy: boolean;
  cancelling: boolean;
  statusText: string;
  canSend: boolean;
  locked: boolean;
  focusSignal: number;
  /** Desktop command list (built-ins merged with custom `.opencode/commands`). */
  commands: readonly ComposerCommand[];
  /** Workspace-relative files offered for `@` context mentions. */
  files: readonly string[];
  onCommand: (command: ComposerCommand) => void;
  /** Called when a popup opens so the host can refresh workspace files. */
  onMenuOpen?: () => void;
  onSend: () => void;
  onCancel: () => void;
}) {
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const popupRef = useRef<HTMLDivElement>(null);
  const listId = useId();
  const appliedSignal = useRef(-1);
  const pendingCaret = useRef<number | null>(null);
  const [caret, setCaret] = useState(value.length);
  const [dismissed, setDismissed] = useState(false);
  const [activeIndex, setActiveIndex] = useState(0);

  const trigger = useMemo(() => {
    if (dismissed || locked) return null;
    return detectComposerTrigger(value, caret);
  }, [value, caret, dismissed, locked]);

  const items = useMemo<PopupItem[]>(() => {
    if (trigger === null) return [];
    if (trigger.kind === 'slash') {
      return filterCommands(commands, trigger.query, MAX_COMPOSER_ITEMS).map((command) => ({
        kind: 'command' as const,
        command,
      }));
    }
    return filterWorkspaceFiles(files, trigger.query, MAX_COMPOSER_ITEMS).map((path) => ({
      kind: 'file' as const,
      path,
    }));
  }, [trigger, commands, files]);

  const triggerKind = trigger?.kind ?? null;
  const itemSignature = `${triggerKind ?? ''}:${trigger?.query ?? ''}:${items.length}`;
  const popupOpen = trigger !== null && items.length > 0;
  const active = items.length === 0 ? 0 : Math.min(Math.max(activeIndex, 0), items.length - 1);

  // Highlight the first match for every new query / result set.
  useEffect(() => {
    setActiveIndex(0);
  }, [itemSignature]);

  // The workspace file list is live: refresh it when a popup opens.
  useEffect(() => {
    if (triggerKind !== null) onMenuOpen?.();
  }, [triggerKind, onMenuOpen]);

  // Clicking anywhere outside the popup and the input dismisses it; typing
  // (a value change) reopens it.
  useEffect(() => {
    if (!popupOpen) return;
    const dismiss = (event: Event) => {
      const target = event.target;
      if (target instanceof Node) {
        if (popupRef.current?.contains(target) || textareaRef.current?.contains(target)) return;
      }
      setDismissed(true);
    };
    document.addEventListener('pointerdown', dismiss, true);
    return () => document.removeEventListener('pointerdown', dismiss, true);
  }, [popupOpen]);

  const resize = useCallback(() => {
    const textarea = textareaRef.current;
    if (!textarea) return;
    textarea.style.height = 'auto';
    const next = Math.min(Math.max(textarea.scrollHeight, MIN_HEIGHT), MAX_HEIGHT);
    textarea.style.height = `${next}px`;
    textarea.style.overflowY = textarea.scrollHeight > MAX_HEIGHT ? 'auto' : 'hidden';
  }, []);

  useLayoutEffect(() => {
    resize();
  }, [value, resize]);

  // Place the caret after an `@` file insertion once React has written the new
  // draft into the textarea.
  useLayoutEffect(() => {
    const textarea = textareaRef.current;
    if (!textarea || pendingCaret.current === null) return;
    const position = Math.min(pendingCaret.current, textarea.value.length);
    pendingCaret.current = null;
    textarea.focus();
    textarea.setSelectionRange(position, position);
    setCaret(position);
  }, [value]);

  useEffect(() => {
    const onResize = () => resize();
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, [resize]);

  useEffect(() => {
    if (focusSignal === appliedSignal.current) return;
    appliedSignal.current = focusSignal;
    if (focusSignal > 0) {
      queueMicrotask(() => {
        const textarea = textareaRef.current;
        if (!textarea) return;
        textarea.focus();
        const end = textarea.value.length;
        textarea.setSelectionRange(end, end);
        setCaret(end);
        setDismissed(false);
        resize();
      });
    }
  }, [focusSignal, resize]);

  function syncCaret() {
    const textarea = textareaRef.current;
    if (textarea && textarea.selectionStart !== null) {
      setCaret(textarea.selectionStart);
    }
  }

  function selectItem(index: number) {
    const item = items[index];
    if (!item || trigger === null) return;
    if (item.kind === 'command') {
      // App clears the slash text (or fills a template) and bumps focusSignal;
      // keep focus here too so the mouse path does not lose the caret.
      onCommand(item.command);
      queueMicrotask(() => {
        const textarea = textareaRef.current;
        if (textarea && !textarea.disabled) textarea.focus();
      });
      return;
    }
    const inserted = applyMention(value, trigger, item.path);
    pendingCaret.current = inserted.caret;
    setDismissed(false);
    setCaret(inserted.caret);
    onChange(inserted.value);
    queueMicrotask(() => {
      const textarea = textareaRef.current;
      if (!textarea || textarea.disabled) return;
      textarea.focus();
      const position = Math.min(inserted.caret, textarea.value.length);
      textarea.setSelectionRange(position, position);
    });
  }

  function handleKeydown(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (popupOpen) {
      if (event.key === 'ArrowDown') {
        event.preventDefault();
        setActiveIndex((active + 1) % items.length);
        return;
      }
      if (event.key === 'ArrowUp') {
        event.preventDefault();
        setActiveIndex((active - 1 + items.length) % items.length);
        return;
      }
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        setDismissed(true);
        return;
      }
      if (event.key === 'Tab' && !event.shiftKey) {
        event.preventDefault();
        selectItem(active);
        return;
      }
      if (event.key === 'Enter') {
        if (event.nativeEvent.isComposing || event.keyCode === 229) return;
        // Shift+Enter keeps its newline meaning while the menu is open; every
        // other Enter selects the highlighted row instead of sending the
        // slash/mention text as a prompt.
        if (event.shiftKey) return;
        event.preventDefault();
        selectItem(active);
        return;
      }
    }

    if (event.key !== 'Enter') return;
    if (event.nativeEvent.isComposing || event.keyCode === 229) return;
    const modifier = event.metaKey || event.ctrlKey;
    if (event.shiftKey && !modifier) return;
    if (event.altKey) return;
    // While a turn is running, while syncing, or with an empty draft, Enter is
    // an ordinary newline: sending is guarded, drafting stays possible.
    if (busy || locked || !canSend) return;
    event.preventDefault();
    onSend();
  }

  function handleSubmit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!busy && !locked && canSend) {
      onSend();
    }
  }

  return (
    <div className="composer-wrap">
      {popupOpen && (
        <div
          ref={popupRef}
          id={listId}
          className="composer-popup"
          role="listbox"
          aria-label={trigger?.kind === 'slash' ? 'Slash commands' : 'Workspace files'}
          onMouseDown={(event) => event.preventDefault()}
        >
          {items.map((item, index) => {
            const selected = index === active;
            const optionId = `${listId}-option-${index}`;
            return item.kind === 'command' ? (
              <div
                key={`command:${item.command.name}:${index}`}
                id={optionId}
                role="option"
                aria-selected={selected}
                className={`composer-popup-row${selected ? ' is-active' : ''}`}
                onMouseEnter={() => setActiveIndex(index)}
                onClick={() => selectItem(index)}
              >
                <Terminal size={13} className="composer-popup-icon" aria-hidden="true" />
                <span className="composer-popup-name mono">/{item.command.name}</span>
                <span className="composer-popup-description">{item.command.description}</span>
                {item.command.hint && (
                  <span className="composer-popup-hint mono">{item.command.hint}</span>
                )}
              </div>
            ) : (
              <div
                key={`file:${item.path}:${index}`}
                id={optionId}
                role="option"
                aria-selected={selected}
                className={`composer-popup-row composer-popup-file${selected ? ' is-active' : ''}`}
                onMouseEnter={() => setActiveIndex(index)}
                onClick={() => selectItem(index)}
              >
                <FileText size={13} className="composer-popup-icon" aria-hidden="true" />
                <span className="composer-popup-path mono">{item.path}</span>
              </div>
            );
          })}
        </div>
      )}
      <form className="composer-card" onSubmit={handleSubmit} noValidate>
        <textarea
          ref={textareaRef}
          className="composer-input"
          rows={1}
          placeholder={COMPOSER_PLACEHOLDER}
          aria-label="Prompt"
          aria-autocomplete="list"
          aria-expanded={popupOpen}
          aria-controls={popupOpen ? listId : undefined}
          aria-activedescendant={
            popupOpen ? `${listId}-option-${active}` : undefined
          }
          spellCheck
          value={value}
          onChange={(event) => {
            const textarea = event.currentTarget;
            setDismissed(false);
            setCaret(textarea.selectionStart ?? textarea.value.length);
            onChange(textarea.value);
          }}
          onKeyDown={handleKeydown}
          onSelect={syncCaret}
          onClick={syncCaret}
          disabled={locked}
        />
        <div className="composer-actions">
          {busy ? (
            <button
              type="button"
              className="button button-danger-quiet composer-stop"
              onClick={onCancel}
              disabled={cancelling}
            >
              {cancelling ? (
                <Spinner size={13} />
              ) : (
                <Square size={11} fill="currentColor" aria-hidden="true" />
              )}
              {cancelling ? 'Stopping…' : 'Stop'}
            </button>
          ) : (
            <button
              type="submit"
              className="button button-primary composer-send"
              disabled={!canSend || locked}
            >
              <Send size={13} aria-hidden="true" />
              Send
            </button>
          )}
        </div>
      </form>
      <div className="composer-meta">
        <span className="composer-status" role="status" aria-live="polite">
          {busy ? (
            <>
              <span className="pulse-dot" aria-hidden="true" />
              {statusText || 'Working…'}
            </>
          ) : locked ? (
            'Refreshing workspace state…'
          ) : (
            'Enter sends · Shift+Enter newline'
          )}
        </span>
        <span className="composer-shortcut">
          {busy
            ? 'Stop cancels the active turn'
            : '⌘/Ctrl+Enter sends'}
        </span>
      </div>
    </div>
  );
}
