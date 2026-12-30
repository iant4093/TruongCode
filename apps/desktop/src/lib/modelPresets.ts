import type { ModelDto, ReasoningEffort, ReasoningVariant, ReasoningVariantId } from '../contract';
import { modelName } from './modelLabel';

export const MODEL_SLOTS = [1, 2, 3, 4, 5, 6, 7, 8, 9] as const;
export type ModelSlot = typeof MODEL_SLOTS[number];
export type PresetAction = `modelPreset${ModelSlot}`;
export type PresetCommand = `model-preset-${ModelSlot}`;

export interface ModelPreset {
  slot: ModelSlot;
  modelId: string;
  provider: string;
  effort: ReasoningEffort | null;
}

/** Same atomic switch as a preset, without assigning a shortcut or saving a favourite. */
export type ModelEffort = Omit<ModelPreset, 'slot'> & { slot?: never };

const effortLabels: Record<ReasoningVariantId, string> = {
  default: 'Default', minimal: 'Minimal', low: 'Low', medium: 'Medium', high: 'High',
  xhigh: 'XHigh', max: 'Max', persistent: 'Persistent',
};

export function selectableVariants(variants: readonly ReasoningVariant[]): boolean {
  return Array.isArray(variants) && variants.length > 0 && variants.length <= Object.keys(effortLabels).length &&
    variants[0]?.id === 'default' &&
    variants.every((v: ReasoningVariant) => v && typeof v.id === 'string' &&
      Object.hasOwn(effortLabels, v.id) && v.label === effortLabels[v.id]) &&
    new Set(variants.map((v) => v.id)).size === variants.length;
}

/** One route, one provider and an explicit supported variant, including Default.
 * A display name, duplicate catalog id or missing variant list isn't a choice. */
export function offersEffort(catalog: readonly ModelDto[], modelId: string, provider: string,
  id: ReasoningVariantId): boolean {
  if (!modelId || modelId.trim() !== modelId || !provider || provider.trim() !== provider) return false;
  const rows = catalog.filter((m) => m.id === modelId);
  return rows.length === 1 && rows[0].provider === provider && selectableVariants(rows[0].reasoning_variants) &&
    rows[0].reasoning_variants.some((v) => v.id === id);
}

export interface ModelPresetChoice {
  preset: ModelPreset;
  label: string;
  shortcut: string;
  disabledReason?: string;
}

export function presetAction(slot: ModelSlot): PresetAction {
  return `modelPreset${slot}`;
}

export function slotForAction(id: string): ModelSlot | undefined {
  return MODEL_SLOTS.find((slot) => id === presetAction(slot) || id === `model-preset-${slot}`);
}

// Never repair a malformed slot by picking a different cost/effort or provider.
// Keep well-formed but unavailable slots for when their catalog returns.
export function normalizePresets(value: unknown): ModelPreset[] {
  if (!Array.isArray(value)) return [];
  const slots = new Map<ModelSlot, ModelPreset>();
  const validId = (id: unknown): id is string =>
    typeof id === 'string' && id.trim() === id && id.length > 0 && id.length <= 512 && !/[\r\n\0]/.test(id);
  for (const row of value) {
    if (!row || typeof row !== 'object') continue;
    const { slot, modelId, provider, effort } = row;
    if (!MODEL_SLOTS.includes(slot) || slots.has(slot) || !validId(modelId) || !validId(provider)) continue;
    if (![null, 'minimal', 'low', 'medium', 'high', 'xhigh', 'max', 'persistent'].includes(effort)) continue;
    slots.set(slot, { slot, modelId, provider, effort });
    if (slots.size === MODEL_SLOTS.length) break;
  }
  return [...slots.values()].sort((a, b) => a.slot - b.slot);
}

export function changePreset(
  presets: readonly ModelPreset[],
  slot: ModelSlot,
  value: Omit<ModelPreset, 'slot'> | null,
): ModelPreset[] {
  const rest = presets.filter((preset) => preset.slot !== slot);
  if (value) rest.push({ ...value, slot });
  return rest.sort((a, b) => a.slot - b.slot);
}

export function presetLabel(preset: Omit<ModelPreset, 'slot'>, catalog: readonly ModelDto[]): string {
  // A saved ID may now belong to a different provider. Keep the original ID
  // visible without borrowing the new route's title or price.
  const row = catalog.find((model) => model.id === preset.modelId);
  const title = row?.provider === preset.provider ? modelName(row, 'route') : preset.modelId;
  return title + ' · ' + (preset.effort ?? 'default');
}

export function incompatiblePreset(
  preset: Omit<ModelPreset, 'slot'>,
  catalog: readonly ModelDto[],
  hidden: readonly string[],
): string | undefined {
  const model = catalog.find((m) => m.id === preset.modelId);
  if (!model || model.provider !== preset.provider) return 'Model or provider unavailable';
  if (hidden.includes(model.id)) return 'Hidden in Models';
  if (preset.effort !== null && !model.reasoning_variants.some((v) => v.id === preset.effort)) {
    return 'Reasoning effort unavailable';
  }
  return undefined;
}
