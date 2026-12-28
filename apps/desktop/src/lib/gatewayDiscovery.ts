import type { CustomModelSettings, DiscoveryPreview, DiscoveryRequest, ReasoningEffort } from '../contract';
import { CUSTOM_MODEL_LIMIT, customBaseUrl, parseModelIds, type CustomProviderDraft } from './onboarding';

const bytes = new TextEncoder();
const number = new Intl.NumberFormat();
const maxRows = 4096;

/** Local lists use sibling endpoints under the same prefix. Check the raw
 * spelling too, before URL can expand shorthand IPv4 or fold path segments.
 * The host remains responsible for validating and building the request. */
function localChatBase(raw: string, url: URL): boolean {
  const [authority, ...segments] = raw.slice(raw.indexOf('://') + 3).split('/');
  const match = /^(localhost|\[::1\]|127(?:\.[0-9]{1,3}){3})(?::[0-9]{1,5})?$/i.exec(authority);
  if (!match || match[1].toLowerCase() !== url.hostname) return false;
  if (segments.at(-1) === '') segments.pop();
  if (segments.pop() !== 'v1' || /^(api|v1)$/i.test(segments.at(-1) ?? '')) return false;
  return segments.every((part) => /^[A-Za-z0-9._~-]+$/.test(part));
}

export function gatewayOrigin(value: string, format: DiscoveryRequest['format'] = 'openai'): string | null {
  const url = customBaseUrl(value);
  if (!url) return null;
  if (format === 'lmstudio' || format === 'ollama') {
    return value === value.trim() && localChatBase(value, url) ? url.origin : null;
  }
  const loopback = url.hostname === 'localhost' || url.hostname === '[::1]' ||
    /^127\.\d+\.\d+\.\d+$/.test(url.hostname);
  return url.protocol === 'https:' || loopback ? url.origin : null;
}

export const gatewaySources = {
  models: 'OpenAI-compatible list',
  model_info: 'LiteLLM model info',
  fallback: 'LiteLLM returned a basic list instead of deployment info',
  lmstudio: 'LM Studio local model list',
  ollama: 'Installed Ollama models. Context is estimated (up to 4,096 tokens by default). Active limits may vary',
};

export interface GatewayModel {
  id: string;
  upstream: string | null;
  evidence: string;
  undersized?: boolean;
  settings?: CustomModelSettings;
}

export interface GatewayList {
  source: DiscoveryPreview['source'];
  models: GatewayModel[];
  omitted: number;
}

function identifier(value: unknown, key: string | null): value is string {
  return typeof value === 'string' && value.length <= 200 && bytes.encode(value).length <= 200 &&
    /^[\p{Alphabetic}\p{N}_@~][\p{Alphabetic}\p{N}._:/+@~-]*$/u.test(value) &&
    !/\/\/|\.\.|(?:^|\/)(?:sk[-_]|ghp_|github_pat_|xoxb-|AIza)/.test(value) &&
    (!key || !value.includes(key));
}

const allowedEfforts = new Set<ReasoningEffort>(['minimal', 'low', 'medium', 'high', 'xhigh', 'max']);

/** The native inventory excludes cloud models and repository addresses.
 * Never surface an unexpected identifier even in a partial local list. */
function localOllamaId(value: string): boolean {
  if (/cloud|:local$/i.test(value) || /(?:^|[/:])(?:sk[-_]|ghp_|github_pat_|xoxb-|AIza)/i.test(value)) return false;
  const parts = value.split(':');
  const path = parts[0].split('/');
  if (parts.length > 2 || path.length > 2 || (path.length > 1 && path[0].includes('.'))) return false;
  return [...path, ...parts.slice(1)].every((part) => /^[A-Za-z0-9_][A-Za-z0-9_.-]{0,79}$/.test(part));
}

/** Compare only to avoid duplicates. Reviews and settings always keep the
 * exact name returned by the server and selected by the user. */
