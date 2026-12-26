import type { CompactionOverview, CompactionSettings } from '../contract';

const tokenCount = (value: unknown): value is number =>
  typeof value === 'number' && Number.isInteger(value) && value >= 0 && value <= 0xffff_ffff;

function percent(raw: string): string | undefined {
  if (raw.length > 64 || !/^[1-9][0-9]?(?:\.[0-9]+)?%$/.test(raw)) return;
  const n = Number(raw.slice(0, -1));
  return n >= 1 && n < 100 ? String(n) + '%' : undefined;
}

function models(ids: unknown): ids is string[] {
  return Array.isArray(ids) && ids.length <= 32 && new Set(ids).size === ids.length &&
    ids.every((id) => typeof id === 'string' && /^[A-Za-z0-9._-]{1,200}$/.test(id));
}

function valid(settings?: CompactionSettings): settings is CompactionSettings {
  return !!settings && models(settings.native_models) && typeof settings.automatic === 'boolean' && typeof settings.background === 'boolean' &&
    (settings.model === null || (typeof settings.model === 'string' && settings.model.trim().length > 0 &&
      settings.model === settings.model.trim() && !/[\u0000-\u001f\u007f]/.test(settings.model))) &&
    (settings.keep_tokens === null || tokenCount(settings.keep_tokens)) &&
    (settings.buffer === null || tokenCount(settings.buffer) ||
      (typeof settings.buffer === 'string' && percent(settings.buffer) !== undefined));
}

function validNativeRoutes(value: CompactionOverview): boolean {
  const routes = value.native_routes;
  if (!Array.isArray(routes) || routes.length !== value.native_available.length ||
    !routes.every((route, index) => route && route.model === value.native_available[index] &&
      (route.provider === 'xai' || route.provider === 'openai') &&
      typeof route.ready === 'boolean' && typeof route.active === 'boolean')) return false;
  const active = routes.filter((route) => route.active);
  return active.length <= 1 && value.native_active === (active.length === 1) &&
    value.native_ready === routes.some((route) => route.ready) &&
    active.every((route) => value.effective.native_models.includes(route.model)) &&
    value.effective.native_models.every((id) => routes.some((route) => route.model === id && route.ready));
}

/** Missing settings must never become a writable all-defaults form. */
export function validCompaction(value?: CompactionOverview): value is CompactionOverview {
  return !!value && valid(value.saved) && valid(value.effective) && typeof value.model_available === 'boolean' &&
    models(value.native_available) && typeof value.native_ready === 'boolean' &&
    typeof value.native_active === 'boolean' && typeof value.native_hidden === 'boolean' &&
    validNativeRoutes(value) && value.saved.native_models.every((id) => value.native_available.includes(id)) &&
    value.effective.native_models.every((id) => value.saved.native_models.includes(id)) &&
    (value.window === null || tokenCount(value.window)) &&
    (value.trigger_tokens === null || tokenCount(value.trigger_tokens));
}

export function sameCompaction(a: CompactionSettings, b: CompactionSettings) {
  const reserve = (n: CompactionSettings['buffer']) => typeof n === 'string' ? percent(n) : n;
  return a.native_models.length === b.native_models.length &&
    a.native_models.every((id) => b.native_models.includes(id)) &&
    a.automatic === b.automatic && a.background === b.background && a.model === b.model &&
    a.keep_tokens === b.keep_tokens && reserve(a.buffer) === reserve(b.buffer);
}

export function compactionFields(settings: CompactionSettings) {
  return {
    native_models: [...settings.native_models],
    automatic: settings.automatic,
    background: settings.background,
    model: settings.model,
    buffer: String(settings.buffer ?? ''),
    keep: String(settings.keep_tokens ?? ''),
  };
}

export type CompactionFields = ReturnType<typeof compactionFields>;

function tokens(raw: string): number | null | undefined {
  if (raw === '') return null;
  if (raw.length > 64 || !/^[0-9]+$/.test(raw)) return;
  const n = Number(raw);
  return tokenCount(n) ? n : undefined;
}

export function parseCompaction(fields: CompactionFields) {
  const { automatic, background, model, native_models } = fields;
  const keep = tokens(fields.keep);
  const reserve = fields.buffer.endsWith('%') ? percent(fields.buffer) : tokens(fields.buffer);
  const settings = keep === undefined || reserve === undefined || !models(native_models) ? null :
    { automatic, background, model, native_models, buffer: reserve, keep_tokens: keep };
  return { settings, keepError: keep === undefined, bufferError: reserve === undefined };
}

/** The host reports these numbers after applying project restrictions and
 * the active model's limits. Do not infer a live trigger from edited fields. */
export function compactionPreview({ effective, window, trigger_tokens: trigger }: CompactionOverview) {
  const parts: string[] = [];
  if (!effective.automatic) parts.push('Manual summaries');
  else {
    parts.push(window && trigger !== null
      ? 'Automatic at ' + trigger.toLocaleString() + ' of ' + window.toLocaleString() + ' tokens' : 'Automatic summaries');
    if (effective.background) parts.push('Background on');
    if (effective.buffer !== null) parts.push('Reserve ' +
      (typeof effective.buffer === 'string' ? effective.buffer : effective.buffer.toLocaleString() + ' tokens'));
  }
  if (effective.keep_tokens !== null) parts.push('Keep ' + effective.keep_tokens.toLocaleString() + ' tokens');
  return parts.join(' · ');
}

export function compactionOverrides({ saved, effective }: CompactionOverview): string[] {
  const fields: string[] = [];
  if (saved.automatic !== effective.automatic) fields.push('automatic summaries');
  if (effective.automatic && saved.background !== effective.background) fields.push('background summaries');
  if (saved.buffer !== effective.buffer) fields.push('the reserve');
  if (saved.keep_tokens !== effective.keep_tokens) fields.push('recent tokens');
  return fields;
}
