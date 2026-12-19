// Searchable OpenCode-style model picker dialog (T18): a centered compact
// dialog over the dimmed workbench with an auto-focused search field, a
// scrollable list grouped by provider (+ a Favourites section on top, star
// toggles persisted in UI preferences), Free/context/current markers, full
// keyboard navigation (↑/↓/Home/End/Enter/Esc/type-to-search/Tab focus trap),
// click-away dismiss, and footer actions that jump to Settings → Models /
// Settings → Providers. The App owns open state, focus restoration and the
// model change (`set_model`); this component is a thin, controlled view.
import { useEffect, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent as ReactKeyboardEvent } from 'react';
import { ArrowLeft, Boxes, Check, ListOrdered, Plug, Search, Star, X } from 'lucide-react';
import { MODEL_SLOTS, type ModelPresetChoice, type ModelSlot } from '../lib/modelPresets';
import type { ModelDto } from '../contract';
import { mediaConflict, mediaLabel, type StagedMedia } from '../lib/inputMedia';
import {
  buildModelPicker,
  edgeModelPickerIndex,
  modelPickerCountLabel,
  moveModelPickerIndex,
  type ModelPickerRow,
} from '../lib/modelPicker';

export const MODEL_PICKER_LIST_ID = 'model-picker-list';

/** DOM id for a flat selectable row (index in the rendered order). */
function optionDomId(index: number): string {
  return `model-picker-option-${index}`;
}

function focusableIn(root: HTMLElement): HTMLElement[] {
  return Array.from(
    root.querySelectorAll<HTMLElement>(
      'input:not([disabled]), button:not([disabled]), [href], [tabindex]:not([tabindex="-1"])',
    ),
  ).filter((element) => element.getAttribute('aria-hidden') !== 'true');
}