export function gatewayModelKey(source: GatewayList['source'], id: string): string {
  return source === 'ollama' ? id.toLowerCase().replace(/^library\//, '').replace(/:latest$/, '') : id;
}

function distinctIds(source: GatewayList['source'], ids: string[]): boolean {
  return new Set(ids.map((id) => gatewayModelKey(source, id))).size === ids.length;
}

function undersizedContext(total: unknown): boolean {
  return typeof total === 'number' && Number.isInteger(total) && total > 0 && total < 1024;
}

/** Build a fresh projection rather than forwarding the discovery payload.
 * Costs, endpoints and upstream names are never provider settings. */
function projectSettings(row: CustomModelSettings, fallbackContext = 10_000_000): CustomModelSettings | undefined {
  const result: CustomModelSettings = { id: row.id };
  const { contextWindow, maxInput, maxOutput } = row;
  // A known smaller total cannot safely inherit the user-wide default.
  if (undersizedContext(contextWindow)) return;
  if (typeof contextWindow === 'number' && Number.isInteger(contextWindow) &&
      contextWindow >= 1024 && contextWindow <= 10_000_000) {
    result.contextWindow = contextWindow;
  }
  if (typeof maxInput === 'number' && Number.isInteger(maxInput) && maxInput > 0 && maxInput <= 0xffff_ffff) {
    result.maxInput = maxInput;
  }
  if (typeof maxOutput === 'number' && Number.isInteger(maxOutput) && maxOutput > 0 &&
      maxOutput <= Math.min(1_000_000, result.contextWindow ?? fallbackContext)) {
    result.maxOutput = maxOutput;
  }
  for (const field of ['tools', 'vision', 'pdf', 'reasoning'] as const) {
    if (typeof row[field] === 'boolean') result[field] = row[field];
  }
  if (result.reasoning !== false && Array.isArray(row.efforts) && row.efforts.length <= 64) {
    const levels = [...new Set(row.efforts.filter((effort) => allowedEfforts.has(effort)))];
    if (levels.length) result.efforts = levels;
  }
  return Object.keys(result).length > 1 ? result : undefined;
}

export function gatewayEvidence(row: CustomModelSettings, fallbackContext?: number): string {
  const details: string[] = [];
  if (row.contextWindow != null) details.push(number.format(row.contextWindow) + ' context');
  if (row.maxInput != null) {
    if (row.contextWindow == null && fallbackContext != null) {
      details.push(number.format(fallbackContext) + ' default context');
    }
    const input = Math.min(row.maxInput, row.contextWindow ?? fallbackContext ?? row.maxInput);
    const reported = input < row.maxInput ? ' (' + number.format(row.maxInput) + ' reported)' : '';
    details.push(number.format(input) + ' input' + reported);
  }
  if (row.maxOutput != null) details.push(number.format(row.maxOutput) + ' output');
  const features = [
    [row.tools, 'tools'], [row.vision, 'images'], [row.pdf, 'PDF'], [row.reasoning, 'reasoning'],
  ] as const;
  for (const [flag, label] of features) {
    if (flag === true) details.push(label);
    if (flag === false) details.push(label === 'tools' ? 'chat only' : 'no ' + label);
  }
  if (row.efforts?.length) details.push('effort ' + row.efforts.join(', '));
  return details.join(' · ');
}

/** The list is preview-only. Adding IDs never opts into any settings. */
export function gatewayList(preview: DiscoveryPreview, request: DiscoveryRequest): GatewayList | null {
  const local = request.format === 'lmstudio' || request.format === 'ollama';
  const ollama = request.format === 'ollama';
  const matches = preview && (
    (request.format === 'openai' && preview.source === 'models') ||
    (request.format === 'litellm' && (preview.source === 'model_info' || preview.source === 'fallback')) ||
    (local && preview.source === request.format && gatewayOrigin(request.baseUrl, request.format))
  );
  if (!matches ||
    !Array.isArray(preview.models) || !Number.isInteger(preview.omitted) ||
    preview.omitted < 0 || preview.omitted + preview.models.length > maxRows ||
    (ollama && (request.apiKey !== null || preview.models.length > 32))) return null;
  const models: GatewayModel[] = [];
  const ids = new Set<string>();
  for (const row of preview.models) {
    if (!identifier(row?.id, request.apiKey) ||
        (row.upstream !== null && !identifier(row.upstream, request.apiKey))) return null;
    if (local && row.upstream !== null) return null;
    if (ollama && !localOllamaId(row.id)) return null;
    const key = gatewayModelKey(preview.source, row.id);
    if (ids.has(key)) return null;
    ids.add(key);
    if (row.contextWindow != null && undersizedContext(row.contextWindow)) {
      models.push({
        id: row.id, upstream: row.upstream, undersized: true,
        evidence: number.format(row.contextWindow) + ' context · Below the ' + number.format(1024) +
          ' minimum. Enter this ID manually only if the model supports a larger context.',
      });
      continue;
    }
    const settings = projectSettings(local ? {
      id: row.id, contextWindow: row.contextWindow, tools: row.tools, vision: row.vision,
    } : row);
    models.push({ id: row.id, upstream: row.upstream, evidence: settings ? gatewayEvidence(settings) : '', settings });
  }
  return { source: preview.source, models, omitted: preview.omitted };
}

export function filterGatewayModels(models: GatewayModel[], query: string): GatewayModel[] {
  const terms = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (terms.length === 0) return models;
  return models.filter((model) => {
    const text = (model.id + ' ' + (model.upstream ?? '')).toLowerCase();
    return terms.every((term) => text.includes(term));
  });
}

/** Append in selection order, preserving even the original manual separators.
 * Stale, injected, duplicate and over-limit sets are refused atomically. */
export function addGatewayModels(text: string, list: GatewayList, selected: string[]): string | null {
  const manual = parseModelIds(text);
  if (!selected.length || selected.length + manual.length > CUSTOM_MODEL_LIMIT) return null;
  const ids = new Set(manual.map((id) => gatewayModelKey(list.source, id)));
  const choices = new Set(list.models.filter((model) => !model.undersized).map((model) => model.id));
  for (const id of selected) {
    const key = gatewayModelKey(list.source, id);
    if (!choices.has(id) || ids.has(key)) return null;
    ids.add(key);
  }
  return text + (text && !text.endsWith('\n') ? '\n' : '') + selected.join('\n');
}

/** In-memory evidence only for the selected IDs, in their displayed order.
 * Neither the key nor the endpoint is retained in a review. */
export interface GatewayReview {
  source: GatewayList['source'];
  models: CustomModelSettings[];
  selected: string[];
}

export function gatewayReview(list: GatewayList, ids: string[]): GatewayReview | null {
  if (!ids.length || ids.length > CUSTOM_MODEL_LIMIT || !distinctIds(list.source, ids)) return null;
  const byId = new Map(list.models.map((model) => [model.id, model.settings]));
  const models: CustomModelSettings[] = [];
  for (const id of ids) {
    if (!byId.has(id)) return null;
    const settings = byId.get(id);
    if (settings?.id === id) models.push(settings);
  }
  return models.length ? { source: list.source, models, selected: [] } : null;
}

/** Never transfer consent between routes, default contexts or ID edits.
 * Once a model leaves the field, typing its ID again cannot restore its report. */
export function editGatewayReview(
  review: GatewayReview | null, field: keyof CustomProviderDraft, value: string,
): GatewayReview | null {
  if (!review || (field !== 'modelIdsText' && field !== 'contextWindowText')) return null;
  if (field === 'contextWindowText') return { ...review, selected: [] };
  const ids = new Set(parseModelIds(value));
  if (!distinctIds(review.source, [...ids])) return null;
  const models = review.models.filter((model) => ids.has(model.id));
  return models.length ? { ...review, models, selected: [] } : null;
}

/** The same projection feeds both the interactive review and complete_setup.
 * Output limits without a model context must fit the current manual default. */
export function gatewayRows(
  review: GatewayReview | null, ids: string[], contextWindow?: number | null,
): CustomModelSettings[] {
  const context = contextWindow ?? 128_000;
  if (!review || !Number.isInteger(context) || context < 1024 || context > 10_000_000 ||
      ids.length > CUSTOM_MODEL_LIMIT || !distinctIds(review.source, ids)) return [];
  const byId = new Map(review.models.map((model) => [model.id, model]));
  if (byId.size !== review.models.length) return [];
  const result: CustomModelSettings[] = [];
  for (const id of ids) {
    const row = byId.get(id);
    const projected = row && projectSettings(row, context);
    if (projected) result.push(projected);
  }
  return result;
}

/** Never render an arbitrary IPC error or include a provider response. */
export function gatewayFailure(reason: unknown, format?: DiscoveryRequest['format']): string {
  if (format === 'ollama') {
    return 'Could not list installed Ollama models. Check the local server and its chat URL, or enter IDs manually.';
  }
  if (format === 'lmstudio') {
    if (typeof reason === 'string' && /^The gateway refused model discovery \(HTTP (401|403)\)\./.test(reason)) {
      return 'Access denied. Check authentication on the local LM Studio server.';
    }
    return 'Could not list LM Studio models. Check the local server and its chat URL, or enter IDs manually.';
  }
  if (typeof reason === 'string') {
    if (reason === 'Model discovery timed out.') return 'The gateway timed out. Try again or enter IDs manually.';
    if (reason === 'The gateway redirected model discovery. Enter its final API base URL directly.') {
      return 'The gateway redirected the request. Enter the final API base URL.';
    }
    if (/^The gateway refused model discovery \(HTTP (401|403)\)\./.test(reason)) {
      return 'Access denied. Check the key and its permission to list models.';
    }
    if (reason === 'The API key is not a valid request header.') {
      return 'Check the API key for extra characters.';
    }
  }
  return 'Could not list models. Check the URL, key and list type, or enter IDs manually.';
}
