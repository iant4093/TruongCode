// OpenCode-style composer "+" menu (T6.2, T34, T115): a compact upward portal
// popover anchored to the quiet + button, offering Commands (/), Context (@),
// Attach file… (native picker → workspace-relative @mention), Attach image…
// (native multi-select image picker → staged thumbnails) and Attach PDF…
// (native multi-select PDF picker → staged PDF chips, T115), and on-device
// dictation for an editable primary chat draft. Only real actions
// are listed. Focus moves to the first item, arrows/Home/End move, Enter/Space
// activate, Esc/click-away/Tab close and return focus to the + button.
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { CSSProperties, KeyboardEvent as ReactKeyboardEvent } from 'react';
import { createPortal } from 'react-dom';
import { AtSign, BookOpen, FileCode, FileText, Folder, ImagePlus, Mic, FileAudio, Paperclip, Terminal } from 'lucide-react';
import { placeComposerMenu } from '../lib/composerPopover';
import type { InputMedia } from '../contract';
import { mediaHints } from '../lib/inputMedia';

export type PlusMenuAction = 'commands' | 'context' | 'attach' | 'attach-image' | 'attach-pdf' | 'attach-recording' |
  'attach-text' | 'attach-folder' | 'attach-reference' | 'dictate';

export const PLUS_MENU_ID = 'composer-plus-menu';

const ITEMS: ReadonlyArray<{
  id: PlusMenuAction;
  label: string;
  hint: string | null;
  description: string;
  icon: typeof Terminal;
}> = [
  {
    id: 'commands',
    label: 'Commands',
    hint: '/',
    description: 'Slash commands',
    icon: Terminal,
  },
  {
    id: 'context',
    label: 'Context',
    hint: '@',
    description: 'Mention files',
    icon: AtSign,
  },
  {
    id: 'attach',
    label: 'Attach file…',
    hint: null,
    description: 'Mention a workspace file',
    icon: Paperclip,
  },
  {
    id: 'attach-text',
    label: 'Attach text file…',
    hint: null,
    description: 'Include the full UTF-8 text',
    icon: FileCode,
  },
  {
    id: 'attach-folder',
    label: 'Attach folder listing…',
    hint: null,
    description: 'Include immediate names only',
    icon: Folder,
  },
  {
    id: 'attach-reference',
    label: 'Attach from reference…',
    hint: null,
    description: 'Choose text or a listing from a named folder',
    icon: BookOpen,
  },
  {
    id: 'attach-image',
    label: 'Attach image…',
    hint: null,
    description: 'Add an image',
    icon: ImagePlus,
  },
  {
    id: 'attach-pdf',
    label: 'Attach PDF…',
    hint: null,
    description: 'Add a PDF document',
    icon: FileText,
  },
  {
    id: 'attach-recording',
    label: 'Attach audio or video…',
    hint: null,
    description: 'Choose a model with recording support before sending',
    icon: FileAudio,
  },
  {
    id: 'dictate',
    label: 'Dictate',
    hint: null,
    description: 'Use on-device speech in this draft',
    icon: Mic,
  },
];

