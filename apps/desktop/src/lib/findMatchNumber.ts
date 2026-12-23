/** One-based human input. Never round or clamp a typo to a different hit. */
export function previewIndex(text: string, total: number): number | null {
  if (!/^[1-9][0-9]{0,15}$/.test(text)) return null;
  const value = Number(text);
  return Number.isSafeInteger(value) && value <= total ? value - 1 : null;
}
