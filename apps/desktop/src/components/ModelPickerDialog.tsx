// Searchable OpenCode-style model picker dialog (T18): a centered compact
// dialog over the dimmed workbench with an auto-focused search field, a
// scrollable list grouped by provider (+ a Favourites section on top, star
// toggles persisted in UI preferences), Free/context/current markers, full
// keyboard navigation (↑/↓/Home/End/Enter/Esc/type-to-search/Tab focus trap),
// click-away dismiss, and footer actions that jump to Settings → Models /
// Settings → Providers. The App owns open state, focus restoration and the
// model change (`set_model`); this component is a thin, controlled view.
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent as ReactKeyboardEvent } from 'react';
import { ArrowLeft, Boxes, Check, ChevronDown, ChevronRight, Clock3, ListOrdered, ListX, Plug, Search, Star, X } from 'lucide-react';
import { focusFilterField } from '../lib/filterField';
import { detectMacPlatform, type EffectiveKeymap } from '../lib/keymap';
import { pickerAliases, pickerStep } from '../lib/pickerNavigation';
import { optionInView, visibleOptionAtEdge } from '../lib/optionVisibility';
import { incompatiblePreset, MODEL_SLOTS, offersEffort, type ModelEffort, type ModelPresetChoice, type ModelSlot } from '../lib/modelPresets';
import type { RecentModel } from '../lib/modelRecents';
import type { ModelDto, ReasoningEffort, ReasoningVariantId } from '../contract';
import { truncate } from '../lib/format';
import { providerLabel } from '../lib/view';
import { ModelSetup, useModelCheck } from './ModelSetup';
import { keyHint, type CheckedModel, type ModelSetupOwner, type PickerSearch } from '../lib/modelSetup';
import { ModelDetails } from './ModelDetails';
import { compactInput, inputHint } from '../lib/modelLimits';
import { useModelPickerRows } from './ModelPickerRows';
import { MODEL_WINDOW_THRESHOLD } from '../lib/modelWindow';
import { mediaConflict, mediaLabel, type StagedMedia } from '../lib/inputMedia';
import {
  browseModelGroups,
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

interface Point { x: number; y: number }

// Preserve a model while travelling diagonally from its row to Details.
// The near edge is to the right in a wide picker and below in a narrow one.
function towardDetails(from: Point, to: Point, box: DOMRect | undefined): boolean {
  if (!box?.width || !box.height) return false;
  if (from.x < to.x && to.x < box.left) {
    const y = from.y + (to.y - from.y) * (box.left - from.x) / (to.x - from.x);
    return y >= box.top - 4 && y <= box.bottom + 4;
  }
  if (from.y < to.y && to.y < box.top) {
    const x = from.x + (to.x - from.x) * (box.top - from.y) / (to.y - from.y);
    return x >= box.left - 4 && x <= box.right + 4;
  }
  return false;
}

function focusableIn(root: HTMLElement): HTMLElement[] {
  return Array.from(
    root.querySelectorAll<HTMLElement>(
      'input:enabled, select:enabled, button:enabled, [href], [tabindex]:not([tabindex="-1"])',
    ),
  ).filter((element) => {
    const pane = element.closest('.model-details-content');
    return element.tabIndex >= 0 && element.getAttribute('aria-hidden') !== 'true' &&
      !element.matches(':disabled') && getComputedStyle(element).display !== 'none' &&
      (!pane || getComputedStyle(pane).display !== 'none');
  });
}

export function ModelPickerDialog({
  models,
  setup,
  restore,
  pickerKeymap,
  readingKeys = false,
  staged,
  currentModelId,
  currentEffort,
  favouriteIds,
  recentModels,
  onClearRecent,
  hiddenModelIds,
  onSelect,
  onToggleFavourite,
  onManageModels,
  onConnectProvider,
  onDismiss,
  presets,
}: {
  models: readonly ModelDto[];
  setup?: ModelSetupOwner;
  restore?: PickerSearch;
  pickerKeymap?: EffectiveKeymap;
  /** Reading mode keeps the complete list available to assistive technology. */
  readingKeys?: boolean;
  staged?: StagedMedia;
  currentModelId: string;
  currentEffort?: ReasoningEffort | null;
  favouriteIds: readonly string[];
  recentModels?: readonly RecentModel[];
  onClearRecent?: () => void;
  hiddenModelIds: readonly string[];
  /** Choose a model: App calls `set_model` and closes the dialog. */
  onSelect: (modelId: string, search?: PickerSearch, choice?: ModelEffort) => void;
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
  const [detailsExpanded, setDetailsExpanded] = useState(false);
  const [revealEffort, setRevealEffort] = useState<ModelDto | null>(null);
  const focusedEffort = useRef<HTMLElement | null>(null);
  const presetBack = useRef<HTMLButtonElement>(null);
  const [query, setQuery] = useState(restore?.query ?? '');
  const [providerFilter, setProviderFilter] = useState<string | null>(restore?.providerFilter ?? null);
  const [cursor, setCursor] = useState<Pick<ModelPickerRow, 'id' | 'provider'> | null>(restore?.cursor ?? null);
  const [scrolledAway, setScrolledAway] = useState(false);
  const [reviewing, setReviewing] = useState<CheckedModel | null>(null);
  const [filterKeys, setFilterKeys] = useState(false);
  const { inspect, status } = useModelCheck(setup, models);
  const checked = typeof status === 'object' ? status : null;
  const eligible = filterKeys ? checked?.detectedOrOptional : undefined;
  // An in-flight action, or a hidden route, invalidates a credential review.
  useLayoutEffect(() => {
    if (reviewing && (!setup || setup.busy || hiddenModelIds.includes(reviewing.id))) setReviewing(null);
  }, [reviewing, setup, hiddenModelIds]);
  const browseCursor = useRef<typeof cursor>(null);
  const [collapsed, setCollapsed] = useState<ReadonlySet<string>>(() => restore?.collapsed ?? new Set());
  const [groupFocus, setGroupFocus] = useState<string | null>(null);
  const [presetSlot, setPresetSlot] = useState<ModelSlot | null>(null);
  const pointer = useRef<Point | null>(null);
  const approach = useRef<{ row: ModelPickerRow; from: Point } | null>(null);
  const hoverTimer = useRef<number | undefined>(undefined);
  const hovered = useRef<typeof cursor>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const composing = useRef(false);
  const panelRef = useRef<HTMLDivElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  const result = useMemo(
    () =>
      buildModelPicker(models, {
        currentModelId,
        favouriteIds,
        recentModels,
        hiddenIds: hiddenModelIds,
        eligible,
        providerFilter,
        query,
      }),
    [models, currentModelId, favouriteIds, recentModels, hiddenModelIds, eligible, providerFilter, query],
  );
  const { groups, rows } = useMemo(
    () => browseModelGroups(result, collapsed, providerFilter),
    [result, collapsed, providerFilter],
  );
  const groupTab = groups.find((group) => group.foldable && group.id === groupFocus) ??
    groups.find((group) => group.foldable);
  const rowIndexById = useMemo(() => {
    const map = new Map<string, number>();
    rows.forEach((row, index) => map.set(row.id, index));
    return map;
  }, [rows]);

  // Freeze both parts of the cursor after the first match. A disappearing
  // route or a provider change must never redirect Enter to another row.
  const initial = result.query ? result.preferred : currentModelId;
  function routeIndex(route: NonNullable<typeof cursor>) {
    const index = rowIndexById.get(route.id);
    return index !== undefined && rows[index].provider === route.provider ? index : -1;
  }
  const activeIndex = scrolledAway ? -1 : cursor ? routeIndex(cursor)
    : (initial ? rowIndexById.get(initial) : undefined) ?? (rows.length ? 0 : -1);
  const [focusedAction, setFocusedAction] = useState<typeof cursor>(null);
  const focusedIndex = focusedAction ? routeIndex(focusedAction) : -1;
  const windowed = !readingKeys && !showPresets && !reviewing && rows.length > MODEL_WINDOW_THRESHOLD;
  const picker = useModelPickerRows(listRef, groups, windowed, staged);
  useLayoutEffect(() => {
    if (!focusedAction || (focusedIndex >= 0 && document.activeElement?.closest('.model-picker-actions'))) return;
    setFocusedAction(null);
    if (document.activeElement === document.body || document.activeElement?.closest('.model-picker-actions')) {
      inputRef.current?.focus({ preventScroll: true });
    }
  });
  const activeRow = rows[activeIndex];
  useLayoutEffect(() => {
    if (!cursor && activeRow) setCursor({ id: activeRow.id, provider: activeRow.provider });
  }, [activeRow, cursor]);
  const activeModel = activeRow && models.find((model) =>
    model.id === activeRow.id && model.provider === activeRow.provider);
  const route = activeRow && checked?.routes.get(activeRow.id);
  const canChooseEffort = !!activeModel && !(route?.required && route.source === 'missing') &&
    offersEffort(models, activeModel.id, activeModel.provider, 'default');
  const currentModel = models.find((model) => model.id === currentModelId);
  useLayoutEffect(() => {
    if (focusedEffort.current && !focusedEffort.current.isConnected) {
      focusedEffort.current = null;
      if (document.activeElement === document.body) inputRef.current?.focus({ preventScroll: true });
    }
  }, [activeModel, canChooseEffort, currentEffort]);
  // A wheel or a move over a gap can be the first event inside the dialog.
  // Observe the whole panel after its rows handle motion, so a row arriving
  // under a stationary pointer never changes the keyboard selection.
  function changedPoint({ clientX, clientY }: React.MouseEvent) {
    return Number.isFinite(clientX) && Number.isFinite(clientY) &&
      (pointer.current?.x !== clientX || pointer.current.y !== clientY);
  }
  function rememberPoint(event: React.MouseEvent) {
    if (changedPoint(event)) pointer.current = { x: event.clientX, y: event.clientY };
  }
  function cancelApproach() {
    approach.current = null;
    window.clearTimeout(hoverTimer.current);
    hoverTimer.current = undefined;
  }
  useLayoutEffect(() => cancelApproach, [rows, showPresets, reviewing, canChooseEffort]);

  function hoverRow(event: React.MouseEvent<HTMLDivElement>, row: ModelPickerRow, index: number) {
    if (event.buttons || !changedPoint(event) || document.activeElement?.matches('[data-effort],.model-picker-effort')) return;
    const element = event.currentTarget;
    const point = { x: event.clientX, y: event.clientY };
    const previous = approach.current;
    if (row !== activeRow && canChooseEffort && previous?.row === activeRow &&
        towardDetails(previous.from, point,
          panelRef.current?.querySelector('.model-details-content')?.getBoundingClientRect())) {
      // A deliberate pause inside the triangle still selects the hovered
      // model. Never activate anything or follow a recycled virtual row.
      hoverTimer.current = window.setTimeout(() => {
        hoverTimer.current = undefined;
        if (approach.current !== previous || !optionInView(element) || !visibleChoice() ||
            !element.contains(document.elementFromPoint(point.x, point.y)) ||
            document.activeElement?.matches('[data-effort],.model-picker-effort')) return;
        approach.current = { row, from: point };
        focusRow(index, true);
      }, 300);
      return;
    }
    approach.current = { row, from: point };
    if (row !== activeRow) focusRow(index, true);
  }
  const activeOptionId = activeIndex >= 0 ? optionDomId(activeIndex) : undefined;
  // A virtual list can keep the old option mounted thousands of pixels
  // outside the viewport. Check again before acting, even if the keyboard
  // event beats the scroll event to the input.
  function visibleChoice() {
    const row = activeOptionId && listRef.current?.querySelector<HTMLElement>('#' + activeOptionId);
    return !!row && row.dataset.modelId === activeRow?.id && optionInView(row, true);
  }
  function checkChoice() {
    if (!activeRow) return false;
    if (visibleChoice()) return true;
    setScrolledAway(true);
    return false;
  }
  const countLabel = modelPickerCountLabel(result);
  const favouriteKey = (pickerKeymap?.isMac ?? detectMacPlatform()) ? 'Command+F' : 'Control+F';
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

  useLayoutEffect(() => {
    if (groupFocus && !showPresets && document.activeElement === document.body &&
        !groups.some((group) => group.foldable && group.id === groupFocus)) {
      inputRef.current?.focus({ preventScroll: true });
    }
  }, [groupFocus, groups, showPresets]);

  // Keep the active row visible while arrowing, typing, or jumping to the
  // current model on open (the initial cursor starts on the current row).
  // A metadata refresh remeasures the viewport without undoing manual scrolling.
  useLayoutEffect(() => {
    const movedByPointer = cursor && cursor === hovered.current;
    hovered.current = null;
    if (movedByPointer || activeOptionId === undefined || document.activeElement?.hasAttribute('data-model-fold')) return;
    const element = listRef.current?.querySelector('#' + activeOptionId);
    element?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
    picker.measure?.();
  }, [activeOptionId, providerFilter, query, favouriteSignature, recentModels, showPresets, reviewing,
    eligible, windowed, detailsExpanded]);

  // On a narrow screen, opening Details shrinks the model list. Reveal
  // the selected row first, then focus the matching effort without applying it.
  useLayoutEffect(() => {
    if (!revealEffort) return;
    setRevealEffort(null);
    if (revealEffort !== activeModel || !canChooseEffort || !checkChoice()) return;
    const root = panelRef.current;
    const choice = root?.querySelector<HTMLButtonElement>('button[data-effort][aria-current]') ??
      root?.querySelector<HTMLButtonElement>('button[data-effort]');
    choice?.focus({ preventScroll: true });
    choice?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
  }, [revealEffort]);

  useLayoutEffect(() => {
    if (showPresets && presetSlot !== null && document.activeElement === document.body) {
      presetBack.current?.focus({ preventScroll: true });
    }
  }, [showPresets, presetSlot, presets?.choices]);

  useEffect(() => {
    if (showPresets) presetBack.current?.focus();
    else inputRef.current?.focus();
  }, [showPresets, reviewing]);

  function searchFor({ id, provider }: ModelPickerRow): PickerSearch {
    return { query, providerFilter, cursor: { id, provider }, collapsed };
  }

  function toggleKeys() {
    setFilterKeys(!filterKeys);
    setScrolledAway(false);
    setCursor(null);
    inputRef.current?.focus({ preventScroll: true });
  }

  function selectRow(row: ModelPickerRow | undefined) {
    if (!row) return;
    const route = checked?.routes.get(row.id);
    if (setup && route?.environment && route.source === 'missing') {
      if (!setup.current() || setup.busy || route.provider !== row.provider || hiddenModelIds.includes(row.id)) return;
      focusRow(rows.indexOf(row));
      setReviewing(route);
      return;
    }
    if (setup) onSelect(row.id, searchFor(row));
    else onSelect(row.id);
  }

  function enterEfforts() {
    if (!canChooseEffort || !checkChoice()) return;
    setDetailsExpanded(true);
    setRevealEffort(activeModel);
  }

  function selectEffort(id: ReasoningVariantId) {
    if (!canChooseEffort || !checkChoice() || (setup && !setup.current()) ||
        hiddenModelIds.includes(activeRow.id) || !offersEffort(models, activeRow.id, activeRow.provider, id)) return;
    onSelect(activeRow.id, searchFor(activeRow), {
      modelId: activeRow.id, provider: activeRow.provider, effort: id === 'default' ? null : id,
    });
  }

  function filter(text: string, provider: string | null) {
    const browsing = !result.query && providerFilter === null;
    const returning = !text.trim() && provider === null;
    if (browsing && !returning) browseCursor.current = cursor;
    setQuery(text);
    setScrolledAway(false);
    setProviderFilter(provider);
    setCursor(returning ? (browsing ? cursor : browseCursor.current) : null);
  }

  function clearSearch() {
    filter('', providerFilter);
    inputRef.current?.focus();
  }

  function filterProvider(provider: string | null) {
    filter(query, provider);
    if (provider === null && result.providers.length < 2) inputRef.current?.focus();
  }

  function clearProvider() {
    filterProvider(null);
    inputRef.current?.focus();
  }

  function focusRow(index: number, hover = false) {
    if (index < 0 || index >= rows.length) return;
    const { id, provider } = rows[index];
    const target = { id, provider };
    hovered.current = hover ? target : null;
    setScrolledAway(false);
    setCursor(target);
  }

  function toggleGroup(id: string) {
    setCollapsed((previous) => {
      const next = new Set(previous);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }

  function handleGroupKey(event: ReactKeyboardEvent<HTMLDivElement>, button: HTMLButtonElement) {
    if (event.key === 'Enter' || event.key === ' ') {
      if (event.repeat) event.preventDefault();
      return;
    }
    const id = button.dataset.modelFold;
    const group = groups.find((entry) => entry.foldable && entry.id === id);
    if (!group) return;
    if (event.key === 'ArrowLeft' || event.key === 'ArrowRight') {
      event.preventDefault();
      if (event.repeat) return;
      if (event.key === 'ArrowLeft') {
        if (!group.folded) toggleGroup(group.id);
      } else if (group.folded) {
        toggleGroup(group.id);
      } else {
        const index = rowIndexById.get(group.models[0].id);
        if (index === undefined) return;
        focusRow(index);
        inputRef.current?.focus({ preventScroll: true });
        listRef.current?.querySelector('#' + optionDomId(index))?.scrollIntoView?.({ block: 'nearest' });
      }
      return;
    }
    if (!['Home', 'End', 'ArrowUp', 'ArrowDown'].includes(event.key)) return;
    event.preventDefault();
    const buttons = Array.from(listRef.current?.querySelectorAll<HTMLButtonElement>('[data-model-fold]') ?? []);
    const next = event.key === 'Home' ? 0 : event.key === 'End' ? buttons.length - 1
      : moveModelPickerIndex(buttons.indexOf(button), buttons.length, event.key === 'ArrowDown' ? 1 : -1);
    buttons[next]?.focus({ preventScroll: true });
    buttons[next]?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
  }

  function handlePanelKeyDown(event: ReactKeyboardEvent<HTMLDivElement>) {
    cancelApproach();
    const target = event.target as HTMLElement;
    const isInput = target === inputRef.current || target.tagName === 'INPUT';
    const onButton = target.tagName === 'BUTTON';
    if (event.defaultPrevented || event.nativeEvent.isComposing || event.keyCode === 229 ||
        (target === inputRef.current && composing.current)) return;

    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      if (target.hasAttribute('data-effort')) inputRef.current?.focus({ preventScroll: true });
      else if (reviewing) setReviewing(null);
      else onDismiss();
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

    if (reviewing || target.closest('.model-key-check')) return;

    // Hover can move the combobox cursor while a different row's button
    // still owns the keyboard. Never substitute the hovered row for it.
    const entry = onButton && target.closest('.model-picker-entry');
    const keyboardIndex = entry ? focusedIndex : activeIndex;
    const visibleAction = () => {
      if (!entry) return false;
      const option = entry.querySelector<HTMLElement>('[role="option"]');
      return document.activeElement === target && focusedIndex >= 0 &&
        option?.id === optionDomId(focusedIndex) && option.dataset.modelId === focusedAction?.id &&
        optionInView(option);
    };
    if (entry && (event.key === 'Enter' || event.key === ' ') && (event.repeat || !visibleAction())) {
      event.preventDefault();
      if (!event.repeat) {
        setScrolledAway(true);
        inputRef.current?.focus({ preventScroll: true });
      }
      return;
    }

    // The native provider menu owns its arrows, typing and confirmation.
    // None of these keys should pick a model or toggle a favourite.
    if (target instanceof HTMLSelectElement || target.closest('.model-details')) return;
    // Arrow/Home/End navigation ignores modifier chords (word/selection
    // movement inside the search field keeps normal behaviour).
    const plain =
      !event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey;
    const input = inputRef.current;
    if (plain && event.key === 'ArrowRight' && input && target === input && canChooseEffort &&
        input.selectionStart === input.value.length && input.selectionEnd === input.value.length) {
      event.preventDefault();
      if (!event.repeat) enterEfforts();
      return;
    }
    if (target instanceof HTMLButtonElement && target.hasAttribute('data-model-fold')) {
      if (plain) handleGroupKey(event, target);
      return;
    }
    if (showPresets) {
      if (!plain || !['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) return;
      const buttons = Array.from(panelRef.current?.querySelectorAll<HTMLButtonElement>('.preset-use:enabled') ?? []);
      if (!buttons.length) return;
      event.preventDefault();
      const index = buttons.findIndex((button) => button.closest('.preset-row')?.contains(target));
      const next = event.key === 'Home' ? 0 : event.key === 'End' ? buttons.length - 1
        : moveModelPickerIndex(index, buttons.length, event.key === 'ArrowDown' ? 1 : -1);
      const button = buttons[next];
      button?.focus({ preventScroll: true });
      button?.closest('.preset-row')?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
      return;
    }
    if (event.key.toLowerCase() === 'f' && (event.metaKey || event.ctrlKey) && !event.altKey && !event.shiftKey) {
      event.preventDefault();
      event.stopPropagation();
      if (event.repeat) return;
      if (entry) {
        if (visibleAction()) {
          focusRow(focusedIndex);
          onToggleFavourite(rows[focusedIndex].id);
        } else setScrolledAway(true);
      } else if (checkChoice()) onToggleFavourite(activeRow.id);
      inputRef.current?.focus();
      return;
    }
    const recover = () => entry ? !visibleAction() : scrolledAway || (activeRow && !visibleChoice());
    if (plain && (event.key === 'PageDown' || event.key === 'PageUp') && rows.length) {
      event.preventDefault();
      const direction = event.key === 'PageDown' ? 1 : -1;
      if (recover()) {
        focusRow(visibleOptionAtEdge(listRef.current, direction === 1 ? -1 : 1));
        inputRef.current?.focus();
        return;
      }
      const next = picker.page(keyboardIndex, direction);
      if (next !== undefined) focusRow(next);
      else {
        const height = listRef.current?.querySelector<HTMLElement>('.model-picker-row')?.offsetHeight || 44;
        const count = Math.max(1, Math.floor((listRef.current?.clientHeight ?? 0) / height) - 1);
        focusRow(Math.min(rows.length - 1, Math.max(0, keyboardIndex + direction * count)));
      }
      inputRef.current?.focus();
      return;
    }
    const alias = pickerStep(event.nativeEvent, { keymap: pickerKeymap, anchor: inputRef.current });
    if (alias || event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      if ((!alias && !plain) || rows.length === 0) return;
      event.preventDefault();
      if (alias) event.stopPropagation();
      const step = alias === 'next' || event.key === 'ArrowDown' ? 1 : -1;
      focusRow(recover()
        ? visibleOptionAtEdge(listRef.current, step)
        : moveModelPickerIndex(keyboardIndex, rows.length, step));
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
      if (onButton || !plain) return;
      event.preventDefault();
      if (!event.repeat && checkChoice()) selectRow(activeRow);
    }
  }

  const hasQuery = result.query.length > 0;
  const noRows = result.rows.length === 0;
  const foldedChoice = !rows.length || (cursor && !activeRow && result.rows.some(
    (row) => row.id === cursor.id && row.provider === cursor.provider,
  ));
  const provider = result.providers.find((entry) => entry.id === providerFilter);
  const unavailable = providerFilter !== null && !provider;

  if (reviewing && setup && activeRow && activeRow.id === reviewing.id &&
      activeRow.provider === reviewing.provider) {
    return (
      <div className="model-picker-backdrop" onMouseDown={(event) => {
        if (event.target === event.currentTarget) setReviewing(null);
      }}>
        <div className="model-picker-panel model-setup-panel" ref={panelRef} role="dialog"
          aria-modal="true" aria-labelledby="model-setup-title" onKeyDown={handlePanelKeyDown}>
          <ModelSetup models={models} owner={setup} route={reviewing} search={searchFor(activeRow)}
            back={() => setReviewing(null)} />
        </div>
      </div>
    );
  }

  if (presets && showPresets) {
    const currentLabel = currentModel && presets.canSave
      ? providerLabel(currentModel.provider) + ' / ' + presets.currentLabel
      : presets.currentLabel;
    const slots = MODEL_SLOTS.map((slot) => {
      const item = presets.choices.find((row) => row.preset.slot === slot);
      const reason = item && (item.disabledReason ?? incompatiblePreset(item.preset, models, hiddenModelIds));
      return { slot, item, reason };
    });
    const chosen = slots.find((row) => row.slot === presetSlot) ??
      slots.find((row) => row.item && !row.reason) ?? slots.find((row) => row.item);
    const saved = chosen?.item?.preset;
    const target = saved ? models.find((entry) => entry.id === saved.modelId) : currentModel;
    const model = saved && target?.provider !== saved.provider ? undefined : target;
    return (
      <div className="model-picker-backdrop" onMouseDown={(e) => {
        if (e.target === e.currentTarget) onDismiss();
      }}>
        <div className="model-picker-panel" role="dialog" aria-modal="true"
          aria-label="Model presets" ref={panelRef} onKeyDown={handlePanelKeyDown}
          onMouseMove={rememberPoint} onWheelCapture={rememberPoint}>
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
            <div className="model-picker-content">
            <div className="model-picker-list">
              <p className="preset-note">Save the current model and effort in a numbered slot.</p>
              <p className="preset-current" title={currentLabel}>{currentLabel}</p>
              {slots.map(({ slot, item, reason }) => {
                const label = item?.label ?? 'Empty';
                return (
                  // Replace the pressed control if a different window updates
                  // this slot between pointer down and release.
                  <div className="preset-row" key={JSON.stringify([slot, item?.preset, reason])} data-preset-slot={slot}
                    data-active={chosen?.slot === slot || undefined}
                    onFocusCapture={() => setPresetSlot(slot)}
                    onMouseMove={(event) => { if (!event.buttons && changedPoint(event) && chosen?.slot !== slot) setPresetSlot(slot); }}>
                    <span className="preset-number">{slot}</span>
                    <button type="button" className="preset-use" disabled={!item || !!reason}
                      aria-label={'Use preset ' + slot + ' · ' + label}
                      title={reason ?? item?.preset.modelId}
                      onClick={() => { if (item && !reason) presets.apply(slot); }}>
                      <span>{label}</span>
                      {item && <small>{reason ?? providerLabel(item.preset.provider)}</small>}
                    </button>
                    <kbd className="preset-shortcut">{presets.shortcut(slot)}</kbd>
                    <button type="button" className="button button-quiet" disabled={!presets.canSave}
                      aria-label={(item ? 'Replace preset ' : 'Save preset ') + slot}
                      title={'Save ' + currentLabel + ' in slot ' + slot}
                      onClick={() => presets.save(slot)}>{item ? 'Replace' : 'Save'}</button>
                    <button type="button" className="icon-button" disabled={!item}
                      aria-label={'Clear preset ' + slot} onClick={() => presets.remove(slot)}>
                      <X size={13} aria-hidden="true" />
                    </button>
                  </div>
                );
              })}
            </div>
            <ModelDetails model={model} effort={saved ? saved.effort : currentEffort} staged={staged}
              expanded={detailsExpanded} onToggle={() => setDetailsExpanded(!detailsExpanded)}
              unavailable={chosen?.reason ?? (!model ? 'No current model available' : undefined)} />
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
        onFocusCapture={(event) => {
          const target = event.target;
          focusedEffort.current = target.matches('[data-effort],.model-picker-effort') ? target : null;
        }}
        onMouseMoveCapture={(event) => {
          if (!changedPoint(event)) return;
          window.clearTimeout(hoverTimer.current);
          if (!(event.target as Element).closest('.model-picker-list')) approach.current = null;
        }}
        onMouseMove={rememberPoint}
        onMouseLeave={cancelApproach}
        onWheelCapture={(event) => { cancelApproach(); rememberPoint(event); }}
        onMouseDown={(event) => { cancelApproach(); event.stopPropagation(); }}
        onKeyDown={handlePanelKeyDown}
      >
        <div className="model-picker-search" onMouseDown={focusFilterField}>
          <Search size={16} className="model-picker-search-icon" aria-hidden="true" />
          <input
            ref={inputRef}
            type="text"
            className="model-picker-search-input"
            role="combobox"
            aria-label="Search models"
            aria-description={canChooseEffort ? 'At the end of the search, press Right to choose reasoning effort.' : undefined}
            aria-keyshortcuts={rows.length ? pickerAliases(pickerKeymap) : undefined}
            onCompositionStart={() => { composing.current = true; }}
            onCompositionEnd={() => { composing.current = false; }}
            onBlur={() => { composing.current = false; }}
            aria-expanded="true"
            aria-autocomplete="list"
            aria-controls={MODEL_PICKER_LIST_ID}
            aria-activedescendant={activeOptionId}
            placeholder="Search models…"
            maxLength={512}
            value={query}
            onChange={(event) => filter(event.target.value, providerFilter)}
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
          {setup && (
            <button type="button" className="button button-quiet model-check-action"
              aria-label={checked ? 'Refresh provider check' : 'Check providers'}
              title="Check for local API keys without contacting providers or reading the system keychain"
              aria-disabled={status === 'checking'}
              onClick={() => {
                if (status === 'checking') return;
                setFilterKeys(false);
                void inspect();
              }}>
              <Plug size={13} aria-hidden="true" />
              <span>{checked ? 'Refresh' : 'Check providers'}</span>
              <span aria-hidden="true" className="model-check-short">Keys</span>
            </button>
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
          {(providerFilter !== null || result.providers.length > 1) && (
            <div className="model-provider-filter">
              <label htmlFor="model-serving-provider">Served by</label>
              <select className="settings-select" id="model-serving-provider" aria-label="Filter by serving provider"
                aria-controls={MODEL_PICKER_LIST_ID} value={providerFilter ?? ''}
                title={providerFilter !== null ? 'Served by ' + providerFilter : 'Show models from all providers'}
                onChange={(event) => filterProvider(event.currentTarget.value || null)}>
                <option value="">All providers</option>
                {unavailable && (
                  <option disabled value={providerFilter}>{providerLabel(providerFilter)} (unavailable)</option>
                )}
                {result.providers.map(({ id, label, count }) => (
                  <option key={id} value={id}>{label} ({count})</option>
                ))}
              </select>
              {providerFilter !== null && (
                <button type="button" className="model-picker-clear" aria-label="Clear provider filter"
                  title="Show all providers" onClick={clearProvider}>
                  <X size={13} aria-hidden="true" />
                </button>
              )}
            </div>
          )}
          {!!recentModels?.length && onClearRecent && (
            <button type="button" className="button button-quiet model-picker-clear-recent"
              aria-label="Clear recent models" title="Clear recent models"
              onClick={() => {
                onClearRecent();
                inputRef.current?.focus();
              }}>
              <ListX size={14} aria-hidden="true" />
              <span>Clear recent</span>
            </button>
          )}
          <span
            className="model-picker-count"
            role="status"
            aria-live="polite"
            data-testid="model-picker-count"
          >
            {countLabel}
          </span>
        </div>

        {setup && status !== 'idle' && (
          <div className="model-key-check">
            <span role="status">{status === 'checking' ? 'Checking local settings…'
              : status === 'failed' ? 'Could not check providers. All models are still available to choose.'
              : 'Local settings only. No connection test or system keychain lookup.'}</span>
            {checked && (
              <label>
                <input type="checkbox" checked={filterKeys} onChange={toggleKeys}
                  aria-controls={MODEL_PICKER_LIST_ID} />
                Only show detected or optional keys
              </label>
            )}
          </div>
        )}
        <div className="model-picker-content">
          <div
            ref={listRef}
            data-windowed={windowed || undefined}
            onScroll={() => { cancelApproach(); picker.measure?.(); checkChoice(); }}
            className="model-picker-list"
            id={MODEL_PICKER_LIST_ID}
            role="listbox"
            aria-labelledby="model-picker-heading"
            aria-label="Models"
          >
            {noRows ? (
              <div className="model-picker-empty" role="status" data-testid="model-picker-empty">
                {eligible ? (
                  <>
                    <p className="model-picker-empty-title">No matches with the key filter</p>
                    <button type="button" className="button model-picker-empty-clear" onClick={toggleKeys}>
                      Clear key filter
                    </button>
                  </>
                ) : unavailable ? (
                  <>
                    <p className="model-picker-empty-title">No visible models from {providerLabel(providerFilter)}</p>
                    <p className="model-picker-empty-hint">This provider is unavailable or its models are hidden.</p>
                    <button type="button" className="button model-picker-empty-clear" onClick={clearProvider}>
                      Show all providers
                    </button>
                  </>
                ) : hasQuery ? (
                  <>
                    <p className="model-picker-empty-title">No models match “{truncate(result.query, 64)}”</p>
                    <p className="model-picker-empty-hint">
                      {provider ? 'Searching models served by ' + provider.label + '.'
                        : 'Try a model name, version or provider.'}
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
                      {models.length ? 'All models are hidden. Show one in Settings.' : 'Connect a provider to load models.'}
                    </p>
                    <button
                      type="button"
                      className="button model-picker-empty-clear"
                      onClick={models.length ? onManageModels : onConnectProvider}
                    >
                      {models.length ? 'Manage models' : 'Connect provider'}
                    </button>
                  </>
                )}
              </div>
            ) : (
              groups.map((group, groupIndex) => {
                const section = picker.group(groupIndex, activeIndex, focusedIndex);
                const headingId = `model-picker-group-${groupIndex}`;
                const heading = (
                  <>
                    {group.kind === 'favourites' && (
                      <Star size={11} aria-hidden="true" className="model-picker-group-star" />
                    )}
                    {group.kind === 'recent' && <Clock3 size={12} aria-hidden="true" />}
                    <span id={headingId} className="model-picker-group-name" title={group.title}>{group.title}</span>
                    <span className="model-picker-group-count">{group.models.length}</span>
                  </>
                );
                return (
                  <div
                    key={group.id}
                    className={`model-picker-group model-picker-group--${group.kind}`}
                    role="group"
                    aria-labelledby={headingId}
                    data-group={group.kind === 'provider' ? group.title : group.kind}
                  >
                    {group.foldable ? (
                      <button className="model-picker-group-title model-picker-fold" type="button"
                        data-model-fold={group.id} tabIndex={group.id === groupTab?.id ? 0 : -1}
                        aria-expanded={!group.folded} aria-controls={headingId + '-models'}
                        aria-keyshortcuts="ArrowUp ArrowDown ArrowLeft ArrowRight Home End"
                        aria-description="Up and Down move between providers. Left collapses. Right expands or browses."
                        title={(group.folded ? 'Expand ' : 'Collapse ') + group.title}
                        onFocus={() => setGroupFocus(group.id)}
                        onClick={(event) => {
                          event.currentTarget.focus({ preventScroll: true });
                          toggleGroup(group.id);
                        }}>
                        <ChevronDown size={13} aria-hidden="true" />
                        {heading}
                      </button>
                    ) : (
                      <div className="model-picker-group-title">{heading}</div>
                    )}
                    <div id={headingId + '-models'} hidden={group.folded}
                      className={windowed ? 'model-picker-window' : undefined}
                      style={windowed ? { height: section.height } : undefined}>
                      {!group.folded && section.models.map((row) => {
                        const index = rowIndexById.get(row.id) ?? -1;
                        const active = index === activeIndex;
                        const inTabOrder = index === (focusedIndex >= 0 ? focusedIndex : activeIndex);
                        const optionId = optionDomId(index);
                        const route = checked?.routes.get(row.id);
                        const hint = checked && keyHint(route);
                        const help = route?.environment && route.source === 'missing';
                        const conflict = staged ? mediaConflict(row.input_media, staged) : null;
                        const media = mediaLabel(row.input_media);
                        // Keep the route in the option description and distinguish
                        // favourites even when two rows publish the same name.
                        const name = row.name !== row.id ? row.name + ' (' + row.id + ')' : row.name;
                        const description = [
                          row.chatOnly && 'Chat only', conflict ? 'Incompatible files · ' + conflict : media,
                        ].filter(Boolean).join(' · ');
                        return (
                          <div
                            key={JSON.stringify([row.provider, row.id, row.favourite])}
                            className={active ? 'model-picker-entry is-active' : 'model-picker-entry'}
                            style={section.position?.(index)}
                            onMouseMove={(event) => hoverRow(event, row, index)}
                            onClick={() => selectRow(row)}
                          >
                            <div
                              id={optionId}
                              role="option"
                              aria-posinset={windowed ? index + 1 : undefined}
                              aria-setsize={windowed ? rows.length : undefined}
                              aria-selected={active}
                              aria-label={row.name + ' — ' + providerLabel(row.provider)}
                              aria-description={[
                                row.name !== row.id && row.id, row.current && 'Current model', row.favourite && 'Favourite',
                                row.free && 'Free', row.contextLabel && row.contextLabel + ' context',
                                row.inputLimit && inputHint(row.inputLimit), description, hint,
                                active && favouriteKey + (row.favourite ? ' to remove from favourites' : ' to add to favourites'),
                              ].filter(Boolean).join(' · ') || undefined}
                              className={`model-picker-row${active ? ' is-active' : ''}${
                                row.current ? ' is-current' : ''
                              }`}
                              data-model-id={row.id}
                              data-choice-index={index}
                              title={providerLabel(row.provider) + ' / ' + (row.release ? name : row.id)}
                            >
                              <span className="model-picker-row-main">
                                <span className="model-picker-row-name"><bdi>{row.name}</bdi></span>
                                <span className="model-picker-row-id mono">
                                  {hint && <span className="model-key-hint">{hint} · </span>}
                                  {group.kind !== 'provider' && (
                                    <span className="model-picker-provider">{providerLabel(row.provider)} · </span>
                                  )}
                                  {row.id}
                                </span>
                                {description && <span className="model-media-label" data-conflict={!!conflict || undefined}
                                  title={conflict ? description + ' ' + media : description}>{description}</span>}
                              </span>
                              <span className="model-picker-row-meta">
                                {row.free && (
                                  <span className="badge model-picker-free" data-free="true">
                                    Free
                                  </span>
                                )}
                                {(row.contextLabel.length > 0 || row.inputLimit) && (
                                  <span className="model-picker-context">
                                    {row.contextLabel && row.contextLabel + ' context'}
                                    {row.inputLimit && <span title={inputHint(row.inputLimit)}>{compactInput(row.inputLimit)}</span>}
                                  </span>
                                )}
                                {row.current && (
                                  <span className="model-picker-current" data-current="true">
                                    <Check size={14} strokeWidth={2.2} aria-hidden="true" />
                                    <span className="sr-only">Current model</span>
                                  </span>
                                )}
                              </span>
                            </div>
                            <span className="model-picker-actions"
                              onFocus={() => setFocusedAction({ id: row.id, provider: row.provider })}
                              onBlur={() => setFocusedAction(null)}>
                              {active && canChooseEffort && (
                                <button type="button" className="model-picker-effort" tabIndex={inTabOrder ? 0 : -1}
                                  aria-label={'Choose reasoning effort for ' + row.id} aria-keyshortcuts="ArrowRight"
                                  title="Choose reasoning effort (→)"
                                  onClick={(event) => { event.stopPropagation(); enterEfforts(); }}>
                                  <ChevronRight size={14} aria-hidden="true" />
                                </button>
                              )}
                              {setup && route && (help || !row.current || setup.target.agent !== 'build') && (
                                <button type="button" className="button button-quiet model-picker-setup"
                                  aria-label={(help ? 'Environment help' : 'Set up this model') + ' · ' + row.id + ' · ' + row.provider}
                                  title={setup.busy ? 'Wait for active work to finish' : help ? 'Environment help' : 'Set up this model'}
                                  data-setup-for={row.id} tabIndex={inTabOrder ? 0 : -1} disabled={setup.busy}
                                  onClick={(event) => {
                                    event.stopPropagation();
                                    if (!setup.current() || setup.busy) return;
                                    focusRow(index);
                                    setReviewing(route);
                                  }}>
                                  {help ? 'Help' : 'Set up'}
                                </button>
                              )}
                              <button
                                type="button"
                                className={`model-picker-star${row.favourite ? ' is-on' : ''}`}
                                aria-pressed={row.favourite}
                                tabIndex={inTabOrder ? 0 : -1}
                                aria-keyshortcuts={inTabOrder ? 'Control+F Meta+F' : undefined}
                                aria-label={
                                  row.favourite
                                    ? `Remove ${name} from favourites`
                                    : `Add ${name} to favourites`
                                }
                                title={
                                  row.favourite
                                    ? 'Remove from favourites'
                                    : 'Add to favourites'
                                }
                                data-favourite-for={row.id}
                                onClick={(event) => {
                                  event.stopPropagation();
                                  focusRow(index);
                                  onToggleFavourite(row.id);
                                  inputRef.current?.focus({ preventScroll: true });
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
                  </div>
                );
              })
            )}
          </div>

          {!noRows && <ModelDetails model={activeModel} staged={staged}
            expanded={detailsExpanded} onToggle={() => setDetailsExpanded(!detailsExpanded)}
            onChoose={canChooseEffort ? selectEffort : undefined}
            effort={activeRow?.current ? currentEffort : undefined}
            unavailable={activeRow ? undefined : scrolledAway ? 'Use the arrow keys or click a model.'
              : foldedChoice ? 'Expand a provider to browse its models.'
              : 'This model changed. Choose another result.'} />}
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
