// Keymap initialization needs only the stable slots, before model labels,
// Markdown and the rest of the desktop can load.
export const MODEL_SLOTS = [1, 2, 3, 4, 5, 6, 7, 8, 9] as const;
export type ModelSlot = typeof MODEL_SLOTS[number];
export type PresetAction = `modelPreset${ModelSlot}`;
export type PresetCommand = `model-preset-${ModelSlot}`;

export function presetAction(slot: ModelSlot): PresetAction {
  return `modelPreset${slot}`;
}

export function slotForAction(id: string): ModelSlot | undefined {
  return MODEL_SLOTS.find((slot) => id === presetAction(slot) || id === `model-preset-${slot}`);
}
