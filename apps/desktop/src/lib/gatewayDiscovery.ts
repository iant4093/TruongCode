import type { DiscoveredModel, DiscoveryPreview, DiscoveryRequest } from '../contract';
import { CUSTOM_MODEL_LIMIT, customBaseUrl, parseModelIds } from './onboarding';

const bytes = new TextEncoder();
const number = new Intl.NumberFormat();
const maxRows = 4096;

/** Mirror the host's discovery constraints for an honest preflight hint. The
 * host still validates and builds every request, including fallback pages. */
export function gatewayOrigin(value: string): string | null {
  const url = customBaseUrl(value);
  if (!url) return null;
  const loopback = url.hostname === 'localhost' || url.hostname === '[::1]' ||
    /^127\.\d+\.\d+\.\d+$/.test(url.hostname);
  return url.protocol === 'https:' || loopback ? url.origin : null;
}

export interface GatewayModel {
  id: string;
  upstream: string | null;
  evidence: string;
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

function evidence(row: DiscoveredModel): string {
  const details: string[] = [];
  for (const [count, label] of [[row.contextWindow, 'context'], [row.maxOutput, 'output']] as const) {
    if (count !== null && Number.isInteger(count) && count > 0 && count <= 0xffff_ffff) {
      details.push(number.format(count) + ' ' + label);
    }
  }
  const features = [
    [row.tools, 'tools'], [row.vision, 'images'], [row.pdf, 'PDF'], [row.reasoning, 'reasoning'],
  ] as const;
  for (const [flag, label] of features) {
    if (flag === true) details.push(label);
    if (flag === false) details.push('no ' + label);
  }
  return details.join(' · ');
}

/** Keep only the visible projection. No endpoint, credentials, untrusted
 * deployment settings, cost or capabilities flow into the setup payload. */
export function gatewayList(preview: DiscoveryPreview, request: DiscoveryRequest): GatewayList | null {
  if (!preview || (request.format === 'openai' ? preview.source !== 'models'
    : preview.source !== 'model_info' && preview.source !== 'fallback') ||
    !Array.isArray(preview.models) || !Number.isInteger(preview.omitted) ||
    preview.omitted < 0 || preview.omitted + preview.models.length > maxRows) return null;
  const models: GatewayModel[] = [];
  const ids = new Set<string>();
  for (const row of preview.models) {
    if (!identifier(row?.id, request.apiKey) || ids.has(row.id) ||
        (row.upstream !== null && !identifier(row.upstream, request.apiKey))) return null;
    ids.add(row.id);
    models.push({ id: row.id, upstream: row.upstream, evidence: evidence(row) });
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
  const ids = new Set(parseModelIds(text));
  if (!selected.length || selected.length + ids.size > CUSTOM_MODEL_LIMIT) return null;
  const choices = new Set(list.models.map((model) => model.id));
  for (const id of selected) {
    if (!choices.has(id) || ids.has(id)) return null;
    ids.add(id);
  }
  return text + (text && !text.endsWith('\n') ? '\n' : '') + selected.join('\n');
}

/** Never render an arbitrary IPC error or include a provider response. */
export function gatewayFailure(reason: unknown): string {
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