export function PlusMenu({
  anchor,
  media,
  dictation,
  dictationHint,
  attaching,
  contextEnabled,
  onSelect,
  onClose,
}: {
  anchor: HTMLElement;
  media?: InputMedia;
  dictation?: boolean;
  dictationHint?: string;
  /** Which native picker is currently open (that item shows a busy state). */
  attaching: PlusMenuAction | null;
  /** Local pickers are available only in the desktop host. */
  contextEnabled?: boolean;
  onSelect: (action: PlusMenuAction) => void;
  /** `restoreFocus` true for Esc/Tab, false for click-away/focus-out. */
  onClose: (restoreFocus: boolean) => void;
}) {
  const menuRef = useRef<HTMLDivElement>(null);
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const callbacks = useRef({ onClose });
  callbacks.current.onClose = onClose;
  const [position, setPosition] = useState<CSSProperties>({});
  const hints = mediaHints(media);

  useLayoutEffect(() => {
    const place = () => {
      if (!anchor.isConnected) {
        callbacks.current.onClose(false);
        return;
      }
      setPosition(placeComposerMenu(anchor, {
        minWidth: 272,
        preferredWidth: 288,
        maxHeight: (dictation ? 384 : 332) + (contextEnabled === undefined ? 0 : 156),
        estimatedHeight: (dictation ? 314 : 262) + (contextEnabled === undefined ? 0 : 156),
      }, 'body'));
    };
    place();
    window.addEventListener('resize', place);
    window.addEventListener('scroll', place, true);
    return () => {
      window.removeEventListener('resize', place);
      window.removeEventListener('scroll', place, true);
    };
  }, [anchor, dictation, contextEnabled]);

  useEffect(() => {
    itemRefs.current[0]?.focus();
  }, []);

  useEffect(() => {
    const isInside = (target: EventTarget | null): boolean => {
      if (!(target instanceof Node)) return false;
      return Boolean(menuRef.current?.contains(target) || anchor.contains(target));
    };
    const onPointerDown = (event: PointerEvent) => {
      if (!isInside(event.target)) callbacks.current.onClose(false);
    };
    const onFocusIn = (event: FocusEvent) => {
      if (!isInside(event.target)) callbacks.current.onClose(false);
    };
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented) return;
      event.preventDefault();
      event.stopPropagation();
      callbacks.current.onClose(true);
    };
    document.addEventListener('pointerdown', onPointerDown, true);
    document.addEventListener('focusin', onFocusIn, true);
    document.addEventListener('keydown', onKeyDown, true);
    return () => {
      document.removeEventListener('pointerdown', onPointerDown, true);
      document.removeEventListener('focusin', onFocusIn, true);
      document.removeEventListener('keydown', onKeyDown, true);
    };
  }, [anchor]);

  function handleMenuKeyDown(event: ReactKeyboardEvent<HTMLDivElement>) {
    const items = itemRefs.current.filter(
      (item): item is HTMLButtonElement => item !== null && !item.disabled,
    );
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      if (items.length === 0) return;
      const active =
        document.activeElement instanceof HTMLButtonElement
          ? items.indexOf(document.activeElement)
          : -1;
      const step = event.key === 'ArrowDown' ? 1 : -1;
      const next = active < 0 ? 0 : (active + step + items.length) % items.length;
      items[next]?.focus();
      return;
    }
    if (event.key === 'Home' || event.key === 'End') {
      event.preventDefault();
      const target = event.key === 'Home' ? items[0] : items[items.length - 1];
      target?.focus();
      return;
    }
    if (event.key === 'Tab') {
      event.preventDefault();
      callbacks.current.onClose(true);
    }
  }

  return createPortal(
    <div
      ref={menuRef}
      id={PLUS_MENU_ID}
      className="project-menu plus-menu"
      role="menu"
      aria-label="Add to prompt"
      tabIndex={-1}
      style={position}
      onKeyDown={handleMenuKeyDown}
    >
      <div className="project-menu-label" role="presentation">
        Add to prompt
      </div>
      {ITEMS.map((item, index) => {
        if (item.id === 'dictate' && !dictation) return null;
        const context = item.id === 'attach-text' || item.id === 'attach-folder' || item.id === 'attach-reference';
        if (context && contextEnabled === undefined) return null;
        const Icon = item.icon;
        const description = (item.id === 'attach-image' ? hints.images
          : item.id === 'attach-pdf' ? hints.pdf
          : item.id === 'attach-recording' && hints.recordings ? hints.recordings + ' · 16 MiB each'
          : '') || item.description;
        const hint = item.id === 'dictate' ? dictationHint : item.hint;
        const busyItem = item.id === attaching;
        const busyLabel =
          item.id === 'attach-image'
            ? 'Choosing image…'
            : item.id === 'attach-pdf'
              ? 'Choosing PDF…'
              : item.id === 'attach-recording' ? 'Choosing recording…' : 'Choosing file…';
        return (
          <button
            key={item.id}
            ref={(node) => {
              itemRefs.current[index] = node;
            }}
            type="button"
            role="menuitem"
            className="project-menu-item plus-menu-item"
            title={description}
            tabIndex={-1}
            disabled={busyItem || (context && !contextEnabled)}
            onClick={() => onSelect(item.id)}
          >
            <span className="project-menu-item-icon" aria-hidden="true">
              <Icon size={15} strokeWidth={1.7} />
            </span>
            <span className="project-menu-item-copy">
              <span className="project-menu-name">{busyItem ? busyLabel : item.label}</span>
              <span className="project-menu-path">{description}</span>
            </span>
            {hint && (
              <kbd className="plus-menu-hint" aria-hidden="true">
                {hint}
              </kbd>
            )}
          </button>
        );
      })}
    </div>,
    document.body,
  );
}