export function ModelPickerDialog({
  models,
  staged,
  currentModelId,
  favouriteIds,
  hiddenModelIds,
  onSelect,
  onToggleFavourite,
  onManageModels,
  onConnectProvider,
  onDismiss,
  presets,
}: {
  models: readonly ModelDto[];
  staged?: StagedMedia;
  currentModelId: string;
  favouriteIds: readonly string[];
  hiddenModelIds: readonly string[];
  /** Choose a model: App calls `set_model` and closes the dialog. */
  onSelect: (modelId: string) => void;
  /** Toggle a model's persisted star (stopPropagation: never selects the row). */
  onToggleFavourite: (modelId: string) => void;
  /** Footer: close + open Settings → Models. */
  onManageModels: () => void;
  /** Footer: close + open Settings → Providers. */
  onConnectProvider: () => void;
  /** Esc / close button / click-away: App restores the previously focused control. */
  onDismiss: () => void;
  presets?: {
    choices: readonly ModelPresetChoice[];
    currentLabel: string;
    canSave: boolean;
    shortcut: (slot: ModelSlot) => string;
    save: (slot: ModelSlot) => void;
    remove: (slot: ModelSlot) => void;
    apply: (slot: ModelSlot) => void;
  };
}) {
  const [showPresets, setShowPresets] = useState(false);
  const presetBack = useRef<HTMLButtonElement>(null);
  const [query, setQuery] = useState('');
  const [activeId, setActiveId] = useState<string | null>(currentModelId);
  const inputRef = useRef<HTMLInputElement>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  const result = useMemo(
    () =>
      buildModelPicker(models, {
        currentModelId,
        favouriteIds,
        hiddenIds: hiddenModelIds,
        query,
      }),
    [models, currentModelId, favouriteIds, hiddenModelIds, query],
  );
  const rows = result.rows;
  const rowIndexById = useMemo(() => {
    const map = new Map<string, number>();
    rows.forEach((row, index) => map.set(row.id, index));
    return map;
  }, [rows]);

  // Resolve the active row by model id so starring/unstarring keeps the same
  // model highlighted when it moves into or out of the Favourites section.
  // `null` means "first row" (fresh query).
  const activeIndex = useMemo(() => {
    if (rows.length === 0) return -1;
    if (activeId === null) return 0;
    const found = rows.findIndex((row) => row.id === activeId);
    return found >= 0 ? found : 0;
  }, [rows, activeId]);
  const activeRow = activeIndex >= 0 ? rows[activeIndex] : undefined;
  const activeOptionId = activeIndex >= 0 ? optionDomId(activeIndex) : undefined;
  const countLabel = modelPickerCountLabel(result);
  const favouriteSignature = favouriteIds.join('\u0000');

  // Auto-focus the search field on open, lock background scrolling, and leave
  // focus handling on close to the App (it owns the return-focus anchor).
  useEffect(() => {
    inputRef.current?.focus();
    const previousOverflow = document.body.style.overflow;
    document.body.style.overflow = 'hidden';
    return () => {
      document.body.style.overflow = previousOverflow;
    };
  }, []);

  // Keep the active row visible while arrowing, typing, or jumping to the
  // current model on open (the initial cursor starts on the current row).
  useEffect(() => {
    if (activeOptionId === undefined) return;
    const element = document.getElementById(activeOptionId);
    element?.scrollIntoView?.({ block: 'nearest' });
  }, [activeOptionId, query, favouriteSignature, showPresets]);

  useEffect(() => {
    if (showPresets) presetBack.current?.focus();
    else inputRef.current?.focus();
  }, [showPresets]);

  function selectRow(row: ModelPickerRow | undefined) {
    if (!row) return;
    onSelect(row.id);
  }

  function clearSearch() {
    setQuery('');
    setActiveId(null);
    inputRef.current?.focus();
  }

  function focusRow(index: number) {
    if (index < 0 || index >= rows.length) return;
    setActiveId(rows[index]?.id ?? null);
  }

  function handlePanelKeyDown(event: ReactKeyboardEvent<HTMLDivElement>) {
    const target = event.target as HTMLElement;
    const isInput = target === inputRef.current || target.tagName === 'INPUT';
    const onButton = target.tagName === 'BUTTON';

    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      onDismiss();
      return;
    }

    if (event.key === 'Tab') {
      // Focus trap: cycle through the search field, clear/close buttons, row
      // star buttons and footer actions without ever leaving the dialog.
      const root = panelRef.current;
      if (!root) return;
      const focusable = focusableIn(root);
      if (focusable.length === 0) {
        event.preventDefault();
        return;
      }
      const currentIndex = focusable.indexOf(document.activeElement as HTMLElement);
      const nextIndex = event.shiftKey
        ? currentIndex <= 0
          ? focusable.length - 1
          : currentIndex - 1
        : currentIndex < 0 || currentIndex === focusable.length - 1
          ? 0
          : currentIndex + 1;
      event.preventDefault();
      focusable[nextIndex]?.focus();
      return;
    }

    if (showPresets) return;
    // Arrow/Home/End navigation ignores modifier chords (word/selection
    // movement inside the search field keeps normal behaviour).
    const plain =
      !event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey;
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      if (!plain || rows.length === 0) return;
      event.preventDefault();
      const step = event.key === 'ArrowDown' ? 1 : -1;
      focusRow(moveModelPickerIndex(activeIndex, rows.length, step));
      if (!isInput) inputRef.current?.focus();
      return;
    }
    if ((event.key === 'Home' || event.key === 'End') && !onButton) {
      if (!plain || rows.length === 0) return;
      event.preventDefault();
      focusRow(edgeModelPickerIndex(rows.length, event.key === 'Home' ? 'first' : 'last'));
      if (!isInput) inputRef.current?.focus();
      return;
    }
    if (event.key === 'Enter') {
      // Buttons keep their native Enter activation (close, star, footer
      // actions); Enter anywhere else selects the highlighted model.
      if (onButton) return;
      event.preventDefault();
      selectRow(activeRow);
    }
  }

  const hasQuery = result.query.length > 0;
  const noRows = rows.length === 0;

  if (presets && showPresets) {
    return (
      <div className="model-picker-backdrop" onMouseDown={(e) => {
        if (e.target === e.currentTarget) onDismiss();
      }}>
        <div className="model-picker-panel" role="dialog" aria-modal="true"
          aria-label="Model presets" ref={panelRef} onKeyDown={handlePanelKeyDown}>
          <div className="model-picker-search">
            <button className="icon-button" type="button" ref={presetBack}
              aria-label="Back to models" onClick={() => setShowPresets(false)}>
              <ArrowLeft size={15} aria-hidden="true" />
            </button>
            <strong>Model presets</strong>
            <button className="icon-button preset-close" type="button" aria-label="Close" onClick={onDismiss}>
              <X size={15} aria-hidden="true" />
            </button>
          </div>
          <div className="model-picker-list">
            <p className="preset-note">Save the current model and effort in a numbered slot.</p>
            <p className="preset-current" title={presets.currentLabel}>{presets.currentLabel}</p>
            {MODEL_SLOTS.map((slot) => {
              const item = presets.choices.find((row) => row.preset.slot === slot);
              const label = item?.label ?? 'Empty';
              return (
                <div className="preset-row" key={slot} data-preset-slot={slot}>
                  <span className="preset-number">{slot}</span>
                  <button type="button" className="preset-use" disabled={!item || !!item.disabledReason}
                    aria-label={'Use preset ' + slot + ' · ' + label}
                    title={item?.disabledReason ?? item?.preset.modelId}
                    onClick={() => presets.apply(slot)}>
                    <span>{label}</span>
                    {item && <small>{item.disabledReason ?? item.preset.provider}</small>}
                  </button>
                  <kbd className="preset-shortcut">{presets.shortcut(slot)}</kbd>
                  <button type="button" className="button button-quiet" disabled={!presets.canSave}
                    aria-label={(item ? 'Replace preset ' : 'Save preset ') + slot}
                    title={'Save ' + presets.currentLabel + ' in slot ' + slot}
                    onClick={() => presets.save(slot)}>{item ? 'Replace' : 'Save'}</button>
                  <button type="button" className="icon-button" disabled={!item}
                    aria-label={'Clear preset ' + slot} onClick={() => presets.remove(slot)}>
                    <X size={13} aria-hidden="true" />
                  </button>
                </div>
              );
            })}
          </div>
        </div>
      </div>
    );
  }

  return (
    <div
      className="model-picker-backdrop"
      data-testid="model-picker-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onDismiss();
      }}
    >
      <div
        ref={panelRef}
        className="model-picker-panel"
        role="dialog"
        aria-modal="true"
        aria-label="Model picker"
        data-testid="model-picker-dialog"
        onMouseDown={(event) => event.stopPropagation()}
        onKeyDown={handlePanelKeyDown}
      >
        <div className="model-picker-search">
          <Search size={16} className="model-picker-search-icon" aria-hidden="true" />
          <input
            ref={inputRef}
            type="text"
            className="model-picker-search-input"
            role="combobox"
            aria-label="Search models"
            aria-expanded="true"
            aria-autocomplete="list"
            aria-controls={MODEL_PICKER_LIST_ID}
            aria-activedescendant={activeOptionId}
            placeholder="Search models…"
            value={query}
            onChange={(event) => {
              setQuery(event.target.value);
              // A new query always starts from its first match.
              setActiveId(null);
            }}
            autoComplete="off"
            autoCorrect="off"
            autoCapitalize="off"
            spellCheck={false}
            data-testid="model-picker-search"
          />
          {hasQuery ? (
            <button
              type="button"
              className="model-picker-clear"
              aria-label="Clear model search"
              title="Clear search"
              onMouseDown={(event) => event.preventDefault()}
              onClick={clearSearch}
            >
              <X size={14} aria-hidden="true" />
            </button>
          ) : (
            <kbd className="model-picker-kbd" aria-hidden="true">
              esc
            </kbd>
          )}
          <button
            type="button"
            className="model-picker-close"
            aria-label="Close model picker"
            title="Close (Esc)"
            onClick={onDismiss}
          >
            <X size={15} aria-hidden="true" />
          </button>
        </div>

        <div className="model-picker-meta">
          <span className="model-picker-heading" id="model-picker-heading">
            Models
          </span>
          <span
            className="model-picker-count"
            role="status"
            aria-live="polite"
            data-testid="model-picker-count"
          >
            {countLabel}
          </span>
        </div>

        <div
          ref={listRef}
          className="model-picker-list"
          id={MODEL_PICKER_LIST_ID}
          role="listbox"
          aria-labelledby="model-picker-heading"
          aria-label="Models"
        >
          {noRows ? (
            <div className="model-picker-empty" role="status" data-testid="model-picker-empty">
              {hasQuery ? (
                <>
                  <p className="model-picker-empty-title">No models match “{result.query}”</p>
                  <p className="model-picker-empty-hint">
                    Try a name, id or provider.
                  </p>
                  <button
                    type="button"
                    className="button model-picker-empty-clear"
                    onClick={clearSearch}
                  >
                    Clear search
                  </button>
                </>
              ) : (
                <>
                  <p className="model-picker-empty-title">No models available</p>
                  <p className="model-picker-empty-hint">
                    No visible or connected models.
                  </p>
                  <button
                    type="button"
                    className="button model-picker-empty-clear"
                    onClick={onManageModels}
                  >
                    Manage models
                  </button>
                </>
              )}
            </div>
          ) : (
            result.groups.map((group, groupIndex) => {
              const headingId = `model-picker-group-${groupIndex}`;
              return (
                <div
                  key={group.id}
                  className={`model-picker-group model-picker-group--${group.kind}`}
                  role="group"
                  aria-labelledby={headingId}
                  data-group={group.kind === 'favourites' ? 'favourites' : group.title}
                >
                  <div className="model-picker-group-title" id={headingId}>
                    {group.kind === 'favourites' && (
                      <Star size={11} aria-hidden="true" className="model-picker-group-star" />
                    )}
                    <span>{group.title}</span>
                    <span className="model-picker-group-count">{group.models.length}</span>
                  </div>
                  {group.models.map((row) => {
                    const index = rowIndexById.get(row.id) ?? -1;
                    const active = index === activeIndex;
                    const optionId = optionDomId(index);
                    const conflict = staged ? mediaConflict(row.input_media, staged) : null;
                    const media = mediaLabel(row.input_media);
                    const description = conflict ? 'Incompatible files · ' + conflict : media;
                    return (
                      <div
                        key={row.id}
                        id={optionId}
                        role="option"
                        aria-selected={active}
                        aria-label={`${row.name} — ${row.id}${row.free ? ' — Free' : ''}${
                          row.current ? ' — current model' : ''
                        }${description ? ' — ' + description : ''}`}
                        className={`model-picker-row${active ? ' is-active' : ''}${
                          row.current ? ' is-current' : ''
                        }`}
                        data-model-id={row.id}
                        onMouseMove={() => {
                          if (activeId !== row.id) setActiveId(row.id);
                        }}
                        onClick={() => selectRow(row)}
                      >
                        <span className="model-picker-row-main">
                          <span className="model-picker-row-name">{row.name}</span>
                          <span className="model-picker-row-id mono">{row.id}</span>
                          {description && <span className="model-media-label" data-conflict={!!conflict || undefined}
                            title={conflict ? description + ' ' + media : media}>{description}</span>}
                        </span>
                        <span className="model-picker-row-meta">
                          {row.free && (
                            <span className="badge model-picker-free" data-free="true">
                              Free
                            </span>
                          )}
                          {row.contextLabel.length > 0 && (
                            <span className="model-picker-context">{row.contextLabel} context</span>
                          )}
                          {row.current && (
                            <span className="model-picker-current" data-current="true">
                              <Check size={14} strokeWidth={2.2} aria-hidden="true" />
                              <span className="sr-only">Current model</span>
                            </span>
                          )}
                          <button
                            type="button"
                            className={`model-picker-star${row.favourite ? ' is-on' : ''}`}
                            aria-pressed={row.favourite}
                            aria-label={
                              row.favourite
                                ? `Remove ${row.name} from favourites`
                                : `Add ${row.name} to favourites`
                            }
                            title={
                              row.favourite
                                ? 'Remove from favourites'
                                : 'Add to favourites'
                            }
                            data-favourite-for={row.id}
                            onClick={(event) => {
                              event.stopPropagation();
                              onToggleFavourite(row.id);
                            }}
                          >
                            <Star
                              size={14}
                              fill={row.favourite ? 'currentColor' : 'none'}
                              aria-hidden="true"
                            />
                          </button>
                        </span>
                      </div>
                    );
                  })}
                </div>
              );
            })
          )}
        </div>

        <div className="model-picker-footer">
          <div className="model-picker-actions">
            {presets && (
              <button type="button" className="button button-quiet model-picker-action"
                onClick={() => setShowPresets(true)}>
                <ListOrdered size={13} aria-hidden="true" />
                Presets
              </button>
            )}
            <button
              type="button"
              className="button button-quiet model-picker-action"
              onClick={onManageModels}
            >
              <Boxes size={13} aria-hidden="true" />
              Manage models
            </button>
            <button
              type="button"
              className="button button-quiet model-picker-action"
              onClick={onConnectProvider}
            >
              <Plug size={13} aria-hidden="true" />
              Connect provider
            </button>
          </div>
          <div className="model-picker-hints" aria-hidden="true">
            <span className="model-picker-hint">
              <kbd>↑</kbd>
              <kbd>↓</kbd>
              navigate
            </span>
            <span className="model-picker-hint">
              <kbd>↵</kbd>
              select
            </span>
            <span className="model-picker-hint">
              <kbd>esc</kbd>
              close
            </span>
          </div>
        </div>
      </div>
    </div>
  );
}
