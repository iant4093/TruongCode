// T61 — top-right session-actions Terminal toggle.
//
// The integrated terminal (T28) is toggled from the same harness-style
// top-right action group as Files / Browser / Review / Undo / Redo / Inspector
// instead of sitting inside the composer toolbar. The label, pressed state,
// aria-keyshortcuts and tooltip all follow the effective T54 keymap, so a
// rebind/unbind updates the button together with the handler.
import { Terminal } from 'lucide-react';
import { shortcutTitle } from '../lib/view';

export interface TerminalToggleButtonProps {
  /** True while the terminal panel is open. */
  open: boolean;
  /** Effective terminal shortcut hint (`⌘J` on macOS, `Ctrl+J` elsewhere); '' when unbound. */
  shortcut: string;
  /** Effective ARIA `aria-keyshortcuts` value; omitted when the action is unbound. */
  ariaShortcut?: string;
  onToggle: () => void;
}

export function TerminalToggleButton({
  open,
  shortcut,
  ariaShortcut,
  onToggle,
}: TerminalToggleButtonProps) {
  const label = open ? 'Hide terminal' : 'Show terminal';
  return (
    <button
      type="button"
      className={`icon-button topbar-action terminal-trigger${open ? ' is-active' : ''}`}
      aria-label={label}
      aria-pressed={open}
      aria-keyshortcuts={ariaShortcut}
      title={shortcutTitle(label, shortcut)}
      onClick={onToggle}
      data-terminal-toggle
    >
      <Terminal size={15} strokeWidth={1.8} aria-hidden="true" />
    </button>
  );
}
