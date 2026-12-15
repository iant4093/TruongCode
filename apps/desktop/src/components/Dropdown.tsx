// Template glass dropdown (portaled menu, fixed positioning, keyboard support)
// used for the reasoning-variant picker inside the composer toolbar (the model
// picker is the searchable dialog in ModelPickerDialog.tsx). Its fixed portal
// and shared placement helper flip the menu upward when the composer sits at
// the bottom of the window, so the list stays fully in view at 940×640.
import { Fragment, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import type { CSSProperties, KeyboardEvent } from 'react';
import { createPortal } from 'react-dom';
import { Check, ChevronDown } from 'lucide-react';
import { placePopover } from '../lib/popover';

// [value, label, optional group heading] — groups render as non-selectable
// headings above the first option of each group.
type Option<T> = readonly [value: T, label: string, group?: string];

export function Dropdown<T extends string>({
  label,
  value,
  options,
  onChange,
  placeholder = 'Select…',
  className = '',
  disabled = false,
  title,
  openSignal,
  triggerLabel,
}: {
  label: string;
  value: T;
  options: ReadonlyArray<Option<T>>;
  onChange: (value: T) => void;
  placeholder?: string;
  className?: string;
  disabled?: boolean;
  title?: string;
  /** Overrides the trigger text (e.g. `Provider / Friendly Model`); menu rows keep the short labels. */
  triggerLabel?: string;
  /**
   * Optional monotonic signal that opens and focuses the menu when it changes.
   * `0`/unchanged values do nothing, and a remount never reopens the menu on
   * its own.
   */
  openSignal?: number;
}) {
  const id = useId();
  const trigger = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLUListElement>(null);
  const appliedOpenSignal = useRef(openSignal ?? 0);
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(0);
  const [position, setPosition] = useState<CSSProperties>({});
  const selected = options.findIndex(([key]) => key === value);

  useEffect(() => {
    if (disabled && open) {
      setOpen(false);
    }
  }, [disabled, open]);

  useEffect(() => {
    if (openSignal === undefined || openSignal === appliedOpenSignal.current) return;
    appliedOpenSignal.current = openSignal;
    if (openSignal <= 0 || disabled || options.length === 0) return;
    setActive(Math.max(0, selected));
    setOpen(true);
    // Run after the composer's focus microtask so `/model` really leaves
    // focus on the dropdown trigger.
    window.setTimeout(() => trigger.current?.focus(), 0);
  }, [openSignal, disabled, options.length, selected]);

  const choose = (index: number) => {
    const option = options[index];
    if (option && option[0] !== value) onChange(option[0]);
    setOpen(false);
    trigger.current?.focus();
  };

  useLayoutEffect(() => {
    if (!open) return;
    const place = () => {
      const rect = trigger.current?.getBoundingClientRect();
      if (!rect) return;
      const placement = placePopover(
        rect,
        { width: window.innerWidth, height: window.innerHeight },
        {
          minWidth: 172,
          maxHeight: 256,
          estimatedHeight: Math.min(options.length * 34 + 12, 240),
        },
      );
      setPosition({
        left: placement.left,
        width: placement.width,
        maxHeight: placement.maxHeight,
        ...(placement.side === 'up' ? { bottom: placement.bottom } : { top: placement.top }),
      });
    };
    place();
    window.addEventListener('resize', place);
    window.addEventListener('scroll', place, true);
    return () => {
      window.removeEventListener('resize', place);
      window.removeEventListener('scroll', place, true);
    };
  }, [open, options.length]);

  useEffect(() => {
    if (!open) return;
    const dismiss = (event: Event) => {
      if (
        event.target instanceof Node &&
        !trigger.current?.contains(event.target) &&
        !menu.current?.contains(event.target)
      ) {
        setOpen(false);
      }
    };
    const onDocKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        setOpen(false);
        trigger.current?.focus();
      }
    };
    document.addEventListener('pointerdown', dismiss);
    document.addEventListener('keydown', onDocKeyDown);
    return () => {
      document.removeEventListener('pointerdown', dismiss);
      document.removeEventListener('keydown', onDocKeyDown);
    };
  }, [open]);

  const onKeyDown = (event: KeyboardEvent<HTMLButtonElement>) => {
    const last = options.length - 1;
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      const step = event.key === 'ArrowDown' ? 1 : -1;
      setActive(open ? Math.min(last, Math.max(0, active + step)) : Math.max(0, selected));
      setOpen(true);
    } else if (open && (event.key === 'Enter' || event.key === ' ')) {
      event.preventDefault();
      choose(active);
    } else if (open && event.key === 'Tab') {
      setOpen(false);
    }
  };

  return (
    <div className={`dropdown ${className}`.trim()}>
      <button
        ref={trigger}
        type="button"
        className="button dropdown-trigger"
        role="combobox"
        aria-label={label}
        aria-expanded={open}
        aria-controls={open ? id : undefined}
        title={title}
        disabled={disabled || options.length === 0}
        onClick={() => {
          setActive(Math.max(0, selected));
          setOpen(!open);
        }}
        onKeyDown={onKeyDown}
      >
        <span>{triggerLabel ?? options[selected]?.[1] ?? placeholder}</span>
        <ChevronDown size={14} aria-hidden="true" />
      </button>
      {open &&
        createPortal(
          <ul
            ref={menu}
            id={id}
            role="listbox"
            aria-label={label}
            className="dropdown-menu"
            style={position}
          >
            {options.map(([key, text, group], index) => {
              const previousGroup = index > 0 ? options[index - 1]?.[2] : undefined;
              const showGroup = group !== undefined && group !== previousGroup;
              return (
                <Fragment key={String(key)}>
                  {showGroup && (
                    <li className="dropdown-group-label" role="presentation">
                      {group}
                    </li>
                  )}
                  <li
                    role="option"
                    aria-selected={key === value}
                    className={index === active ? 'is-highlighted' : undefined}
                    onMouseDown={(e) => e.preventDefault()}
                    onMouseEnter={() => setActive(index)}
                    onClick={() => choose(index)}
                  >
                    <span>{text}</span>
                    {key === value && <Check size={14} aria-hidden="true" />}
                  </li>
                </Fragment>
              );
            })}
          </ul>,
          document.body,
        )}
    </div>
  );
}
